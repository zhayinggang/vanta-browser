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
	"net/http"
	"net/http/httptest"
	"strconv"
	"strings"
	"testing"
	"time"

	"vanta-browser/server/internal/auth"
	"vanta-browser/server/internal/auth/repo"
	"vanta-browser/server/internal/auth/service"
	"vanta-browser/server/internal/router"
)

type senderFunc func(context.Context, auth.OTPMessage) error

func (s senderFunc) Send(ctx context.Context, msg auth.OTPMessage) error { return s(ctx, msg) }

var testDevice = auth.Device{ID: "fd86e984-2b70-4571-bac2-801d43989439", Platform: "macos"}

func testTokens(t *testing.T) *auth.AccessTokens {
	t.Helper()
	var seed [32]byte
	if _, err := rand.Read(seed[:]); err != nil {
		t.Fatal("could not generate the test signing key")
	}
	return auth.NewAccessTokens(seed, "https://issuer.example.test", "vanta-api")
}

func requestAuth(ctx context.Context, h http.Handler, method, path, bearer string, data any) *httptest.ResponseRecorder {
	body, err := json.Marshal(data)
	if err != nil {
		panic(err) // The file only uses fixed, marshalable fixture types.
	}
	req := httptest.NewRequestWithContext(ctx, method, "/api/v1"+path, bytes.NewReader(body))
	if bearer != "" {
		req.Header.Set("Authorization", "Bearer "+bearer)
	}
	w := httptest.NewRecorder()
	h.ServeHTTP(w, req)
	return w
}

func postAuth(t *testing.T, h http.Handler, path string, body any, want int) *httptest.ResponseRecorder {
	t.Helper()
	w := requestAuth(t.Context(), h, "POST", "/auth/"+path, "", body)
	if w.Code != want {
		t.Fatalf("%s returned status %d, want %d", path, w.Code, want)
	}
	return w
}

func readPair(t *testing.T, w *httptest.ResponseRecorder) auth.Tokens {
	t.Helper()
	var pair auth.Tokens
	if json.Unmarshal(w.Body.Bytes(), &pair) != nil || pair.TokenType != "Bearer" ||
		pair.ExpiresIn != 7200 || pair.RefreshExpiresIn != 2592000 ||
		!auth.ValidID(pair.UserID) || !auth.ValidID(pair.SessionID) || pair.AccessToken == "" || pair.RefreshToken == "" {
		t.Fatal("invalid token pair response")
	}
	if w.Header().Get("Cache-Control") != "no-store" {
		t.Fatal("credentials response may be cached")
	}
	return pair
}

func (f *fixture) otpKey(kind, purpose, target string) string {
	h := hmac.New(sha256.New, f.key[:])
	h.Write([]byte(purpose + "\x00" + target))
	return "vanta:otp:" + kind + purpose + ":" + hex.EncodeToString(h.Sum(nil))
}

func (f *fixture) authentication(sender service.OTPSender, tokens *auth.AccessTokens) *service.Authentication {
	return service.NewAuthentication(service.NewRegistration(f.store, f.codes), f.store, f.codes,
		sender, tokens, repo.NewRevocations(f.cache))
}

func TestOTPAndPasswordLogin(t *testing.T) {
	f := openFixture(t)
	tokens := testTokens(t)
	messages := make(map[string]auth.OTPMessage)
	sender := senderFunc(func(_ context.Context, msg auth.OTPMessage) error {
		messages[msg.Purpose+"/"+msg.Target] = msg
		return nil
	})
	svc := f.authentication(sender, tokens)
	h := router.New(router.Services{Auth: svc})
	requestCode := func(target, purpose, channel string) auth.OTPMessage {
		t.Helper()
		response := postAuth(t, h, "otp", auth.OTPRequest{Target: " " + strings.ToUpper(target) + " ", Purpose: purpose}, 202)
		msg := messages[purpose+"/"+target]
		if response.Body.Len() != 0 || msg.Channel != channel || len(msg.Code) != 6 || msg.IssuanceID == "" {
			t.Fatal("unexpected OTP delivery or public response")
		}
		return msg
	}
	assertPair := func(w *httptest.ResponseRecorder) auth.Tokens {
		t.Helper()
		pair := readPair(t, w)
		p, err := tokens.Parse(pair.AccessToken, time.Now())
		if err != nil || p.UserID != pair.UserID || p.SessionID != pair.SessionID ||
			p.DeviceID != testDevice.ID || p.ExpiresAt.IsZero() {
			t.Fatal("incorrect signed principal")
		}
		var stored []byte
		var seconds float64
		err = f.db.QueryRow(t.Context(), `SELECT refresh_token_hash, EXTRACT(EPOCH FROM (expires_at - created_at))::float8
			FROM user_sessions WHERE id=$1::uuid AND user_id=$2::uuid AND device_id=$3::uuid`,
			pair.SessionID, pair.UserID, testDevice.ID).Scan(&stored, &seconds)
		want := sha256.Sum256([]byte(pair.RefreshToken))
		if err != nil || !bytes.Equal(stored, want[:]) || seconds < 2591990 || seconds > 2592010 {
			t.Fatal("session did not store the refresh hash and 30-day deadline")
		}
		return pair
	}
	const email, phone = "login-email@example.test", "+12025550119"
	const password = "integration password only"
	for _, entry := range []struct{ target, channel string }{{email, "email"}, {phone, "sms"}} {
		reg := requestCode(entry.target, auth.PurposeRegister, entry.channel)
		otp := auth.Login{Method: "otp", Target: entry.target, Code: reg.Code, Device: testDevice}
		postAuth(t, h, "login", otp, 401) // the registration proof cannot log in
		input := auth.Register{Target: entry.target, Code: reg.Code}
		if entry.channel == "email" {
			input.Password = password
		}
		postAuth(t, h, "register", input, 201)
		login := requestCode(entry.target, auth.PurposeLogin, entry.channel)
		otp.Code = login.Code
		assertPair(postAuth(t, h, "login", otp, 200))
		postAuth(t, h, "login", otp, 401)
	}
	pwd := auth.Login{Method: "password", Account: strings.ToUpper(email), Password: "incorrect", Device: testDevice}
	postAuth(t, h, "login", pwd, 401)
	pwd.Password = password
	first := assertPair(postAuth(t, h, "login", pwd, 200))
	second := assertPair(postAuth(t, h, "login", pwd, 200))
	if first.SessionID == second.SessionID || first.RefreshToken == second.RefreshToken {
		t.Fatal("independent logins shared a session or refresh token")
	}
	if _, err := f.db.Exec(t.Context(), `UPDATE users SET status='disabled' WHERE id=$1::uuid`, first.UserID); err != nil {
		t.Fatal("could not suspend fixture account")
	}
	postAuth(t, h, "login", pwd, 403)
	const unknown = "unknown-login@example.test"
	msg := requestCode(unknown, auth.PurposeLogin, "email")
	postAuth(t, h, "login", auth.Login{Method: "otp", Target: unknown, Code: msg.Code, Device: testDevice}, 401)
	f.count(t, unknown, 0)

	f.issue(t, auth.PurposeLogin, phone, 5)
	login := auth.Login{Method: "otp", Target: phone, Code: fixtureCode, Device: testDevice}
	const callers = 8
	results := make(chan int, callers)
	for range callers {
		go func() { results <- requestAuth(t.Context(), h, "POST", "/auth/login", "", login).Code }()
	}
	var won, denied int
	for range callers {
		switch <-results {
		case 200:
			won++
		case 401:
			denied++
		}
	}
	if won != 1 || denied != callers-1 {
		t.Fatal("concurrent OTP login issued more than one session")
	}
}

func TestOTPResendRateAndDeliveryFailure(t *testing.T) {
	f := openFixture(t)
	const target = "resend-login@example.test"
	var last auth.OTPMessage
	var deliveries int
	sender := senderFunc(func(_ context.Context, msg auth.OTPMessage) error {
		last = msg
		deliveries++
		if msg.Target != target {
			return errors.New("private provider failure fixture")
		}
		return nil
	})
	h := router.New(router.Services{Auth: f.authentication(sender, testTokens(t))})
	in := auth.OTPRequest{Target: target, Purpose: auth.PurposeRegister}
	postAuth(t, h, "otp", in, 202)
	first := last
	key := f.otpKey("", in.Purpose, target)
	cooldown := f.otpKey("cooldown:", in.Purpose, target)
	ctx := t.Context()
	if fields, err := f.cache.HGetAll(ctx, key).Result(); err != nil || len(fields) != 3 ||
		fields["id"] != first.IssuanceID || len(fields["mac"]) != 64 || fields["remaining"] != "5" {
		t.Fatal("incorrect Redis challenge record")
	}
	limit := postAuth(t, h, "otp", in, 429)
	if sec, err := strconv.Atoi(limit.Header().Get("Retry-After")); err != nil || sec < 1 || deliveries != 1 {
		t.Fatal("cooldown did not stop a duplicate delivery")
	}
	postAuth(t, h, "otp", auth.OTPRequest{Target: target, Purpose: auth.PurposeLogin}, 202)
	proof, err := f.codes.Verify(ctx, target, first.Code)
	if err != nil {
		t.Fatal("valid signup proof was not found")
	}
	if err := f.cache.HSet(ctx, key, "remaining", 2).Err(); err != nil || f.cache.PExpire(ctx, key, time.Minute).Err() != nil ||
		f.cache.Del(ctx, cooldown).Err() != nil {
		t.Fatal("could not advance the resend fixture")
	}
	postAuth(t, h, "otp", in, 202)
	second := last
	if second.IssuanceID == first.IssuanceID || !errors.Is(proof(ctx), auth.ErrInvalidRegistration) {
		t.Fatal("resend did not invalidate a previously verified issuance")
	}
	if err := f.codes.Discard(ctx, first); err != nil {
		t.Fatal("could not test failed delivery cleanup")
	}
	ttl, err := f.cache.PTTL(ctx, key).Result()
	fields, fieldsErr := f.cache.HGetAll(ctx, key).Result()
	if err != nil || fieldsErr != nil || ttl <= time.Minute || ttl > 5*time.Minute ||
		fields["remaining"] != "5" || fields["id"] != second.IssuanceID {
		t.Fatal("replacement did not reset TTL and attempts or was removed by stale cleanup")
	}
	for range 3 {
		if err := f.cache.Del(ctx, cooldown).Err(); err != nil {
			t.Fatal("could not clear test cooldown")
		}
		postAuth(t, h, "otp", in, 202)
	}
	if err := f.cache.Del(ctx, cooldown).Err(); err != nil {
		t.Fatal("could not clear test cooldown")
	}
	postAuth(t, h, "otp", in, 429)
	failed := auth.OTPRequest{Target: "+12025550118", Purpose: auth.PurposeRegister}
	response := postAuth(t, h, "otp", failed, 503)
	if strings.Contains(response.Body.String(), "fixture") || !strings.Contains(response.Body.String(), `"unavailable"`) {
		t.Fatal("delivery error was not sanitized")
	}
	if count, err := f.cache.Exists(ctx, f.otpKey("", failed.Purpose, failed.Target)).Result(); err != nil || count != 0 {
		t.Fatal("failed delivery left an active challenge")
	}
	postAuth(t, h, "otp", failed, 429)

	const passwordTarget = "password-limit@example.test"
	for range 10 {
		if err := f.codes.AllowPassword(ctx, passwordTarget); err != nil {
			t.Fatal("password attempt was limited prematurely")
		}
	}
	limited := postAuth(t, h, "login", auth.Login{Method: "password", Account: strings.ToUpper(passwordTarget),
		Password: fixtureCode, Device: testDevice}, 429)
	if seconds, err := strconv.Atoi(limited.Header().Get("Retry-After")); err != nil || seconds < 1 {
		t.Fatal("password rate limit omitted its retry deadline")
	}
}
