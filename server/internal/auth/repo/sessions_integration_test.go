//go:build integration

package repo_test

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"net/http"
	"net/http/httptest"
	"testing"
	"time"

	"github.com/redis/go-redis/v9"

	"vanta-browser/server/internal/auth"
	"vanta-browser/server/internal/auth/repo"
	"vanta-browser/server/internal/auth/service"
	"vanta-browser/server/internal/router"
)

func sessionRouter(s *service.Authentication) http.Handler {
	return router.New(router.Services{Auth: s, Verify: s.Verify})
}

func createAccount(t *testing.T, h http.Handler, f *fixture, target, password string) {
	t.Helper()
	f.issue(t, auth.PurposeRegister, target, 5)
	postAuth(t, h, "register", auth.Register{Target: target, Code: fixtureCode,
		Password: auth.RegistrationPassword(password)}, 201)
}

func loginOTP(t *testing.T, h http.Handler, f *fixture, target string, device auth.Device) auth.Tokens {
	t.Helper()
	f.issue(t, auth.PurposeLogin, target, 5)
	return readPair(t, postAuth(t, h, "login", auth.Login{Method: "otp", Target: target,
		Code: fixtureCode, Device: device}, 200))
}

func expectAuthError(t *testing.T, w *httptest.ResponseRecorder, status int, code string) {
	t.Helper()
	var reply struct{ Code string }
	if w.Code != status || json.Unmarshal(w.Body.Bytes(), &reply) != nil || reply.Code != code {
		t.Fatalf("got status %d and error code %q, want %d %q", w.Code, reply.Code, status, code)
	}
}

func expectGateway(t *testing.T, h http.Handler, access string, status int, code string) {
	t.Helper()
	w := requestAuth(t.Context(), h, "GET", "/profiles", access, nil)
	expectAuthError(t, w, status, code)
}

func TestConcurrentRefreshRevokesOnlyTheReplayedChain(t *testing.T) {
	f := openFixture(t)
	svc := f.authentication(nil, testTokens(t))
	h := sessionRouter(svc)
	const target = "rotate-concurrent@example.test"
	createAccount(t, h, f, target, "")
	first := loginOTP(t, h, f, target, testDevice)
	other := loginOTP(t, h, f, target, auth.Device{ID: "9592afc8-e3e9-4c8c-96ee-d91bcdc01d8e", Platform: "windows"})
	expectGateway(t, h, first.AccessToken, 501, "not_implemented")
	if err := repo.NewRevocations(f.cache).Record(t.Context(), []string{other.SessionID}); err != nil {
		t.Fatal("could not install a Redis-only revocation for the middleware check")
	}
	expectGateway(t, h, other.AccessToken, 401, "refresh_token_revoked")
	if err := f.cache.Del(t.Context(), "vanta:auth:revoked:"+other.SessionID).Err(); err != nil {
		t.Fatal("could not clear the test-only Redis marker")
	}

	const callers = 12
	ready := make(chan struct{})
	results := make(chan *httptest.ResponseRecorder, callers)
	for range callers {
		go func() {
			<-ready
			results <- requestAuth(t.Context(), h, "POST", "/auth/refresh", "", auth.Refresh{Token: first.RefreshToken})
		}()
	}
	close(ready)
	var winner auth.Tokens
	var successes int
	for range callers {
		w := <-results
		if w.Code == 200 {
			winner = readPair(t, w)
			successes++
		} else {
			expectAuthError(t, w, 401, "refresh_token_revoked")
		}
	}
	if successes != 1 || winner.SessionID != first.SessionID || winner.UserID != first.UserID ||
		winner.RefreshToken == first.RefreshToken || winner.AccessToken == first.AccessToken {
		t.Fatal("concurrent rotation did not yield exactly one new token pair for the existing chain")
	}
	var current, history []byte
	var revoked bool
	const query = `SELECT s.refresh_token_hash, h.token_hash, s.revoked_at IS NOT NULL
		FROM user_sessions s JOIN session_refresh_history h ON h.session_id=s.id WHERE s.id=$1::uuid`
	err := f.db.QueryRow(t.Context(), query, first.SessionID).Scan(&current, &history, &revoked)
	oldHash, _ := auth.RefreshHash(first.RefreshToken)
	newHash, _ := auth.RefreshHash(winner.RefreshToken)
	if err != nil || !revoked || !bytes.Equal(history, oldHash[:]) || !bytes.Equal(current, newHash[:]) {
		t.Fatal("current hash, archived hash or durable revocation are inconsistent")
	}
	redisKey := "vanta:auth:revoked:" + first.SessionID
	if ttl, err := f.cache.PTTL(t.Context(), redisKey).Result(); err != nil || ttl < auth.AccessTTL-time.Minute || ttl > auth.AccessTTL {
		t.Fatal("replay did not index the revoked chain for the access token lifetime")
	}
	for _, access := range []string{first.AccessToken, winner.AccessToken} {
		expectGateway(t, h, access, 401, "refresh_token_revoked")
	}
	expectAuthError(t, postAuth(t, h, "refresh", auth.Refresh{Token: winner.RefreshToken}, 401), 401, "refresh_token_revoked")
	expectGateway(t, h, other.AccessToken, 501, "not_implemented")
	if err := f.cache.Del(t.Context(), redisKey).Err(); err != nil {
		t.Fatal("could not simulate an evicted index entry")
	}
	expectGateway(t, h, winner.AccessToken, 401, "refresh_token_revoked")
}

func TestLogoutPasswordChangeAndManagementKick(t *testing.T) {
	f := openFixture(t)
	svc := f.authentication(nil, testTokens(t))
	h := sessionRouter(svc)
	const target, password, replacement = "password-change@example.test", "original fixture password", "replacement fixture password"
	createAccount(t, h, f, target, password)
	first := loginOTP(t, h, f, target, testDevice)
	otherDevice := auth.Device{ID: "5a115299-677c-43f0-94e1-3513deb0516d", Platform: "ios"}
	other := loginOTP(t, h, f, target, otherDevice)
	logout := requestAuth(t.Context(), h, "POST", "/auth/logout", first.AccessToken, nil)
	if logout.Code != 204 || logout.Body.Len() != 0 {
		t.Fatal("logout did not complete")
	}
	expectGateway(t, h, first.AccessToken, 401, "refresh_token_revoked")
	expectAuthError(t, requestAuth(t.Context(), h, "POST", "/auth/logout", first.AccessToken, nil), 401, "refresh_token_revoked")
	expectGateway(t, h, other.AccessToken, 501, "not_implemented")

	third := loginOTP(t, h, f, target, testDevice)
	const foreignTarget = "isolated-account@example.test"
	createAccount(t, h, f, foreignTarget, "")
	foreign := loginOTP(t, h, f, foreignTarget, otherDevice)
	if err := svc.KickSession(t.Context(), foreign.UserID, third.SessionID); !errors.Is(err, auth.ErrUnauthorized) {
		t.Fatal("management kick did not enforce session ownership")
	}
	expectGateway(t, h, third.AccessToken, 501, "not_implemented")
	if err := svc.KickSession(t.Context(), foreign.UserID, foreign.SessionID); err != nil {
		t.Fatal("management kick failed")
	}
	expectGateway(t, h, foreign.AccessToken, 401, "refresh_token_revoked")
	expectAuthError(t, postAuth(t, h, "refresh", auth.Refresh{Token: foreign.RefreshToken}, 401), 401, "refresh_token_revoked")
	independent := loginOTP(t, h, f, foreignTarget, otherDevice)

	actor, err := svc.Verify(t.Context(), other.AccessToken)
	if err != nil {
		t.Fatal("acting session did not verify")
	}
	if err := svc.ChangePassword(t.Context(), actor, "incorrect", replacement); !errors.Is(err, auth.ErrUnauthorized) {
		t.Fatal("password change did not verify the old password")
	}
	expectGateway(t, h, third.AccessToken, 501, "not_implemented")
	if err := svc.ChangePassword(t.Context(), actor, password, replacement); err != nil {
		t.Fatal("password update failed")
	}
	for _, session := range []auth.Tokens{other, third} {
		expectGateway(t, h, session.AccessToken, 401, "refresh_token_revoked")
		expectAuthError(t, postAuth(t, h, "refresh", auth.Refresh{Token: session.RefreshToken}, 401), 401, "refresh_token_revoked")
		if exists, err := repo.NewRevocations(f.cache).Has(t.Context(), session.SessionID); err != nil || !exists {
			t.Fatal("password change did not publish a revocation entry")
		}
	}
	expectGateway(t, h, independent.AccessToken, 501, "not_implemented")
	if err := svc.ChangePassword(t.Context(), actor, replacement, "third test password"); !errors.Is(err, auth.ErrUnauthorized) {
		t.Fatal("a revoked acting session changed the password again")
	}
	login := auth.Login{Method: "password", Account: target, Password: password, Device: testDevice}
	postAuth(t, h, "login", login, 401)
	login.Password = replacement
	readPair(t, postAuth(t, h, "login", login, 200))
}

type cancelOnRotate struct {
	repo.Repository
	cancel context.CancelFunc
}

func (s cancelOnRotate) Rotate(ctx context.Context, old, next [32]byte, expires time.Time) (repo.Session, error) {
	s.cancel()
	return s.Repository.Rotate(ctx, old, next, expires)
}

func TestRefreshCancellationAndUnavailableRevocationIndex(t *testing.T) {
	f := openFixture(t)
	tokens := testTokens(t)
	good := f.authentication(nil, tokens)
	h := sessionRouter(good)
	const target = "rotation-cancellation@example.test"
	createAccount(t, h, f, target, "")
	first := loginOTP(t, h, f, target, testDevice)
	current := readPair(t, postAuth(t, h, "refresh", auth.Refresh{Token: first.RefreshToken}, 200))

	options := *f.cache.Options()
	notAvailable := redis.NewClient(&options)
	if err := notAvailable.Close(); err != nil {
		t.Fatal("could not construct unavailable Redis fixture")
	}
	ctx, cancel := context.WithCancel(t.Context())
	defer cancel()
	broken := service.NewAuthentication(service.NewRegistration(f.store, f.codes), cancelOnRotate{f.store, cancel},
		f.codes, nil, tokens, repo.NewRevocations(notAvailable))
	expectGateway(t, sessionRouter(broken), current.AccessToken, 503, "unavailable")
	_, err := broken.Refresh(ctx, auth.Refresh{Token: first.RefreshToken})
	if !errors.Is(ctx.Err(), context.Canceled) || !errors.Is(err, auth.ErrRefreshTokenRevoked) {
		t.Fatal("client disconnect or index failure interrupted durable replay revocation")
	}
	if indexed, err := repo.NewRevocations(f.cache).Has(t.Context(), current.SessionID); err != nil || indexed {
		t.Fatal("test did not exercise a failed Redis index write")
	}
	expectGateway(t, h, current.AccessToken, 401, "refresh_token_revoked")
	expectAuthError(t, postAuth(t, h, "refresh", auth.Refresh{Token: current.RefreshToken}, 401), 401, "refresh_token_revoked")
}

func TestRefreshRollbackAndExpiredSession(t *testing.T) {
	f := openFixture(t)
	svc := f.authentication(nil, testTokens(t))
	h := sessionRouter(svc)
	const target = "rotation-rollback@example.test"
	createAccount(t, h, f, target, "")
	first := loginOTP(t, h, f, target, testDevice)
	second := loginOTP(t, h, f, target, testDevice)
	oldHash, _ := auth.RefreshHash(first.RefreshToken)
	occupied, _ := auth.RefreshHash(second.RefreshToken)
	if _, err := f.store.Rotate(t.Context(), oldHash, occupied, time.Now().Add(auth.RefreshTTL)); err == nil {
		t.Fatal("duplicate current hash did not force the transaction to fail")
	}
	var archived bool
	if err := f.db.QueryRow(t.Context(), `SELECT EXISTS (SELECT 1 FROM session_refresh_history WHERE token_hash=$1)`, oldHash[:]).
		Scan(&archived); err != nil || archived {
		t.Fatal("failed hash update left an archived token")
	}
	readPair(t, postAuth(t, h, "refresh", auth.Refresh{Token: first.RefreshToken}, 200))
	if _, err := f.db.Exec(t.Context(), `UPDATE user_sessions SET created_at=now()-interval '2 days',
		expires_at=now()-interval '1 day' WHERE id=$1::uuid`, second.SessionID); err != nil {
		t.Fatal("could not expire test session")
	}
	expectAuthError(t, postAuth(t, h, "refresh", auth.Refresh{Token: second.RefreshToken}, 401), 401, "unauthorized")
	expectGateway(t, h, second.AccessToken, 401, "refresh_token_revoked")
	unknown, _, err := auth.NewRefreshToken()
	if err != nil {
		t.Fatal("could not generate the unknown token fixture")
	}
	expectAuthError(t, postAuth(t, h, "refresh", auth.Refresh{Token: unknown}, 401), 401, "unauthorized")
}
