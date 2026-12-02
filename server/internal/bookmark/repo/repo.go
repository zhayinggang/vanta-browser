package repo

import (
	"context"
	"time"

	"vanta-browser/server/internal/bookmark"
)

// WriteTx is bound to one authenticated user/scope and holds its version row lock.
type WriteTx interface {
	Watermarks() (latest, minimum int64)
	AcceptedAt() time.Time
	Receipt(batchID string) (digest [32]byte, ack *bookmark.Ack, err error)
	Load(nodeID string) (bookmark.Node, error)
	Ancestors(nodeID string) ([]string, error)
	LiveChildren(parentID string) ([]bookmark.Node, error)
	LiveDescendants(parentIDs ...string) ([]bookmark.Node, error)
	HistoricalSubtree(nodeID string, version int64) ([]bookmark.Node, error)
	WriteNodes(nodes []bookmark.Node, createOnly bool) error
	SaveWatermarkAndReceipt(digest [32]byte, ack bookmark.Ack) error
}
type SnapshotReader interface {
	Snapshot(ctx context.Context, userID, scopeID string, since int64) (bookmark.Pull, error)
}

type Repository interface {
	SnapshotReader
	WithScopeLock(ctx context.Context, userID, scopeID string, write func(WriteTx) error) error
	History(ctx context.Context, userID, scopeID string) ([]bookmark.Checkpoint, error)
}
