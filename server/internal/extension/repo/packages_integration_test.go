//go:build integration

package repo_test

import (
	"bytes"
	"context"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"io"
	"mime/multipart"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/gin-gonic/gin"
	"github.com/jackc/pgx/v5/pgxpool"

	"vanta-browser/server/internal/auth"
	"vanta-browser/server/internal/extension"
	"vanta-browser/server/internal/extension/internal/crxfixture"
	"vanta-browser/server/internal/extension/repo"
	"vanta-browser/server/internal/extension/service"
	"vanta-browser/server/internal/router"
	"vanta-browser/server/internal/testdb"
)

const packagesPath = "/api/v1/extensions/packages"
const assignmentsPath = "/api/v1/extensions"

type privateObjects struct {
	mu                 sync.Mutex
	data               map[string][]byte
	writes, signatures int
	failPut, failSign  bool
}

func (s *privateObjects) Put(_ context.Context, key string, r io.ReadSeeker, size int64, digest [32]byte) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	b, err := io.ReadAll(r)
	if s.failPut || err != nil || int64(len(b)) != size || sha256.Sum256(b) != digest {
		return extension.ErrUnavailable
	}
	s.writes++
	s.data[key] = b
	return nil
}

func (s *privateObjects) PresignGet(_ context.Context, key string, digest [32]byte, ttl time.Duration) (string, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	b, exists := s.data[key]
	if s.failSign || !exists || sha256.Sum256(b) != digest || ttl != 5*time.Minute {
		return "", extension.ErrUnavailable
	}
	s.signatures++
	return "https://private.fixture.test/" + key + "?signature=temporary", nil
}

type memoryCatalog map[string][]byte

func (s memoryCatalog) Fetch(_ context.Context, id string) (io.ReadCloser, error) {
	b, ok := s[id]
	if !ok {
		return nil, extension.ErrNotFound
	}
	return io.NopCloser(bytes.NewReader(b)), nil
}

func extensionAPI(t *testing.T, store *pgxpool.Pool, objects repo.ObjectStore, source service.StoreSource) (*gin.Engine, func(string) string) {
	t.Helper()
	gin.SetMode(gin.TestMode)
	tokens := auth.NewAccessTokens([32]byte{31}, "https://vanta.example.test", "extension-fixture")
	const id = "e449a6dc-23cc-4202-83e7-9be20ae1e39a"
	h := router.New(router.Services{Extensions: service.New(repo.NewPostgres(store), objects, source),
		Verify: func(_ context.Context, token string) (auth.Principal, error) { return tokens.Parse(token, time.Now()) }})
	return h, func(owner string) string {
		t.Helper()
		token, err := tokens.Sign(auth.Principal{UserID: owner, DeviceID: id, SessionID: id}, time.Now())
		if err != nil {
			t.Fatal("could not sign fixture JWT")
		}
		return token
	}
}

func extensionCall(h http.Handler, method, path, token, contentType string, body io.Reader) *httptest.ResponseRecorder {
	request := httptest.NewRequest(method, path, body)
	if token != "" {
		request.Header.Set("Authorization", "Bearer "+token)
	}
	if contentType != "" {
		request.Header.Set("Content-Type", contentType)
	}
	w := httptest.NewRecorder()
	h.ServeHTTP(w, request)
	return w
}

func assignmentCall(t *testing.T, h http.Handler, method, path, token string, body any) *httptest.ResponseRecorder {
	t.Helper()
	raw, err := json.Marshal(body)
	if err != nil {
		t.Fatal("could not encode fixture request")
	}
	return extensionCall(h, method, path, token, "application/json", bytes.NewReader(raw))
}

func extensionResponse[T any](t *testing.T, w *httptest.ResponseRecorder, code int) T {
	t.Helper()
	var out T
	if w.Code != code || w.Header().Get("Cache-Control") != "no-store" {
		t.Fatalf("expected no-store HTTP %d, got %d", code, w.Code)
	}
	if code != 204 && json.Unmarshal(w.Body.Bytes(), &out) != nil {
		t.Fatal("invalid extension API response")
	}
	return out
}

func uploadBody(t *testing.T, crx []byte) (string, []byte) {
	t.Helper()
	var body bytes.Buffer
	mp := multipart.NewWriter(&body)
	part, err := mp.CreateFormFile("file", "fixture.crx")
	if err != nil {
		t.Fatal(err)
	}
	if _, err := part.Write(crx); err != nil || mp.Close() != nil {
		t.Fatal("could not encode multipart fixture")
	}
	return mp.FormDataContentType(), body.Bytes()
}

func upload(t *testing.T, h http.Handler, token string, crx []byte, status int) extension.Package {
	t.Helper()
	contentType, body := uploadBody(t, crx)
	return extensionResponse[extension.Package](t, extensionCall(h, "POST", packagesPath, token, contentType, bytes.NewReader(body)), status)
}

func extensionProfile(t *testing.T, store *pgxpool.Pool, owner string) string {
	t.Helper()
	var id string
	err := store.QueryRow(t.Context(), `INSERT INTO browser_profiles(user_id,name,fingerprint_json)
		VALUES ($1::uuid,'Fixture','{"schema_version":1}') RETURNING id::text`, owner).Scan(&id)
	if err != nil {
		t.Fatal("could not initialize profile fixture")
	}
	return id
}

func signedFixture(t *testing.T, key *ecdsa.PrivateKey, name, version string) ([]byte, string) {
	t.Helper()
	return crxfixture.Create(t, key, fmt.Sprintf(`{"name":%q,"manifest_version":3,"version":%q}`, name, version))
}

func TestPrivatePackagesAndAssignmentsAcrossAccounts(t *testing.T) {
	pool := testdb.Open(t)
	owner, foreign := testdb.User(t, pool), testdb.User(t, pool)
	profile, other, foreignProfile := extensionProfile(t, pool, owner), extensionProfile(t, pool, owner), extensionProfile(t, pool, foreign)
	objects := &privateObjects{data: make(map[string][]byte)}
	key, err := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	if err != nil {
		t.Fatal(err)
	}
	initial, crxID := signedFixture(t, key, "First release", "1.2")
	upgrade, _ := signedFixture(t, key, "Newer release", "1.10")
	option, _ := signedFixture(t, key, "Foreign release", "9.0")
	wrongID := strings.Repeat("p", 32)
	h, token := extensionAPI(t, pool, objects, memoryCatalog{crxID: upgrade, wrongID: upgrade})
	ownerAuth, foreignAuth := token(owner), token(foreign)
	extensionResponse[any](t, extensionCall(h, "GET", packagesPath, "", "", nil), 401)
	corrupt := bytes.Clone(initial)
	corrupt[len(corrupt)-1] ^= 1
	upload(t, h, ownerAuth, corrupt, 400)
	saved := upload(t, h, ownerAuth, initial, 201)
	expected := sha256.Sum256(initial)
	if saved.CRXID != crxID || saved.Version != "1.2" || saved.SHA256 != hex.EncodeToString(expected[:]) ||
		upload(t, h, ownerAuth, initial, 201) != saved || objects.writes != 1 {
		t.Fatal("upload failed verification or idempotent storage")
	}
	changed, _ := signedFixture(t, key, "Different content", "1.2")
	upload(t, h, ownerAuth, changed, 409)
	if objects.writes != 1 {
		t.Fatal("conflicting version wrote a private object")
	}
	if got := extensionResponse[[]extension.Package](t, extensionCall(h, "GET", packagesPath, foreignAuth, "", nil), 200); got == nil || len(got) != 0 {
		t.Fatal("foreign account saw package metadata")
	}
	global := extension.Assignment{CRXID: crxID, Version: saved.Version, Scope: "global", Enabled: true}
	extensionResponse[any](t, assignmentCall(t, h, "POST", assignmentsPath, foreignAuth, global), 404)
	extensionResponse[any](t, assignmentCall(t, h, "POST", assignmentsPath, ownerAuth, map[string]any{
		"crx_id": crxID, "version": saved.Version, "scope": "global", "target_profile_id": nil, "enabled": true,
	}), 400)
	override := extension.Assignment{CRXID: crxID, Version: saved.Version, Scope: "profile", ProfileID: &foreignProfile}
	extensionResponse[any](t, assignmentCall(t, h, "POST", assignmentsPath, ownerAuth, override), 404)

	objects.failPut = true
	upload(t, h, ownerAuth, upgrade, 503)
	objects.failPut = false
	favoritePath := assignmentsPath + "/favorites"
	extensionResponse[any](t, assignmentCall(t, h, "POST", favoritePath, ownerAuth, extension.Favorite{CRXID: wrongID}), 503)
	favorite := extensionResponse[extension.Package](t, assignmentCall(t, h, "POST", favoritePath, ownerAuth,
		extension.Favorite{CRXID: crxID}), 201)
	if favorite.Version != "1.10" || favorite.CRXID != crxID {
		t.Fatal("favorite did not use the same verified publication path")
	}
	upload(t, h, foreignAuth, option, 201)

	globalReply := extensionResponse[extension.Item](t, assignmentCall(t, h, "POST", assignmentsPath, ownerAuth, global), 201)
	checkDownload := func(download extension.Download, pkg extension.Package) {
		t.Helper()
		if download.SHA256 != pkg.SHA256 || !strings.Contains(download.URL, "/extensions/"+owner+"/"+pkg.SHA256+".crx?") ||
			time.Until(download.ExpiresAt) < 4*time.Minute || time.Until(download.ExpiresAt) > 5*time.Minute {
			t.Fatal("private download was not scoped to the verified object and expiry")
		}
	}
	checkDownload(globalReply.Download, saved)
	extensionResponse[any](t, assignmentCall(t, h, "POST", assignmentsPath, ownerAuth, global), 409)
	before := objects.signatures
	ownerPath := assignmentsPath + "/" + globalReply.ID
	extensionResponse[any](t, assignmentCall(t, h, "PUT", ownerPath, foreignAuth, global), 404)
	extensionResponse[any](t, extensionCall(h, "DELETE", ownerPath, foreignAuth, "", nil), 404)
	extensionResponse[any](t, extensionCall(h, "GET", ownerPath+"/download", foreignAuth, "", nil), 404)
	extensionResponse[any](t, extensionCall(h, "GET", assignmentsPath+"?profile_id="+profile, foreignAuth, "", nil), 404)
	if before != objects.signatures {
		t.Fatal("a foreign assignment request signed a private object")
	}

	override.ProfileID = &profile
	disabled := extensionResponse[extension.Item](t, assignmentCall(t, h, "POST", assignmentsPath, ownerAuth, override), 201)
	getEffective := func(scope string) []extension.Item {
		t.Helper()
		return extensionResponse[[]extension.Item](t, extensionCall(h, "GET", assignmentsPath+"?profile_id="+scope, ownerAuth, "", nil), 200)
	}
	if got := getEffective(profile); got == nil || len(got) != 0 {
		t.Fatal("disabled profile assignment did not mask global assignment")
	}
	if got := getEffective(other); len(got) != 1 || got[0].ID != globalReply.ID || got[0].Assignment.Version != saved.Version {
		t.Fatal("other owned profile did not retain its pinned global fallback")
	}
	objects.failSign = true
	global.AutoUpdate = true
	extensionResponse[any](t, assignmentCall(t, h, "PUT", ownerPath, ownerAuth, global), 503)
	objects.failSign = false
	if got := getEffective(other); len(got) != 1 || got[0].Assignment.AutoUpdate {
		t.Fatal("failed signing partially applied an upgrade preference")
	}
	updated := extensionResponse[extension.Item](t, assignmentCall(t, h, "PUT", ownerPath, ownerAuth, global), 200)
	if !updated.Assignment.AutoUpdate || updated.Assignment.Version != favorite.Version {
		t.Fatal("opt-in upgrade did not select the newest verified version in this account numerically")
	}
	checkDownload(updated.Download, favorite)
	download := extensionResponse[extension.Download](t, extensionCall(h, "GET", ownerPath+"/download", ownerAuth, "", nil), 200)
	checkDownload(download, favorite)

	override.Enabled = true
	profilePath := assignmentsPath + "/" + disabled.ID
	extensionResponse[extension.Item](t, assignmentCall(t, h, "PUT", profilePath, ownerAuth, override), 200)
	if got := getEffective(profile); len(got) != 1 || got[0].ID != disabled.ID || got[0].Assignment.Version != saved.Version {
		t.Fatal("a pinned override did not take priority over global auto-update")
	}
	all := extensionResponse[[]extension.Item](t, extensionCall(h, "GET", assignmentsPath, ownerAuth, "", nil), 200)
	if len(all) != 2 {
		t.Fatal("management list did not return both stored assignments")
	}
	extensionResponse[struct{}](t, extensionCall(h, "DELETE", profilePath, ownerAuth, "", nil), 204)
	if got := getEffective(profile); len(got) != 1 || got[0].ID != globalReply.ID {
		t.Fatal("removing override did not restore global fallback")
	}
}

func TestConcurrentSameVersionPublicationKeepsOneObject(t *testing.T) {
	store := testdb.Open(t)
	objects := &privateObjects{data: make(map[string][]byte)}
	h, token := extensionAPI(t, store, objects, nil)
	raw := token(testdb.User(t, store))
	key, err := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	if err != nil {
		t.Fatal(err)
	}
	initial, _ := signedFixture(t, key, "Build A", "1.0")
	changed, _ := signedFixture(t, key, "Build B", "1.0")
	reply := make(chan int, 2)
	for _, data := range [][]byte{initial, changed} {
		contentType, body := uploadBody(t, data)
		go func() { reply <- extensionCall(h, "POST", packagesPath, raw, contentType, bytes.NewReader(body)).Code }()
	}
	a, b := <-reply, <-reply
	if (a != 201 || b != 409) && (a != 409 || b != 201) || objects.writes != 1 {
		t.Fatalf("concurrent immutable upload returned %d and %d with %d writes", a, b, objects.writes)
	}
}
