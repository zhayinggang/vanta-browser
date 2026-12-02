package crypt

import (
	"encoding/json"
	"errors"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"

	"vanta-browser/server/internal/profile"
)

func TestTransitDataKeyAndDecrypt(t *testing.T) {
	key := []byte(strings.Repeat("k", dataKeySize))
	srv := httptest.NewTLSServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method != "POST" || r.Header.Get("X-Vault-Token") != "fixture-token" {
			t.Error("invalid Transit request")
			w.WriteHeader(http.StatusUnauthorized)
			return
		}
		var body struct {
			Bits       int    `json:"bits"`
			Ciphertext string `json:"ciphertext"`
		}
		if json.NewDecoder(r.Body).Decode(&body) != nil {
			t.Error("could not read Transit request")
			w.WriteHeader(http.StatusBadRequest)
			return
		}
		switch r.URL.Path {
		case "/v1/transit/datakey/plaintext/vanta-test":
			if body.Bits != 256 || body.Ciphertext != "" {
				t.Error("invalid AES-256 data key request")
			}
		case "/v1/transit/decrypt/vanta-test":
			if body.Ciphertext != "vault:v2:fixture" {
				t.Error("invalid wrapped data key")
			}
		default:
			http.Error(w, "fixture-token, provider diagnostic", http.StatusForbidden)
			return
		}
		_ = json.NewEncoder(w).Encode(map[string]any{"data": map[string]any{
			"plaintext": key, "ciphertext": "vault:v2:fixture",
		}})
	}))
	defer srv.Close()
	provider, err := NewTransit(srv.URL+"/", "fixture-token", "vanta-test")
	if err != nil {
		t.Fatal(err)
	}
	provider.client.Transport = srv.Client().Transport
	id, plaintext, wrapped, err := provider.GenerateDataKey(t.Context())
	if err != nil || id != "vanta-test" || string(plaintext) != string(key) || string(wrapped) != "vault:v2:fixture" {
		t.Fatal("data key response was not decoded correctly")
	}
	opened, err := provider.UnwrapDataKey(t.Context(), id, wrapped)
	if err != nil || string(opened) != string(key) {
		t.Fatal("wrapped data key was not decrypted")
	}
	if _, err := provider.UnwrapDataKey(t.Context(), "unknown", wrapped); !errors.Is(err, profile.ErrUnavailable) {
		t.Fatal("provider error escaped the sanitized boundary")
	}
}
