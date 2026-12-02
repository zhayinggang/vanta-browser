package handler_test

import (
	"context"
	"encoding/json"
	"errors"
	"net/http/httptest"
	"strings"
	"testing"

	"vanta-browser/server/internal/auth"
	"vanta-browser/server/internal/httpx"
	"vanta-browser/server/internal/router"
)

type registrarFunc func(context.Context, auth.Register) (auth.AccountID, error)

func (f registrarFunc) Register(ctx context.Context, in auth.Register) (auth.AccountID, error) {
	return f(ctx, in)
}

func TestRegistrationHTTPContract(t *testing.T) {
	const valid = `{"target":"reader@example.test","code":"012345"}`
	const sensitive = "private-adapter-error"
	for _, tc := range []struct {
		name, body string
		err        error
		status     int
		code       string
		invoked    bool
	}{
		{"created", valid, nil, 201, "", true},
		{"invalid proof", valid, auth.ErrInvalidRegistration, 400, "invalid_argument", true},
		{"duplicate", valid, auth.ErrAccountExists, 409, "already_exists", true},
		{"unavailable", valid, auth.ErrUnavailable, 503, "unavailable", true},
		{"internal", valid, errors.New(sensitive), 500, "internal", true},
		{"empty password", `{"target":"reader@example.test","code":"012345","password":""}`, nil, 400, "invalid_argument", false},
		{"null password", `{"target":"reader@example.test","code":"012345","password":null}`, nil, 400, "invalid_argument", false},
		{"short password", `{"target":"reader@example.test","code":"012345","password":"short"}`, nil, 400, "invalid_argument", false},
		{"numeric code", `{"target":"reader@example.test","code":123456}`, nil, 400, "invalid_argument", false},
		{"missing target", `{"code":"012345"}`, nil, 400, "invalid_argument", false},
		{"unexpected field", `{"target":"reader@example.test","code":"012345","role":"admin"}`, nil, 400, "invalid_argument", false},
		{"trailing document", valid + " {}", nil, 400, "invalid_argument", false},
	} {
		t.Run(tc.name, func(t *testing.T) {
			var invoked bool
			h := router.New(router.Services{Registration: registrarFunc(func(_ context.Context, in auth.Register) (auth.AccountID, error) {
				invoked = true
				if in.Code != "012345" || in.Target != "reader@example.test" {
					t.Fatal("binding changed the credentials")
				}
				return auth.AccountID{ID: "93b27574-9d13-4624-9147-15d796190503"}, tc.err
			})})
			w := httptest.NewRecorder()
			h.ServeHTTP(w, httptest.NewRequest("POST", "/api/v1/auth/register", strings.NewReader(tc.body)))
			if w.Code != tc.status || invoked != tc.invoked || w.Header().Get("Cache-Control") != "no-store" {
				t.Fatalf("status %d, service called %t", w.Code, invoked)
			}
			body := w.Body.String()
			if strings.Contains(body, sensitive) || strings.Contains(body, "012345") || strings.Contains(body, "reader@") {
				t.Fatal("response exposed sensitive input")
			}
			if tc.status == 201 {
				var result map[string]string
				if json.Unmarshal(w.Body.Bytes(), &result) != nil || len(result) != 1 || result["id"] != "93b27574-9d13-4624-9147-15d796190503" {
					t.Fatal("wrong success response")
				}
			} else {
				var fault httpx.Fault
				if json.Unmarshal(w.Body.Bytes(), &fault) != nil || fault.Code != tc.code || fault.Message == "" {
					t.Fatal("wrong error response")
				}
			}
		})
	}
}
