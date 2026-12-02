package service

import (
	"bytes"
	"context"
	"encoding/base64"
	"errors"
	"strings"
	"sync"
	"sync/atomic"
	"testing"

	"golang.org/x/crypto/argon2"

	"vanta-browser/server/internal/auth"
	"vanta-browser/server/internal/auth/repo"
)

type verifyFunc func(context.Context, string, string) (auth.ConsumeRegistrationCode, error)

func (f verifyFunc) Verify(ctx context.Context, target, code string) (auth.ConsumeRegistrationCode, error) {
	return f(ctx, target, code)
}

type writeFunc func(context.Context, repo.User) (string, error)

func (f writeFunc) CreateUser(ctx context.Context, user repo.User) (string, error) {
	return f(ctx, user)
}

// Stage one insert and expose it only on commit, as the real transaction does.
type testUsers struct {
	mu                   sync.Mutex
	rows                 map[string]repo.User
	insertErr, commitErr error
}

func (s *testUsers) WithinUserTx(ctx context.Context, f func(repo.UserWriter) error) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	var pending repo.User
	var target string
	err := f(writeFunc(func(_ context.Context, u repo.User) (string, error) {
		if s.insertErr != nil {
			return "", s.insertErr
		}
		target = u.Email + u.Phone
		if _, exists := s.rows[target]; exists {
			return "", auth.ErrAccountExists
		}
		pending = u
		return "saved-id", nil
	}))
	if err != nil {
		return err
	}
	if s.commitErr != nil {
		return s.commitErr
	}
	if err := ctx.Err(); err != nil {
		return err
	}
	if s.rows == nil {
		s.rows = make(map[string]repo.User)
	}
	s.rows[target] = pending
	return nil
}

func TestRegisterTargetsAndArgon2id(t *testing.T) {
	users := new(testUsers)
	var verified []string
	var consumed int
	codes := verifyFunc(func(_ context.Context, target, code string) (auth.ConsumeRegistrationCode, error) {
		verified = append(verified, target)
		if code != "012345" {
			t.Fatal("verification changed the digits")
		}
		return func(context.Context) error { consumed++; return nil }, nil
	})
	svc := NewRegistration(users, codes)
	const password = " 安全注册密码有十二个字符 "
	var salts [][]byte
	for _, target := range []string{" Reader@Example.Test ", "+tag@example.test", "+12025550101"} {
		in := auth.Register{Target: target, Code: "012345"}
		if strings.Contains(target, "@") {
			in.Password = password
		}
		id, err := svc.Register(t.Context(), in)
		if err != nil || id.ID != "saved-id" {
			t.Fatalf("register failed: %v", err)
		}
		wantTarget := strings.ToLower(strings.TrimSpace(target))
		u := users.rows[wantTarget]
		if verified[len(verified)-1] != wantTarget {
			t.Fatal("verified a different target")
		}
		if in.Password == "" {
			if u.Phone != wantTarget || u.Email != "" || u.PasswordHash != "" {
				t.Fatal("incorrect OTP-only account")
			}
			continue
		}
		if u.Email != wantTarget || u.Phone != "" {
			t.Fatal("incorrect email account")
		}
		parts := strings.Split(u.PasswordHash, "$")
		if len(parts) != 6 || strings.Join(parts[:4], "$") != "$argon2id$v=19$m=65536,t=3,p=4" {
			t.Fatal("invalid Argon2id PHC parameters")
		}
		salt, err := base64.RawStdEncoding.Strict().DecodeString(parts[4])
		if err != nil || len(salt) != 16 {
			t.Fatal("invalid salt")
		}
		key, err := base64.RawStdEncoding.Strict().DecodeString(parts[5])
		if err != nil || len(key) != 32 || !bytes.Equal(key, argon2.IDKey([]byte(password), salt, 3, 65536, 4, 32)) {
			t.Fatal("password digest mismatch")
		}
		salts = append(salts, salt)
	}
	if consumed != 3 || bytes.Equal(salts[0], salts[1]) {
		t.Fatal("expected independent salts and one redemption per account")
	}
}

func TestRegisterInvalidArguments(t *testing.T) {
	codes := verifyFunc(func(context.Context, string, string) (auth.ConsumeRegistrationCode, error) {
		t.Fatal("invalid input reached the verifier")
		return nil, nil
	})
	svc := NewRegistration(nil, codes)
	for _, in := range []auth.Register{
		{Target: "", Code: "123456"},
		{Target: "Name <reader@example.test>", Code: "123456"},
		{Target: "bad@@example.test", Code: "123456"},
		{Target: strings.Repeat("a", 251) + "@a.io", Code: "123456"},
		{Target: "+0123", Code: "123456"},
		{Target: "+1234567890123456", Code: "123456"},
		{Target: "12025550101", Code: "123456"},
		{Target: "+12025550101", Code: "１２３４５６"},
		{Target: "+12025550101", Code: "1e2345"},
		{Target: "+12025550101", Code: "12345"},
		{Target: "+12025550101", Code: "123456", Password: "短短短短短短短短短短短"},
	} {
		id, err := svc.Register(t.Context(), in)
		if !errors.Is(err, auth.ErrInvalidRegistration) || id.ID != "" {
			t.Fatal("invalid input accepted")
		}
	}
}

func TestRegisterFailureBoundaries(t *testing.T) {
	dbFailure := errors.New("injected database failure")
	for _, tc := range []struct {
		name                                  string
		verify, insert, consume, commit, want error
		wantConsumes                          int
		nilProof                              bool
	}{
		{name: "invalid code", verify: auth.ErrInvalidRegistration, want: auth.ErrInvalidRegistration},
		{name: "invalid proof", nilProof: true, want: auth.ErrUnavailable},
		{name: "unique conflict", insert: auth.ErrAccountExists, want: auth.ErrAccountExists},
		{name: "insert failed", insert: dbFailure, want: dbFailure},
		{name: "expired after insert", consume: auth.ErrInvalidRegistration, want: auth.ErrInvalidRegistration, wantConsumes: 1},
		{name: "redemption unavailable", consume: auth.ErrUnavailable, want: auth.ErrUnavailable, wantConsumes: 1},
		{name: "commit failed", commit: dbFailure, want: dbFailure, wantConsumes: 1},
	} {
		t.Run(tc.name, func(t *testing.T) {
			users := &testUsers{insertErr: tc.insert, commitErr: tc.commit}
			consumes := 0
			svc := NewRegistration(users, verifyFunc(func(context.Context, string, string) (auth.ConsumeRegistrationCode, error) {
				if tc.verify != nil || tc.nilProof {
					return nil, tc.verify
				}
				return func(context.Context) error { consumes++; return tc.consume }, nil
			}))
			id, err := svc.Register(t.Context(), auth.Register{Target: "+12025550101", Code: "123456"})
			if !errors.Is(err, tc.want) || id.ID != "" || len(users.rows) != 0 || consumes != tc.wantConsumes {
				t.Fatalf("registration failure: error %v, rows %d, redemptions %d", err, len(users.rows), consumes)
			}
		})
	}
}

func TestConcurrentRegistrationIsUnique(t *testing.T) {
	for _, targets := range [][2]string{{"Reader@example.test", "reader@EXAMPLE.test"}, {"+12025550101", "+12025550101"}} {
		users := new(testUsers)
		var consumes atomic.Int32
		svc := NewRegistration(users, verifyFunc(func(context.Context, string, string) (auth.ConsumeRegistrationCode, error) {
			return func(context.Context) error { consumes.Add(1); return nil }, nil
		}))
		const workers = 12
		start := make(chan struct{})
		results := make(chan error, workers)
		for i := range workers {
			go func() {
				<-start
				_, err := svc.Register(t.Context(), auth.Register{Target: targets[i%2], Code: "012345"})
				results <- err
			}()
		}
		close(start)
		var created, duplicates int
		for range workers {
			switch err := <-results; {
			case err == nil:
				created++
			case errors.Is(err, auth.ErrAccountExists):
				duplicates++
			default:
				t.Fatalf("unexpected result: %v", err)
			}
		}
		if created != 1 || duplicates != workers-1 || consumes.Load() != 1 || len(users.rows) != 1 {
			t.Fatal("duplicate insert or redemption")
		}
	}
}
