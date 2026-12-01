package handler

import (
	"github.com/gin-gonic/gin"

	"vanta-browser/server/internal/auth"
	"vanta-browser/server/internal/auth/service"
	"vanta-browser/server/internal/httpx"
)

func Register(public, protected *gin.RouterGroup, svc service.Service) {
	account := public.Group("/auth", httpx.Available(svc != nil))
	account.POST("/otp", httpx.JSON(202, func(c *gin.Context, in auth.OTPRequest) (struct{}, error) {
		return struct{}{}, svc.RequestOTP(c.Request.Context(), in)
	}))
	account.POST("/register", httpx.JSON(201, func(c *gin.Context, in auth.Register) (auth.AccountID, error) {
		return svc.Register(c.Request.Context(), in)
	}))
	account.POST("/login", httpx.JSON(200, func(c *gin.Context, in auth.Login) (auth.Tokens, error) {
		return svc.Login(c.Request.Context(), in)
	}))
	account.POST("/refresh", httpx.JSON(200, func(c *gin.Context, in auth.Refresh) (auth.Tokens, error) {
		return svc.Refresh(c.Request.Context(), in)
	}))
	protected.POST("/auth/logout", httpx.Available(svc != nil), httpx.Read(204, func(c *gin.Context) (struct{}, error) {
		return struct{}{}, svc.Logout(c.Request.Context(), httpx.Principal(c))
	}))
}
