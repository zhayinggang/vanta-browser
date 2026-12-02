package repo

import (
	"context"
	"io"
	"time"

	"vanta-browser/server/internal/extension"
)

type Stored struct {
	ID         string
	Assignment extension.Assignment
	Package    extension.Package
	ObjectKey  string
}
type Repository interface {
	ListPackages(ctx context.Context, userID string) ([]extension.Package, error)
	PublishPackage(ctx context.Context, userID, objectKey string, pkg extension.Package, upload func() error) error
	List(ctx context.Context, userID, profileID string) ([]Stored, error)
	Find(ctx context.Context, userID, id string) (Stored, error)
	Save(ctx context.Context, userID, id string, assignment extension.Assignment, prepare func(Stored) error) error
	Delete(ctx context.Context, userID, id string) error
}
type ObjectStore interface {
	Put(ctx context.Context, key string, source io.ReadSeeker, size int64, digest [32]byte) error
	PresignGet(ctx context.Context, key string, digest [32]byte, lifetime time.Duration) (string, error)
}
