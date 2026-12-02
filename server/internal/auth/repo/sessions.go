package repo

import (
	"bytes"
	"context"
	"errors"
	"time"

	"github.com/jackc/pgx/v5"

	"vanta-browser/server/internal/auth"
)

func (p *Postgres) CreateSession(ctx context.Context, session Session, expectedPasswordHash string) (Session, error) {
	err := pgx.BeginTxFunc(ctx, p.pool, pgx.TxOptions{IsoLevel: pgx.ReadCommitted}, func(tx pgx.Tx) error {
		var status, hash string
		err := tx.QueryRow(ctx, `SELECT status::text, COALESCE(password_hash,'') FROM users
			WHERE id=$1::uuid FOR SHARE`, session.UserID).Scan(&status, &hash)
		if errors.Is(err, pgx.ErrNoRows) {
			return auth.ErrUnauthorized
		}
		if err != nil {
			return err
		}
		if status != "active" {
			return auth.ErrForbidden
		}
		if hash != expectedPasswordHash {
			return auth.ErrUnauthorized
		}
		const insert = `INSERT INTO user_sessions (user_id, device_id, refresh_token_hash, expires_at)
			VALUES ($1::uuid, $2::uuid, $3, $4) RETURNING id::text, device_id::text`
		return tx.QueryRow(ctx, insert, session.UserID, session.DeviceID, session.RefreshHash[:], session.ExpiresAt).
			Scan(&session.ID, &session.DeviceID)
	})
	if err != nil {
		return Session{}, postgresError(err)
	}
	return session, nil
}

func (p *Postgres) Rotate(ctx context.Context, oldHash, newHash [32]byte, expires time.Time) (Session, error) {
	if oldHash == newHash {
		return Session{}, auth.ErrUnavailable
	}
	var session Session
	var revoked bool
	err := pgx.BeginTxFunc(ctx, p.pool, pgx.TxOptions{IsoLevel: pgx.ReadCommitted}, func(tx pgx.Tx) error {
		// A single snapshot finds either the current hash or its history entry.
		// A second read, after taking locks, sees any concurrent rotation.
		const resolve = `SELECT id::text, user_id::text FROM user_sessions WHERE refresh_token_hash=$1
			UNION ALL
			SELECT s.id::text, s.user_id::text FROM session_refresh_history h
			JOIN user_sessions s ON s.id=h.session_id WHERE h.token_hash=$1`
		if err := tx.QueryRow(ctx, resolve, oldHash[:]).Scan(&session.ID, &session.UserID); err != nil {
			return err
		}
		// Account changes lock the user before its sessions. Use the same order.
		var status string
		if err := tx.QueryRow(ctx, `SELECT status::text FROM users WHERE id=$1::uuid FOR SHARE`, session.UserID).Scan(&status); err != nil {
			return err
		}
		var current []byte
		const lockSession = `SELECT device_id::text, refresh_token_hash, expires_at, revoked_at
			FROM user_sessions WHERE id=$1::uuid AND user_id=$2::uuid FOR UPDATE`
		if err := tx.QueryRow(ctx, lockSession, session.ID, session.UserID).
			Scan(&session.DeviceID, &current, &session.ExpiresAt, &session.RevokedAt); err != nil {
			return err
		}
		copy(session.RefreshHash[:], current)
		if session.RevokedAt != nil {
			revoked = true
			return nil
		}
		if !bytes.Equal(current, oldHash[:]) || status != "active" {
			revoked = true
			// Report the security rejection only after the revocation commits.
			return tx.QueryRow(ctx, `UPDATE user_sessions SET revoked_at=clock_timestamp() WHERE id=$1::uuid
				RETURNING revoked_at`, session.ID).Scan(&session.RevokedAt)
		}
		if !session.ExpiresAt.After(time.Now()) {
			return auth.ErrUnauthorized
		}
		if _, err := tx.Exec(ctx, `INSERT INTO session_refresh_history (token_hash, session_id)
			VALUES ($1,$2::uuid)`, oldHash[:], session.ID); err != nil {
			return err
		}
		if _, err := tx.Exec(ctx, `UPDATE user_sessions SET refresh_token_hash=$2, expires_at=$3
			WHERE id=$1::uuid`, session.ID, newHash[:], expires); err != nil {
			return err
		}
		session.RefreshHash, session.ExpiresAt = newHash, expires
		return nil
	})
	if errors.Is(err, pgx.ErrNoRows) {
		return Session{}, auth.ErrUnauthorized
	}
	if err != nil {
		return Session{}, postgresError(err)
	}
	if revoked {
		return session, auth.ErrRefreshTokenRevoked
	}
	return session, nil
}

func (p *Postgres) IsSessionActive(ctx context.Context, principal auth.Principal) (bool, error) {
	const query = `SELECT EXISTS (
		SELECT 1 FROM user_sessions s JOIN users u ON u.id=s.user_id
		WHERE s.id=$1::uuid AND s.user_id=$2::uuid AND s.device_id=$3::uuid
		AND s.revoked_at IS NULL AND s.expires_at > clock_timestamp() AND u.status='active')`
	var active bool
	err := p.pool.QueryRow(ctx, query, principal.SessionID, principal.UserID, principal.DeviceID).Scan(&active)
	return active, postgresError(err)
}

func (p *Postgres) Revoke(ctx context.Context, userID, sessionID string) error {
	const update = `UPDATE user_sessions SET revoked_at=COALESCE(revoked_at, clock_timestamp())
		WHERE user_id=$1::uuid AND id=$2::uuid`
	result, err := p.pool.Exec(ctx, update, userID, sessionID)
	if err != nil {
		return postgresError(err)
	}
	if result.RowsAffected() == 0 {
		return auth.ErrUnauthorized
	}
	return nil
}

func (p *Postgres) ChangePassword(ctx context.Context, actor auth.Principal, expectedHash, newHash string) ([]string, error) {
	var sessions []string
	err := pgx.BeginTxFunc(ctx, p.pool, pgx.TxOptions{IsoLevel: pgx.ReadCommitted}, func(tx pgx.Tx) error {
		// Updating the user first serializes with new sessions and refresh. The
		// whole change rolls back if the acting session has already been revoked.
		const change = `UPDATE users SET password_hash=$3 WHERE id=$1::uuid AND password_hash=$2 AND status='active'`
		result, err := tx.Exec(ctx, change, actor.UserID, expectedHash, newHash)
		if err != nil {
			return err
		}
		if result.RowsAffected() == 0 {
			return auth.ErrUnauthorized
		}
		const actorSession = `SELECT 1 FROM user_sessions WHERE id=$1::uuid AND user_id=$2::uuid
			AND device_id=$3::uuid AND revoked_at IS NULL AND expires_at > clock_timestamp() FOR UPDATE`
		var found int
		if err := tx.QueryRow(ctx, actorSession, actor.SessionID, actor.UserID, actor.DeviceID).Scan(&found); err != nil {
			return err
		}
		const revoke = `UPDATE user_sessions SET revoked_at=clock_timestamp()
			WHERE user_id=$1::uuid AND revoked_at IS NULL RETURNING id::text`
		rows, err := tx.Query(ctx, revoke, actor.UserID)
		if err != nil {
			return err
		}
		sessions, err = pgx.CollectRows(rows, pgx.RowTo[string])
		return err
	})
	if errors.Is(err, pgx.ErrNoRows) {
		return nil, auth.ErrUnauthorized
	}
	if err != nil {
		return nil, postgresError(err)
	}
	return sessions, nil
}
