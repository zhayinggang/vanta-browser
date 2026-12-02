package crypt

import (
	"context"
	"crypto/aes"
	"crypto/cipher"
	"crypto/rand"
	"encoding/json"
	"strings"

	"vanta-browser/server/internal/profile"
	"vanta-browser/server/internal/profile/repo"
)

const dataKeySize = 32

// KeyProvider supplies a fresh AES-256 data key and its KMS-wrapped copy.
// Callers own the plaintext buffers and discard them after each operation.
type KeyProvider interface {
	GenerateDataKey(context.Context) (keyID string, plaintext, wrapped []byte, err error)
	UnwrapDataKey(ctx context.Context, keyID string, wrapped []byte) ([]byte, error)
}

type Cipher struct{ keys KeyProvider }

func NewCipher(keys KeyProvider) Cipher { return Cipher{keys: keys} }

func (c Cipher) Encrypt(ctx context.Context, userID, profileID string, proxy *profile.Proxy) (*repo.Envelope, error) {
	if proxy == nil {
		return nil, nil
	}
	if c.keys == nil {
		return nil, profile.ErrUnavailable
	}
	keyID, key, wrapped, err := c.keys.GenerateDataKey(ctx)
	defer clear(key)
	if err != nil || keyID == "" || len(wrapped) == 0 {
		return nil, profile.ErrUnavailable
	}
	gcm, err := dataCipher(key)
	if err != nil {
		return nil, err
	}
	plaintext, err := json.Marshal(proxy)
	if err != nil {
		return nil, profile.ErrUnavailable
	}
	defer clear(plaintext)
	nonce := make([]byte, gcm.NonceSize())
	if _, err := rand.Read(nonce); err != nil {
		return nil, profile.ErrUnavailable
	}
	ciphertext := gcm.Seal(nil, nonce, plaintext, associatedData(userID, profileID))
	return &repo.Envelope{KeyID: keyID, Nonce: nonce, WrappedDEK: wrapped, Ciphertext: ciphertext}, nil
}

func (c Cipher) Decrypt(ctx context.Context, userID, profileID string, envelope *repo.Envelope) (*profile.Proxy, error) {
	if envelope == nil {
		return nil, nil
	}
	if c.keys == nil || envelope.KeyID == "" || len(envelope.WrappedDEK) == 0 || len(envelope.Nonce) != 12 {
		return nil, profile.ErrUnavailable
	}
	key, err := c.keys.UnwrapDataKey(ctx, envelope.KeyID, envelope.WrappedDEK)
	defer clear(key)
	if err != nil {
		return nil, profile.ErrUnavailable
	}
	gcm, err := dataCipher(key)
	if err != nil {
		return nil, err
	}
	plaintext, err := gcm.Open(nil, envelope.Nonce, envelope.Ciphertext, associatedData(userID, profileID))
	if err != nil {
		return nil, profile.ErrUnavailable
	}
	defer clear(plaintext)
	var proxy *profile.Proxy
	if err := json.Unmarshal(plaintext, &proxy); err != nil || proxy == nil {
		return nil, profile.ErrUnavailable
	}
	return proxy, nil
}

func dataCipher(key []byte) (cipher.AEAD, error) {
	if len(key) != dataKeySize {
		return nil, profile.ErrUnavailable
	}
	block, err := aes.NewCipher(key)
	if err != nil {
		return nil, profile.ErrUnavailable
	}
	gcm, err := cipher.NewGCM(block)
	if err != nil {
		return nil, profile.ErrUnavailable
	}
	return gcm, nil
}

func associatedData(userID, profileID string) []byte {
	return []byte("vanta:profile-proxy:v1\x00" + strings.ToLower(userID) + "\x00" + strings.ToLower(profileID))
}
