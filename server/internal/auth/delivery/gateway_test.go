package delivery

import (
	"encoding/json"
	"errors"
	"net/http"
	"net/http/httptest"
	"sync/atomic"
	"testing"

	"vanta-browser/server/internal/auth"
)

func TestGatewayDeliversBothChannelsAndDoesNotFollowRedirects(t *testing.T) {
	var redirected atomic.Bool
	var delivered atomic.Int32
	mux := http.NewServeMux()
	mux.HandleFunc("/deliver", func(w http.ResponseWriter, r *http.Request) {
		var msg auth.OTPMessage
		if r.Method != http.MethodPost || r.Header.Get("Authorization") != "Bearer fixture-only" ||
			r.Header.Get("Content-Type") != "application/json" || json.NewDecoder(r.Body).Decode(&msg) != nil {
			t.Error("invalid delivery request")
			w.WriteHeader(http.StatusBadRequest)
			return
		}
		if msg.IssuanceID != "fixture" || msg.Purpose != auth.PurposeLogin || msg.Code != "012345" ||
			!(msg.Channel == "email" && msg.Target == "reader@example.test" || msg.Channel == "sms" && msg.Target == "+12025550123") {
			t.Error("delivery payload was not preserved")
		}
		delivered.Add(1)
		w.WriteHeader(http.StatusAccepted)
	})
	mux.HandleFunc("/redirect", func(w http.ResponseWriter, r *http.Request) {
		http.Redirect(w, r, "/unexpected", http.StatusTemporaryRedirect)
	})
	mux.HandleFunc("/unexpected", func(w http.ResponseWriter, _ *http.Request) {
		redirected.Store(true)
		w.WriteHeader(http.StatusOK)
	})
	server := httptest.NewTLSServer(mux)
	t.Cleanup(server.Close)
	gateway := NewGateway(server.URL+"/deliver", "fixture-only")
	gateway.client.Transport = server.Client().Transport
	for _, sample := range []struct{ channel, target string }{
		{"email", "reader@example.test"}, {"sms", "+12025550123"},
	} {
		msg := auth.OTPMessage{Channel: sample.channel, Target: sample.target, IssuanceID: "fixture", Purpose: auth.PurposeLogin, Code: "012345"}
		if err := gateway.Send(t.Context(), msg); err != nil {
			t.Fatal("delivery through the test gateway failed")
		}
	}
	gateway.endpoint = server.URL + "/redirect"
	if err := gateway.Send(t.Context(), auth.OTPMessage{}); !errors.Is(err, auth.ErrUnavailable) || redirected.Load() {
		t.Fatal("delivery unexpectedly followed a redirect")
	}
	if delivered.Load() != 2 {
		t.Fatal("did not receive one request per channel")
	}
	plaintext := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		redirected.Store(true)
		w.WriteHeader(http.StatusOK)
	}))
	t.Cleanup(plaintext.Close)
	gateway.endpoint = plaintext.URL
	if err := gateway.Send(t.Context(), auth.OTPMessage{}); err != auth.ErrUnavailable || redirected.Load() {
		t.Fatal("insecure delivery was not rejected with a sanitized error")
	}
}
