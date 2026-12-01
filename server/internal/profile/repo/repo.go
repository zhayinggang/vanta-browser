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
	InsertTemplate(ctx context.Context, userID string, record profile.Template) error
	List(ctx context.Context, userID string) ([]profile.Profile, error)
	Get(ctx context.Context, userID, profileID string) (Record, error)
	Insert(ctx context.Context, userID string, record Record) error
	Update(ctx context.Context, userID string, record Record) error
	Delete(ctx context.Context, userID, profileID string) error
}
