package main

import (
	"context"
	"crypto/tls"
	"errors"
	"log"
	"net/http"
	"os"
	"os/signal"
	"strings"
	"syscall"
	"time"

	"github.com/gin-gonic/gin"
	"github.com/jackc/pgx/v5/pgxpool"
	"github.com/redis/go-redis/v9"

	"vanta-browser/server/internal/auth/repo"
	"vanta-browser/server/internal/auth/service"
	"vanta-browser/server/internal/config"
	"vanta-browser/server/internal/router"
)

func main() {
	cfg, err := config.Load()
	if err != nil {
		log.Fatal(err)
	}
	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer stop()
	services, closeStores, err := configureServices(ctx, cfg)
	if err != nil {
		log.Fatal(err)
	}
	defer closeStores()
	gin.SetMode(gin.ReleaseMode)
	srv := &http.Server{Addr: cfg.ListenAddr, Handler: router.New(services),
		ReadHeaderTimeout: 5 * time.Second, ReadTimeout: 30 * time.Second, WriteTimeout: 30 * time.Second, IdleTimeout: 60 * time.Second,
		TLSConfig: &tls.Config{MinVersion: tls.VersionTLS13}}
	done := make(chan error, 1)
	go func() { done <- srv.ListenAndServeTLS(cfg.CertFile, cfg.KeyFile) }()
	log.Printf("Vanta API listening on %s (TLS 1.3)", cfg.ListenAddr)
	select {
	case err := <-done:
		if !errors.Is(err, http.ErrServerClosed) {
			log.Fatal(err)
		}
	case <-ctx.Done():
		timeout, cancel := context.WithTimeout(context.Background(), 5*time.Second)
		defer cancel()
		if err := srv.Shutdown(timeout); err != nil {
			log.Fatal(err)
		}
	}
}

func configureServices(ctx context.Context, cfg config.Config) (router.Services, func(), error) {
	if cfg.RegistrationKey == nil {
		return router.Services{}, func() {}, nil
	}
	addr := cfg.RedisAddr
	if !strings.Contains(addr, "://") {
		addr = "redis://" + addr
	}
	opt, err := redis.ParseURL(addr)
	if err != nil {
		return router.Services{}, nil, errors.New("invalid VANTA_REDIS_ADDR")
	}
	opt.MaxRetries = -1 // A lost reply to a one-time redemption must not trigger an automatic retry.
	opt.ContextTimeoutEnabled = true
	pool, err := pgxpool.New(ctx, cfg.DatabaseURL)
	if err != nil {
		return router.Services{}, nil, errors.New("invalid VANTA_DATABASE_URL")
	}
	cache := redis.NewClient(opt)
	registration := service.NewRegistration(repo.NewPostgres(pool), repo.NewRegistrationCodes(cache, *cfg.RegistrationKey))
	return router.Services{Registration: registration}, func() {
		pool.Close()
		_ = cache.Close()
	}, nil
}
