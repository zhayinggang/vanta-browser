package service

import (
	"context"
	"errors"
	"testing"

	"vanta-browser/server/internal/bookmark"
)

type snapshotFunc func(context.Context, string, string, int64) (bookmark.Pull, error)

func (f snapshotFunc) Snapshot(ctx context.Context, userID, scopeID string, since int64) (bookmark.Pull, error) {
	return f(ctx, userID, scopeID, since)
}

func TestPullValidatesAndNormalizesScope(t *testing.T) {
	var calls int
	svc := NewPuller(snapshotFunc(func(_ context.Context, user, scope string, since int64) (bookmark.Pull, error) {
		calls++
		if user != "verified-owner" || scope != "b9369117-7299-4dce-b0ea-b55fe6b2f98e" || since != 12 {
			t.Fatal("wrong identity, scope, or cursor passed to storage")
		}
		return bookmark.Pull{}, bookmark.ErrNotFound
	}))
	for _, tc := range []struct {
		scope string
		since int64
	}{{"", 0}, {"not-a-uuid", 0}, {bookmark.SharedScope, -1}} {
		if _, err := svc.Pull(t.Context(), "verified-owner", tc.scope, tc.since); !errors.Is(err, bookmark.ErrInvalid) {
			t.Error("invalid pull input reached storage")
		}
	}
	_, err := svc.Pull(t.Context(), "verified-owner", "B9369117-7299-4DCE-B0EA-B55FE6B2F98E", 12)
	if !errors.Is(err, bookmark.ErrNotFound) || calls != 1 {
		t.Fatal("valid pull did not preserve storage result")
	}
}
