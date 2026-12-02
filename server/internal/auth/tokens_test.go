package auth

import (
	"crypto/sha256"
	"errors"
	"strings"
	"testing"
	"time"

	"github.com/golang-jwt/jwt/v5"
)

func TestAccessTokenClaimsAndLifetime(t *testing.T) {
	var seed [32]byte
	seed[0] = 1
	a := NewAccessTokens(seed, "https://issuer.example.test", "vanta-api")
	p := Principal{UserID: "e12e11de-2b0d-42b9-8b55-787dab1f3071",
		SessionID: "8b4ff0ac-6a5c-4196-bee8-e5487997269c", DeviceID: "f9cdb759-4aaa-4fa1-8ecc-ebe55fcf531c"}
	now := time.Date(2026, 1, 2, 3, 4, 5, 0, time.UTC)
	sign := func(tokens *AccessTokens, claims Principal) string {
		t.Helper()
		raw, err := tokens.Sign(claims, now)
		if err != nil {
			t.Fatal("could not sign test access token")
		}
		return raw
	}
	raw := sign(a, p)
	p.ExpiresAt = now.Add(AccessTTL)
	if got, err := a.Parse(raw, now.Add(AccessTTL-time.Second)); err != nil || got != p {
		t.Fatal("did not verify a valid access token")
	}
	if sign(a, p) == raw {
		t.Fatal("independent JWTs in the same second were identical")
	}
	var unexpectedClaims accessClaims
	if _, _, err := jwt.NewParser().ParseUnverified(raw, &unexpectedClaims); err != nil {
		t.Fatal("invalid test token payload")
	}
	wrongAlgorithm, err := jwt.NewWithClaims(jwt.SigningMethodHS256, unexpectedClaims).SignedString([]byte("fixture-only"))
	if err != nil {
		t.Fatal("could not sign alternate-algorithm fixture")
	}
	wrongKey := seed
	wrongKey[1] = 1
	withoutSession := p
	withoutSession.SessionID = ""
	for _, tc := range []struct {
		name, token string
		at          time.Time
	}{
		{"cannot be used at expiration", raw, now.Add(AccessTTL)},
		{"future issuance", raw, now.Add(-time.Second)},
		{"wrong issuer", sign(NewAccessTokens(seed, "other", "vanta-api"), p), now},
		{"wrong audience", sign(NewAccessTokens(seed, a.issuer, "other"), p), now},
		{"different signing key", sign(NewAccessTokens(wrongKey, a.issuer, a.audience), p), now},
		{"different algorithm", wrongAlgorithm, now},
		{"missing session", sign(a, withoutSession), now},
		{"oversize input", strings.Repeat("a", 4097), now},
	} {
		t.Run(tc.name, func(t *testing.T) {
			if got, err := a.Parse(tc.token, tc.at); got != (Principal{}) || !errors.Is(err, ErrUnauthorized) {
				t.Fatal("accepted an invalid access token")
			}
		})
	}
}

func TestOpaqueRefreshToken(t *testing.T) {
	first, hash, err := NewRefreshToken()
	if err != nil || hash != sha256.Sum256([]byte(first)) {
		t.Fatal("bad token digest")
	}
	second, _, err := NewRefreshToken()
	if err != nil || first == second || strings.Contains(first, ".") {
		t.Fatal("refresh token is not independently generated opaque data")
	}
	if parsed, err := RefreshHash(first); err != nil || parsed != hash {
		t.Fatal("canonical token could not be hashed")
	}
	for _, raw := range []string{first + "=", strings.Repeat("\n", len(first)), strings.Repeat("!", len(first)), ""} {
		if _, err := RefreshHash(raw); !errors.Is(err, ErrUnauthorized) {
			t.Fatal("accepted a malformed opaque token")
		}
	}
}
