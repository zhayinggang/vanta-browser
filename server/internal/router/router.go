package router

import (
	"strings"

	"github.com/gin-gonic/gin"

	"vanta-browser/server/internal/auth"
	authhttp "vanta-browser/server/internal/auth/handler"
	authsvc "vanta-browser/server/internal/auth/service"
	bookmarkhttp "vanta-browser/server/internal/bookmark/handler"
	bookmarksvc "vanta-browser/server/internal/bookmark/service"
	exthttp "vanta-browser/server/internal/extension/handler"
	extsvc "vanta-browser/server/internal/extension/service"
	"vanta-browser/server/internal/httpx"
	profilehttp "vanta-browser/server/internal/profile/handler"
	profilesvc "vanta-browser/server/internal/profile/service"
)

type Services struct {
	Auth         authsvc.Service
	Registration authsvc.Registrar
	Profiles     profilesvc.Service
	Bookmarks    bookmarksvc.Service
	Extensions   extsvc.Service
	Verify       auth.VerifyFunc
	WebSocket    gin.HandlerFunc
}

func New(s Services) *gin.Engine {
	r := gin.New()
	_ = r.SetTrustedProxies(nil)
	r.Use(func(c *gin.Context) { c.Header("Cache-Control", "no-store"); c.Next() })
	r.GET("/healthz", func(c *gin.Context) { c.JSON(200, gin.H{"status": "ok"}) })
	public := r.Group("/api/v1")
	protected := public.Group("", func(c *gin.Context) {
		scheme, token, ok := strings.Cut(c.GetHeader("Authorization"), " ")
		if !ok || !strings.EqualFold(scheme, "Bearer") || token == "" {
			httpx.Fail(c, httpx.Unauthorized)
			return
		}
		if s.Verify == nil {
			httpx.Fail(c, httpx.NotReady)
			return
		}
		p, err := s.Verify(c.Request.Context(), token)
		if err != nil {
			httpx.Fail(c, err)
			return
		}
		if p.UserID == "" || p.SessionID == "" {
			httpx.Fail(c, httpx.Unauthorized)
			return
		}
		c.Set("principal", p)
		c.Next()
	})
	authhttp.Register(public, protected, s.Auth, s.Registration)
	profilehttp.Register(protected, s.Profiles)
	bookmarkhttp.Register(protected, s.Bookmarks)
	exthttp.Register(protected, s.Extensions)
	protected.GET("/ws", func(c *gin.Context) {
		if s.WebSocket == nil {
			httpx.Fail(c, httpx.NotReady)
			return
		}
		s.WebSocket(c)
	})
	return r
}
