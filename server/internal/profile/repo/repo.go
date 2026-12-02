package repo

import (
	"context"

	"vanta-browser/server/internal/profile"
)

type Envelope struct {
	KeyID                         string
	WrappedDEK, Nonce, Ciphertext []byte
}
type Record struct {
	Profile profile.Profile
	Proxy   *Envelope
}
type Repository interface {
	ListTemplates(ctx context.Context, userID string) ([]profile.Template, error)
	GetTemplate(ctx context.Context, userID, templateID string) (profile.Template, error)
	InsertTemplate(ctx context.Context, userID string, input profile.SaveTemplate) (profile.Template, error)
	List(ctx context.Context, userID string) ([]profile.Profile, error)
	Get(ctx context.Context, userID, profileID string) (profile.Profile, error)
	GetRuntime(ctx context.Context, userID, profileID string) (Record, error)
	Insert(ctx context.Context, userID string, record Record) (profile.Profile, error)
	Update(ctx context.Context, userID string, record Record) (profile.Profile, error)
	Delete(ctx context.Context, userID, profileID string) error
}
