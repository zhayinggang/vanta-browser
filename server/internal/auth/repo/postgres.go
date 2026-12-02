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

type userTx struct{ tx pgx.Tx }

func (u userTx) CreateUser(ctx context.Context, user User) (string, error) {
	const insert = `INSERT INTO users (email, phone, password_hash)
		VALUES (NULLIF($1, ''), NULLIF($2, ''), NULLIF($3, '')) RETURNING id::text`
	var id string
	err := u.tx.QueryRow(ctx, insert, user.Email, user.Phone, user.PasswordHash).Scan(&id)
	return id, err
}
