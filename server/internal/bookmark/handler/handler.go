package handler

import (
	"errors"
	"strconv"

	"github.com/gin-gonic/gin"

	"vanta-browser/server/internal/bookmark"
	"vanta-browser/server/internal/bookmark/service"
	"vanta-browser/server/internal/httpx"
)

func Register(api *gin.RouterGroup, puller service.Puller, syncer service.Syncer) {
	if puller == nil {
		puller = syncer
	}
	bookmarks := api.Group("/bookmarks")
	bookmarks.GET("/sync", httpx.Available(puller != nil), httpx.Read(200, func(c *gin.Context) (bookmark.Pull, error) {
		since, err := strconv.ParseInt(c.DefaultQuery("since_version", "0"), 10, 64)
		if err != nil || since < 0 {
			return bookmark.Pull{}, httpx.Invalid
		}
		result, err := puller.Pull(c.Request.Context(), httpx.User(c), c.DefaultQuery("scope_id", bookmark.SharedScope), since)
		return result, bookmarkFault(err)
	}))
	bookmarks.POST("/sync", httpx.Available(syncer != nil), httpx.JSON(200, func(c *gin.Context, in bookmark.Push) (bookmark.Ack, error) {
		ack, err := syncer.Push(c.Request.Context(), httpx.User(c), in)
		return ack, bookmarkFault(err)
	}))
	svc, historyEnabled := syncer.(service.HistoryService)
	g := bookmarks.Group("", httpx.Available(historyEnabled))
	g.GET("/history", httpx.Read(200, func(c *gin.Context) ([]bookmark.Checkpoint, error) {
		checkpoints, err := svc.History(c.Request.Context(), httpx.User(c), c.DefaultQuery("scope_id", bookmark.SharedScope))
		return checkpoints, bookmarkFault(err)
	}))
	g.POST("/restore", httpx.JSON(200, func(c *gin.Context, in bookmark.Restore) (bookmark.Ack, error) {
		ack, err := svc.Restore(c.Request.Context(), httpx.User(c), in)
		return ack, bookmarkFault(err)
	}))
	g.POST("/rebalance", httpx.JSON(200, func(c *gin.Context, in bookmark.Rebalance) (bookmark.Ack, error) {
		ack, err := svc.Rebalance(c.Request.Context(), httpx.User(c), in)
		return ack, bookmarkFault(err)
	}))
}

func bookmarkFault(err error) error {
	var cursor *bookmark.CursorError
	switch {
	case errors.Is(err, bookmark.ErrInvalid):
		return httpx.Invalid
	case errors.Is(err, bookmark.ErrNotFound):
		return &httpx.Fault{Status: 404, Code: "not_found", Message: "Bookmark resource not found"}
	case errors.Is(err, bookmark.ErrUnavailable):
		return &httpx.Fault{Status: 503, Code: "unavailable", Message: "Bookmark storage unavailable"}
	case errors.Is(err, bookmark.ErrRestoreParent):
		return &httpx.Fault{Status: 409, Code: "invalid_tree", Message: "Restore destination is missing, deleted, or would create a cycle. Restore the parent or move the node first."}
	case errors.Is(err, bookmark.ErrInvalidTree):
		return &httpx.Fault{Status: 409, Code: "invalid_tree", Message: "Invalid bookmark node, parent, or move"}
	case errors.Is(err, bookmark.ErrBatchIDReused):
		return &httpx.Fault{Status: 409, Code: "batch_id_reused", Message: "Batch ID is already bound to another request"}
	case errors.As(err, &cursor):
		if cursor.SnapshotRequired {
			return &httpx.Fault{Status: 410, Code: "snapshot_required", Message: "Fetch a fresh snapshot", LatestVersion: &cursor.LatestVersion}
		}
		return &httpx.Fault{Status: 409, Code: "version_conflict", Message: "Pull the current version and retry", LatestVersion: &cursor.LatestVersion}
	default:
		return err
	}
}
