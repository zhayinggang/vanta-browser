package handler

import (
	"strconv"

	"github.com/gin-gonic/gin"

	"vanta-browser/server/internal/bookmark"
	"vanta-browser/server/internal/bookmark/service"
	"vanta-browser/server/internal/httpx"
)

func Register(api *gin.RouterGroup, svc service.Service) {
	g := api.Group("/bookmarks", httpx.Available(svc != nil))
	g.GET("/sync", httpx.Read(200, func(c *gin.Context) (bookmark.Pull, error) {
		since, err := strconv.ParseInt(c.DefaultQuery("since_version", "0"), 10, 64)
		if err != nil || since < 0 {
			return bookmark.Pull{}, httpx.Invalid
		}
		return svc.Pull(c.Request.Context(), httpx.User(c), c.DefaultQuery("scope_id", bookmark.SharedScope), since)
	}))
	g.POST("/sync", httpx.JSON(200, func(c *gin.Context, in bookmark.Push) (bookmark.Ack, error) {
		return svc.Push(c.Request.Context(), httpx.User(c), in)
	}))
	g.GET("/history", httpx.Read(200, func(c *gin.Context) ([]bookmark.Checkpoint, error) {
		return svc.History(c.Request.Context(), httpx.User(c), c.DefaultQuery("scope_id", bookmark.SharedScope))
	}))
	g.POST("/restore", httpx.JSON(200, func(c *gin.Context, in bookmark.Restore) (bookmark.Ack, error) {
		return svc.Restore(c.Request.Context(), httpx.User(c), in)
	}))
	g.POST("/rebalance", httpx.JSON(200, func(c *gin.Context, in bookmark.Rebalance) (bookmark.Ack, error) {
		return svc.Rebalance(c.Request.Context(), httpx.User(c), in)
	}))
}
