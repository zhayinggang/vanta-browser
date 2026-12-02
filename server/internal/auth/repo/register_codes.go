package repo

import (
	"context"
	"crypto/hmac"
	"crypto/sha256"
	"encoding/hex"
	"errors"

	"github.com/redis/go-redis/v9"

	"vanta-browser/server/internal/auth"
)

// T-102's issuer writes an expiring hash with a fresh random id, the code MAC
// and a positive remaining-attempt budget on every issuance, including resends.
type RegistrationCodes struct {
	client *redis.Client
	key    [32]byte
}

func NewRegistrationCodes(client *redis.Client, key [32]byte) *RegistrationCodes {
	return &RegistrationCodes{client: client, key: key}
}

func (v *RegistrationCodes) mac(value string) string {
	h := hmac.New(sha256.New, v.key[:])
	h.Write([]byte("register\x00" + value))
	return hex.EncodeToString(h.Sum(nil))
}

// A probe may debit a wrong guess. Redemption must still match the original
// issuance, even if the issuer has sent the same six digits again.
var checkRegistrationCode = redis.NewScript(`
if redis.call('PTTL', KEYS[1]) <= 0 then return false end
local proof = redis.call('HMGET', KEYS[1], 'id', 'mac', 'remaining')
local id, mac, remaining = proof[1], proof[2], tonumber(proof[3])
if not id or id == '' or not mac or not remaining or remaining < 1 then return false end
if ARGV[2] ~= '' then
    if id ~= ARGV[2] or mac ~= ARGV[1] then return false end
    redis.call('DEL', KEYS[1])
elseif mac ~= ARGV[1] then
    if redis.call('HINCRBY', KEYS[1], 'remaining', -1) == 0 then
        redis.call('DEL', KEYS[1])
    end
    return false
end
return id
`)

func (v *RegistrationCodes) Verify(ctx context.Context, target, code string) (auth.ConsumeRegistrationCode, error) {
	keys := []string{"vanta:otp:register:" + v.mac(target)}
	mac := v.mac(target + "\x00" + code)
	check := func(ctx context.Context, issuance string) (string, error) {
		id, err := checkRegistrationCode.Run(ctx, v.client, keys, mac, issuance).Text()
		switch {
		case errors.Is(err, redis.Nil):
			return "", auth.ErrInvalidRegistration
		case err != nil:
			return "", auth.ErrUnavailable
		default:
			return id, nil
		}
	}
	id, err := check(ctx, "")
	if err != nil {
		return nil, err
	}
	return func(ctx context.Context) error {
		_, err := check(ctx, id)
		return err
	}, nil
}
