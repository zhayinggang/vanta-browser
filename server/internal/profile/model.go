package profile

import (
	"encoding/json"
	"time"
)

type SyncMode string

const (
	AccountShared   SyncMode = "account_shared"
	ProfileIsolated SyncMode = "profile_isolated"
)

type Proxy struct {
	Scheme   string `json:"scheme" binding:"oneof=http https socks5"`
	Host     string `json:"host" binding:"required"`
	Port     uint16 `json:"port" binding:"required"`
	Username string `json:"username,omitempty"`
	Password string `json:"password,omitempty"`
}
type Write struct {
	Name        string          `json:"name" binding:"required,max=128"`
	Fingerprint json.RawMessage `json:"fingerprint_json" binding:"required"`
	Mode        SyncMode        `json:"bookmark_sync_mode" binding:"oneof=account_shared profile_isolated"`
	Proxy       *Proxy          `json:"proxy"`
}
type Profile struct {
	ID          string          `json:"id"`
	Name        string          `json:"name"`
	Fingerprint json.RawMessage `json:"fingerprint_json"`
	Mode        SyncMode        `json:"bookmark_sync_mode"`
	HasProxy    bool            `json:"has_proxy"`
	UpdatedAt   time.Time       `json:"updated_at"`
}
type Runtime struct {
	Profile Profile `json:"profile"`
	Proxy   *Proxy  `json:"proxy"`
}

type SaveTemplate struct {
	Name        string          `json:"name" binding:"required,max=128"`
	Fingerprint json.RawMessage `json:"fingerprint_json" binding:"required"`
}
type Template struct {
	SaveTemplate
	ID        string    `json:"id"`
	CreatedAt time.Time `json:"created_at"`
}
type Generate struct {
	Platform   string `json:"platform" binding:"oneof=windows macos android"`
	TemplateID string `json:"template_id,omitempty" binding:"omitempty,uuid"`
}
