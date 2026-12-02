package service

import (
	"context"
	"crypto/rand"
	"encoding/base64"
	"fmt"
	"net/mail"
	"regexp"
	"strings"
	"unicode/utf8"

	"golang.org/x/crypto/argon2"

	"vanta-browser/server/internal/auth"
	"vanta-browser/server/internal/auth/repo"
)

var (
	e164             = regexp.MustCompile(`^\+[1-9][0-9]{1,14}$`)
	registrationCode = regexp.MustCompile(`^[0-9]{6}$`)
)

type Registration struct {
	users     repo.UserTransactions
	codes     auth.RegistrationCodeVerifier
	hashSlots chan struct{}
}

func NewRegistration(users repo.UserTransactions, codes auth.RegistrationCodeVerifier) *Registration {
	// Each Argon2id operation needs 64 MiB. Bound simultaneous work per service.
	return &Registration{users: users, codes: codes, hashSlots: make(chan struct{}, 2)}
}

// Issuance and registration must use the same address for the challenge and user.
func normalizeTarget(raw string) (string, error) {
	target := strings.TrimSpace(raw)
	if e164.MatchString(target) {
		return target, nil
	}
	if len(target) > 254 || !strings.Contains(target, "@") {
		return "", auth.ErrInvalidRegistration
	}
	addr, err := mail.ParseAddress(target)
	if err != nil || addr.Address != target {
		return "", auth.ErrInvalidRegistration
	}
	return strings.ToLower(target), nil
}

func (r *Registration) Register(ctx context.Context, in auth.Register) (auth.AccountID, error) {
	target, err := normalizeTarget(in.Target)
	if err != nil || !registrationCode.MatchString(in.Code) ||
		(in.Password != "" && utf8.RuneCountInString(string(in.Password)) < 12) {
		return auth.AccountID{}, auth.ErrInvalidRegistration
	}

	consume, err := r.codes.Verify(ctx, target, in.Code)
	if err != nil {
		return auth.AccountID{}, err
	}
	if consume == nil {
		return auth.AccountID{}, auth.ErrUnavailable
	}
	var user repo.User
	if strings.Contains(target, "@") {
		user.Email = target
	} else {
		user.Phone = target
	}
	if in.Password != "" {
		user.PasswordHash, err = r.hashPassword(ctx, in.Password)
		if err != nil {
			return auth.AccountID{}, err
		}
	}
	var id string
	err = r.users.WithinUserTx(ctx, func(w repo.UserWriter) error {
		inserted, err := w.CreateUser(ctx, user)
		if err != nil {
			return err
		}
		id = inserted
		return consume(ctx)
	})
	if err != nil {
		return auth.AccountID{}, err
	}
	return auth.AccountID{ID: id}, nil
}

func (r *Registration) hashPassword(ctx context.Context, password auth.RegistrationPassword) (string, error) {
	select {
	case r.hashSlots <- struct{}{}:
		defer func() { <-r.hashSlots }()
	case <-ctx.Done():
		return "", ctx.Err()
	}
	if err := ctx.Err(); err != nil {
		return "", err
	}
	// RFC 9106, second recommended profile. The PHC parameters are stored with each hash.
	const memory, passes, lanes = 64 * 1024, 3, 4
	salt := make([]byte, 16)
	if _, err := rand.Read(salt); err != nil {
		return "", err
	}
	key := argon2.IDKey([]byte(password), salt, passes, memory, lanes, 32)
	return fmt.Sprintf("$argon2id$v=%d$m=%d,t=%d,p=%d$%s$%s", argon2.Version, memory, passes, lanes,
		base64.RawStdEncoding.EncodeToString(salt), base64.RawStdEncoding.EncodeToString(key)), nil
}
