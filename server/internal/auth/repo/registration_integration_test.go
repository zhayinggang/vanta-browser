//go:build integration

package repo_test

import (
	"bytes"
	"context"
	"crypto/hmac"
	"crypto/rand"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"net/http/httptest"
	"os"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/jackc/pgx/v5/pgxpool"
	"github.com/redis/go-redis/v9"

	"vanta-browser/server/internal/auth"
	"vanta-browser/server/internal/auth/repo"
	"vanta-browser/server/internal/auth/service"
	"vanta-browser/server/internal/router"
)

type verifierFunc func(context.Context, string, string) (auth.ConsumeRegistrationCode, error)

func (f verifierFunc) Verify(ctx context.Context, target, code string) (auth.ConsumeRegistrationCode, error) {
	return f(ctx, target, code)
}

const fixtureCode = "012345"

type fixture struct {
	db    *pgxpool.Pool
	cache *redis.Client
	store *repo.Postgres
	codes *repo.RegistrationCodes
	key   [32]byte
}

func openFixture(t *testing.T) *fixture {
	t.Helper()
	dsn, addr := os.Getenv("VANTA_TEST_DATABASE_URL"), os.Getenv("VANTA_TEST_REDIS_ADDR")
	if dsn == "" || addr == "" {
		t.Fatal("run make test-db to provision the integration dependencies")
	}
	db, err := pgxpool.New(t.Context(), dsn)
	if err != nil {
		t.Fatal("invalid integration database configuration")
	}
	t.Cleanup(db.Close)
	var name string
	if err := db.QueryRow(t.Context(), "SELECT current_database()").Scan(&name); err != nil || name != "vanta_registration_test" {
		t.Fatal("expected the disposable registration database")
	}
	cache := redis.NewClient(&redis.Options{Addr: addr, Password: os.Getenv("REDISCLI_AUTH"), MaxRetries: -1})
	t.Cleanup(func() { _ = cache.Close() })
	if err := cache.Ping(t.Context()).Err(); err != nil {
		t.Fatal("integration Redis unavailable")
	}
	var key [32]byte
	if _, err := rand.Read(key[:]); err != nil {
		t.Fatal("fixture key generation failed")
	}
	return &fixture{db: db, cache: cache, store: repo.NewPostgres(db), codes: repo.NewRegistrationCodes(cache, key), key: key}
}

// Act as the issuer, independently encoding the expiring Redis record consumed
// by the registration adapter. No real email or SMS is sent.
func (f *fixture) issue(t *testing.T, purpose, target string, attempts int) string {
	t.Helper()
	mac := func(value string) string {
		h := hmac.New(sha256.New, f.key[:])
		h.Write([]byte(purpose + "\x00" + value))
		return hex.EncodeToString(h.Sum(nil))
	}
	key := "vanta:otp:" + purpose + ":" + mac(target)
	ctx := t.Context()
	_, err := f.cache.TxPipelined(ctx, func(p redis.Pipeliner) error {
		p.HSet(ctx, key, "id", rand.Text(), "mac", mac(target+"\x00"+fixtureCode), "remaining", attempts)
		p.Expire(ctx, key, time.Minute)
		return nil
	})
	if err != nil {
		t.Fatal("failed to issue test challenge")
	}
	return key
}

func (f *fixture) count(t *testing.T, target string, want int) {
	t.Helper()
	var count int
	err := f.db.QueryRow(t.Context(), "SELECT count(*) FROM users WHERE lower(email)=lower($1) OR phone=$1", target).Scan(&count)
	if err != nil || count != want {
		t.Fatalf("stored account count %d, want %d (query error %t)", count, want, err != nil)
	}
}

func TestPostgresRegistration(t *testing.T) {
	f := openFixture(t)
	svc := service.NewRegistration(f.store, f.codes)
	h := router.New(router.Services{Registration: svc})
	post := func(t *testing.T, in auth.Register, want int) auth.AccountID {
		t.Helper()
		body, err := json.Marshal(in)
		if err != nil {
			t.Fatal("failed to encode test request")
		}
		w := httptest.NewRecorder()
		h.ServeHTTP(w, httptest.NewRequestWithContext(t.Context(), "POST", "/api/v1/auth/register", bytes.NewReader(body)))
		if w.Code != want {
			t.Fatalf("registration status %d, want %d", w.Code, want)
		}
		var id auth.AccountID
		if json.Unmarshal(w.Body.Bytes(), &id) != nil || (id.ID != "") != (want == 201) {
			t.Fatal("incorrect registration response")
		}
		return id
	}
	t.Run("email and phone through Gin", func(t *testing.T) {
		for _, target := range []string{"reader@example.test", "+12025550101"} {
			key := f.issue(t, "register", target, 3)
			in := auth.Register{Target: strings.ToUpper(target), Code: fixtureCode}
			email := strings.Contains(target, "@")
			if email {
				in.Password = "integration-only password"
			}
			id := post(t, in, 201)
			var stored string
			var otherNull, passwordOK bool
			var status string
			err := f.db.QueryRow(t.Context(), `SELECT COALESCE(email,phone),
				CASE WHEN $2 THEN phone IS NULL ELSE email IS NULL END,
				CASE WHEN $2 THEN password_hash LIKE '$argon2id$v=19$%' ELSE password_hash IS NULL END,
				status::text FROM users WHERE id=$1::uuid`, id.ID, email).Scan(&stored, &otherNull, &passwordOK, &status)
			if err != nil || stored != target || !otherNull || !passwordOK || status != "active" {
				t.Fatal("incorrect committed account")
			}
			post(t, in, 400) // replay
			f.issue(t, "register", target, 3)
			post(t, in, 409) // fresh valid proof, duplicate identity
			if n, err := f.cache.Exists(t.Context(), key).Result(); err != nil || n != 1 {
				t.Fatal("duplicate insert consumed proof")
			}
			f.count(t, target, 1)
		}
	})
	t.Run("wrong code cannot create an account", func(t *testing.T) {
		const target = "wrong@example.test"
		f.issue(t, "register", target, 1)
		post(t, auth.Register{Target: target, Code: "876543"}, 400)
		post(t, auth.Register{Target: target, Code: fixtureCode}, 400)
		f.count(t, target, 0)
	})
	t.Run("concurrent unique inserts", func(t *testing.T) {
		const workers = 12
		for _, target := range []string{"race@example.test", "+12025550102"} {
			f.issue(t, "register", target, 3)
			ready := make(chan struct{})
			var verified atomic.Int32
			verifier := verifierFunc(func(ctx context.Context, target, code string) (auth.ConsumeRegistrationCode, error) {
				proof, err := f.codes.Verify(ctx, target, code)
				if err != nil {
					return nil, err
				}
				if verified.Add(1) == workers {
					close(ready)
				}
				select {
				case <-ready:
					return proof, nil
				case <-ctx.Done():
					return nil, ctx.Err()
				}
			})
			reg := service.NewRegistration(f.store, verifier)
			ctx, cancel := context.WithTimeout(t.Context(), 15*time.Second)
			results := make(chan error, workers)
			for i := range workers {
				go func() {
					account := target
					if i%2 == 0 {
						account = strings.ToUpper(account)
					}
					_, err := reg.Register(ctx, auth.Register{Target: account, Code: fixtureCode})
					results <- err
				}()
			}
			var successes, conflicts int
			for range workers {
				switch err := <-results; {
				case err == nil:
					successes++
				case errors.Is(err, auth.ErrAccountExists):
					conflicts++
				}
			}
			cancel()
			if successes != 1 || conflicts != workers-1 {
				t.Fatalf("concurrent inserts returned %d successes, %d conflicts", successes, conflicts)
			}
			f.count(t, target, 1)
		}
	})
	t.Run("resend between insert and redemption rolls back", func(t *testing.T) {
		const target = "resend@example.test"
		f.issue(t, "register", target, 3)
		reg := service.NewRegistration(f.store, verifierFunc(func(ctx context.Context, target, code string) (auth.ConsumeRegistrationCode, error) {
			proof, err := f.codes.Verify(ctx, target, code)
			if err != nil {
				return nil, err
			}
			return func(ctx context.Context) error {
				f.issue(t, "register", target, 3) // same digits, new issuance
				return proof(ctx)
			}, nil
		}))
		in := auth.Register{Target: target, Code: fixtureCode}
		id, err := reg.Register(t.Context(), in)
		if !errors.Is(err, auth.ErrInvalidRegistration) || id.ID != "" {
			t.Fatal("stale issuance accepted")
		}
		f.count(t, target, 0)
		post(t, in, 201) // replacement survived rollback
	})
	t.Run("request canceled before redemption", func(t *testing.T) {
		const target = "cancel@example.test"
		f.issue(t, "register", target, 3)
		ctx, cancel := context.WithCancel(t.Context())
		defer cancel()
		reg := service.NewRegistration(f.store, verifierFunc(func(ctx context.Context, target, code string) (auth.ConsumeRegistrationCode, error) {
			if _, err := f.codes.Verify(ctx, target, code); err != nil {
				return nil, err
			}
			return func(ctx context.Context) error {
				cancel()
				return ctx.Err()
			}, nil
		}))
		in := auth.Register{Target: target, Code: fixtureCode}
		id, err := reg.Register(ctx, in)
		if !errors.Is(err, context.Canceled) || id.ID != "" {
			t.Fatal("canceled registration returned an account")
		}
		f.count(t, target, 0)
		post(t, in, 201)
	})
	t.Run("deferred constraint rejects commit", func(t *testing.T) {
		// The trigger fires only at COMMIT, after INSERT RETURNING and redemption.
		_, err := f.db.Exec(t.Context(), `CREATE FUNCTION reject_fixture_user() RETURNS trigger LANGUAGE plpgsql AS
			$$ BEGIN RAISE EXCEPTION 'registration test commit failure'; END $$;
			CREATE CONSTRAINT TRIGGER reject_fixture_user AFTER INSERT ON users DEFERRABLE INITIALLY DEFERRED
			FOR EACH ROW WHEN (NEW.email = 'commit@example.test') EXECUTE FUNCTION reject_fixture_user()`)
		if err != nil {
			t.Fatal("failed to install deferred test constraint")
		}
		t.Cleanup(func() {
			ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
			defer cancel()
			if _, err := f.db.Exec(ctx, `DROP TRIGGER reject_fixture_user ON users; DROP FUNCTION reject_fixture_user()`); err != nil {
				t.Error("failed to remove deferred test constraint")
			}
		})
		const target = "commit@example.test"
		f.issue(t, "register", target, 3)
		in := auth.Register{Target: target, Code: fixtureCode}
		post(t, in, 500)
		f.count(t, target, 0)
		post(t, in, 400) // consumed proof cannot be replayed after a failed commit
	})
}

func TestRedisRegistrationCodeLifetime(t *testing.T) {
	f := openFixture(t)
	const target = "lifetime@example.test"
	ctx := t.Context()
	expectInvalid := func(target string) {
		t.Helper()
		proof, err := f.codes.Verify(ctx, target, fixtureCode)
		if !errors.Is(err, auth.ErrInvalidRegistration) || proof != nil {
			t.Fatal("unexpectedly valid registration proof")
		}
	}
	f.issue(t, "login", target, 3)
	expectInvalid(target)
	key := f.issue(t, "register", target, 3)
	expectInvalid("another@example.test")
	proof, err := f.codes.Verify(ctx, target, fixtureCode)
	if err != nil {
		t.Fatal("valid proof rejected")
	}
	if err := f.cache.PExpireAt(ctx, key, time.Now().Add(-time.Second)).Err(); err != nil {
		t.Fatal("failed to expire fixture")
	}
	if err := proof(ctx); !errors.Is(err, auth.ErrInvalidRegistration) {
		t.Fatal("redeemed expired proof")
	}
	f.issue(t, "register", target, 3)
	if err := f.cache.Persist(ctx, key).Err(); err != nil {
		t.Fatal("failed to remove fixture TTL")
	}
	expectInvalid(target)
	f.issue(t, "register", target, 3)
	proof, err = f.codes.Verify(ctx, target, fixtureCode)
	if err != nil {
		t.Fatal("new issuance rejected")
	}
	const workers = 8
	done := make(chan error, workers)
	for range workers {
		go func() { done <- proof(ctx) }()
	}
	var won, lost int
	for range workers {
		switch err := <-done; {
		case err == nil:
			won++
		case errors.Is(err, auth.ErrInvalidRegistration):
			lost++
		}
	}
	if won != 1 || lost != workers-1 {
		t.Fatal("redemption was not atomic")
	}
}
