// Package crx verifies CRX3 proofs and the signed ZIP manifest without extraction.
package crx

import (
	"archive/zip"
	"bytes"
	"crypto"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rsa"
	"crypto/sha256"
	"crypto/x509"
	"encoding/binary"
	"encoding/json"
	"io"
	"strings"

	"google.golang.org/protobuf/encoding/protowire"

	"vanta-browser/server/internal/extension"
)

const maxHeader = 1 << 20
const maxManifest = 1 << 20
const maxProofs = 32

// Verify returns the authenticated key-derived extension ID and manifest version.
func Verify(file io.ReaderAt, size int64) (string, string, error) {
	var start [12]byte
	if size < int64(len(start)) || size > extension.MaxPackageSize {
		return "", "", extension.ErrInvalid
	}
	if _, err := file.ReadAt(start[:], 0); err != nil || string(start[:4]) != "Cr24" ||
		binary.LittleEndian.Uint32(start[4:8]) != 3 {
		return "", "", extension.ErrInvalid
	}
	headerSize := int64(binary.LittleEndian.Uint32(start[8:]))
	if headerSize <= 0 || headerSize > maxHeader || headerSize >= size-int64(len(start)) {
		return "", "", extension.ErrInvalid
	}
	header := make([]byte, headerSize)
	if _, err := file.ReadAt(header, int64(len(start))); err != nil {
		return "", "", extension.ErrInvalid
	}
	var signed []byte
	var proofs []proof
	if !bytesFields(header, func(field protowire.Number, value []byte) bool {
		switch field {
		case 2, 3:
			if len(proofs) >= maxProofs {
				return false
			}
			p, ok := parseProof(field, value)
			if !ok {
				return false
			}
			proofs = append(proofs, p)
		case 10000:
			if signed != nil || len(value) == 0 {
				return false
			}
			signed = value
		}
		return true
	}) || len(signed) == 0 || len(proofs) == 0 {
		return "", "", extension.ErrInvalid
	}
	var id []byte
	if !bytesFields(signed, func(field protowire.Number, value []byte) bool {
		if field == 1 {
			if id != nil || len(value) != 16 {
				return false
			}
			id = value
		}
		return true
	}) || len(id) != 16 {
		return "", "", extension.ErrInvalid
	}

	offset := int64(len(start)) + headerSize
	archive := io.NewSectionReader(file, offset, size-offset)
	hash := sha256.New()
	_, _ = io.WriteString(hash, "CRX3 SignedData\x00")
	var length [4]byte
	binary.LittleEndian.PutUint32(length[:], uint32(len(signed)))
	_, _ = hash.Write(length[:])
	_, _ = hash.Write(signed)
	if _, err := io.Copy(hash, archive); err != nil {
		return "", "", extension.ErrInvalid
	}
	digest := hash.Sum(nil)
	var matched bool
	for _, p := range proofs {
		if !p.verifies(digest) {
			return "", "", extension.ErrInvalid
		}
		keyID := sha256.Sum256(p.key)
		matched = matched || bytes.Equal(keyID[:16], id)
	}
	if !matched {
		return "", "", extension.ErrInvalid
	}
	version, err := manifestVersion(archive, size-offset)
	if err != nil {
		return "", "", err
	}
	var encoded [32]byte
	for i, b := range id {
		encoded[2*i] = 'a' + b>>4
		encoded[2*i+1] = 'a' + b&15
	}
	return string(encoded[:]), version, nil
}

type proof struct {
	algorithm      protowire.Number
	key, signature []byte
}

func parseProof(algorithm protowire.Number, raw []byte) (proof, bool) {
	p := proof{algorithm: algorithm}
	valid := bytesFields(raw, func(field protowire.Number, value []byte) bool {
		switch field {
		case 1:
			if p.key != nil || len(value) == 0 || len(value) > 8192 {
				return false
			}
			p.key = value
		case 2:
			if p.signature != nil || len(value) == 0 || len(value) > 1024 {
				return false
			}
			p.signature = value
		}
		return true
	})
	return p, valid && len(p.key) > 0 && len(p.signature) > 0
}

func (p proof) verifies(digest []byte) bool {
	key, err := x509.ParsePKIXPublicKey(p.key)
	if err != nil {
		return false
	}
	switch public := key.(type) {
	case *rsa.PublicKey:
		return p.algorithm == 2 && public.N.BitLen() >= 2048 && public.N.BitLen() <= 8192 &&
			rsa.VerifyPKCS1v15(public, crypto.SHA256, digest, p.signature) == nil
	case *ecdsa.PublicKey:
		return p.algorithm == 3 && public.Curve == elliptic.P256() && ecdsa.VerifyASN1(public, digest, p.signature)
	default:
		return false
	}
}

func bytesFields(raw []byte, handle func(protowire.Number, []byte) bool) bool {
	for len(raw) > 0 {
		field, wireType, size := protowire.ConsumeTag(raw)
		if size < 0 {
			return false
		}
		raw = raw[size:]
		if wireType == protowire.BytesType {
			value, n := protowire.ConsumeBytes(raw)
			if n < 0 || !handle(field, value) {
				return false
			}
			raw = raw[n:]
			continue
		}
		size = protowire.ConsumeFieldValue(field, wireType, raw)
		if size < 0 {
			return false
		}
		raw = raw[size:]
	}
	return true
}

func manifestVersion(archive io.ReaderAt, size int64) (string, error) {
	bundle, err := zip.NewReader(archive, size)
	if err != nil {
		return "", extension.ErrInvalid
	}
	var manifest *zip.File
	for _, file := range bundle.File {
		if file.Name != "manifest.json" {
			continue
		}
		if manifest != nil || !file.Mode().IsRegular() || file.UncompressedSize64 > maxManifest {
			return "", extension.ErrInvalid
		}
		manifest = file
	}
	if manifest == nil {
		return "", extension.ErrInvalid
	}
	source, err := manifest.Open()
	if err != nil {
		return "", extension.ErrInvalid
	}
	defer source.Close()
	raw, err := io.ReadAll(io.LimitReader(source, maxManifest+1))
	if err != nil || len(raw) > maxManifest {
		return "", extension.ErrInvalid
	}
	var fields map[string]json.RawMessage
	var format int
	var version, name string
	if json.Unmarshal(raw, &fields) != nil || json.Unmarshal(fields["manifest_version"], &format) != nil || format != 3 ||
		json.Unmarshal(fields["version"], &version) != nil || !extension.ValidVersion(version) ||
		json.Unmarshal(fields["name"], &name) != nil || strings.TrimSpace(name) == "" {
		return "", extension.ErrInvalid
	}
	return version, nil
}
