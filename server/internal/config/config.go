package config

import (
	"encoding/base64"
	"errors"
	"net"
	"os"
	"strconv"
)

type Config struct {
	ListenAddr, CertFile, KeyFile        string
	DatabaseURL, RedisAddr, ObjectBucket string
	RegistrationKey                      *[32]byte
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
	return c, nil
}
