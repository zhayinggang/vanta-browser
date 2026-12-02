package repo

import (
	"context"
	"errors"

	"github.com/jackc/pgx/v5"
	"github.com/jackc/pgx/v5/pgconn"
	"github.com/jackc/pgx/v5/pgxpool"

	"vanta-browser/server/internal/profile"
)

type Postgres struct{ pool *pgxpool.Pool }

func NewPostgres(pool *pgxpool.Pool) *Postgres { return &Postgres{pool: pool} }

const profileColumns = `id::text, name, fingerprint_json, bookmark_sync_mode::text, proxy_cipher IS NOT NULL, updated_at`
const ownedProfile = ` FROM browser_profiles WHERE user_id=$1::uuid AND id=$2::uuid`
const templateColumns = `id::text, name, fingerprint_json, created_at`

func profileFields(p *profile.Profile) []any {
	return []any{&p.ID, &p.Name, &p.Fingerprint, &p.Mode, &p.HasProxy, &p.UpdatedAt}
}

func scanProfile(row pgx.Row) (profile.Profile, error) {
	var p profile.Profile
	err := storageError(row.Scan(profileFields(&p)...))
	return p, err
}

func scanTemplate(row pgx.Row) (profile.Template, error) {
	var t profile.Template
	err := storageError(row.Scan(&t.ID, &t.Name, &t.Fingerprint, &t.CreatedAt))
	return t, err
}

func (p *Postgres) ListTemplates(ctx context.Context, userID string) ([]profile.Template, error) {
	rows, err := p.pool.Query(ctx, `SELECT `+templateColumns+` FROM profile_templates
		WHERE user_id=$1::uuid ORDER BY created_at DESC, id`, userID)
	if err != nil {
		return nil, storageError(err)
	}
	items, err := pgx.CollectRows(rows, func(row pgx.CollectableRow) (profile.Template, error) { return scanTemplate(row) })
	return items, storageError(err)
}

func (p *Postgres) GetTemplate(ctx context.Context, userID, templateID string) (profile.Template, error) {
	return scanTemplate(p.pool.QueryRow(ctx, `SELECT `+templateColumns+` FROM profile_templates
		WHERE user_id=$1::uuid AND id=$2::uuid`, userID, templateID))
}

func (p *Postgres) InsertTemplate(ctx context.Context, userID string, input profile.SaveTemplate) (profile.Template, error) {
	const insert = `INSERT INTO profile_templates (user_id,name,fingerprint_json)
		VALUES ($1::uuid,$2,$3::jsonb) RETURNING ` + templateColumns
	return scanTemplate(p.pool.QueryRow(ctx, insert, userID, input.Name, input.Fingerprint))
}

func (p *Postgres) List(ctx context.Context, userID string) ([]profile.Profile, error) {
	rows, err := p.pool.Query(ctx, `SELECT `+profileColumns+` FROM browser_profiles
		WHERE user_id=$1::uuid ORDER BY updated_at DESC, id`, userID)
	if err != nil {
		return nil, storageError(err)
	}
	items, err := pgx.CollectRows(rows, func(row pgx.CollectableRow) (profile.Profile, error) { return scanProfile(row) })
	return items, storageError(err)
}

func (p *Postgres) Get(ctx context.Context, userID, profileID string) (profile.Profile, error) {
	return scanProfile(p.pool.QueryRow(ctx, `SELECT `+profileColumns+ownedProfile, userID, profileID))
}

func (p *Postgres) GetRuntime(ctx context.Context, userID, profileID string) (Record, error) {
	var record Record
	var envelope Envelope
	var keyID *string
	const query = `SELECT ` + profileColumns + `, proxy_cipher, proxy_nonce, proxy_wrapped_dek, proxy_key_id` + ownedProfile
	err := p.pool.QueryRow(ctx, query, userID, profileID).Scan(append(profileFields(&record.Profile),
		&envelope.Ciphertext, &envelope.Nonce, &envelope.WrappedDEK, &keyID)...)
	if err != nil {
		return Record{}, storageError(err)
	}
	if keyID != nil {
		envelope.KeyID = *keyID
		record.Proxy = &envelope
	}
	return record, nil
}

func recordArgs(userID string, record Record) []any {
	p := record.Profile
	args := []any{userID, p.ID, p.Name, p.Fingerprint, p.Mode}
	if record.Proxy == nil {
		return append(args, nil, nil, nil, nil)
	}
	e := record.Proxy
	return append(args, e.Ciphertext, e.Nonce, e.WrappedDEK, e.KeyID)
}

func (p *Postgres) Insert(ctx context.Context, userID string, record Record) (profile.Profile, error) {
	const insert = `INSERT INTO browser_profiles (user_id,id,name,fingerprint_json,bookmark_sync_mode,
		proxy_cipher,proxy_nonce,proxy_wrapped_dek,proxy_key_id)
		VALUES ($1::uuid,$2::uuid,$3,$4::jsonb,$5::bookmark_scope_mode,$6,$7,$8,$9) RETURNING ` + profileColumns
	return scanProfile(p.pool.QueryRow(ctx, insert, recordArgs(userID, record)...))
}

func (p *Postgres) Update(ctx context.Context, userID string, record Record) (profile.Profile, error) {
	const update = `UPDATE browser_profiles SET name=$3, fingerprint_json=$4::jsonb, bookmark_sync_mode=$5::bookmark_scope_mode,
		proxy_cipher=$6, proxy_nonce=$7, proxy_wrapped_dek=$8, proxy_key_id=$9,
		updated_at=GREATEST(clock_timestamp(), updated_at+interval '1 microsecond')
		WHERE user_id=$1::uuid AND id=$2::uuid RETURNING ` + profileColumns
	return scanProfile(p.pool.QueryRow(ctx, update, recordArgs(userID, record)...))
}

func (p *Postgres) Delete(ctx context.Context, userID, profileID string) error {
	result, err := p.pool.Exec(ctx, `DELETE FROM browser_profiles WHERE user_id=$1::uuid AND id=$2::uuid`, userID, profileID)
	if err == nil && result.RowsAffected() == 0 {
		return profile.ErrNotFound
	}
	return storageError(err)
}

func storageError(err error) error {
	if err == nil {
		return nil
	}
	if errors.Is(err, pgx.ErrNoRows) || errors.Is(err, profile.ErrNotFound) {
		return profile.ErrNotFound
	}
	var pgErr *pgconn.PgError
	if errors.As(err, &pgErr) && pgErr.Code == "23505" && pgErr.ConstraintName == "profile_templates_user_id_name_key" {
		return profile.ErrAlreadyExists
	}
	return profile.ErrUnavailable
}
