package crxfixture

import (
	"archive/zip"
	"bytes"
	"crypto"
	"crypto/rand"
	"crypto/rsa"
	"crypto/sha256"
	"crypto/x509"
	"encoding/binary"
	"testing"

	"google.golang.org/protobuf/encoding/protowire"
)

func Create(t testing.TB, key crypto.Signer, manifest string) ([]byte, string) {
	t.Helper()
	var archive bytes.Buffer
	writer := zip.NewWriter(&archive)
	entry, err := writer.Create("manifest.json")
	if err != nil {
		t.Fatal("could not create fixture manifest")
	}
	if _, err := entry.Write([]byte(manifest)); err != nil || writer.Close() != nil {
		t.Fatal("could not create fixture zip")
	}
	publicKey, err := x509.MarshalPKIXPublicKey(key.Public())
	if err != nil {
		t.Fatal("could not marshal fixture signing key")
	}
	keyHash := sha256.Sum256(publicKey)
	signed := field(nil, 1, keyHash[:16])
	input := append([]byte("CRX3 SignedData\x00"), binary.LittleEndian.AppendUint32(nil, uint32(len(signed)))...)
	input = append(input, signed...)
	input = append(input, archive.Bytes()...)
	digest := sha256.Sum256(input)
	signature, err := key.Sign(rand.Reader, digest[:], crypto.SHA256)
	if err != nil {
		t.Fatal("could not sign fixture")
	}
	algorithm := protowire.Number(3)
	if _, ok := key.(*rsa.PrivateKey); ok {
		algorithm = 2
	}
	header := field(nil, algorithm, field(field(nil, 1, publicKey), 2, signature))
	header = field(header, 10000, signed)
	raw := binary.LittleEndian.AppendUint32([]byte("Cr24"), 3)
	raw = binary.LittleEndian.AppendUint32(raw, uint32(len(header)))
	raw = append(raw, header...)
	raw = append(raw, archive.Bytes()...)
	const alphabet = "abcdefghijklmnop"
	var id [32]byte
	for i, b := range keyHash[:16] {
		id[2*i], id[2*i+1] = alphabet[b>>4], alphabet[b&15]
	}
	return raw, string(id[:])
}

func field(data []byte, number protowire.Number, value []byte) []byte {
	return protowire.AppendBytes(protowire.AppendTag(data, number, protowire.BytesType), value)
}
