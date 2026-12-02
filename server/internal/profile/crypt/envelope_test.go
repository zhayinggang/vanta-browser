package crypt

import (
	"bytes"
	"context"
	"crypto/rand"
	"errors"
	"testing"

	"vanta-browser/server/internal/profile"
)

type fixtureKeys struct{ master [32]byte }

func (k fixtureKeys) GenerateDataKey(_ context.Context) (string, []byte, []byte, error) {
	dek := make([]byte, dataKeySize)
	rand.Read(dek)
	gcm, _ := dataCipher(k.master[:])
	nonce := make([]byte, gcm.NonceSize())
	rand.Read(nonce)
	return "fixture-key", dek, gcm.Seal(nonce, nonce, dek, nil), nil
}

func (k fixtureKeys) UnwrapDataKey(_ context.Context, id string, wrapped []byte) ([]byte, error) {
	gcm, _ := dataCipher(k.master[:])
	if id != "fixture-key" || len(wrapped) < gcm.NonceSize() {
		return nil, errors.New("fixture provider detail")
	}
	return gcm.Open(nil, wrapped[:gcm.NonceSize()], wrapped[gcm.NonceSize():], nil)
}

func TestProxyEnvelopeIsFreshAndBoundToTheOwnerAndProfile(t *testing.T) {
	c := NewCipher(fixtureKeys{master: [32]byte{84}})
	ctx := t.Context()
	proxy := &profile.Proxy{Host: "proxy.example.test", Scheme: "https", Port: 8443,
		Username: "fixture-username", Password: "fixture-password"}
	e, err := c.Encrypt(ctx, "owner", "profile", proxy)
	if err != nil {
		t.Fatal(err)
	}
	second, err := c.Encrypt(ctx, "owner", "profile", proxy)
	if err != nil {
		t.Fatal(err)
	}
	if len(e.Nonce) != 12 || bytes.Equal(e.Nonce, second.Nonce) ||
		bytes.Equal(e.WrappedDEK, second.WrappedDEK) || bytes.Equal(e.Ciphertext, second.Ciphertext) ||
		bytes.Contains(e.Ciphertext, []byte(proxy.Password)) {
		t.Fatal("envelope lacks fresh AES-GCM material")
	}
	opened, err := c.Decrypt(ctx, "owner", "profile", e)
	if err != nil || *opened != *proxy {
		t.Fatal("proxy did not decrypt intact")
	}
	for _, boundary := range []struct{ user, id string }{{"foreign", "profile"}, {"owner", "foreign"}} {
		opened, err := c.Decrypt(ctx, boundary.user, boundary.id, e)
		if opened != nil || !errors.Is(err, profile.ErrUnavailable) {
			t.Fatal("envelope opened for a different owner or profile")
		}
	}
	e.Ciphertext[0] ^= 1
	if opened, err := c.Decrypt(ctx, "owner", "profile", e); opened != nil || !errors.Is(err, profile.ErrUnavailable) {
		t.Fatal("tampered proxy was accepted")
	}
}

func TestProxyNeverFallsBackToPlaintext(t *testing.T) {
	c := NewCipher(nil)
	if e, err := c.Encrypt(t.Context(), "owner", "profile", nil); err != nil || e != nil {
		t.Fatal("proxy-free configuration should not need a KMS")
	}
	if e, err := c.Encrypt(t.Context(), "owner", "profile", &profile.Proxy{}); !errors.Is(err, profile.ErrUnavailable) || e != nil {
		t.Fatal("nonempty proxy should fail closed without a KMS")
	}
}
