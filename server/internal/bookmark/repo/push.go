package repo

import (
	"context"
	"encoding/json"
	"errors"
	"time"

	"github.com/jackc/pgx/v5"

	"vanta-browser/server/internal/bookmark"
)

var _ Repository = (*Postgres)(nil)

type scopeWrite struct {
	ctx             context.Context
	tx              pgx.Tx
	userID, scopeID string
	latest, minimum int64
	acceptedAt      time.Time
}

func (p *Postgres) WithScopeLock(ctx context.Context, userID, scopeID string, write func(WriteTx) error) error {
	return p.withScopeLock(ctx, userID, scopeID, true, func(q *scopeWrite) error { return write(q) })
}

func (p *Postgres) withScopeLock(ctx context.Context, userID, scopeID string, initialize bool, write func(*scopeWrite) error) error {
	err := pgx.BeginTxFunc(ctx, p.pool, pgx.TxOptions{IsoLevel: pgx.ReadCommitted}, func(tx pgx.Tx) error {
		q := &scopeWrite{ctx: ctx, tx: tx, userID: userID, scopeID: scopeID}
		if err := q.lock(initialize); err != nil {
			return err
		}
		return write(q)
	})
	return storageError(err)
}

func (q *scopeWrite) lock(initialize bool) error {
	// An empty or missing scope takes its parent locks through ensureScope
	// before taking the state lock, in the same order as account/profile deletion.
	const lockState = watermarksSQL + ` AND latest_version > 0 FOR UPDATE`
	err := q.tx.QueryRow(q.ctx, lockState, q.userID, q.scopeID).Scan(&q.latest, &q.minimum)
	if initialize && errors.Is(err, pgx.ErrNoRows) {
		if err := ensureScope(q.ctx, q.tx, q.userID, q.scopeID); err != nil {
			return err
		}
		err = q.tx.QueryRow(q.ctx, lockState, q.userID, q.scopeID).Scan(&q.latest, &q.minimum)
	}
	if err != nil {
		return err
	}
	// Evaluate the server clock after waiting for the lock. Keep commit
	// timestamps monotone per scope even if the server clock is adjusted.
	const accept = `SELECT GREATEST(clock_timestamp(), updated_at) FROM bookmark_sync_state
		WHERE user_id=$1::uuid AND scope_id=$2::uuid`
	return q.tx.QueryRow(q.ctx, accept, q.userID, q.scopeID).Scan(&q.acceptedAt)
}

func (q *scopeWrite) Watermarks() (int64, int64) { return q.latest, q.minimum }
func (q *scopeWrite) AcceptedAt() time.Time      { return q.acceptedAt.UTC() }

func (q *scopeWrite) Receipt(batchID string) ([32]byte, *bookmark.Ack, error) {
	var digest [32]byte
	var raw []byte
	var ack bookmark.Ack
	const query = `SELECT request_hash, response_json FROM bookmark_receipts
		WHERE user_id=$1::uuid AND scope_id=$2::uuid AND batch_id=$3::uuid`
	err := q.tx.QueryRow(q.ctx, query, q.userID, q.scopeID, batchID).Scan(&raw, &ack)
	if errors.Is(err, pgx.ErrNoRows) {
		return digest, nil, nil
	}
	if err != nil {
		return digest, nil, err
	}
	if len(raw) != len(digest) || ack.BatchID != batchID {
		return digest, nil, bookmark.ErrUnavailable
	}
	copy(digest[:], raw)
	return digest, &ack, nil
}

func (q *scopeWrite) Load(nodeID string) (bookmark.Node, error) {
	node, err := scanNode(q.tx.QueryRow(q.ctx, selectScopedNodes+` AND node_uuid=$3::uuid`, q.userID, q.scopeID, nodeID))
	return node, storageError(err)
}

func (q *scopeWrite) Ancestors(nodeID string) ([]string, error) {
	const query = `WITH RECURSIVE ancestors AS (
		SELECT node_uuid,parent_uuid FROM bookmark_nodes
		WHERE user_id=$1::uuid AND scope_id=$2::uuid AND node_uuid=$3::uuid
		UNION
		SELECT p.node_uuid,p.parent_uuid FROM ancestors a JOIN bookmark_nodes p ON p.node_uuid=a.parent_uuid
		WHERE p.user_id=$1::uuid AND p.scope_id=$2::uuid
	) SELECT node_uuid::text FROM ancestors`
	rows, err := q.tx.Query(q.ctx, query, q.userID, q.scopeID, nodeID)
	if err != nil {
		return nil, err
	}
	return pgx.CollectRows(rows, pgx.RowTo[string])
}

func (q *scopeWrite) LiveChildren(parentID string) ([]bookmark.Node, error) {
	const query = selectScopedNodes + ` AND parent_uuid=$3::uuid AND NOT is_deleted ORDER BY rank_key, node_uuid`
	rows, err := q.tx.Query(q.ctx, query, q.userID, q.scopeID, parentID)
	if err != nil {
		return nil, err
	}
	return pgx.CollectRows(rows, func(row pgx.CollectableRow) (bookmark.Node, error) { return scanNode(row) })
}

func (q *scopeWrite) LiveDescendants(parentIDs ...string) ([]bookmark.Node, error) {
	const query = `WITH RECURSIVE descendants (id) AS (
		SELECT node_uuid FROM bookmark_nodes
		WHERE user_id=$1::uuid AND scope_id=$2::uuid AND parent_uuid=ANY($3::text[]::uuid[]) AND NOT is_deleted
		UNION
		SELECT n.node_uuid FROM descendants d JOIN bookmark_nodes n ON n.parent_uuid=d.id
		WHERE n.user_id=$1::uuid AND n.scope_id=$2::uuid AND NOT n.is_deleted
	) ` + selectScopedNodes + ` AND node_uuid IN (SELECT id FROM descendants)`
	rows, err := q.tx.Query(q.ctx, query, q.userID, q.scopeID, parentIDs)
	if err != nil {
		return nil, err
	}
	return pgx.CollectRows(rows, func(row pgx.CollectableRow) (bookmark.Node, error) { return scanNode(row) })
}

func (q *scopeWrite) WriteNodes(nodes []bookmark.Node, createOnly bool) error {
	data, err := json.Marshal(nodes)
	if err != nil {
		return err
	}
	// A global UUID collision never updates another scope. For Create, a
	// retained afterimage also reserves IDs of individually archived nodes.
	const write = `WITH input AS (
		SELECT * FROM jsonb_to_recordset($3::jsonb) AS v(
			node_uuid uuid, parent_uuid uuid, root_kind bookmark_root, node_type bookmark_type,
			title text, url text, rank_key text, is_deleted boolean, version bigint,
			created_at timestamptz, updated_at timestamptz)
	), saved AS (
		INSERT INTO bookmark_nodes (user_id,scope_id,` + nodeColumns + `)
		SELECT $1::uuid,$2::uuid,` + nodeColumns + ` FROM input
		WHERE NOT $4::boolean OR NOT EXISTS (
			SELECT 1 FROM bookmark_revisions r
			WHERE r.user_id=$1::uuid AND r.scope_id=$2::uuid AND r.node_uuid=input.node_uuid
		)
		ON CONFLICT (node_uuid) DO UPDATE SET
			parent_uuid=EXCLUDED.parent_uuid, title=EXCLUDED.title, url=EXCLUDED.url, rank_key=EXCLUDED.rank_key,
			is_deleted=EXCLUDED.is_deleted, version=EXCLUDED.version, updated_at=EXCLUDED.updated_at
		WHERE NOT $4::boolean AND bookmark_nodes.user_id=EXCLUDED.user_id AND bookmark_nodes.scope_id=EXCLUDED.scope_id
			AND bookmark_nodes.root_kind IS NULL AND bookmark_nodes.node_type=EXCLUDED.node_type
		RETURNING ` + nodeColumns + `
	)
	INSERT INTO bookmark_revisions (user_id,scope_id,version,node_uuid,node_image,recorded_at)
	SELECT $1::uuid,$2::uuid,version,node_uuid,to_jsonb(saved),$5 FROM saved
	ON CONFLICT (user_id,scope_id,version,node_uuid) DO UPDATE SET node_image=EXCLUDED.node_image`
	result, err := q.tx.Exec(q.ctx, write, q.userID, q.scopeID, data, createOnly, q.acceptedAt)
	if err != nil {
		return err
	}
	if result.RowsAffected() != int64(len(nodes)) {
		return bookmark.ErrInvalidTree
	}
	return nil
}

func (q *scopeWrite) SaveWatermarkAndReceipt(digest [32]byte, ack bookmark.Ack) error {
	if ack.Version != q.latest {
		const update = `UPDATE bookmark_sync_state SET latest_version=$3, updated_at=$4
			WHERE user_id=$1::uuid AND scope_id=$2::uuid`
		if _, err := q.tx.Exec(q.ctx, update, q.userID, q.scopeID, ack.Version, q.acceptedAt); err != nil {
			return err
		}
	}
	const receipt = `INSERT INTO bookmark_receipts (user_id,scope_id,batch_id,request_hash,response_json,committed_at)
		VALUES ($1::uuid,$2::uuid,$3::uuid,$4,$5::jsonb,$6)`
	_, err := q.tx.Exec(q.ctx, receipt, q.userID, q.scopeID, ack.BatchID, digest[:], ack, q.acceptedAt)
	return err
}
