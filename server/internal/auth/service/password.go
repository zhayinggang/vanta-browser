package service

import (
	"context"
	"crypto/rand"
	"crypto/subtle"
	"encoding/base64"
	"fmt"
	"strings"

	"golang.org/x/crypto/argon2"

	"vanta-browser/server/internal/auth"
)

// RFC 9106's second profile, also used by the original registration adapter.
const (
	argonMemory     = 64 * 1024
	argonPasses     = 3
	argonLanes      = 4
	passwordSaltLen = 16
	passwordKeyLen  = 32
)

var passwordPHC = fmt.Sprintf("$argon2id$v=%d$m=%d,t=%d,p=%d$", argon2.Version, argonMemory, argonPasses, argonLanes)

func (r *Registration) passwordKey(ctx context.Context, password string, salt []byte) ([]byte, error) {
	// Login and registration share the same memory budget.
	select {
	case r.hashSlots <- struct{}{}:
		defer func() { <-r.hashSlots }()
	case <-ctx.Done():
		return nil, ctx.Err()
	}
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	return argon2.IDKey([]byte(password), salt, argonPasses, argonMemory, argonLanes, passwordKeyLen), nil
}

func (r *Registration) hashPassword(ctx context.Context, password auth.RegistrationPassword) (string, error) {
	salt := make([]byte, passwordSaltLen)
	if _, err := rand.Read(salt); err != nil {
		return "", err
	}
	key, err := r.passwordKey(ctx, string(password), salt)
	if err != nil {
		return "", err
	}
	return passwordPHC + base64.RawStdEncoding.EncodeToString(salt) + "$" + base64.RawStdEncoding.EncodeToString(key), nil
}

func (r *Registration) verifyPassword(ctx context.Context, password, stored string) (bool, error) {
	// Do the same bounded Argon2id work for an unknown or OTP-only account.
	// Stored parameters never control the amount of memory allocated.
	var salt [passwordSaltLen]byte
	var expected [passwordKeyLen]byte
	valid := false
	if payload, ok := strings.CutPrefix(stored, passwordPHC); ok {
		encodedSalt, encodedKey, split := strings.Cut(payload, "$")
		if split && len(encodedSalt) == base64.RawStdEncoding.EncodedLen(len(salt)) &&
			len(encodedKey) == base64.RawStdEncoding.EncodedLen(len(expected)) {
			n, saltErr := base64.RawStdEncoding.Strict().Decode(salt[:], []byte(encodedSalt))
			m, keyErr := base64.RawStdEncoding.Strict().Decode(expected[:], []byte(encodedKey))
			valid = saltErr == nil && keyErr == nil && n == len(salt) && m == len(expected)
		}
	}
	actual, err := r.passwordKey(ctx, password, salt[:])
	if err != nil {
		return false, err
	}
	return subtle.ConstantTimeCompare(actual, expected[:]) == 1 && valid, nil
}
