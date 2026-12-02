package repo

import (
	"context"
	"errors"
	"time"

	"github.com/jackc/pgx/v5"

	"vanta-browser/server/internal/bookmark"
)

const (
	historyRetention   = 30 * 24 * time.Hour
	tombstoneRetention = 90 * 24 * time.Hour
	archivePageSize    = 128
)

func (p *Postgres) History(ctx context.Context, userID, scopeID string) ([]bookmark.Checkpoint, error) {
	var checkpoints []bookmark.Checkpoint
	err := p.readScope(ctx, userID, scopeID, func(tx pgx.Tx, latest, _ int64) error {
		const query = `SELECT version, max(recorded_at) FROM bookmark_revisions
			WHERE user_id=$1::uuid AND scope_id=$2::uuid AND version<=$3
				AND recorded_at >= statement_timestamp() - ($4::bigint * interval '1 second')
			GROUP BY version ORDER BY version DESC`
		rows, err := tx.Query(ctx, query, userID, scopeID, latest, int64(historyRetention/time.Second))
		if err != nil {
			return err
		}
		checkpoints, err = pgx.AppendRows(make([]bookmark.Checkpoint, 0), rows, func(row pgx.CollectableRow) (bookmark.Checkpoint, error) {
			var c bookmark.Checkpoint
			err := row.Scan(&c.Version, &c.RecordedAt)
			return c, err
		})
		return err
	})
	if err != nil {
		return nil, err
	}
	return checkpoints, nil
}

func (q *scopeWrite) HistoricalSubtree(nodeID string, version int64) ([]bookmark.Node, error) {
	const checkpoint = `SELECT EXISTS(SELECT 1 FROM bookmark_revisions
		WHERE user_id=$1::uuid AND scope_id=$2::uuid AND version=$3 AND recorded_at >= $4)`
	var available bool
	err := q.tx.QueryRow(q.ctx, checkpoint, q.userID, q.scopeID, version, q.acceptedAt.Add(-historyRetention)).Scan(&available)
	if err != nil {
		return nil, err
	}
	if !available {
		return nil, &bookmark.CursorError{LatestVersion: q.latest, SnapshotRequired: true}
	}
	// Select each node's last image before filtering tombstones. Filtering
	// earlier would incorrectly resurrect a node deleted at the checkpoint.
	const subtree = `WITH RECURSIVE images AS (
		SELECT DISTINCT ON (node_uuid) node_uuid, (node_image->>'parent_uuid')::uuid AS parent_uuid, node_image
		FROM bookmark_revisions WHERE user_id=$1::uuid AND scope_id=$2::uuid AND version<=$3
		ORDER BY node_uuid, version DESC
	), live AS MATERIALIZED (
		SELECT * FROM images WHERE node_image->>'is_deleted'='false'
	), tree (id) AS (
		SELECT node_uuid FROM live WHERE node_uuid=$4::uuid
		UNION
		SELECT n.node_uuid FROM tree t JOIN live n ON n.parent_uuid=t.id
	)
	SELECT n.node_image FROM live n JOIN tree t ON n.node_uuid=t.id
	ORDER BY (n.node_uuid=$4::uuid) DESC, n.node_uuid`
	rows, err := q.tx.Query(q.ctx, subtree, q.userID, q.scopeID, version, nodeID)
	if err != nil {
		return nil, err
	}
	return pgx.CollectRows(rows, pgx.RowTo[bookmark.Node])
}

type scopeKey struct{ userID, scopeID string }

// Archive advances each scope independently. The keyset scan releases its
// connection before taking any write lock and never initializes a scope.
func (p *Postgres) Archive(ctx context.Context) error {
	var after *scopeKey
	var failed bool
	for {
		scopes, err := p.archiveScopes(ctx, after)
		if err != nil {
			return storageError(err)
		}
		for _, key := range scopes {
			if err := ctx.Err(); err != nil {
				return err
			}
			err := p.withScopeLock(ctx, key.userID, key.scopeID, false, (*scopeWrite).archive)
			if err != nil && !errors.Is(err, bookmark.ErrNotFound) {
				failed = true
			}
		}
		if len(scopes) < archivePageSize {
			break
		}
		after = &scopes[len(scopes)-1]
	}
	if failed {
		return bookmark.ErrUnavailable
	}
	return nil
}

func (p *Postgres) archiveScopes(ctx context.Context, after *scopeKey) ([]scopeKey, error) {
	const keys = `SELECT s.user_id::text, s.scope_id::text FROM bookmark_sync_state s WHERE s.latest_version>0`
	const page = ` ORDER BY s.user_id, s.scope_id LIMIT $1`
	var rows pgx.Rows
	var err error
	if after == nil {
		rows, err = p.pool.Query(ctx, keys+page, archivePageSize)
	} else {
		rows, err = p.pool.Query(ctx, keys+` AND (s.user_id,s.scope_id)>($2::uuid,$3::uuid)`+page, archivePageSize, after.userID, after.scopeID)
	}
	if err != nil {
		return nil, err
	}
	return pgx.CollectRows(rows, func(row pgx.CollectableRow) (scopeKey, error) {
		var key scopeKey
		err := row.Scan(&key.userID, &key.scopeID)
		return key, err
	})
}

func (q *scopeWrite) archive() error {
	// Archive only rows that have no child at the start of this statement,
	// including tombstone children. A later sweep can remove their parents.
	const purge = `WITH purged AS (
		DELETE FROM bookmark_nodes n
		WHERE n.user_id=$1::uuid AND n.scope_id=$2::uuid AND n.is_deleted AND n.updated_at <= $3
		AND NOT EXISTS(
			SELECT 1 FROM bookmark_nodes c
			WHERE c.user_id=n.user_id AND c.scope_id=n.scope_id AND c.parent_uuid=n.node_uuid
		) RETURNING version
	)
	UPDATE bookmark_sync_state s SET min_available_version = removed.latest
	FROM (SELECT max(version) AS latest FROM purged) removed
	WHERE s.user_id=$1::uuid AND s.scope_id=$2::uuid AND removed.latest>s.min_available_version`
	if _, err := q.tx.Exec(q.ctx, purge, q.userID, q.scopeID, q.acceptedAt.Add(-tombstoneRetention)); err != nil {
		return err
	}
	const prune = `WITH baselines AS (
		SELECT node_uuid, max(version) AS keep FROM bookmark_revisions
		WHERE user_id=$1::uuid AND scope_id=$2::uuid AND recorded_at < $3 GROUP BY node_uuid
	)
	DELETE FROM bookmark_revisions r USING baselines b
	WHERE r.user_id=$1::uuid AND r.scope_id=$2::uuid AND r.recorded_at < $3
		AND r.node_uuid=b.node_uuid AND r.version<b.keep`
	_, err := q.tx.Exec(q.ctx, prune, q.userID, q.scopeID, q.acceptedAt.Add(-historyRetention))
	return err
}
