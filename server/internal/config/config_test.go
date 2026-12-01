package config

import "testing"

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
