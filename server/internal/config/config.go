package config

import (
	"errors"
	"net"
	"os"
	"strconv"
)

type Config struct {
	ListenAddr, CertFile, KeyFile        string
	DatabaseURL, RedisAddr, ObjectBucket string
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
	return c, nil
}
