package router

import (
	"strings"

	"github.com/gin-gonic/gin"

	"vanta-browser/server/internal/auth"
	"vanta-browser/server/internal/httpx"
)

func gatewayAuth(verify auth.VerifyFunc) gin.HandlerFunc {
	return func(c *gin.Context) {
		headers := c.Request.Header.Values("Authorization")
		if len(headers) != 1 {
			c.Header("WWW-Authenticate", "Bearer")
			httpx.Fail(c, httpx.Unauthorized)
			return
		}
		scheme, token, ok := strings.Cut(headers[0], " ")
		if !ok || !strings.EqualFold(scheme, "Bearer") || token == "" || strings.ContainsAny(token, " \t\r\n,") {
			c.Header("WWW-Authenticate", "Bearer")
			httpx.Fail(c, httpx.Unauthorized)
			return
		}
		if verify == nil {
			httpx.Fail(c, httpx.NotReady)
			return
		}
		principal, err := verify(c.Request.Context(), token)
		if err == nil && (principal.UserID == "" || principal.SessionID == "") {
			err = auth.ErrUnauthorized
		}
		if err != nil {
			fault := httpx.AuthError(c, err)
			if response, ok := fault.(*httpx.Fault); ok && response.Status == 401 {
				c.Header("WWW-Authenticate", "Bearer")
			}
			httpx.Fail(c, fault)
			return
		}
		c.Request = c.Request.WithContext(auth.WithPrincipal(c.Request.Context(), principal))
		c.Next()
	}
}
