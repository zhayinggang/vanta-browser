package config

import (
	"crypto/ed25519"
	"encoding/base64"
	"errors"
	"net"
	"net/url"
	"os"
	"strconv"
	"strings"
)

type Config struct {
	ListenAddr, CertFile, KeyFile        string
	DatabaseURL, RedisAddr, ObjectBucket string
	RegistrationKey                      *[32]byte
	Auth                                 *AuthConfig
	ProxyVault                           *VaultConfig
	ObjectStore                          *ObjectStoreConfig
	ExtensionCatalogURL                  string
}

type VaultConfig struct{ Address, Token, Key string }

type ObjectStoreConfig struct {
	Provider, Region, Endpoint           string
	AccessKeyID, SecretKey, SessionToken string
}

type AuthConfig struct {
	SigningSeed      [ed25519.SeedSize]byte
	Issuer, Audience string
	OTPGatewayURL    string
	OTPGatewayToken  string
}

func Load() (Config, error) {
	c := Config{
		ListenAddr:   os.Getenv("VANTA_LISTEN"),
		CertFile:     os.Getenv("VANTA_TLS_CERT"),
		KeyFile:      os.Getenv("VANTA_TLS_KEY"),
		DatabaseURL:  os.Getenv("VANTA_DATABASE_URL"),
		RedisAddr:    os.Getenv("VANTA_REDIS_ADDR"),
		ObjectBucket: os.Getenv("VANTA_OBJECT_BUCKET"),
	}
	if c.ListenAddr == "" {
		c.ListenAddr = "127.0.0.1:8443"
	}
	_, port, err := net.SplitHostPort(c.ListenAddr)
	if err != nil {
		return Config{}, errors.New("invalid VANTA_LISTEN")
	}
	if _, err := strconv.ParseUint(port, 10, 16); err != nil {
		return Config{}, errors.New("invalid VANTA_LISTEN port")
	}
	if c.CertFile == "" || c.KeyFile == "" {
		return Config{}, errors.New("VANTA_TLS_CERT and VANTA_TLS_KEY are required")
	}
	if secret, configured := os.LookupEnv("VANTA_OTP_HMAC_KEY"); configured {
		key, err := base64.StdEncoding.DecodeString(secret)
		if err != nil || len(key) != 32 {
			return Config{}, errors.New("VANTA_OTP_HMAC_KEY must encode 32 bytes in base64")
		}
		if c.DatabaseURL == "" || c.RedisAddr == "" {
			return Config{}, errors.New("registration requires VANTA_DATABASE_URL and VANTA_REDIS_ADDR")
		}
		c.RegistrationKey = (*[32]byte)(key)
	}
	auth, err := loadAuth(c.RegistrationKey != nil)
	if err != nil {
		return Config{}, err
	}
	c.Auth = auth
	vault := VaultConfig{
		Address: os.Getenv("VANTA_PROXY_VAULT_ADDR"),
		Token:   os.Getenv("VANTA_PROXY_VAULT_TOKEN"),
		Key:     os.Getenv("VANTA_PROXY_VAULT_KEY"),
	}
	if vault != (VaultConfig{}) {
		if c.Auth == nil || vault.Address == "" || vault.Token == "" || vault.Key == "" {
			return Config{}, errors.New("proxy Vault requires JWT authentication and all three VANTA_PROXY_VAULT settings")
		}
		c.ProxyVault = &vault
	}
	objects := ObjectStoreConfig{
		Provider:     os.Getenv("VANTA_OBJECT_PROVIDER"),
		Region:       os.Getenv("VANTA_OBJECT_REGION"),
		Endpoint:     os.Getenv("VANTA_OBJECT_ENDPOINT"),
		AccessKeyID:  os.Getenv("VANTA_OBJECT_ACCESS_KEY_ID"),
		SecretKey:    os.Getenv("VANTA_OBJECT_SECRET_ACCESS_KEY"),
		SessionToken: os.Getenv("VANTA_OBJECT_SESSION_TOKEN"),
	}
	c.ExtensionCatalogURL = os.Getenv("VANTA_EXTENSION_CATALOG_URL")
	if c.ObjectBucket != "" || objects != (ObjectStoreConfig{}) || c.ExtensionCatalogURL != "" {
		if c.Auth == nil || c.ObjectBucket == "" || objects.Region == "" || objects.AccessKeyID == "" || objects.SecretKey == "" {
			return Config{}, errors.New("extension storage requires JWT authentication, bucket, region and object credentials")
		}
		if objects.Provider == "" {
			objects.Provider = "s3"
		}
		c.ObjectStore = &objects
	}
	return c, nil
}

func loadAuth(hasStores bool) (*AuthConfig, error) {
	seed := os.Getenv("VANTA_JWT_ED25519_SEED")
	c := AuthConfig{
		Issuer: os.Getenv("VANTA_JWT_ISSUER"), Audience: os.Getenv("VANTA_JWT_AUDIENCE"),
		OTPGatewayURL: os.Getenv("VANTA_OTP_GATEWAY_URL"), OTPGatewayToken: os.Getenv("VANTA_OTP_GATEWAY_TOKEN"),
	}
	if seed == "" && c == (AuthConfig{}) {
		return nil, nil
	}
	key, err := base64.StdEncoding.Strict().DecodeString(seed)
	if err != nil || len(key) != ed25519.SeedSize {
		return nil, errors.New("VANTA_JWT_ED25519_SEED must encode 32 bytes in base64")
	}
	if !hasStores {
		return nil, errors.New("auth requires VANTA_OTP_HMAC_KEY, VANTA_DATABASE_URL and VANTA_REDIS_ADDR")
	}
	if !authLabel(c.Issuer) || !authLabel(c.Audience) {
		return nil, errors.New("VANTA_JWT_ISSUER and VANTA_JWT_AUDIENCE must be nonempty labels")
	}
	if c.OTPGatewayURL != "" || c.OTPGatewayToken != "" {
		endpoint, err := url.Parse(c.OTPGatewayURL)
		if err != nil || endpoint.Scheme != "https" || endpoint.Hostname() == "" ||
			endpoint.User != nil || endpoint.RawQuery != "" || endpoint.ForceQuery || endpoint.Fragment != "" ||
			!authLabel(c.OTPGatewayToken) {
			return nil, errors.New("OTP delivery requires an HTTPS VANTA_OTP_GATEWAY_URL and VANTA_OTP_GATEWAY_TOKEN")
		}
	}
	copy(c.SigningSeed[:], key)
	return &c, nil
}

func authLabel(v string) bool {
	return v != "" && len(v) <= 256 && strings.IndexFunc(v, func(r rune) bool { return r <= ' ' || r > '~' }) == -1
}
