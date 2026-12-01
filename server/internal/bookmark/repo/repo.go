package repo

import (
	"context"

	"vanta-browser/server/internal/bookmark"
)

// WriteTx is bound to one authenticated user/scope and holds its version row lock.
type WriteTx interface {
	Watermarks() (latest, minimum int64)
	Receipt(batchID string) (digest [32]byte, ack *bookmark.Ack, err error)
	Load(nodeID string) (bookmark.Node, error)
	Children(parentID string) ([]bookmark.Node, error)
	WriteNodeAndRevision(bookmark.Node) error
	SaveWatermarkAndReceipt(digest [32]byte, ack bookmark.Ack) error
}
type Repository interface {
	Snapshot(ctx context.Context, userID, scopeID string, since int64) (bookmark.Pull, error)
	WithScopeLock(ctx context.Context, userID, scopeID string, write func(WriteTx) error) error
	History(ctx context.Context, userID, scopeID string) ([]bookmark.Checkpoint, error)
}
