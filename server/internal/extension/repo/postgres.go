package repo

import (
	"context"
	"errors"

	"github.com/jackc/pgx/v5"
	"github.com/jackc/pgx/v5/pgconn"
	"github.com/jackc/pgx/v5/pgxpool"

	"vanta-browser/server/internal/extension"
)

type Postgres struct{ pool *pgxpool.Pool }

var _ Repository = (*Postgres)(nil)

func NewPostgres(pool *pgxpool.Pool) *Postgres { return &Postgres{pool: pool} }

func (p *Postgres) ListPackages(ctx context.Context, userID string) ([]extension.Package, error) {
	const query = `SELECT crx_id, version, encode(sha256,'hex') FROM extension_packages
		WHERE user_id=$1::uuid ORDER BY crx_id, created_at DESC, version`
	rows, err := p.pool.Query(ctx, query, userID)
	if err != nil {
		return nil, storageError(err)
	}
	out, err := pgx.AppendRows(make([]extension.Package, 0), rows, func(row pgx.CollectableRow) (extension.Package, error) {
		var pkg extension.Package
		err := row.Scan(&pkg.CRXID, &pkg.Version, &pkg.SHA256)
		return pkg, err
	})
	return out, storageError(err)
}

func (p *Postgres) PublishPackage(ctx context.Context, userID, key string, pkg extension.Package, upload func() error) error {
	return storageError(pgx.BeginTxFunc(ctx, p.pool, pgx.TxOptions{IsoLevel: pgx.ReadCommitted}, func(tx pgx.Tx) error {
		// The immutable metadata key serializes same-version writes. A row does
		// not become visible until the private object has been accepted.
		const insert = `INSERT INTO extension_packages (user_id,crx_id,version,object_key,sha256)
			VALUES ($1::uuid,$2,$3,$4,decode($5,'hex')) ON CONFLICT (user_id,crx_id,version) DO NOTHING`
		result, err := tx.Exec(ctx, insert, userID, pkg.CRXID, pkg.Version, key, pkg.SHA256)
		if err != nil {
			return err
		}
		if result.RowsAffected() == 1 {
			return upload()
		}
		var storedKey, storedDigest string
		const previous = `SELECT object_key, encode(sha256,'hex') FROM extension_packages
			WHERE user_id=$1::uuid AND crx_id=$2 AND version=$3`
		if err := tx.QueryRow(ctx, previous, userID, pkg.CRXID, pkg.Version).Scan(&storedKey, &storedDigest); err != nil {
			return err
		}
		if storedKey != key || storedDigest != pkg.SHA256 {
			return extension.ErrAlreadyExists
		}
		return nil
	}))
}

// Resolve newer verified account-owned versions only for opted-in assignments.
// Pad version components with zeros and prefer the pinned spelling for ties.
func resolvedSQL(chosen string) string {
	return `WITH chosen AS (` + chosen + `)
	SELECT a.id::text,a.crx_id,a.scope::text,a.target_profile_id::text,a.enabled,a.auto_update,
		p.version,p.object_key,encode(p.sha256,'hex')
	FROM chosen a
	JOIN LATERAL (
		SELECT pkg.version,pkg.object_key,pkg.sha256 FROM extension_packages pkg
		WHERE pkg.user_id=a.user_id AND pkg.crx_id=a.crx_id AND (a.auto_update OR pkg.version=a.version)
		ORDER BY (string_to_array(pkg.version||'.0.0.0','.')::numeric[])[1:4] DESC,
			(pkg.version=a.version) DESC, pkg.version DESC LIMIT 1
	) p ON true ORDER BY a.crx_id,a.scope,a.target_profile_id,a.id`
}

func scanStored(row pgx.Row) (Stored, error) {
	var result Stored
	in := &result.Assignment
	err := row.Scan(&result.ID, &in.CRXID, &in.Scope, &in.ProfileID, &in.Enabled, &in.AutoUpdate,
		&in.Version, &result.ObjectKey, &result.Package.SHA256)
	result.Package.CRXID, result.Package.Version = in.CRXID, in.Version
	return result, err
}

const ownedAssignments = `SELECT * FROM account_extensions WHERE user_id=$1::uuid`

func (p *Postgres) List(ctx context.Context, userID, profileID string) ([]Stored, error) {
	var out []Stored
	options := pgx.TxOptions{IsoLevel: pgx.RepeatableRead, AccessMode: pgx.ReadOnly}
	err := pgx.BeginTxFunc(ctx, p.pool, options, func(tx pgx.Tx) error {
		query, args := resolvedSQL(ownedAssignments), []any{userID}
		if profileID != "" {
			const eligible = `SELECT EXISTS(SELECT 1 FROM browser_profiles WHERE user_id=$1::uuid AND id=$2::uuid)`
			var owned bool
			if err := tx.QueryRow(ctx, eligible, userID, profileID).Scan(&owned); err != nil {
				return err
			}
			if !owned {
				return extension.ErrNotFound
			}
			// Apply the override before filtering enabled, so a disabled
			// profile assignment can mask an enabled global one.
			const effective = `SELECT * FROM (
				SELECT DISTINCT ON (crx_id) * FROM account_extensions WHERE user_id=$1::uuid
				AND (scope='global' OR target_profile_id=$2::uuid)
				ORDER BY crx_id,(scope='profile') DESC
			) winners WHERE enabled`
			query, args = resolvedSQL(effective), append(args, profileID)
		}
		rows, err := tx.Query(ctx, query, args...)
		if err != nil {
			return err
		}
		out, err = pgx.AppendRows(make([]Stored, 0), rows, func(row pgx.CollectableRow) (Stored, error) { return scanStored(row) })
		return err
	})
	return out, storageError(err)
}

const byID = ownedAssignments + ` AND id=$2::uuid`

func (p *Postgres) Find(ctx context.Context, userID, id string) (Stored, error) {
	row, err := scanStored(p.pool.QueryRow(ctx, resolvedSQL(byID), userID, id))
	return row, storageError(err)
}

func (p *Postgres) Save(ctx context.Context, userID, id string, in extension.Assignment, prepare func(Stored) error) error {
	err := pgx.BeginTxFunc(ctx, p.pool, pgx.TxOptions{IsoLevel: pgx.ReadCommitted}, func(tx pgx.Tx) error {
		const ownedPackage = `p.user_id=$1::uuid AND p.crx_id=$4 AND p.version=$5
			AND ($3::uuid IS NULL OR EXISTS(SELECT 1 FROM browser_profiles b WHERE b.user_id=$1::uuid AND b.id=$3::uuid))`
		args := []any{userID, in.Scope, in.ProfileID, in.CRXID, in.Version, in.Enabled, in.AutoUpdate}
		const insert = `INSERT INTO account_extensions (user_id,crx_id,scope,target_profile_id,version,download_url,sha256,enabled,auto_update)
			SELECT p.user_id,p.crx_id,$2::extension_scope,$3::uuid,p.version,p.object_key,p.sha256,$6,$7
			FROM extension_packages p WHERE ` + ownedPackage + ` RETURNING id::text`
		const update = `UPDATE account_extensions a SET crx_id=p.crx_id,scope=$2::extension_scope,target_profile_id=$3::uuid,
			version=p.version,download_url=p.object_key,sha256=p.sha256,enabled=$6,auto_update=$7,updated_at=clock_timestamp()
			FROM extension_packages p WHERE a.user_id=$1::uuid AND a.id=$8::uuid AND ` + ownedPackage + ` RETURNING a.id::text`
		query := insert
		if id != "" {
			query, args = update, append(args, id)
		}
		var saved string
		if err := tx.QueryRow(ctx, query, args...).Scan(&saved); err != nil {
			return err
		}
		row, err := scanStored(tx.QueryRow(ctx, resolvedSQL(byID), userID, saved))
		if err != nil {
			return err
		}
		return prepare(row)
	})
	return storageError(err)
}

func (p *Postgres) Delete(ctx context.Context, userID, id string) error {
	const remove = `DELETE FROM account_extensions WHERE user_id=$1::uuid AND id=$2::uuid`
	result, err := p.pool.Exec(ctx, remove, userID, id)
	if err != nil {
		return storageError(err)
	}
	if result.RowsAffected() == 0 {
		return extension.ErrNotFound
	}
	return nil
}

func storageError(err error) error {
	switch {
	case err == nil:
		return nil
	case errors.Is(err, pgx.ErrNoRows), errors.Is(err, extension.ErrNotFound):
		return extension.ErrNotFound
	case errors.Is(err, extension.ErrAlreadyExists):
		return extension.ErrAlreadyExists
	}
	var pg *pgconn.PgError
	if errors.As(err, &pg) {
		switch pg.Code {
		case "23505":
			return extension.ErrAlreadyExists
		case "23503":
			return extension.ErrNotFound
		}
	}
	return extension.ErrUnavailable
}
