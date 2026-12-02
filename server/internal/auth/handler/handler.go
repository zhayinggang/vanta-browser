package handler

import (
	"errors"

	"github.com/gin-gonic/gin"

	"vanta-browser/server/internal/auth"
	"vanta-browser/server/internal/auth/service"
	"vanta-browser/server/internal/httpx"
)

func Register(public, protected *gin.RouterGroup, svc service.Service, registration service.Registrar) {
	if registration == nil {
		registration = svc
	}
	public.POST("/auth/register", httpx.Available(registration != nil), httpx.JSON(201, func(c *gin.Context, in auth.Register) (auth.AccountID, error) {
		id, err := registration.Register(c.Request.Context(), in)
		switch {
		case errors.Is(err, auth.ErrInvalidRegistration):
			err = httpx.Invalid
		case errors.Is(err, auth.ErrAccountExists):
			err = &httpx.Fault{Status: 409, Code: "already_exists", Message: "Account already exists"}
		case errors.Is(err, auth.ErrUnavailable):
			err = &httpx.Fault{Status: 503, Code: "unavailable", Message: "Authentication service unavailable"}
		}
		return id, err
	}))
	account := public.Group("/auth", httpx.Available(svc != nil))
	account.POST("/otp", httpx.JSON(202, func(c *gin.Context, in auth.OTPRequest) (struct{}, error) {
		return struct{}{}, svc.RequestOTP(c.Request.Context(), in)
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
