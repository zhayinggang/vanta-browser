package bookmark

import "time"

const SharedScope = "00000000-0000-0000-0000-000000000000"

type NodeType string

const (
	Folder NodeType = "folder"
	URL    NodeType = "url"
)

type Draft struct {
	ID       string   `json:"node_uuid" binding:"required,uuid"`
	ParentID *string  `json:"parent_uuid"`
	Type     NodeType `json:"node_type" binding:"oneof=folder url"`
	Title    string   `json:"title" binding:"max=4096"`
	URL      *string  `json:"url"`
	Rank     string   `json:"rank_key" binding:"required,len=16"`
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
	Kind      string  `json:"op" binding:"oneof=create update move delete"`
	Node      *Draft  `json:"node,omitempty"`
	NodeID    string  `json:"node_uuid,omitempty"`
	Title     *string `json:"title,omitempty"`
	URL       *string `json:"url,omitempty"`
	NewParent string  `json:"new_parent_uuid,omitempty"`
	NewRank   string  `json:"new_rank_key,omitempty"`
}
type Batch struct {
	ScopeID     string `json:"scope_id" binding:"required,uuid"`
	BatchID     string `json:"batch_id" binding:"required,uuid"`
	BaseVersion *int64 `json:"base_version" binding:"required,gte=0"`
}
type Push struct {
	Batch
	Ops []Op `json:"ops" binding:"required,min=1,max=256,dive"`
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
type Checkpoint struct {
	Version    int64     `json:"version"`
	RecordedAt time.Time `json:"recorded_at"`
}
type Restore struct {
	Batch
	NodeID        string `json:"node_uuid" binding:"required,uuid"`
	SourceVersion int64  `json:"source_version" binding:"gte=1"`
}
type Rebalance struct {
	Batch
	ParentID string `json:"parent_uuid" binding:"required,uuid"`
}
