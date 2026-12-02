package crx

import (
	"bytes"
	"crypto"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"crypto/rsa"
	"encoding/binary"
	"errors"
	"testing"

	"vanta-browser/server/internal/extension"
	"vanta-browser/server/internal/extension/internal/crxfixture"
)

const goodManifest = `{"name":"Fixture","manifest_version":3,"version":"2.12.3"}`

func TestCRX3DeveloperProofsAndSignedArchive(t *testing.T) {
	rsaKey, err := rsa.GenerateKey(rand.Reader, 2048)
	if err != nil {
		t.Fatal(err)
	}
	ecKey, err := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	if err != nil {
		t.Fatal(err)
	}
	for _, signingKey := range []crypto.Signer{rsaKey, ecKey} {
		raw, expected := crxfixture.Create(t, signingKey, goodManifest)
		id, version, err := Verify(bytes.NewReader(raw), int64(len(raw)))
		if err != nil || id != expected || version != "2.12.3" {
			t.Fatal("a valid RSA or ECDSA signature was rejected")
		}
		corrupt := bytes.Clone(raw)
		corrupt[len(corrupt)-3] ^= 1
		if _, _, err := Verify(bytes.NewReader(corrupt), int64(len(corrupt))); !errors.Is(err, extension.ErrInvalid) {
			t.Fatal("archive tampering was accepted")
		}
		corrupt = bytes.Clone(raw)
		binary.LittleEndian.PutUint32(corrupt[8:12], 0xffffffff)
		if _, _, err := Verify(bytes.NewReader(corrupt), int64(len(corrupt))); !errors.Is(err, extension.ErrInvalid) {
			t.Fatal("invalid CRX header length was accepted")
		}
	}
}

func TestSignedInvalidManifestRejected(t *testing.T) {
	key, err := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	if err != nil {
		t.Fatal(err)
	}
	for _, manifest := range []string{
		`{"name":"Fixture","manifest_version":3,"version":"1.01"}`,
		`{"name":"Fixture","manifest_version":3,"version":"1.65536"}`,
		`{"name":"Fixture","manifest_version":3,"version":"0.0"}`,
		`{"name":"Fixture","manifest_version":3,"version":"1.2.3.4.5"}`,
		`{"name":"Fixture","manifest_version":2,"version":"1.0"}`,
		`{"name":"Fixture","manifest_version":3,"Version":"1.0"}`,
	} {
		raw, _ := crxfixture.Create(t, key, manifest)
		if _, _, err := Verify(bytes.NewReader(raw), int64(len(raw))); !errors.Is(err, extension.ErrInvalid) {
			t.Fatal("an invalid signed manifest was accepted")
		}
	}
}
