package main

import (
	"encoding/base64"
	"net/http/httptest"
	"os"
	"strings"
	"testing"

	"vanta-browser/server/internal/config"
	"vanta-browser/server/internal/router"
)

func TestConfigureRegistrationRoute(t *testing.T) {
	t.Setenv("VANTA_TLS_CERT", "cert.pem")
	t.Setenv("VANTA_TLS_KEY", "key.pem")
	t.Setenv("VANTA_LISTEN", "")
	t.Setenv("VANTA_DATABASE_URL", "postgres://localhost/vanta")
	t.Setenv("VANTA_REDIS_ADDR", "localhost:6379")
	t.Setenv("VANTA_OTP_HMAC_KEY", base64.StdEncoding.EncodeToString(make([]byte, 32)))
	for _, enabled := range []bool{true, false} {
		if !enabled {
			if err := os.Unsetenv("VANTA_OTP_HMAC_KEY"); err != nil {
				t.Fatal(err)
			}
		}
		cfg, err := config.Load()
		if err != nil {
			t.Fatal(err)
		}
		services, closeStores, err := configureServices(t.Context(), cfg)
		if err != nil {
			t.Fatal(err)
		}
		t.Cleanup(closeStores)
		r := router.New(services)
		for _, path := range []string{"register", "otp", "login"} {
			w := httptest.NewRecorder()
			// An invalid target exercises the configured service without opening a connection.
			r.ServeHTTP(w, httptest.NewRequest("POST", "/api/v1/auth/"+path, strings.NewReader(`{"target":"invalid","code":"012345"}`)))
			want := 501
			if enabled && path == "register" {
				want = 400
			}
			if w.Code != want {
				t.Errorf("enabled=%v, %s returned %d, want %d", enabled, path, w.Code, want)
			}
		}
	}
}

func TestRegistrationConfigurationErrorsHideCredentials(t *testing.T) {
	const marker = "private-configuration-marker"
	t.Setenv("VANTA_TLS_CERT", "cert.pem")
	t.Setenv("VANTA_TLS_KEY", "key.pem")
	t.Setenv("VANTA_LISTEN", "")
	validKey := base64.StdEncoding.EncodeToString(make([]byte, 32))
	for _, tc := range []struct{ key, db, cache string }{
		{marker, "postgres://localhost/vanta", "localhost:6379"},
		{validKey, "", "localhost:6379"},
		{validKey, "postgres://localhost/vanta", ""},
		{validKey, "postgres://user:" + marker + "@localhost:bad/db", "localhost:6379"},
		{validKey, "postgres://localhost/vanta", "rediss://user:" + marker + "@localhost:bad"},
	} {
		t.Setenv("VANTA_OTP_HMAC_KEY", tc.key)
		t.Setenv("VANTA_DATABASE_URL", tc.db)
		t.Setenv("VANTA_REDIS_ADDR", tc.cache)
		cfg, err := config.Load()
		if err == nil {
			var closeStores func()
			_, closeStores, err = configureServices(t.Context(), cfg)
			if closeStores != nil {
				closeStores()
			}
		}
		if err == nil || strings.Contains(err.Error(), marker) {
			t.Fatal("expected a sanitized configuration error")
		}
	}
}

func TestConfigureAuthRoutes(t *testing.T) {
	cfg := config.Config{
		DatabaseURL: "postgres://localhost/vanta", RedisAddr: "localhost:6379",
		RegistrationKey: &[32]byte{1}, Auth: &config.AuthConfig{
			SigningSeed: [32]byte{1}, Issuer: "https://issuer.example.test", Audience: "vanta-api",
		},
	}
	services, cleanup, err := configureServices(t.Context(), cfg)
	if err != nil {
		t.Fatal("authentication configuration failed")
	}
	t.Cleanup(cleanup)
	h := router.New(services)
	for _, tc := range []struct {
		path, body string
		status     int
	}{
		{"otp", `{"target":"invalid","purpose":"login"}`, 400},
		{"otp", `{"target":"reader@example.test","purpose":"login"}`, 503},
		{"login", `{}`, 400},
		{"refresh", `{"refresh_token":"malformed"}`, 401},
	} {
		w := httptest.NewRecorder()
		h.ServeHTTP(w, httptest.NewRequest("POST", "/api/v1/auth/"+tc.path, strings.NewReader(tc.body)))
		if w.Code != tc.status {
			t.Errorf("%s: got status %d, want %d", tc.path, w.Code, tc.status)
		}
	}
	w := httptest.NewRecorder()
	req := httptest.NewRequest("GET", "/api/v1/profiles", nil)
	req.Header.Set("Authorization", "Bearer malformed")
	h.ServeHTTP(w, req)
	if services.Verify == nil || services.Profiles == nil || services.Bookmarks == nil ||
		services.WebSocket == nil || services.Extensions == nil || w.Code != 401 {
		t.Fatal("authenticated API services were not wired")
	}
}

func TestInvalidExtensionStorageConfigurationIsSanitized(t *testing.T) {
	const secret = "fixture-private-secret"
	cfg := config.Config{
		RegistrationKey: &[32]byte{1},
		ObjectBucket:    "test-fixture",
		ObjectStore: &config.ObjectStoreConfig{
			Provider: "s3", Region: "us-east-1", AccessKeyID: "fixture",
			Endpoint: "https://user:" + secret + "@objects.example.test", SecretKey: secret,
		},
	}
	if _, _, err := configureServices(t.Context(), cfg); err == nil || strings.Contains(err.Error(), secret) {
		t.Fatal("expected sanitized object storage configuration error")
	}
}

func TestInvalidProfileKeyProviderConfiguration(t *testing.T) {
	const marker = "fixture-private-token"
	cfg := config.Config{
		RegistrationKey: &[32]byte{1},
		ProxyVault:      &config.VaultConfig{Address: "http://vault.example.test", Key: "profiles", Token: marker},
	}
	if _, _, err := configureServices(t.Context(), cfg); err == nil || strings.Contains(err.Error(), marker) {
		t.Fatal("expected sanitized HTTPS-only Vault configuration error")
	}
}
