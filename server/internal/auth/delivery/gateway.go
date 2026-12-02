package delivery

import (
	"bytes"
	"context"
	"encoding/json"
	"net/http"
	"time"

	"vanta-browser/server/internal/auth"
)

// Gateway forwards OTP delivery to the deployment's authenticated mail/SMS
// gateway. The endpoint and bearer credential are supplied by configuration.
type Gateway struct {
	endpoint, token string
	client          http.Client
}

func NewGateway(endpoint, token string) *Gateway {
	return &Gateway{endpoint: endpoint, token: token, client: http.Client{
		Timeout:       5 * time.Second,
		CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse },
	}}
}

func (g *Gateway) Send(ctx context.Context, message auth.OTPMessage) error {
	body, err := json.Marshal(message)
	if err != nil {
		return auth.ErrUnavailable
	}
	req, err := http.NewRequestWithContext(ctx, http.MethodPost, g.endpoint, bytes.NewReader(body))
	if err != nil || req.URL.Scheme != "https" {
		return auth.ErrUnavailable
	}
	req.Header.Set("Authorization", "Bearer "+g.token)
	req.Header.Set("Content-Type", "application/json")
	res, err := g.client.Do(req)
	if err != nil {
		return auth.ErrUnavailable
	}
	defer res.Body.Close()
	if res.StatusCode < 200 || res.StatusCode >= 300 {
		return auth.ErrUnavailable
	}
	return nil
}
