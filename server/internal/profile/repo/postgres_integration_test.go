//go:build integration

package repo_test

import (
	"bytes"
	"context"
	"crypto/rand"
	"encoding/json"
	"errors"
	"net/http/httptest"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/gin-gonic/gin"

	"vanta-browser/server/internal/auth"
	"vanta-browser/server/internal/profile"
	"vanta-browser/server/internal/profile/repo"
	"vanta-browser/server/internal/profile/service"
	"vanta-browser/server/internal/router"
	"vanta-browser/server/internal/testdb"
)

const fixtureUsername = "encrypted-proxy-user"
const fixturePassword = "encrypted-proxy-secret"
const profileBody = `{"name":"Work","fingerprint_json":{"schema_version":1,"timezone":"Asia/Shanghai","languages":["zh-CN"]},"bookmark_sync_mode":"profile_isolated","proxy":{"scheme":"https","host":"proxy.example.test","port":8443,"username":"` +
	fixtureUsername + `","password":"` + fixturePassword + `"}}`
const clearProxy = `{"name":"Edited","fingerprint_json":{"schema_version":1,"timezone":"Europe/London","languages":["en-GB"]},"bookmark_sync_mode":"account_shared","proxy":null}`

type keyFixture struct {
	mu          sync.Mutex
	keys        map[string][]byte
	generateErr bool
	unwrapCalls int
}

func (f *keyFixture) GenerateDataKey(context.Context) (string, []byte, []byte, error) {
	f.mu.Lock()
	defer f.mu.Unlock()
	if f.generateErr {
		return "", nil, nil, errors.New(fixturePassword)
	}
	dek := make([]byte, 32)
	rand.Read(dek)
	wrapped := rand.Text()
	f.keys[wrapped] = bytes.Clone(dek)
	return "fixture-key", dek, []byte(wrapped), nil
}

func (f *keyFixture) UnwrapDataKey(_ context.Context, id string, wrapped []byte) ([]byte, error) {
	f.mu.Lock()
	defer f.mu.Unlock()
	f.unwrapCalls++
	key, ok := f.keys[string(wrapped)]
	if !ok || id != "fixture-key" {
		return nil, errors.New(fixturePassword)
	}
	return bytes.Clone(key), nil
}

func profileGateway(t *testing.T, svc service.Service) (*gin.Engine, func(string) string) {
	t.Helper()
	gin.SetMode(gin.TestMode)
	tokens := auth.NewAccessTokens([32]byte{11}, "https://vanta.example.test", "profile-fixture")
	const fixtureID = "e449a6dc-23cc-4202-83e7-9be20ae1e39a"
	return router.New(router.Services{
			Profiles: svc,
			Verify: func(_ context.Context, token string) (auth.Principal, error) {
				return tokens.Parse(token, time.Now())
			},
		}), func(userID string) string {
			t.Helper()
			raw, err := tokens.Sign(auth.Principal{UserID: userID, SessionID: fixtureID, DeviceID: fixtureID}, time.Now())
			if err != nil {
				t.Fatal("could not sign fixture JWT")
			}
			return raw
		}
}

func requestProfile(t *testing.T, h *gin.Engine, method, path, token, body string, want int) *httptest.ResponseRecorder {
	t.Helper()
	r := httptest.NewRequest(method, "https://vanta.example.test/api/v1"+path, strings.NewReader(body))
	r.Header.Set("Content-Type", "application/json")
	if token != "" {
		r.Header.Set("Authorization", "Bearer "+token)
	}
	w := httptest.NewRecorder()
	h.ServeHTTP(w, r)
	if w.Code != want {
		t.Fatalf("%s %s: got status %d, want %d", method, path, w.Code, want)
	}
	if w.Header().Get("Cache-Control") != "no-store" {
		t.Fatal("authenticated API response is cacheable")
	}
	if !(want == 200 && strings.HasSuffix(path, "/runtime")) &&
		(strings.Contains(w.Body.String(), fixtureUsername) || strings.Contains(w.Body.String(), fixturePassword)) {
		t.Fatal("proxy credentials escaped the runtime response")
	}
	return w
}

func readProfileJSON[T any](t *testing.T, w *httptest.ResponseRecorder) T {
	t.Helper()
	var value T
	if err := json.Unmarshal(w.Body.Bytes(), &value); err != nil {
		t.Fatal("invalid profile response")
	}
	return value
}

func TestOwnedProfileCRUDAndEncryptedRuntime(t *testing.T) {
	pool := testdb.Open(t)
	owner := testdb.User(t, pool)
	foreign := testdb.User(t, pool)
	keys := &keyFixture{keys: make(map[string][]byte)}
	h, token := profileGateway(t, service.New(repo.NewPostgres(pool), keys))
	ownerAuth, foreignAuth := token(owner), token(foreign)
	requestProfile(t, h, "GET", "/profiles", "", "", 401)
	requestProfile(t, h, "POST", "/profiles", ownerAuth, strings.Replace(profileBody, `"name":"Work"`, `"user_id":"`+foreign+`","name":"Work"`, 1), 400)
	created := readProfileJSON[profile.Profile](t, requestProfile(t, h, "POST", "/profiles", ownerAuth, profileBody, 201))
	if !auth.ValidID(created.ID) || !created.HasProxy || created.Mode != profile.ProfileIsolated {
		t.Fatal("profile summary missing persisted properties")
	}
	path := "/profiles/" + created.ID
	requestProfile(t, h, "GET", path, ownerAuth, "", 200)
	for _, tc := range []struct{ method, endpoint, body string }{
		{"GET", path, ""}, {"GET", path + "/runtime", ""}, {"PUT", path, profileBody}, {"DELETE", path, ""},
	} {
		requestProfile(t, h, tc.method, tc.endpoint, foreignAuth, tc.body, 404)
	}
	if keys.unwrapCalls != 0 || len(keys.keys) != 1 {
		t.Fatal("summary or foreign account accessed the KMS")
	}
	if w := requestProfile(t, h, "GET", "/profiles?user_id="+owner, foreignAuth, "", 200); w.Body.String() != "[]" {
		t.Fatal("foreign account received a profile or an invalid empty result")
	}
	if w := requestProfile(t, h, "GET", "/profiles", ownerAuth, "", 200); len(readProfileJSON[[]profile.Profile](t, w)) != 1 {
		t.Fatal("owner list did not include the saved profile")
	}
	var ciphertext, nonce, wrapped []byte
	var keyID, fingerprint, storedOwner string
	err := pool.QueryRow(t.Context(), `SELECT user_id::text, proxy_cipher, proxy_nonce, proxy_wrapped_dek, proxy_key_id,
		fingerprint_json::text FROM browser_profiles WHERE id=$1::uuid`, created.ID).
		Scan(&storedOwner, &ciphertext, &nonce, &wrapped, &keyID, &fingerprint)
	if err != nil || storedOwner != owner || len(ciphertext) < 16 || len(nonce) != 12 || len(wrapped) == 0 || keyID != "fixture-key" {
		t.Fatal("the owned profile did not persist a complete envelope")
	}
	for _, stored := range [][]byte{ciphertext, wrapped, nonce, []byte(fingerprint)} {
		if bytes.Contains(stored, []byte(fixtureUsername)) || bytes.Contains(stored, []byte(fixturePassword)) {
			t.Fatal("plaintext credentials were stored")
		}
	}
	w := requestProfile(t, h, "GET", path+"/runtime", ownerAuth, "", 200)
	if runtime := readProfileJSON[profile.Runtime](t, w); runtime.Proxy == nil ||
		runtime.Proxy.Username != fixtureUsername || runtime.Proxy.Password != fixturePassword || runtime.Profile.ID != created.ID {
		t.Fatal("authorized runtime did not decrypt the proxy")
	}
	noKMS, _ := profileGateway(t, service.New(repo.NewPostgres(pool), nil))
	requestProfile(t, noKMS, "GET", path, ownerAuth, "", 200)
	requestProfile(t, noKMS, "GET", path+"/runtime", ownerAuth, "", 503)
	requestProfile(t, noKMS, "POST", "/profiles", ownerAuth, profileBody, 503)
	keys.generateErr = true
	requestProfile(t, h, "PUT", path, ownerAuth, strings.Replace(profileBody, "Work", "must not persist", 1), 503)
	summary := readProfileJSON[profile.Profile](t, requestProfile(t, h, "GET", path, ownerAuth, "", 200))
	if summary.Name != "Work" || !summary.UpdatedAt.Equal(created.UpdatedAt) {
		t.Fatal("failed KMS operation changed persisted configuration")
	}
	requestProfile(t, h, "PUT", path, ownerAuth, strings.Replace(clearProxy, `,"proxy":null`, "", 1), 400)
	updated := readProfileJSON[profile.Profile](t, requestProfile(t, h, "PUT", path, ownerAuth, clearProxy, 200))
	if updated.HasProxy || updated.Name != "Edited" || updated.Mode != profile.AccountShared ||
		!updated.UpdatedAt.After(created.UpdatedAt) || !bytes.Contains(updated.Fingerprint, []byte("Europe/London")) {
		t.Fatal("full edit or explicit proxy removal was not persisted")
	}
	runtime := readProfileJSON[profile.Runtime](t, requestProfile(t, h, "GET", path+"/runtime", ownerAuth, "", 200))
	if runtime.Proxy != nil {
		t.Fatal("cleared proxy was still present")
	}
	requestProfile(t, h, "DELETE", path, ownerAuth, "", 204)
	requestProfile(t, h, "GET", path, ownerAuth, "", 404)
}

func TestPrivateTemplatesAndLocaleEditing(t *testing.T) {
	pool := testdb.Open(t)
	h, token := profileGateway(t, service.New(repo.NewPostgres(pool), nil))
	owner, foreign := token(testdb.User(t, pool)), token(testdb.User(t, pool))
	const body = `{"name":"Saved","fingerprint_json":{"schema_version":1,"platform":"macos","languages":["en-GB"],"timezone":"Europe/London"}}`
	w := requestProfile(t, h, "POST", "/profile-templates", owner, body, 201)
	saved := readProfileJSON[profile.Template](t, w)
	requestProfile(t, h, "POST", "/profile-templates", owner, body, 409)
	requestProfile(t, h, "POST", "/profile-templates", foreign, body, 201)
	w = requestProfile(t, h, "GET", "/profile-templates", foreign, "", 200)
	if items := readProfileJSON[[]profile.Template](t, w); len(items) != 1 || items[0].ID == saved.ID {
		t.Fatal("template list crossed an account boundary")
	}
	const path = "/profiles/generate"
	fromSaved := `{"platform":"macos","template_id":"` + saved.ID + `"}`
	requestProfile(t, h, "POST", path, foreign, fromSaved, 404)
	w = requestProfile(t, h, "POST", path, owner, fromSaved, 200)
	config := readProfileJSON[map[string]any](t, w)
	if config["template_id"] != saved.ID || config["timezone"] != "Europe/London" {
		t.Fatal("generation did not use the selected private template")
	}
	requestProfile(t, h, "POST", path, owner, strings.Replace(fromSaved, "macos", "windows", 1), 400)
	requestProfile(t, h, "POST", path, owner, `{"platform":"android"}`, 200)
	requestProfile(t, h, "POST", "/profile-templates", owner, `{"name":"Invalid","fingerprint_json":{"schema_version":1,"extension":{"proxy_password":"`+
		fixturePassword+`"}}}`, 400)
}
