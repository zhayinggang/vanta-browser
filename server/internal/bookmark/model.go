package bookmark

import (
	"errors"
	"time"
)

const SharedScope = "00000000-0000-0000-0000-000000000000"

var (
	ErrInvalid       = errors.New("invalid bookmark request")
	ErrNotFound      = errors.New("bookmark resource not found")
	ErrUnavailable   = errors.New("bookmark storage unavailable")
	ErrInvalidTree   = errors.New("invalid bookmark tree operation")
	ErrBatchIDReused = errors.New("bookmark batch ID is already bound to another request")
	ErrRestoreParent = errors.New("restore destination is missing, deleted, or cyclic")
)

type CursorError struct {
	LatestVersion    int64
	SnapshotRequired bool
}

func (e *CursorError) Error() string {
	if e.SnapshotRequired {
		return "bookmark cursor is older than retained deltas"
	}
	return "bookmark base does not match the current version"
}

type NodeType string

const (
	Folder NodeType = "folder"
	URL    NodeType = "url"
)

type Draft struct {
	ID       string   `json:"node_uuid"`
	ParentID *string  `json:"parent_uuid"`
	Type     NodeType `json:"node_type"`
	Title    string   `json:"title"`
	URL      *string  `json:"url"`
	Rank     string   `json:"rank_key"`
}
type Node struct {
	Draft
	RootKind  *string   `json:"root_kind"`
	Deleted   bool      `json:"is_deleted"`
	Version   int64     `json:"version"`
	CreatedAt time.Time `json:"created_at"`
	UpdatedAt time.Time `json:"updated_at"`
}

// Op is the wire union. The sync service validates the variant before committing the batch.
type Op struct {
	Kind      string  `json:"op"`
	Node      *Draft  `json:"node,omitempty"`
	NodeID    string  `json:"node_uuid,omitempty"`
	Title     *string `json:"title,omitempty"`
	URL       *string `json:"url,omitempty"`
	NewParent string  `json:"new_parent_uuid,omitempty"`
	NewRank   string  `json:"new_rank_key,omitempty"`
	badWire   []byte
}
type Batch struct {
	ScopeID     string `json:"scope_id"`
	BatchID     string `json:"batch_id"`
	BaseVersion *int64 `json:"base_version" binding:"required,gte=0"`
}
type Push struct {
	Batch
	Ops []Op `json:"ops" binding:"required,min=1,max=256"`
}
type Pull struct {
	ScopeID string `json:"scope_id"`
	Mode    string `json:"mode"`
	Version int64  `json:"sync_version"`
	Nodes   []Node `json:"nodes"`
}
type Ack struct {
	BatchID   string `json:"batch_id"`
	Version   int64  `json:"new_version"`
	Applied   int    `json:"applied_count"`
	Conflicts int    `json:"conflicts_resolved"`
}

// Change is the private relay payload. Devices receive only a scope and version.
type Change struct {
	UserID       string `json:"user_id"`
	ScopeID      string `json:"scope_id"`
	SourceDevice string `json:"source_device"`
	Version      int64  `json:"version"`
}
type Checkpoint struct {
	Version    int64     `json:"version"`
	RecordedAt time.Time `json:"recorded_at"`
}
type Restore struct {
	Batch
	NodeID        string `json:"node_uuid"`
	SourceVersion int64  `json:"source_version" binding:"gte=1"`
}
type Rebalance struct {
	Batch
	ParentID string `json:"parent_uuid"`
}
