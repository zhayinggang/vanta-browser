package handler

import (
	"encoding/json"

	"github.com/gin-gonic/gin"

	"vanta-browser/server/internal/httpx"
	"vanta-browser/server/internal/profile"
	"vanta-browser/server/internal/profile/service"
)

func Register(api *gin.RouterGroup, svc service.Service) {
	templates := api.Group("/profile-templates", httpx.Available(svc != nil))
	templates.GET("", httpx.Read(200, func(c *gin.Context) ([]profile.Template, error) {
		return svc.ListTemplates(c.Request.Context(), httpx.User(c))
	}))
	templates.POST("", httpx.JSON(201, func(c *gin.Context, in profile.SaveTemplate) (profile.Template, error) {
		return svc.SaveTemplate(c.Request.Context(), httpx.User(c), in)
	}))
	g := api.Group("/profiles", httpx.Available(svc != nil))
	g.POST("/generate", httpx.JSON(200, func(c *gin.Context, in profile.Generate) (json.RawMessage, error) {
		return svc.Generate(c.Request.Context(), httpx.User(c), in)
	}))
	g.GET("", httpx.Read(200, func(c *gin.Context) ([]profile.Profile, error) {
		return svc.List(c.Request.Context(), httpx.User(c))
	}))
	g.POST("", httpx.JSON(201, func(c *gin.Context, in profile.Write) (profile.Profile, error) {
		return svc.Create(c.Request.Context(), httpx.User(c), in)
	}))
	g.GET("/:id", httpx.Read(200, func(c *gin.Context) (profile.Profile, error) {
		return svc.Get(c.Request.Context(), httpx.User(c), c.Param("id"))
	}))
	g.PUT("/:id", httpx.JSON(200, func(c *gin.Context, in profile.Write) (profile.Profile, error) {
		return svc.Update(c.Request.Context(), httpx.User(c), c.Param("id"), in)
	}))
	g.DELETE("/:id", httpx.Read(204, func(c *gin.Context) (struct{}, error) {
		return struct{}{}, svc.Delete(c.Request.Context(), httpx.User(c), c.Param("id"))
	}))
	g.GET("/:id/runtime", httpx.Read(200, func(c *gin.Context) (profile.Runtime, error) {
		return svc.Runtime(c.Request.Context(), httpx.User(c), c.Param("id"))
	}))
}
