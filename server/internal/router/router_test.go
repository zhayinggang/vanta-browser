package router

import (
	"context"
	"net/http/httptest"
	"strings"
	"testing"

	"vanta-browser/server/internal/auth"
	authsvc "vanta-browser/server/internal/auth/service"
	"vanta-browser/server/internal/bookmark"
	booksvc "vanta-browser/server/internal/bookmark/service"
)

type loginProbe struct{ authsvc.Service }

func (loginProbe) Login(_ context.Context, in auth.Login) (auth.Tokens, error) {
	return auth.Tokens{TokenType: "Bearer", UserID: in.Device.ID}, nil
}

type pullProbe struct {
	booksvc.Service
	user, scope string
	since       int64
}

func (p *pullProbe) Pull(_ context.Context, user, scope string, since int64) (bookmark.Pull, error) {
	p.user, p.scope, p.since = user, scope, since
	return bookmark.Pull{ScopeID: scope, Mode: "full", Nodes: []bookmark.Node{}}, nil
}
func TestEntrypoints(t *testing.T) {
	for _, tc := range []struct {
		method, path, token string
		status              int
		part                string
	}{
		{"GET", "/healthz", "", 200, "ok"},
		{"GET", "/api/v1/profiles", "", 401, "unauthorized"},
		{"POST", "/api/v1/auth/logout", "Bearer unverified", 501, "not_implemented"},
		{"POST", "/api/v1/auth/login", "", 501, "not_implemented"},
		{"GET", "/api/v1/ws", "", 401, "unauthorized"},
	} {
		w := httptest.NewRecorder()
		req := httptest.NewRequest(tc.method, tc.path, nil)
		req.Header.Set("Authorization", tc.token)
		New(Services{}).ServeHTTP(w, req)
		if w.Code != tc.status || !strings.Contains(w.Body.String(), tc.part) {
			t.Fatalf("%s: %d %s", tc.path, w.Code, w.Body)
		}
	}
}
func TestLoginVariants(t *testing.T) {
	const device = `"device":{"device_id":"77c5cbf4-a378-44bb-b6c0-60552304f46b","platform":"macos"}`
	r := New(Services{Auth: loginProbe{}})
	for _, tc := range []struct {
		body string
		want int
	}{
		{`{"method":"password","account":"a","password":"p",` + device + `}`, 200},
		{`{"method":"otp","target":"a","code":"123456",` + device + `}`, 200},
		{`{"method":"otp","target":"a","code":"abc",` + device + `}`, 400},
		{`{"method":"password","account":"a","code":"123456",` + device + `}`, 400},
		{`{"method":"password","account":"a","password":"p","foreign_field":1,` + device + `}`, 400},
		{`{"method":"password","account":"a","password":"p",` + device + `} {}`, 400},
	} {
		w := httptest.NewRecorder()
		r.ServeHTTP(w, httptest.NewRequest("POST", "/api/v1/auth/login", strings.NewReader(tc.body)))
		if w.Code != tc.want {
			t.Errorf("got %d, want %d", w.Code, tc.want)
		}
	}
}
func TestPullUsesVerifiedAccount(t *testing.T) {
	p := &pullProbe{}
	r := New(Services{Bookmarks: p, Verify: func(context.Context, string) (auth.Principal, error) {
		return auth.Principal{UserID: "verified", SessionID: "device-session"}, nil
	}})
	for _, tc := range []struct {
		since string
		want  int
	}{{"3", 200}, {"-1", 400}, {"stale", 400}} {
		w := httptest.NewRecorder()
		req := httptest.NewRequest("GET", "/api/v1/bookmarks/sync?user_id=foreign&since_version="+tc.since, nil)
		req.Header.Set("Authorization", "Bearer test-only")
		r.ServeHTTP(w, req)
		if w.Code != tc.want {
			t.Errorf("since=%s: got %d", tc.since, w.Code)
		}
	}
	if p.user != "verified" || p.scope != bookmark.SharedScope || p.since != 3 {
		t.Fatalf("unexpected pull input: %#v", p)
	}
}
