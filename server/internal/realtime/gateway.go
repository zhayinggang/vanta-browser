package realtime

import (
	"context"
	"crypto/tls"
	"errors"
	"net/http"
	"strconv"
	"strings"
	"time"

	"github.com/gin-gonic/gin"
	"github.com/gorilla/websocket"

	"vanta-browser/server/internal/auth"
	"vanta-browser/server/internal/httpx"
)

type Gateway struct {
	hub                   *Hub
	verify                auth.VerifyFunc
	ownsScope             func(context.Context, string, string) (bool, error)
	pingEvery, pongWithin time.Duration
}

const writeWithin = 3 * time.Second
const checkWithin = 2 * time.Second

func NewGateway(hub *Hub, verify auth.VerifyFunc, ownsScope func(context.Context, string, string) (bool, error)) *Gateway {
	return &Gateway{hub: hub, verify: verify, ownsScope: ownsScope, pingEvery: 25 * time.Second, pongWithin: 10 * time.Second}
}

// Handle runs only after the same authentication middleware as other API routes.
func (g *Gateway) Handle(c *gin.Context) {
	request := c.Request
	if request.TLS == nil || request.TLS.Version < tls.VersionTLS13 || !websocket.IsWebSocketUpgrade(request) {
		httpx.Fail(c, httpx.Invalid)
		return
	}
	principal := httpx.Principal(c)
	if !principal.ExpiresAt.After(time.Now()) || !auth.ValidID(principal.DeviceID) {
		httpx.Fail(c, httpx.Unauthorized)
		return
	}
	ctx := request.Context()
	sub := g.hub.subscribe(principal)
	defer g.hub.unsubscribe(sub)
	if _, stopped := sub.stopped(); stopped {
		httpx.Fail(c, &httpx.Fault{Status: 503, Code: "unavailable", Message: "WebSocket gateway unavailable"})
		return
	}
	_, token, _ := strings.Cut(request.Header.Get("Authorization"), " ")
	// Register first, then recheck. A revocation between middleware and
	// registration would otherwise leave a newly upgraded connection open.
	check, cancel := context.WithTimeout(ctx, checkWithin)
	_, err := g.verify(check, token)
	cancel()
	if err != nil {
		httpx.Fail(c, httpx.AuthError(c, err))
		return
	}
	upgrader := websocket.Upgrader{
		HandshakeTimeout: writeWithin,
		Error: func(_ http.ResponseWriter, _ *http.Request, status int, err error) {
			switch status {
			case http.StatusForbidden:
				httpx.Fail(c, &httpx.Fault{Status: 403, Code: "forbidden", Message: "WebSocket origin forbidden"})
			case http.StatusBadRequest:
				httpx.Fail(c, httpx.Invalid)
			default:
				httpx.Fail(c, err)
			}
		},
	}
	socket, err := upgrader.Upgrade(c.Writer, request, http.Header{"Cache-Control": {"no-store"}})
	if err != nil {
		return
	}
	defer socket.Close()
	cause := g.serve(ctx, socket, token, sub)
	sendClose(socket, cause, sub.principal.SessionID)
}

func (g *Gateway) serve(ctx context.Context, socket *websocket.Conn, token string, sub *subscriber) closeCause {
	pongs := make(chan string, 1)
	socket.SetPongHandler(func(data string) error {
		select {
		case pongs <- data:
		default:
		}
		return nil
	})
	reading := make(chan closeCause, 1)
	go func() {
		socket.SetReadLimit(1024)
		if _, _, err := socket.NextReader(); err == nil {
			reading <- closeUnexpectedData
			return
		}
		reading <- closeNormal
	}()

	heartbeat := time.NewTicker(g.pingEvery)
	defer heartbeat.Stop()
	expires := time.NewTimer(time.Until(sub.principal.ExpiresAt))
	defer expires.Stop()
	pongTimer := time.NewTimer(time.Hour)
	pongTimer.Stop()
	defer pongTimer.Stop()
	var pongDeadline <-chan time.Time
	var pingData string
	for {
		if cause, stopped := sub.stopped(); stopped {
			return cause
		}
		select {
		case <-ctx.Done():
			return closeNormal
		case <-sub.done:
			return sub.cause
		case cause := <-reading:
			return cause
		case <-expires.C:
			return closeExpired
		case <-heartbeat.C:
			if cause := g.sessionStatus(ctx, token); cause != closeNormal {
				return cause
			}
			if pongDeadline != nil {
				continue
			}
			pingData = strconv.FormatInt(time.Now().UnixNano(), 10)
			if err := socket.WriteControl(websocket.PingMessage, []byte(pingData), time.Now().Add(writeWithin)); err != nil {
				return closeUnavailable
			}
			pongTimer.Reset(g.pongWithin)
			pongDeadline = pongTimer.C
		case pong := <-pongs:
			if pongDeadline != nil && pong == pingData {
				pongTimer.Stop()
				pongDeadline = nil
			}
		case <-pongDeadline:
			return closeUnavailable
		case event := <-sub.events:
			check, cancel := context.WithTimeout(ctx, checkWithin)
			_, verifyErr := g.verify(check, token)
			var allowed bool
			var scopeErr error
			if verifyErr == nil {
				allowed, scopeErr = g.ownsScope(check, sub.principal.UserID, event.ScopeID)
			}
			cancel()
			if cause, stopped := sub.stopped(); stopped {
				return cause
			}
			if verifyErr != nil {
				return authClose(verifyErr)
			}
			if scopeErr != nil {
				return closeUnavailable
			}
			if !sub.principal.ExpiresAt.After(time.Now()) {
				return closeExpired
			}
			if allowed && writeJSON(socket, event) != nil {
				return closeUnavailable
			}
		}
	}
}

func (g *Gateway) sessionStatus(ctx context.Context, token string) closeCause {
	check, cancel := context.WithTimeout(ctx, checkWithin)
	defer cancel()
	_, err := g.verify(check, token)
	if err == nil {
		return closeNormal
	}
	return authClose(err)
}

func authClose(err error) closeCause {
	switch {
	case errors.Is(err, auth.ErrRefreshTokenRevoked), errors.Is(err, auth.ErrForbidden):
		return closeRevoked
	case errors.Is(err, auth.ErrUnauthorized):
		return closeExpired
	default:
		return closeUnavailable
	}
}

func writeJSON(socket *websocket.Conn, value any) error {
	if err := socket.SetWriteDeadline(time.Now().Add(writeWithin)); err != nil {
		return err
	}
	return socket.WriteJSON(value)
}

func sendClose(socket *websocket.Conn, cause closeCause, sessionID string) {
	var code int
	var message string
	switch cause {
	case closeRevoked:
		_ = writeJSON(socket, struct {
			Event     string `json:"event"`
			SessionID string `json:"session_id"`
		}{"session_revoked", sessionID})
		code, message = websocket.ClosePolicyViolation, "session revoked"
	case closeExpired:
		code, message = websocket.ClosePolicyViolation, "access token expired"
	case closeUnexpectedData:
		code, message = websocket.ClosePolicyViolation, "client data frames are unsupported"
	case closeSlow:
		code, message = websocket.CloseTryAgainLater, "slow consumer"
	case closeUnavailable:
		code, message = websocket.CloseTryAgainLater, "gateway unavailable"
	default:
		code = websocket.CloseNormalClosure
	}
	_ = socket.WriteControl(websocket.CloseMessage, websocket.FormatCloseMessage(code, message), time.Now().Add(writeWithin))
}
