package repo

import (
	"context"
	"time"

	"vanta-browser/server/internal/auth"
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

type LoginStore interface {
	FindByAccount(context.Context, string) (User, error)
	CreateSession(ctx context.Context, session Session, expectedPasswordHash string) (Session, error)
}

type Repository interface {
	LoginStore
	FindByID(context.Context, string) (User, error)
	IsSessionActive(context.Context, auth.Principal) (bool, error)
	// Rotate atomically archives the old hash. Reuse of an archived hash revokes its session.
	Rotate(ctx context.Context, oldHash, newHash [32]byte, expires time.Time) (Session, error)
	Revoke(ctx context.Context, userID, sessionID string) error
	ChangePassword(ctx context.Context, actor auth.Principal, expectedHash, newHash string) ([]string, error)
}
