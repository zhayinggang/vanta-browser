package service

import (
	"bytes"
	_ "embed"
	"encoding/json"
	"io"
	"strings"

	"github.com/santhosh-tekuri/jsonschema/v6"

	"vanta-browser/server/internal/profile"
)

//go:embed fingerprint-v1.json
var fingerprintV1 []byte

var fingerprintSchema = compileFingerprintSchema()

func compileFingerprintSchema() *jsonschema.Schema {
	const name = "https://vanta.invalid/schema/fingerprint-v1.json"
	var document any
	if err := json.Unmarshal(fingerprintV1, &document); err != nil {
		panic(err)
	}
	c := jsonschema.NewCompiler()
	c.AssertFormat()
	if err := c.AddResource(name, document); err != nil {
		panic(err)
	}
	return c.MustCompile(name)
}

func fingerprintObject(raw json.RawMessage) (map[string]any, error) {
	var fields map[string]any
	decoder := json.NewDecoder(bytes.NewReader(raw))
	decoder.UseNumber()
	if err := decoder.Decode(&fields); err != nil || fields == nil {
		return nil, profile.ErrInvalid
	}
	if err := decoder.Decode(&struct{}{}); err != io.EOF {
		return nil, profile.ErrInvalid
	}
	if !safeFingerprint(fields) || fingerprintSchema.Validate(fields) != nil {
		return nil, profile.ErrInvalid
	}
	return fields, nil
}

var fieldSpelling = strings.NewReplacer("_", "", "-", "")

// Extensible configuration fields must not become a plaintext credential path.
func safeFingerprint(value any) bool {
	switch v := value.(type) {
	case string:
		return !strings.ContainsRune(v, 0)
	case map[string]any:
		for key, child := range v {
			switch fieldSpelling.Replace(strings.ToLower(key)) {
			case "proxy", "proxyconfig", "proxyusername", "proxypassword", "proxycredentials",
				"username", "password", "credentials", "authorization", "accesstoken", "refreshtoken":
				return false
			}
			if strings.ContainsRune(key, 0) || !safeFingerprint(child) {
				return false
			}
		}
	case []any:
		for _, child := range v {
			if !safeFingerprint(child) {
				return false
			}
		}
	}
	return true
}

func canonicalFingerprint(raw json.RawMessage) (json.RawMessage, error) {
	fields, err := fingerprintObject(raw)
	if err != nil {
		return nil, err
	}
	return json.Marshal(fields)
}

func checkStoredFingerprint(raw json.RawMessage) error {
	if _, err := fingerprintObject(raw); err != nil {
		return profile.ErrUnavailable
	}
	return nil
}
