package extension

import (
	"bytes"
	"encoding/json"
	"errors"
	"regexp"
	"strconv"
	"strings"
	"time"
)

const MaxPackageSize int64 = 64 << 20

var (
	ErrInvalid       = errors.New("invalid extension request or package")
	ErrNotFound      = errors.New("extension resource not found")
	ErrAlreadyExists = errors.New("extension package or assignment already exists")
	ErrUnavailable   = errors.New("extension dependency unavailable")
	crxIDPattern     = regexp.MustCompile(`^[a-p]{32}$`)
	partPattern      = regexp.MustCompile(`^(0|[1-9][0-9]{0,4})$`)
)

func ValidCRXID(id string) bool { return crxIDPattern.MatchString(id) }

// Chromium accepts one to four unsigned 16-bit components with no leading
// zeros. At least one component must be nonzero.
func ValidVersion(version string) bool {
	parts := strings.Split(version, ".")
	if len(parts) > 4 {
		return false
	}
	var nonzero bool
	for _, part := range parts {
		if !partPattern.MatchString(part) {
			return false
		}
		n, err := strconv.ParseUint(part, 10, 16)
		if err != nil {
			return false
		}
		nonzero = nonzero || n != 0
	}
	return nonzero
}

type Package struct {
	CRXID   string `json:"crx_id"`
	Version string `json:"version"`
	SHA256  string `json:"sha256"`
}
type Favorite struct {
	CRXID string `json:"crx_id" binding:"required,len=32"`
}
type Assignment struct {
	CRXID      string  `json:"crx_id"`
	Version    string  `json:"version"`
	Scope      string  `json:"scope"`
	ProfileID  *string `json:"target_profile_id"`
	Enabled    bool    `json:"enabled"`
	AutoUpdate bool    `json:"auto_update"`
}

func (a *Assignment) UnmarshalJSON(data []byte) error {
	type fields Assignment
	var wire struct {
		fields
		Target     json.RawMessage `json:"target_profile_id"`
		Enabled    *bool           `json:"enabled"`
		AutoUpdate *bool           `json:"auto_update"`
	}
	decoder := json.NewDecoder(bytes.NewReader(data))
	decoder.DisallowUnknownFields()
	if err := decoder.Decode(&wire); err != nil || wire.Target == nil ||
		wire.Enabled == nil || wire.AutoUpdate == nil || json.Unmarshal(wire.Target, &wire.fields.ProfileID) != nil {
		return ErrInvalid
	}
	*a = Assignment(wire.fields)
	a.Enabled, a.AutoUpdate = *wire.Enabled, *wire.AutoUpdate
	return nil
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
