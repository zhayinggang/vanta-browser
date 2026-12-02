package repo

import (
	"context"
	"errors"

	"github.com/jackc/pgx/v5"
	"github.com/jackc/pgx/v5/pgxpool"

	"vanta-browser/server/internal/bookmark"
)

type Postgres struct{ pool *pgxpool.Pool }

var _ SnapshotReader = (*Postgres)(nil)

func NewPostgres(pool *pgxpool.Pool) *Postgres { return &Postgres{pool: pool} }

func (p *Postgres) OwnsScope(ctx context.Context, userID, scopeID string) (bool, error) {
	if scopeID == bookmark.SharedScope {
		return true, nil
	}
	var owned bool
	const query = `SELECT EXISTS(SELECT 1 FROM browser_profiles WHERE user_id=$1::uuid AND id=$2::uuid)`
	err := p.pool.QueryRow(ctx, query, userID, scopeID).Scan(&owned)
	return owned, storageError(err)
}

var errScopeUninitialized = errors.New("bookmark scope has no initial version")

const watermarksSQL = `SELECT latest_version, min_available_version FROM bookmark_sync_state
	WHERE user_id=$1::uuid AND scope_id=$2::uuid`

func (p *Postgres) Snapshot(ctx context.Context, userID, scopeID string, since int64) (bookmark.Pull, error) {
	var result bookmark.Pull
	err := p.readScope(ctx, userID, scopeID, func(tx pgx.Tx, latest, minimum int64) error {
		if since > latest {
			return &bookmark.CursorError{LatestVersion: latest}
		}
		if since > 0 && since < minimum {
			return &bookmark.CursorError{LatestVersion: latest, SnapshotRequired: true}
		}
		nodes, mode, err := readNodes(ctx, tx, userID, scopeID, since, latest)
		if err != nil {
			return err
		}
		result = bookmark.Pull{ScopeID: scopeID, Mode: mode, Version: latest, Nodes: nodes}
		return nil
	})
	if err != nil {
		return bookmark.Pull{}, err
	}
	return result, nil
}

func (p *Postgres) readScope(ctx context.Context, userID, scopeID string, read func(tx pgx.Tx, latest, minimum int64) error) error {
	readConsistent := func() error {
		options := pgx.TxOptions{IsoLevel: pgx.RepeatableRead, AccessMode: pgx.ReadOnly}
		return pgx.BeginTxFunc(ctx, p.pool, options, func(tx pgx.Tx) error {
			var latest, minimum int64
			err := tx.QueryRow(ctx, watermarksSQL, userID, scopeID).Scan(&latest, &minimum)
			if errors.Is(err, pgx.ErrNoRows) || (err == nil && latest == 0) {
				return errScopeUninitialized
			}
			if err != nil {
				return err
			}
			return read(tx, latest, minimum)
		})
	}
	err := readConsistent()
	if !errors.Is(err, errScopeUninitialized) {
		return storageError(err)
	}
	err = pgx.BeginTxFunc(ctx, p.pool, pgx.TxOptions{IsoLevel: pgx.ReadCommitted}, func(tx pgx.Tx) error {
		return ensureScope(ctx, tx, userID, scopeID)
	})
	if err != nil {
		return storageError(err)
	}
	if err := readConsistent(); !errors.Is(err, errScopeUninitialized) {
		return storageError(err)
	}
	// An account or isolated profile can be deleted after initialization.
	return bookmark.ErrNotFound
}

const nodeColumns = `node_uuid, parent_uuid, root_kind, node_type, title, url, rank_key,
	is_deleted, version, created_at, updated_at`

const selectScopedNodes = `SELECT node_uuid::text, parent_uuid::text, root_kind::text, node_type::text,
	title, url, rank_key, is_deleted, version, created_at, updated_at FROM bookmark_nodes
	WHERE user_id=$1::uuid AND scope_id=$2::uuid`

func scanNode(row pgx.Row) (bookmark.Node, error) {
	var n bookmark.Node
	err := row.Scan(&n.ID, &n.ParentID, &n.RootKind, &n.Type, &n.Title, &n.URL, &n.Rank,
		&n.Deleted, &n.Version, &n.CreatedAt, &n.UpdatedAt)
	return n, err
}

func readNodes(ctx context.Context, tx pgx.Tx, userID, scopeID string, since, latest int64) ([]bookmark.Node, string, error) {
	const selectNodes = selectScopedNodes + ` AND version<=$3`
	query := selectNodes + ` AND NOT is_deleted ORDER BY parent_uuid NULLS FIRST, rank_key, node_uuid`
	args := []any{userID, scopeID, latest}
	mode := "full"
	if since > 0 {
		query = selectNodes + ` AND version>$4 ORDER BY version, node_uuid`
		args = append(args, since)
		mode = "delta"
	}
	rows, err := tx.Query(ctx, query, args...)
	if err != nil {
		return nil, mode, err
	}
	nodes, err := pgx.AppendRows(make([]bookmark.Node, 0), rows, func(row pgx.CollectableRow) (bookmark.Node, error) { return scanNode(row) })
	return nodes, mode, err
}

// ensureScope runs in the caller's write transaction. Lock the parents before
// the state row so account/profile deletion cannot orphan a newly created scope.
func ensureScope(ctx context.Context, tx pgx.Tx, userID, scopeID string) error {
	var owned int
	if err := tx.QueryRow(ctx, `SELECT 1 FROM users WHERE id=$1::uuid FOR KEY SHARE`, userID).Scan(&owned); err != nil {
		return err
	}
	var profileID *string
	if scopeID != bookmark.SharedScope {
		err := tx.QueryRow(ctx, `SELECT 1 FROM browser_profiles
			WHERE user_id=$1::uuid AND id=$2::uuid FOR KEY SHARE`, userID, scopeID).Scan(&owned)
		if err != nil {
			return err
		}
		profileID = &scopeID
	}
	if _, err := tx.Exec(ctx, `INSERT INTO bookmark_sync_state (user_id,scope_id,profile_id)
		VALUES ($1::uuid,$2::uuid,$3::uuid) ON CONFLICT (user_id,scope_id) DO NOTHING`, userID, scopeID, profileID); err != nil {
		return err
	}
	var latest int64
	if err := tx.QueryRow(ctx, `SELECT latest_version FROM bookmark_sync_state
		WHERE user_id=$1::uuid AND scope_id=$2::uuid FOR UPDATE`, userID, scopeID).Scan(&latest); err != nil {
		return err
	}
	if latest != 0 {
		return nil
	}
	const roots = `WITH roots AS (
		INSERT INTO bookmark_nodes (node_uuid,user_id,scope_id,root_kind,node_type,title,rank_key,version)
		VALUES (gen_random_uuid(),$1::uuid,$2::uuid,'bookmark_bar','folder','书签栏','F000000000000000',1),
		       (gen_random_uuid(),$1::uuid,$2::uuid,'other','folder','其他书签','V000000000000000',1)
		RETURNING ` + nodeColumns + `
	)
	INSERT INTO bookmark_revisions (user_id,scope_id,version,node_uuid,node_image)
	SELECT $1::uuid,$2::uuid,version,node_uuid,to_jsonb(roots) FROM roots`
	if _, err := tx.Exec(ctx, roots, userID, scopeID); err != nil {
		return err
	}
	_, err := tx.Exec(ctx, `UPDATE bookmark_sync_state SET latest_version=1, updated_at=now()
		WHERE user_id=$1::uuid AND scope_id=$2::uuid`, userID, scopeID)
	return err
}

func storageError(err error) error {
	var cursor *bookmark.CursorError
	switch {
	case err == nil:
		return nil
	case errors.Is(err, pgx.ErrNoRows):
		return bookmark.ErrNotFound
	case errors.Is(err, errScopeUninitialized), errors.Is(err, bookmark.ErrNotFound), errors.As(err, &cursor),
		errors.Is(err, bookmark.ErrInvalidTree), errors.Is(err, bookmark.ErrBatchIDReused), errors.Is(err, bookmark.ErrRestoreParent):
		return err
	default:
		return bookmark.ErrUnavailable
	}
}
