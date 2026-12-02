package crypt

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"net/url"
	"regexp"
	"strings"
	"time"

	"vanta-browser/server/internal/profile"
)

// Vault Transit keeps the master key outside the API and PostgreSQL.
type Transit struct {
	address, token, key string
	client              http.Client
}

var transitKey = regexp.MustCompile(`^[A-Za-z0-9][A-Za-z0-9_.-]{0,127}$`)

func NewTransit(address, token, key string) (*Transit, error) {
	endpoint, err := url.Parse(address)
	if err != nil || endpoint.Scheme != "https" || endpoint.Hostname() == "" ||
		(endpoint.Path != "" && endpoint.Path != "/") || endpoint.User != nil ||
		endpoint.RawQuery != "" || endpoint.ForceQuery || endpoint.Fragment != "" ||
		token == "" || strings.IndexFunc(token, func(r rune) bool { return r <= ' ' || r > '~' }) >= 0 ||
		!transitKey.MatchString(key) {
		return nil, errors.New("invalid proxy Vault configuration")
	}
	return &Transit{address: strings.TrimSuffix(endpoint.String(), "/"), token: token, key: key,
		client: http.Client{Timeout: 5 * time.Second,
			CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }},
	}, nil
}

type transitData struct {
	Plaintext  []byte `json:"plaintext"`
	Ciphertext string `json:"ciphertext"`
}

func (k *Transit) GenerateDataKey(ctx context.Context) (string, []byte, []byte, error) {
	data, err := k.call(ctx, "datakey/plaintext/"+k.key, struct {
		Bits int `json:"bits"`
	}{Bits: 256})
	if err != nil || len(data.Plaintext) != dataKeySize || !strings.HasPrefix(data.Ciphertext, "vault:v") {
		clear(data.Plaintext)
		return "", nil, nil, profile.ErrUnavailable
	}
	return k.key, data.Plaintext, []byte(data.Ciphertext), nil
}

func (k *Transit) UnwrapDataKey(ctx context.Context, keyID string, wrapped []byte) ([]byte, error) {
	if !transitKey.MatchString(keyID) || len(wrapped) > 16<<10 || !bytes.HasPrefix(wrapped, []byte("vault:v")) {
		return nil, profile.ErrUnavailable
	}
	data, err := k.call(ctx, "decrypt/"+keyID, struct {
		Ciphertext string `json:"ciphertext"`
	}{Ciphertext: string(wrapped)})
	if err != nil || len(data.Plaintext) != dataKeySize {
		clear(data.Plaintext)
		return nil, profile.ErrUnavailable
	}
	return data.Plaintext, nil
}

func (k *Transit) call(ctx context.Context, operation string, input any) (transitData, error) {
	body, err := json.Marshal(input)
	if err != nil {
		return transitData{}, profile.ErrUnavailable
	}
	request, err := http.NewRequestWithContext(ctx, http.MethodPost, k.address+"/v1/transit/"+operation, bytes.NewReader(body))
	if err != nil {
		return transitData{}, profile.ErrUnavailable
	}
	request.Header.Set("X-Vault-Token", k.token)
	request.Header.Set("Content-Type", "application/json")
	response, err := k.client.Do(request)
	if err != nil {
		return transitData{}, profile.ErrUnavailable
	}
	defer response.Body.Close()
	if response.StatusCode != http.StatusOK {
		return transitData{}, profile.ErrUnavailable
	}
	var result struct {
		Data transitData `json:"data"`
	}
	if err := json.NewDecoder(io.LimitReader(response.Body, 64<<10)).Decode(&result); err != nil {
		clear(result.Data.Plaintext)
		return transitData{}, profile.ErrUnavailable
	}
	return result.Data, nil
}
