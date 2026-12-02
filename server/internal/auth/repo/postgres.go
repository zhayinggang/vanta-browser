package repo

import (
	"context"
	"errors"
	"io"
	"net"
	"strings"

	"github.com/jackc/pgx/v5"
	"github.com/jackc/pgx/v5/pgconn"
	"github.com/jackc/pgx/v5/pgxpool"

	"vanta-browser/server/internal/auth"
)

type Postgres struct{ pool *pgxpool.Pool }

func NewPostgres(pool *pgxpool.Pool) *Postgres { return &Postgres{pool: pool} }

func (p *Postgres) WithinUserTx(ctx context.Context, f func(UserWriter) error) error {
	err := pgx.BeginFunc(ctx, p.pool, func(tx pgx.Tx) error {
		return f(userTx{tx})
	})
	return postgresError(err)
}

func postgresError(err error) error {
	var pgErr *pgconn.PgError
	var connErr *pgconn.ConnectError
	var netErr net.Error
	switch {
	case errors.As(err, &connErr), errors.As(err, &netErr), errors.Is(err, io.EOF), errors.Is(err, io.ErrUnexpectedEOF):
		return auth.ErrUnavailable
	case errors.As(err, &pgErr):
		if pgErr.Code == "23505" && pgErr.TableName == "users" &&
			(pgErr.ConstraintName == "users_email_uq" || pgErr.ConstraintName == "users_phone_uq") {
			return auth.ErrAccountExists
		}
		if strings.HasPrefix(pgErr.Code, "08") || pgErr.Code == "57P01" || pgErr.Code == "53300" {
			return auth.ErrUnavailable
		}
	}
	return err
}

const selectUser = `SELECT id::text, COALESCE(email,''), COALESCE(phone,''),
		COALESCE(password_hash,''), status::text, created_at FROM users WHERE `

func (p *Postgres) FindByAccount(ctx context.Context, account string) (User, error) {
	query := selectUser + `phone = $1`
	if strings.Contains(account, "@") {
		query = selectUser + `lower(email) = $1`
	}
	return scanUser(p.pool.QueryRow(ctx, query, account))
}

func (p *Postgres) FindByID(ctx context.Context, id string) (User, error) {
	return scanUser(p.pool.QueryRow(ctx, selectUser+`id = $1::uuid`, id))
}

func scanUser(row pgx.Row) (User, error) {
	var user User
	err := row.Scan(&user.ID, &user.Email, &user.Phone, &user.PasswordHash, &user.Status, &user.CreatedAt)
	if errors.Is(err, pgx.ErrNoRows) {
		return User{}, auth.ErrUnauthorized
	}
	return user, postgresError(err)
}

type userTx struct{ tx pgx.Tx }

func (u userTx) CreateUser(ctx context.Context, user User) (string, error) {
	const insert = `INSERT INTO users (email, phone, password_hash)
		VALUES (NULLIF($1, ''), NULLIF($2, ''), NULLIF($3, '')) RETURNING id::text`
	var id string
	err := u.tx.QueryRow(ctx, insert, user.Email, user.Phone, user.PasswordHash).Scan(&id)
	return id, err
}
