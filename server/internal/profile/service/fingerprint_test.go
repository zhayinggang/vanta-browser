package service

import (
	"encoding/json"
	"errors"
	"os"
	"reflect"
	"testing"

	"gopkg.in/yaml.v3"

	"vanta-browser/server/internal/profile"
)

func TestFingerprintV1MatchesOpenAPI(t *testing.T) {
	source, err := os.ReadFile("../../../../docs/design/api-spec.yaml")
	if err != nil {
		t.Fatal(err)
	}
	var api struct {
		Components struct{ Schemas map[string]any }
	}
	if err := yaml.Unmarshal(source, &api); err != nil {
		t.Fatal(err)
	}
	serialized, err := json.Marshal(api.Components.Schemas["Fingerprint"])
	if err != nil {
		t.Fatal(err)
	}
	var want, got any
	if json.Unmarshal(serialized, &want) != nil || json.Unmarshal(fingerprintV1, &got) != nil ||
		want == nil || !reflect.DeepEqual(got, want) {
		t.Fatal("embedded fingerprint schema differs from OpenAPI")
	}
}

func TestFingerprintValidation(t *testing.T) {
	valid := []string{
		`{"schema_version":1}`,
		`{"schema_version":1,"platform":"macos","screen":{"width":1440,"height":900,"device_pixel_ratio":2},"location":{"latitude":0,"longitude":0},"extension":{"extra":[1,"keep"]}}`,
	}
	for _, raw := range valid {
		if _, err := canonicalFingerprint(json.RawMessage(raw)); err != nil {
			t.Errorf("valid v1 configuration rejected: %v", err)
		}
	}
	for _, raw := range []string{
		`{"schema_version":2}`, `{"schema_version":"1"}`, `{}`, `null`, `[]`, `{"schema_version":1} {}`,
		`{"schema_version":1,"template_id":"bad"}`,
		`{"schema_version":1,"languages":"en-US"}`,
		`{"schema_version":1,"screen":{"width":0,"height":900,"device_pixel_ratio":2}}`,
		`{"schema_version":1,"location":{"latitude":91,"longitude":0}}`,
		`{"schema_version":1,"hardware":{"logical_cores":3.2}}`,
		`{"schema_version":1,"media_devices":[{"kind":"audioinput"}]}`,
		`{"schema_version":1,"proxy":{"password":"fixture"}}`,
		`{"schema_version":1,"extension":[{"Proxy-Password":"fixture"}]}`,
		`{"schema_version":1,"extension":{"value":"\u0000"}}`,
	} {
		if _, err := canonicalFingerprint(json.RawMessage(raw)); !errors.Is(err, profile.ErrInvalid) {
			t.Error("invalid v1 configuration accepted")
		}
	}
}

func TestGenerateReturnsEditableLocaleDefaults(t *testing.T) {
	s := New(nil, nil)
	for _, platform := range []string{"windows", "macos", "android"} {
		raw, err := s.Generate(t.Context(), "", profile.Generate{Platform: platform})
		if err != nil {
			t.Fatal(err)
		}
		fields, err := fingerprintObject(raw)
		if err != nil || fields["platform"] != platform || fields["locale_source"] != "template" {
			t.Fatal("generated configuration is incompatible with v1")
		}
		var matched bool
		for _, p := range localePresets {
			if fields["timezone"] == p.timezone && reflect.DeepEqual(fields["languages"], []any{p.language}) {
				matched = true
			}
		}
		if !matched {
			t.Fatal("locale preset was not generated as a pair")
		}
	}
}
