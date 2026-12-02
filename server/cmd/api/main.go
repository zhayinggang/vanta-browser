package main

import (
	"context"
	"crypto/tls"
	"errors"
	"log"
	"net"
	"net/http"
	"os"
	"os/signal"
	"strings"
	"syscall"
	"time"

	"github.com/gin-gonic/gin"
	"github.com/jackc/pgx/v5/pgxpool"
	"github.com/redis/go-redis/v9"

	"vanta-browser/server/internal/auth"
	"vanta-browser/server/internal/auth/delivery"
	"vanta-browser/server/internal/auth/repo"
	"vanta-browser/server/internal/auth/service"
	bookmarkrepo "vanta-browser/server/internal/bookmark/repo"
	bookmarksvc "vanta-browser/server/internal/bookmark/service"
	"vanta-browser/server/internal/config"
	extensionrepo "vanta-browser/server/internal/extension/repo"
	extensionsvc "vanta-browser/server/internal/extension/service"
	"vanta-browser/server/internal/observability"
	profilecrypt "vanta-browser/server/internal/profile/crypt"
	profilerepo "vanta-browser/server/internal/profile/repo"
	profilesvc "vanta-browser/server/internal/profile/service"
	"vanta-browser/server/internal/realtime"
	"vanta-browser/server/internal/router"
)

func main() {
	cfg, err := config.Load()
	if err != nil {
		log.Fatal(err)
	}
	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer stop()
	metrics := observability.New(log.Default())
	redis.SetLogger(observability.RedisWarnings{Metrics: metrics})
	services, closeStores, err := configureServices(ctx, cfg)
	if err != nil {
		log.Fatal(err)
	}
	defer closeStores()
	services.Metrics = metrics
	gin.SetMode(gin.ReleaseMode)
	srv := &http.Server{Addr: cfg.ListenAddr, Handler: router.New(services),
		ReadHeaderTimeout: 5 * time.Second, ReadTimeout: 30 * time.Second, WriteTimeout: 30 * time.Second, IdleTimeout: 60 * time.Second,
		TLSConfig: &tls.Config{MinVersion: tls.VersionTLS13}, ErrorLog: metrics.HTTPErrorLog()}
	listener, err := net.Listen("tcp", cfg.ListenAddr)
	if err != nil {
		log.Fatal("API listener unavailable")
	}
	defer listener.Close()
	done := make(chan error, 1)
	go func() { done <- srv.ServeTLS(listener, cfg.CertFile, cfg.KeyFile) }()
	log.Printf("Vanta API listening on %s (TLS 1.3)", listener.Addr())
	select {
	case err := <-done:
		if !errors.Is(err, http.ErrServerClosed) {
			log.Fatal("API serving failed")
		}
	case <-ctx.Done():
		timeout, cancel := context.WithTimeout(context.Background(), 5*time.Second)
		defer cancel()
		if err := srv.Shutdown(timeout); err != nil {
			log.Print("API graceful shutdown timed out")
		}
	}
}

func configureServices(ctx context.Context, cfg config.Config) (router.Services, func(), error) {
	if cfg.RegistrationKey == nil {
		return router.Services{}, func() {}, nil
	}
	var keys profilecrypt.KeyProvider
	if vault := cfg.ProxyVault; vault != nil {
		provider, err := profilecrypt.NewTransit(vault.Address, vault.Token, vault.Key)
		if err != nil {
			return router.Services{}, nil, err
		}
		keys = provider
	}
	var objects extensionrepo.ObjectStore
	var catalog extensionsvc.StoreSource
	if object := cfg.ObjectStore; object != nil {
		store, err := extensionrepo.NewObjects(extensionrepo.ObjectOptions{
			Provider: object.Provider, Bucket: cfg.ObjectBucket, Region: object.Region, Endpoint: object.Endpoint,
			AccessKeyID: object.AccessKeyID, SecretKey: object.SecretKey, SessionToken: object.SessionToken,
		})
		if err != nil {
			return router.Services{}, nil, err
		}
		objects = store
	}
	if cfg.ExtensionCatalogURL != "" {
		source, err := extensionrepo.NewCatalog(cfg.ExtensionCatalogURL)
		if err != nil {
			return router.Services{}, nil, err
		}
		catalog = source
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
	store := repo.NewPostgres(pool)
	codes := repo.NewOTPCodes(cache, *cfg.RegistrationKey)
	registration := service.NewRegistration(store, codes)
	services := router.Services{Registration: registration}
	var stopRetention, stopRealtime func()
	if cfg.Auth != nil {
		var sender service.OTPSender
		if cfg.Auth.OTPGatewayURL != "" {
			sender = delivery.NewGateway(cfg.Auth.OTPGatewayURL, cfg.Auth.OTPGatewayToken)
		}
		tokens := auth.NewAccessTokens(cfg.Auth.SigningSeed, cfg.Auth.Issuer, cfg.Auth.Audience)
		hub := realtime.NewHub()
		relay := realtime.NewRedis(cache, hub)
		index := relay.WithRevocationBroadcast(repo.NewRevocations(cache))
		authentication := service.NewAuthentication(registration, store, codes, sender, tokens, index)
		services.Auth, services.Verify = authentication, authentication.Verify
		services.Profiles = profilesvc.New(profilerepo.NewPostgres(pool), keys)
		services.Extensions = extensionsvc.New(extensionrepo.NewPostgres(pool), objects, catalog)
		bookmarkStore := bookmarkrepo.NewPostgres(pool)
		services.Bookmarks = bookmarksvc.New(bookmarkStore, relay.Publish)
		services.WebSocket = realtime.NewGateway(hub, authentication.Verify, bookmarkStore.OwnsScope).Handle
		stopRelay := relay.Start(ctx)
		stopRealtime = func() {
			stopRelay()
			timeout, cancel := context.WithTimeout(context.Background(), 5*time.Second)
			defer cancel()
			if err := hub.Wait(timeout); err != nil {
				log.Print("WebSocket drain timed out")
			}
		}
		stopRetention = startBookmarkRetention(ctx, bookmarkStore.Archive, time.Minute, time.Hour)
	}
	return services, func() {
		if stopRetention != nil {
			stopRetention()
		}
		if stopRealtime != nil {
			stopRealtime()
		}
		pool.Close()
		_ = cache.Close()
	}, nil
}
