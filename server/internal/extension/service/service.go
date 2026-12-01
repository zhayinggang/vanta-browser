package service

import (
	"context"
	"io"

	"vanta-browser/server/internal/extension"
)

type Service interface {
	ListPackages(ctx context.Context, userID string) ([]extension.Package, error)
	Upload(ctx context.Context, userID string, crx io.Reader) (extension.Package, error)
	Favorite(ctx context.Context, userID string, req extension.Favorite) (extension.Package, error)
	List(ctx context.Context, userID, profileID string) ([]extension.Item, error)
	Assign(ctx context.Context, userID string, req extension.Assignment) (extension.Item, error)
	Update(ctx context.Context, userID, id string, req extension.Assignment) (extension.Item, error)
	Delete(ctx context.Context, userID, id string) error
	Download(ctx context.Context, userID, id string) (extension.Download, error)
}
