package auth

import (
	"crypto/ed25519"
	"crypto/rand"
	"crypto/sha256"
	"encoding/base64"
	"time"

	"github.com/golang-jwt/jwt/v5"
)

type AccessTokens struct {
	privateKey       ed25519.PrivateKey
	publicKey        ed25519.PublicKey
	issuer, audience string
}

func NewAccessTokens(seed [ed25519.SeedSize]byte, issuer, audience string) *AccessTokens {
	privateKey := ed25519.NewKeyFromSeed(seed[:])
	return &AccessTokens{privateKey: privateKey, publicKey: privateKey.Public().(ed25519.PublicKey), issuer: issuer, audience: audience}
}

type accessClaims struct {
	jwt.RegisteredClaims
	SessionID string `json:"sid"`
	DeviceID  string `json:"did"`
}

func (a *AccessTokens) Sign(p Principal, now time.Time) (string, error) {
	claims := accessClaims{
		RegisteredClaims: jwt.RegisteredClaims{
			Issuer: a.issuer, Audience: jwt.ClaimStrings{a.audience}, Subject: p.UserID,
			ID: rand.Text(), IssuedAt: jwt.NewNumericDate(now), ExpiresAt: jwt.NewNumericDate(now.Add(AccessTTL)),
		},
		SessionID: p.SessionID, DeviceID: p.DeviceID,
	}
	return jwt.NewWithClaims(jwt.SigningMethodEdDSA, claims).SignedString(a.privateKey)
}

func (a *AccessTokens) Parse(raw string, now time.Time) (Principal, error) {
	if len(raw) > 4096 {
		return Principal{}, ErrUnauthorized
	}
	var claims accessClaims
	_, err := jwt.ParseWithClaims(raw, &claims, func(*jwt.Token) (any, error) { return a.publicKey, nil },
		jwt.WithValidMethods([]string{jwt.SigningMethodEdDSA.Alg()}), jwt.WithIssuer(a.issuer),
		jwt.WithAudience(a.audience), jwt.WithTimeFunc(func() time.Time { return now }),
		jwt.WithExpirationRequired(), jwt.WithIssuedAt(), jwt.WithStrictDecoding())
	if err != nil || claims.IssuedAt == nil || claims.ExpiresAt == nil || !claims.ExpiresAt.After(claims.IssuedAt.Time) ||
		claims.ExpiresAt.Sub(claims.IssuedAt.Time) > AccessTTL ||
		!ValidID(claims.Subject) || !ValidID(claims.SessionID) || !ValidID(claims.DeviceID) {
		return Principal{}, ErrUnauthorized
	}
	return Principal{UserID: claims.Subject, SessionID: claims.SessionID, DeviceID: claims.DeviceID, ExpiresAt: claims.ExpiresAt.Time.UTC()}, nil
}

const refreshBytes = 32

func NewRefreshToken() (string, [sha256.Size]byte, error) {
	var entropy [refreshBytes]byte
	if _, err := rand.Read(entropy[:]); err != nil {
		return "", [sha256.Size]byte{}, err
	}
	token := base64.RawURLEncoding.EncodeToString(entropy[:])
	return token, sha256.Sum256([]byte(token)), nil
}

func RefreshHash(token string) ([sha256.Size]byte, error) {
	var entropy [refreshBytes]byte
	if len(token) != base64.RawURLEncoding.EncodedLen(len(entropy)) {
		return [sha256.Size]byte{}, ErrUnauthorized
	}
	n, err := base64.RawURLEncoding.Strict().Decode(entropy[:], []byte(token))
	if err != nil || n != len(entropy) {
		return [sha256.Size]byte{}, ErrUnauthorized
	}
	return sha256.Sum256([]byte(token)), nil
}
