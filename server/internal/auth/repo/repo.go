package repo

import (
	"context"
	"time"
)

type User struct {
	ID, Email, Phone, PasswordHash, Status string
	CreatedAt                              time.Time
}
type Session struct {
	ID, UserID, DeviceID string
	RefreshHash          [32]byte
	ExpiresAt            time.Time
	RevokedAt            *time.Time
}
type UserWriter interface {
	CreateUser(context.Context, User) (string, error)
}

type UserTransactions interface {
	WithinUserTx(context.Context, func(UserWriter) error) error
}

type Repository interface {
	UserWriter
	FindByAccount(context.Context, string) (User, error)
	CreateSession(context.Context, Session) error
	// Rotate atomically archives the old hash. Reuse of an archived hash revokes its session.
	Rotate(ctx context.Context, oldHash, newHash [32]byte, expires time.Time) (Session, error)
	Revoke(ctx context.Context, userID, sessionID string) error
}
