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
	PublishPackage(ctx context.Context, userID, objectKey string, pkg extension.Package) error
	List(ctx context.Context, userID, profileID string) ([]Stored, error)
	Find(ctx context.Context, userID, id string) (Stored, error)
	Save(ctx context.Context, userID string, row Stored) error
	Delete(ctx context.Context, userID, id string) error
}
type ObjectStore interface {
	Put(ctx context.Context, key string, source io.Reader) error
	PresignGet(ctx context.Context, key string, lifetime time.Duration) (string, error)
}
