package router

import (
	"context"
	"net/http/httptest"
	"strings"
	"testing"

	"github.com/gin-gonic/gin"

	"vanta-browser/server/internal/auth"
	"vanta-browser/server/internal/httpx"
)

func TestGatewayHeaderAndPrincipal(t *testing.T) {
	want := auth.Principal{UserID: "fixture-user", SessionID: "fixture-session", DeviceID: "fixture-device"}
	var accepted, verified int
	r := New(Services{
		Verify: func(_ context.Context, token string) (auth.Principal, error) {
			verified++
			switch token {
			case "good":
				return want, nil
			case "revoked":
				return auth.Principal{}, auth.ErrRefreshTokenRevoked
			case "dependency-down":
				return auth.Principal{}, auth.ErrUnavailable
			default:
				return auth.Principal{}, auth.ErrUnauthorized
			}
		},
		WebSocket: func(c *gin.Context) {
			accepted++
			p, ok := auth.PrincipalFromContext(c.Request.Context())
			if !ok || p != want || httpx.Principal(c) != want {
				t.Error("verified principal was not propagated to the protected handler")
			}
			c.Status(204)
		},
	})
	for _, tc := range []struct {
		headers []string
		status  int
		code    string
	}{
		{nil, 401, "unauthorized"},
		{[]string{"Basic good"}, 401, "unauthorized"},
		{[]string{"Bearer "}, 401, "unauthorized"},
		{[]string{"Bearer good", "Bearer good"}, 401, "unauthorized"},
		{[]string{"Bearer good,other"}, 401, "unauthorized"},
		{[]string{"Bearer revoked"}, 401, "refresh_token_revoked"},
		{[]string{"Bearer dependency-down"}, 503, "unavailable"},
		{[]string{"bEaReR good"}, 204, ""},
	} {
		w := httptest.NewRecorder()
		req := httptest.NewRequest("GET", "/api/v1/ws?user_id=external", nil)
		for _, header := range tc.headers {
			req.Header.Add("Authorization", header)
		}
		r.ServeHTTP(w, req)
		if w.Code != tc.status || !strings.Contains(w.Body.String(), tc.code) {
			t.Fatalf("got status %d, want %d", w.Code, tc.status)
		}
		if tc.status == 401 && w.Header().Get("WWW-Authenticate") != "Bearer" {
			t.Fatal("unauthorized request omitted the bearer challenge")
		}
	}
	if accepted != 1 || verified != 3 {
		t.Fatal("a malformed header or rejected token reached the wrong stage")
	}
}
