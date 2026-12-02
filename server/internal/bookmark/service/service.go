package service

import (
	"context"

	"vanta-browser/server/internal/bookmark"
)

type Puller interface {
	Pull(ctx context.Context, userID, scopeID string, since int64) (bookmark.Pull, error)
}

type Syncer interface {
	Puller
	Push(ctx context.Context, userID string, req bookmark.Push) (bookmark.Ack, error)
}

type HistoryService interface {
	History(ctx context.Context, userID, scopeID string) ([]bookmark.Checkpoint, error)
	Restore(ctx context.Context, userID string, req bookmark.Restore) (bookmark.Ack, error)
	Rebalance(ctx context.Context, userID string, req bookmark.Rebalance) (bookmark.Ack, error)
}

type Service interface {
	Syncer
	HistoryService
}
