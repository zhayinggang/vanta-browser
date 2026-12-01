package extension

import "time"

type Package struct {
	CRXID   string `json:"crx_id"`
	Version string `json:"version"`
	SHA256  string `json:"sha256"`
}
type Favorite struct {
	CRXID string `json:"crx_id" binding:"required,len=32"`
}
type Assignment struct {
	CRXID      string  `json:"crx_id" binding:"required,len=32"`
	Version    string  `json:"version" binding:"required"`
	Scope      string  `json:"scope" binding:"oneof=global profile"`
	ProfileID  *string `json:"target_profile_id" binding:"required_if=Scope profile,excluded_if=Scope global,omitempty,uuid"`
	Enabled    bool    `json:"enabled"`
	AutoUpdate bool    `json:"auto_update"`
}
type Download struct {
	URL       string    `json:"download_url"`
	ExpiresAt time.Time `json:"expires_at"`
	SHA256    string    `json:"sha256"`
}
type Item struct {
	ID         string     `json:"id"`
	Assignment Assignment `json:"assignment"`
	Download   Download   `json:"download"`
}
