package realtime

import (
	"context"
	"crypto/tls"
	"encoding/json"
	"errors"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/gorilla/websocket"

	"vanta-browser/server/internal/auth"
	"vanta-browser/server/internal/bookmark"
	"vanta-browser/server/internal/router"
)

const (
	testUser    = "83ad3240-d034-4e81-a80f-261cec16b2b0"
	testSession = "83ad3240-d034-4e81-a80f-261cec16b2b1"
	testDevice  = "83ad3240-d034-4e81-a80f-261cec16b2b2"
	otherDevice = "83ad3240-d034-4e81-a80f-261cec16b2b3"
)

func testAccess(t *testing.T) (auth.VerifyFunc, string) {
	t.Helper()
	tokens := auth.NewAccessTokens([32]byte{3}, "test-issuer", "test-aud")
	p := auth.Principal{UserID: testUser, SessionID: testSession, DeviceID: testDevice}
	return func(_ context.Context, raw string) (auth.Principal, error) {
		return tokens.Parse(raw, time.Now())
	}, signAccess(t, tokens, p)
}

func signAccess(t *testing.T, tokens *auth.AccessTokens, p auth.Principal) string {
	t.Helper()
	raw, err := tokens.Sign(p, time.Now())
	if err != nil {
		t.Fatal("could not sign fixture token")
	}
	return raw
}

func tlsAPI(t *testing.T, h http.Handler) *httptest.Server {
	t.Helper()
	server := httptest.NewUnstartedServer(h)
	server.TLS = &tls.Config{MinVersion: tls.VersionTLS13}
	server.StartTLS()
	t.Cleanup(server.Close)
	return server
}

func dialWS(s *httptest.Server, token, origin string) (*websocket.Conn, int, error) {
	dialer := websocket.Dialer{
		TLSClientConfig:  s.Client().Transport.(*http.Transport).TLSClientConfig,
		HandshakeTimeout: 3 * time.Second,
	}
	header := http.Header{}
	if token != "" {
		header.Set("Authorization", "Bearer "+token)
	}
	if origin != "" {
		header.Set("Origin", origin)
	}
	ws, res, err := dialer.Dial("wss"+strings.TrimPrefix(s.URL, "https")+"/api/v1/ws", header)
	if res == nil {
		return ws, 0, err
	}
	res.Body.Close()
	return ws, res.StatusCode, err
}

func connectWS(t *testing.T, s *httptest.Server, token string) *websocket.Conn {
	t.Helper()
	ws, status, err := dialWS(s, token, "")
	if err != nil || status != 101 {
		t.Fatalf("WSS handshake failed with HTTP %d: %v", status, err)
	}
	t.Cleanup(func() { _ = ws.Close() })
	return ws
}

func allowOwnScope(_ context.Context, _, scope string) (bool, error) {
	return scope == bookmark.SharedScope, nil
}

func TestWSSUpgradeAndHeartbeat(t *testing.T) {
	verify, token := testAccess(t)
	hub := NewHub()
	t.Cleanup(hub.Close)
	g := NewGateway(hub, verify, allowOwnScope)
	g.pingEvery, g.pongWithin = 40*time.Millisecond, 400*time.Millisecond
	s := tlsAPI(t, router.New(router.Services{Verify: verify, WebSocket: g.Handle}))
	for _, tc := range []struct {
		token, origin string
		want          int
	}{{"", "", 401}, {"invalid", "", 401}, {token, "https://foreign.test", 403}} {
		ws, status, err := dialWS(s, tc.token, tc.origin)
		if ws != nil {
			ws.Close()
		}
		if err == nil || status != tc.want {
			t.Fatalf("upgrade returned %d, want %d", status, tc.want)
		}
	}
	ws := connectWS(t, s, token)
	_ = ws.SetReadDeadline(time.Now().Add(5 * time.Second))
	pings := make(chan struct{}, 8)
	ws.SetPingHandler(func(data string) error {
		select {
		case pings <- struct{}{}:
		default:
		}
		return ws.WriteControl(websocket.PongMessage, []byte(data), time.Now().Add(time.Second))
	})
	events := make(chan Notice, 1)
	go func() {
		var n Notice
		if ws.ReadJSON(&n) == nil {
			events <- n
		}
	}()
	for range 12 {
		select {
		case <-pings:
		case <-time.After(3 * time.Second):
			t.Fatal("gateway did not keep a responding connection alive")
		}
	}
	// A stale/foreign scope on the broker is checked at delivery.
	hub.Publish(bookmark.Change{UserID: testUser, SourceDevice: otherDevice, ScopeID: testDevice, Version: 41})
	hub.Publish(bookmark.Change{UserID: testUser, SourceDevice: otherDevice, ScopeID: bookmark.SharedScope, Version: 42})
	select {
	case notice := <-events:
		if notice.Event != "bookmark_changed" || notice.ScopeID != bookmark.SharedScope || notice.Version != 42 {
			t.Fatal("received an unauthorized scope or invalid notice")
		}
	case <-time.After(3 * time.Second):
		t.Fatal("healthy WSS connection did not receive a notice")
	}

	withoutPong := connectWS(t, s, token)
	_ = withoutPong.SetReadDeadline(time.Now().Add(3 * time.Second))
	withoutPong.SetPingHandler(func(string) error { return nil })
	expectClose(t, withoutPong, websocket.CloseTryAgainLater)
}

func expectClose(t *testing.T, ws *websocket.Conn, code int) *websocket.CloseError {
	t.Helper()
	_, _, err := ws.ReadMessage()
	var closed *websocket.CloseError
	if !errors.As(err, &closed) || closed.Code != code {
		t.Fatalf("expected WSS close %d, got %v", code, err)
	}
	return closed
}

func expectRevoked(t *testing.T, ws *websocket.Conn, sid string) {
	t.Helper()
	_ = ws.SetReadDeadline(time.Now().Add(4 * time.Second))
	var message map[string]string
	if err := ws.ReadJSON(&message); err != nil || len(message) != 2 ||
		message["event"] != "session_revoked" || message["session_id"] != sid {
		t.Fatal("did not receive a session-specific revoke notice")
	}
	expectClose(t, ws, websocket.ClosePolicyViolation)
}

func TestWSSChecksDurableRevocationWhenRelayNoticeIsLost(t *testing.T) {
	verifyToken, token := testAccess(t)
	var revoked atomic.Bool
	verify := func(ctx context.Context, raw string) (auth.Principal, error) {
		if revoked.Load() {
			return auth.Principal{}, auth.ErrRefreshTokenRevoked
		}
		return verifyToken(ctx, raw)
	}
	hub := NewHub()
	t.Cleanup(hub.Close)
	g := NewGateway(hub, verify, allowOwnScope)
	g.pingEvery, g.pongWithin = 50*time.Millisecond, time.Second
	s := tlsAPI(t, router.New(router.Services{Verify: verify, WebSocket: g.Handle}))
	ws := connectWS(t, s, token)
	revoked.Store(true)
	expectRevoked(t, ws, testSession)
	if conn, status, err := dialWS(s, token, ""); conn != nil || status != 401 || err == nil {
		t.Fatal("revoked credentials were able to upgrade")
	}
}

func TestWSSExpiresAndRejectsApplicationFrames(t *testing.T) {
	verifyToken, token := testAccess(t)
	deadline := time.Now().Add(700 * time.Millisecond)
	verify := func(ctx context.Context, raw string) (auth.Principal, error) {
		p, err := verifyToken(ctx, raw)
		p.ExpiresAt = deadline
		return p, err
	}
	hub := NewHub()
	t.Cleanup(hub.Close)
	g := NewGateway(hub, verify, allowOwnScope)
	s := tlsAPI(t, router.New(router.Services{Verify: verify, WebSocket: g.Handle}))
	expires := connectWS(t, s, token)
	invalid := connectWS(t, s, token)
	_ = expires.SetReadDeadline(time.Now().Add(3 * time.Second))
	_ = invalid.SetReadDeadline(time.Now().Add(3 * time.Second))
	if err := invalid.WriteJSON(json.RawMessage(`{"subscribe":"another_scope"}`)); err != nil {
		t.Fatal(err)
	}
	expectClose(t, invalid, websocket.ClosePolicyViolation)
	expectClose(t, expires, websocket.ClosePolicyViolation)
}

func TestSlowWSSConsumerDoesNotBlockOtherDevices(t *testing.T) {
	tokens := auth.NewAccessTokens([32]byte{3}, "test-issuer", "test-aud")
	verify := func(_ context.Context, raw string) (auth.Principal, error) { return tokens.Parse(raw, time.Now()) }
	hub := NewHub()
	t.Cleanup(hub.Close)
	checkStarted, resume := make(chan struct{}), make(chan struct{})
	authorize := func(ctx context.Context, _, _ string) (bool, error) {
		p, _ := auth.PrincipalFromContext(ctx)
		if p.DeviceID == testDevice {
			close(checkStarted)
			select {
			case <-resume:
			case <-ctx.Done():
				return false, ctx.Err()
			}
		}
		return true, nil
	}
	g := NewGateway(hub, verify, authorize)
	s := tlsAPI(t, router.New(router.Services{Verify: verify, WebSocket: g.Handle}))
	slow := connectWS(t, s, signAccess(t, tokens, auth.Principal{UserID: testUser, SessionID: testSession, DeviceID: testDevice}))
	fast := connectWS(t, s, signAccess(t, tokens, auth.Principal{UserID: testUser, SessionID: otherDevice, DeviceID: otherDevice}))
	_ = fast.SetReadDeadline(time.Now().Add(3 * time.Second))
	_ = slow.SetReadDeadline(time.Now().Add(4 * time.Second))
	for v := int64(1); v <= queueSize+3; v++ {
		hub.Publish(bookmark.Change{UserID: testUser, SourceDevice: "different", ScopeID: bookmark.SharedScope, Version: v})
		if v == 1 {
			select {
			case <-checkStarted:
			case <-time.After(time.Second):
				t.Fatal("slow consumer never blocked")
			}
		}
		var n Notice
		if err := fast.ReadJSON(&n); err != nil || n.Version != v {
			t.Fatal("healthy device was delayed or disconnected")
		}
	}
	close(resume)
	if closeFrame := expectClose(t, slow, websocket.CloseTryAgainLater); closeFrame.Text != "slow consumer" {
		t.Fatal("expected an overflow close on the slow consumer")
	}
}
