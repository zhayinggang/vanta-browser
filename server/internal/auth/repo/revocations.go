package repo

import (
	"context"
	"strings"

	"github.com/redis/go-redis/v9"

	"vanta-browser/server/internal/auth"
)

type Revocations struct{ client *redis.Client }

func NewRevocations(client *redis.Client) *Revocations { return &Revocations{client: client} }

func revokedKey(sessionID string) string {
	return "vanta:auth:revoked:" + strings.ToLower(sessionID)
}

func (r *Revocations) Has(ctx context.Context, sessionID string) (bool, error) {
	n, err := r.client.Exists(ctx, revokedKey(sessionID)).Result()
	if err != nil {
		return false, auth.ErrUnavailable
	}
	return n != 0, nil
}

func (r *Revocations) Record(ctx context.Context, sessions []string) error {
	_, err := r.client.Pipelined(ctx, func(pipe redis.Pipeliner) error {
		for _, sid := range sessions {
			pipe.Set(ctx, revokedKey(sid), 1, auth.AccessTTL)
		}
		return nil
	})
	if err != nil {
		return auth.ErrUnavailable
	}
	return nil
}
