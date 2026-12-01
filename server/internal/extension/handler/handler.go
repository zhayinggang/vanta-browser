package handler

import (
	"net/http"

	"github.com/gin-gonic/gin"

	"vanta-browser/server/internal/extension"
	"vanta-browser/server/internal/extension/service"
	"vanta-browser/server/internal/httpx"
)

func Register(api *gin.RouterGroup, svc service.Service) {
	g := api.Group("/extensions", httpx.Available(svc != nil))
	g.GET("/packages", httpx.Read(200, func(c *gin.Context) ([]extension.Package, error) {
		return svc.ListPackages(c.Request.Context(), httpx.User(c))
	}))
	g.GET("", httpx.Read(200, func(c *gin.Context) ([]extension.Item, error) {
		return svc.List(c.Request.Context(), httpx.User(c), c.Query("profile_id"))
	}))
	g.POST("", httpx.JSON(201, func(c *gin.Context, in extension.Assignment) (extension.Item, error) {
		return svc.Assign(c.Request.Context(), httpx.User(c), in)
	}))
	g.PUT("/:id", httpx.JSON(200, func(c *gin.Context, in extension.Assignment) (extension.Item, error) {
		return svc.Update(c.Request.Context(), httpx.User(c), c.Param("id"), in)
	}))
	g.DELETE("/:id", httpx.Read(204, func(c *gin.Context) (struct{}, error) {
		return struct{}{}, svc.Delete(c.Request.Context(), httpx.User(c), c.Param("id"))
	}))
	g.GET("/:id/download", httpx.Read(200, func(c *gin.Context) (extension.Download, error) {
		return svc.Download(c.Request.Context(), httpx.User(c), c.Param("id"))
	}))
	g.POST("/favorites", httpx.JSON(201, func(c *gin.Context, in extension.Favorite) (extension.Package, error) {
		return svc.Favorite(c.Request.Context(), httpx.User(c), in)
	}))
	g.POST("/packages", httpx.Read(201, func(c *gin.Context) (extension.Package, error) {
		c.Request.Body = http.MaxBytesReader(c.Writer, c.Request.Body, 64<<20)
		file, _, err := c.Request.FormFile("file")
		if err != nil {
			return extension.Package{}, httpx.Invalid
		}
		defer file.Close()
		return svc.Upload(c.Request.Context(), httpx.User(c), file)
	}))
}
