package repo

import (
	"context"
	"crypto/hmac"
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"time"

	"github.com/redis/go-redis/v9"

	"vanta-browser/server/internal/auth"
)

type OTPCodes struct {
	client *redis.Client
	key    [32]byte
}

func NewOTPCodes(client *redis.Client, key [32]byte) *OTPCodes {
	return &OTPCodes{client: client, key: key}
}

// Keep the existing registration adapter backed by the same issuance format.
type RegistrationCodes = OTPCodes

func NewRegistrationCodes(client *redis.Client, key [32]byte) *RegistrationCodes {
	return NewOTPCodes(client, key)
}

func (v *OTPCodes) mac(purpose, value string) string {
	h := hmac.New(sha256.New, v.key[:])
	h.Write([]byte(purpose + "\x00" + value))
	return hex.EncodeToString(h.Sum(nil))
}

func (v *OTPCodes) targetKey(purpose, target string) string {
	return purpose + ":" + v.mac(purpose, target)
}

const (
	codeTTL        = 5 * time.Minute
	codeAttempts   = 5
	sendCooldown   = 30 * time.Second
	sendWindow     = time.Hour
	sendLimit      = 5
	passwordWindow = 15 * time.Minute
	passwordLimit  = 10
)

// Sending reserves quota and replaces the entire active issuance in one operation.
var issueOTP = redis.NewScript(`
local cooldown = redis.call('PTTL', KEYS[2])
local window = redis.call('PTTL', KEYS[3])
local sent = tonumber(redis.call('GET', KEYS[3])) or 0
if window <= 0 then sent = 0 end
if sent >= tonumber(ARGV[6]) then return math.max(window, cooldown) end
if cooldown > 0 then return cooldown end
if sent == 0 then
    redis.call('SET', KEYS[3], 1, 'PX', ARGV[7])
else
    redis.call('INCR', KEYS[3])
end
redis.call('SET', KEYS[2], 1, 'PX', ARGV[5])
redis.call('HSET', KEYS[1], 'id', ARGV[1], 'mac', ARGV[2], 'remaining', ARGV[3])
redis.call('PEXPIRE', KEYS[1], ARGV[4])
return 0
`)

func (v *OTPCodes) Issue(ctx context.Context, msg auth.OTPMessage) error {
	id := v.targetKey(msg.Purpose, msg.Target)
	keys := []string{"vanta:otp:" + id, "vanta:otp:cooldown:" + id, "vanta:otp:quota:" + id}
	ms, err := issueOTP.Run(ctx, v.client, keys, msg.IssuanceID, v.mac(msg.Purpose, msg.Target+"\x00"+msg.Code),
		codeAttempts, codeTTL.Milliseconds(), sendCooldown.Milliseconds(), sendLimit, sendWindow.Milliseconds()).Int64()
	return rateResult(ms, err)
}

var discardOTP = redis.NewScript(`
if redis.call('HGET', KEYS[1], 'id') == ARGV[1] then return redis.call('DEL', KEYS[1]) end
return 0
`)

func (v *OTPCodes) Discard(ctx context.Context, msg auth.OTPMessage) error {
	if err := discardOTP.Run(ctx, v.client, []string{"vanta:otp:" + v.targetKey(msg.Purpose, msg.Target)}, msg.IssuanceID).Err(); err != nil {
		return auth.ErrUnavailable
	}
	return nil
}

// A probe may debit a wrong guess. Redemption must still match the original
// issuance, even if the issuer has sent the same six digits again.
var checkOTP = redis.NewScript(`
if redis.call('PTTL', KEYS[1]) <= 0 then return false end
local proof = redis.call('HMGET', KEYS[1], 'id', 'mac', 'remaining')
local id, mac, remaining = proof[1], proof[2], tonumber(proof[3])
if not id or id == '' or not mac or not remaining or remaining < 1 then return false end
if ARGV[3] ~= '' and id ~= ARGV[3] then return false end
if mac ~= ARGV[1] then
    if ARGV[3] == '' and redis.call('HINCRBY', KEYS[1], 'remaining', -1) == 0 then
        redis.call('DEL', KEYS[1])
    end
    return false
end
if ARGV[2] == 'consume' then redis.call('DEL', KEYS[1]) end
return id
`)

func (v *OTPCodes) check(ctx context.Context, purpose, target, code, action, issuance string) (string, error) {
	keys := []string{"vanta:otp:" + v.targetKey(purpose, target)}
	id, err := checkOTP.Run(ctx, v.client, keys, v.mac(purpose, target+"\x00"+code), action, issuance).Text()
	if errors.Is(err, redis.Nil) {
		if purpose == auth.PurposeRegister {
			return "", auth.ErrInvalidRegistration
		}
		return "", auth.ErrUnauthorized
	}
	if err != nil {
		return "", auth.ErrUnavailable
	}
	return id, nil
}

func (v *OTPCodes) Verify(ctx context.Context, target, code string) (auth.ConsumeRegistrationCode, error) {
	id, err := v.check(ctx, auth.PurposeRegister, target, code, "probe", "")
	if err != nil {
		return nil, err
	}
	return func(ctx context.Context) error {
		_, err := v.check(ctx, auth.PurposeRegister, target, code, "consume", id)
		return err
	}, nil
}

func (v *OTPCodes) ConsumeLogin(ctx context.Context, target, code string) error {
	_, err := v.check(ctx, auth.PurposeLogin, target, code, "consume", "")
	return err
}

var passwordAttempt = redis.NewScript(`
local limit = tonumber(ARGV[1])
local window = redis.call('PTTL', KEYS[1])
if window <= 0 then
    redis.call('SET', KEYS[1], 1, 'PX', ARGV[2])
elseif tonumber(redis.call('GET', KEYS[1])) >= limit then
    return window
else
    redis.call('INCR', KEYS[1])
end
return 0
`)

func (v *OTPCodes) AllowPassword(ctx context.Context, target string) error {
	key := "vanta:auth:" + v.targetKey("password", target)
	ms, err := passwordAttempt.Run(ctx, v.client, []string{key}, passwordLimit, passwordWindow.Milliseconds()).Int64()
	return rateResult(ms, err)
}

func rateResult(ms int64, err error) error {
	if err != nil {
		return auth.ErrUnavailable
	}
	if ms > 0 {
		return &auth.RateLimit{RetryAfter: time.Duration(ms) * time.Millisecond}
	}
	return nil
}
