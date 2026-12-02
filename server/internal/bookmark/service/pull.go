package service

import (
	"context"
	"strings"

	"vanta-browser/server/internal/auth"
	"vanta-browser/server/internal/bookmark"
	"vanta-browser/server/internal/bookmark/repo"
)

type pullService struct{ store repo.SnapshotReader }

func NewPuller(store repo.SnapshotReader) Puller { return &pullService{store: store} }

func (s *pullService) Pull(ctx context.Context, userID, scopeID string, since int64) (bookmark.Pull, error) {
	if !auth.ValidID(scopeID) || since < 0 {
		return bookmark.Pull{}, bookmark.ErrInvalid
	}
	return s.store.Snapshot(ctx, userID, strings.ToLower(scopeID), since)
}
