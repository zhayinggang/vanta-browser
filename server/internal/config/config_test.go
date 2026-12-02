package config

import (
	"encoding/base64"
	"strings"
	"testing"
)

func TestLoadTLSAndListener(t *testing.T) {
	t.Setenv("VANTA_LISTEN", "")
	t.Setenv("VANTA_TLS_CERT", "cert.pem")
	t.Setenv("VANTA_TLS_KEY", "key.pem")
	c, err := Load()
	if err != nil || c.ListenAddr != "127.0.0.1:8443" {
		t.Fatalf("default listener: %v %v", c.ListenAddr, err)
	}
	for _, addr := range []string{"missing-port", "localhost:bad", "localhost:65536"} {
		t.Setenv("VANTA_LISTEN", addr)
		if _, err := Load(); err == nil {
			t.Errorf("accepted listener %q", addr)
		}
	}
	t.Setenv("VANTA_LISTEN", "[::1]:8443")
	t.Setenv("VANTA_TLS_KEY", "")
	if _, err := Load(); err == nil {
		t.Error("accepted missing TLS key")
	}
}

func TestAuthConfiguration(t *testing.T) {
	t.Setenv("VANTA_TLS_CERT", "cert.pem")
	t.Setenv("VANTA_TLS_KEY", "key.pem")
	t.Setenv("VANTA_LISTEN", "")
	t.Setenv("VANTA_DATABASE_URL", "postgres://localhost/vanta")
	t.Setenv("VANTA_REDIS_ADDR", "localhost:6379")
	t.Setenv("VANTA_OTP_HMAC_KEY", base64.StdEncoding.EncodeToString(make([]byte, 32)))
	seed := [32]byte{1}
	t.Setenv("VANTA_JWT_ED25519_SEED", base64.StdEncoding.EncodeToString(seed[:]))
	t.Setenv("VANTA_JWT_ISSUER", "https://issuer.example.test")
	t.Setenv("VANTA_JWT_AUDIENCE", "vanta-api")
	t.Setenv("VANTA_OTP_GATEWAY_URL", "https://otp.example.test/deliver")
	t.Setenv("VANTA_OTP_GATEWAY_TOKEN", "fixture-only")
	cfg, err := Load()
	if err != nil || cfg.Auth == nil || cfg.Auth.SigningSeed != seed || cfg.Auth.Audience != "vanta-api" {
		t.Fatal("valid authentication configuration failed")
	}
	const secret = "private-configuration-marker"
	for _, tc := range []struct{ key, value string }{
		{"VANTA_JWT_ED25519_SEED", secret},
		{"VANTA_JWT_AUDIENCE", ""},
		{"VANTA_OTP_GATEWAY_TOKEN", secret + "\ninvalid"},
		{"VANTA_OTP_GATEWAY_URL", "http://otp.example.test/" + secret},
		{"VANTA_OTP_GATEWAY_URL", "https://user:" + secret + "@otp.example.test/"},
		{"VANTA_OTP_GATEWAY_URL", "https://otp.example.test/?token=" + secret},
	} {
		t.Run(tc.key, func(t *testing.T) {
			t.Setenv(tc.key, tc.value)
			if _, err := Load(); err == nil || strings.Contains(err.Error(), secret) {
				t.Fatal("expected sanitized authentication configuration error")
			}
		})
	}
}

func TestProxyVaultConfigurationRequiresAuthenticationAndCompleteSettings(t *testing.T) {
	t.Setenv("VANTA_TLS_CERT", "cert.pem")
	t.Setenv("VANTA_TLS_KEY", "key.pem")
	t.Setenv("VANTA_DATABASE_URL", "postgres://localhost/vanta")
	t.Setenv("VANTA_REDIS_ADDR", "localhost:6379")
	key := base64.StdEncoding.EncodeToString(make([]byte, 32))
	t.Setenv("VANTA_OTP_HMAC_KEY", key)
	t.Setenv("VANTA_JWT_ED25519_SEED", key)
	t.Setenv("VANTA_JWT_ISSUER", "https://issuer.example.test")
	t.Setenv("VANTA_JWT_AUDIENCE", "vanta-api")
	t.Setenv("VANTA_PROXY_VAULT_ADDR", "https://vault.example.test")
	t.Setenv("VANTA_PROXY_VAULT_KEY", "profiles")
	t.Setenv("VANTA_PROXY_VAULT_TOKEN", "")
	if _, err := Load(); err == nil {
		t.Fatal("accepted proxy key provider without a token")
	}
	t.Setenv("VANTA_PROXY_VAULT_TOKEN", "fixture-token")
	c, err := Load()
	if err != nil || c.ProxyVault == nil || c.ProxyVault.Key != "profiles" {
		t.Fatal("complete proxy key provider configuration was not loaded")
	}
	t.Setenv("VANTA_JWT_ED25519_SEED", "")
	t.Setenv("VANTA_JWT_ISSUER", "")
	t.Setenv("VANTA_JWT_AUDIENCE", "")
	if _, err := Load(); err == nil {
		t.Fatal("accepted key provider without authenticated routes")
	}
}

func TestObjectStorageConfiguration(t *testing.T) {
	key := base64.StdEncoding.EncodeToString(make([]byte, 32))
	for name, value := range map[string]string{
		"VANTA_TLS_CERT": "cert.pem", "VANTA_TLS_KEY": "key.pem", "VANTA_DATABASE_URL": "postgres://localhost/vanta",
		"VANTA_REDIS_ADDR": "localhost:6379", "VANTA_OTP_HMAC_KEY": key, "VANTA_JWT_ED25519_SEED": key,
		"VANTA_JWT_ISSUER": "https://issuer.example.test", "VANTA_JWT_AUDIENCE": "vanta-api",
		"VANTA_OBJECT_BUCKET": "vanta-fixture", "VANTA_OBJECT_REGION": "us-east-1", "VANTA_OBJECT_PROVIDER": "",
		"VANTA_OBJECT_ACCESS_KEY_ID": "fixture-key", "VANTA_OBJECT_SECRET_ACCESS_KEY": "",
		"VANTA_EXTENSION_CATALOG_URL": "https://catalog.example.test/packages",
	} {
		t.Setenv(name, value)
	}
	if _, err := Load(); err == nil {
		t.Fatal("accepted a partial object store configuration")
	}
	t.Setenv("VANTA_OBJECT_SECRET_ACCESS_KEY", "fixture-secret")
	defaults, err := Load()
	if err != nil || defaults.ObjectStore == nil || defaults.ObjectStore.Provider != "s3" {
		t.Fatal("object storage did not default to S3")
	}
	t.Setenv("VANTA_OBJECT_PROVIDER", "oss")
	specific, err := Load()
	if err != nil || specific.ObjectStore == nil || specific.ObjectStore.Provider != "oss" ||
		specific.ExtensionCatalogURL != "https://catalog.example.test/packages" {
		t.Fatal("OSS and the configured HTTPS catalog were not loaded")
	}
}
