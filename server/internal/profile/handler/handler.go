package handler

import (
	"encoding/json"
	"errors"

	"github.com/gin-gonic/gin"

	"vanta-browser/server/internal/httpx"
	"vanta-browser/server/internal/profile"
	"vanta-browser/server/internal/profile/service"
)

func Register(api *gin.RouterGroup, svc service.Service) {
	templates := api.Group("/profile-templates", httpx.Available(svc != nil))
	templates.GET("", httpx.Read(200, func(c *gin.Context) ([]profile.Template, error) {
		return profileResult(svc.ListTemplates(c.Request.Context(), httpx.User(c)))
	}))
	templates.POST("", httpx.JSON(201, func(c *gin.Context, in profile.SaveTemplate) (profile.Template, error) {
		return profileResult(svc.SaveTemplate(c.Request.Context(), httpx.User(c), in))
	}))
	g := api.Group("/profiles", httpx.Available(svc != nil))
	g.POST("/generate", httpx.JSON(200, func(c *gin.Context, in profile.Generate) (json.RawMessage, error) {
		return profileResult(svc.Generate(c.Request.Context(), httpx.User(c), in))
	}))
	g.GET("", httpx.Read(200, func(c *gin.Context) ([]profile.Profile, error) {
		return profileResult(svc.List(c.Request.Context(), httpx.User(c)))
	}))
	g.POST("", httpx.JSON(201, func(c *gin.Context, in profile.Write) (profile.Profile, error) {
		return profileResult(svc.Create(c.Request.Context(), httpx.User(c), in))
	}))
	g.GET("/:id", httpx.Read(200, func(c *gin.Context) (profile.Profile, error) {
		return profileResult(svc.Get(c.Request.Context(), httpx.User(c), c.Param("id")))
	}))
	g.PUT("/:id", httpx.JSON(200, func(c *gin.Context, in profile.Write) (profile.Profile, error) {
		return profileResult(svc.Update(c.Request.Context(), httpx.User(c), c.Param("id"), in))
	}))
	g.DELETE("/:id", httpx.Read(204, func(c *gin.Context) (struct{}, error) {
		return profileResult(struct{}{}, svc.Delete(c.Request.Context(), httpx.User(c), c.Param("id")))
	}))
	g.GET("/:id/runtime", httpx.Read(200, func(c *gin.Context) (profile.Runtime, error) {
		return profileResult(svc.Runtime(c.Request.Context(), httpx.User(c), c.Param("id")))
	}))
}

func profileResult[T any](value T, err error) (T, error) {
	switch {
	case errors.Is(err, profile.ErrInvalid):
		err = httpx.Invalid
	case errors.Is(err, profile.ErrNotFound):
		err = &httpx.Fault{Status: 404, Code: "not_found", Message: "Profile resource not found"}
	case errors.Is(err, profile.ErrAlreadyExists):
		err = &httpx.Fault{Status: 409, Code: "already_exists", Message: "Profile template already exists"}
	case errors.Is(err, profile.ErrUnavailable):
		err = &httpx.Fault{Status: 503, Code: "unavailable", Message: "Profile service unavailable"}
	}
	return value, err
}
