package handler

import (
	"errors"
	"net/http"

	"github.com/gin-gonic/gin"

	"vanta-browser/server/internal/extension"
	"vanta-browser/server/internal/extension/service"
	"vanta-browser/server/internal/httpx"
)

func Register(api *gin.RouterGroup, svc service.Service) {
	g := api.Group("/extensions", httpx.Available(svc != nil))
	g.GET("/packages", httpx.Read(200, func(c *gin.Context) ([]extension.Package, error) {
		return extensionReply(svc.ListPackages(c.Request.Context(), httpx.User(c)))
	}))
	g.GET("", httpx.Read(200, func(c *gin.Context) ([]extension.Item, error) {
		profileID, supplied := c.GetQuery("profile_id")
		if supplied && profileID == "" {
			return nil, httpx.Invalid
		}
		return extensionReply(svc.List(c.Request.Context(), httpx.User(c), profileID))
	}))
	g.POST("", httpx.JSON(201, func(c *gin.Context, in extension.Assignment) (extension.Item, error) {
		return extensionReply(svc.Assign(c.Request.Context(), httpx.User(c), in))
	}))
	g.PUT("/:id", httpx.JSON(200, func(c *gin.Context, in extension.Assignment) (extension.Item, error) {
		return extensionReply(svc.Update(c.Request.Context(), httpx.User(c), c.Param("id"), in))
	}))
	g.DELETE("/:id", httpx.Read(204, func(c *gin.Context) (struct{}, error) {
		return extensionReply(struct{}{}, svc.Delete(c.Request.Context(), httpx.User(c), c.Param("id")))
	}))
	g.GET("/:id/download", httpx.Read(200, func(c *gin.Context) (extension.Download, error) {
		return extensionReply(svc.Download(c.Request.Context(), httpx.User(c), c.Param("id")))
	}))
	g.POST("/favorites", httpx.JSON(201, func(c *gin.Context, in extension.Favorite) (extension.Package, error) {
		return extensionReply(svc.Favorite(c.Request.Context(), httpx.User(c), in))
	}))
	g.POST("/packages", httpx.Read(201, func(c *gin.Context) (extension.Package, error) {
		c.Request.Body = http.MaxBytesReader(c.Writer, c.Request.Body, extension.MaxPackageSize+(1<<16))
		if err := c.Request.ParseMultipartForm(1 << 20); err != nil {
			return extension.Package{}, httpx.Invalid
		}
		form := c.Request.MultipartForm
		defer form.RemoveAll()
		if len(form.File) != 1 || len(form.File["file"]) != 1 || len(form.Value) != 0 {
			return extension.Package{}, httpx.Invalid
		}
		file, err := form.File["file"][0].Open()
		if err != nil {
			return extension.Package{}, httpx.Invalid
		}
		defer file.Close()
		return extensionReply(svc.Upload(c.Request.Context(), httpx.User(c), file))
	}))
}

func extensionReply[T any](value T, err error) (T, error) {
	switch {
	case errors.Is(err, extension.ErrInvalid):
		err = httpx.Invalid
	case errors.Is(err, extension.ErrNotFound):
		err = &httpx.Fault{Status: 404, Code: "not_found", Message: "Extension resource not found"}
	case errors.Is(err, extension.ErrAlreadyExists):
		err = &httpx.Fault{Status: 409, Code: "already_exists", Message: "Immutable package or assignment already exists"}
	case errors.Is(err, extension.ErrUnavailable):
		err = &httpx.Fault{Status: 503, Code: "unavailable", Message: "Extension service unavailable"}
	}
	return value, err
}
