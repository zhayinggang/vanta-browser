package service

import (
	"context"
	"errors"
	"time"
	"unicode/utf8"

	"vanta-browser/server/internal/auth"
)

func (s *Authentication) Refresh(ctx context.Context, in auth.Refresh) (auth.Tokens, error) {
	oldHash, err := auth.RefreshHash(in.Token)
	if err != nil {
		return auth.Tokens{}, err
	}
	refresh, newHash, err := auth.NewRefreshToken()
	if err != nil {
		return auth.Tokens{}, auth.ErrUnavailable
	}
	if err := ctx.Err(); err != nil {
		return auth.Tokens{}, err
	}
	// Once a refresh starts, disconnected clients cannot interrupt a replay's
	// revocation. Bound the work independently of the HTTP connection.
	transaction, cancel := context.WithTimeout(context.WithoutCancel(ctx), 5*time.Second)
	defer cancel()
	session, err := s.accounts.Rotate(transaction, oldHash, newHash, time.Now().Add(auth.RefreshTTL))
	if errors.Is(err, auth.ErrRefreshTokenRevoked) {
		s.recordRevocations(ctx, session.ID)
	}
	if err != nil {
		return auth.Tokens{}, err
	}
	return s.tokenPair(session, refresh)
}

func (s *Authentication) Verify(ctx context.Context, token string) (auth.Principal, error) {
	principal, err := s.tokens.Parse(token, time.Now())
	if err != nil {
		return auth.Principal{}, err
	}
	revoked, err := s.revocations.Has(ctx, principal.SessionID)
	if err != nil {
		return auth.Principal{}, err
	}
	if revoked {
		return auth.Principal{}, auth.ErrRefreshTokenRevoked
	}
	// A Redis miss also occurs after eviction, restart, or a failed index
	// write. Require the durable session state before accepting the token.
	active, err := s.accounts.IsSessionActive(ctx, principal)
	if err != nil {
		return auth.Principal{}, err
	}
	if !active {
		return auth.Principal{}, auth.ErrRefreshTokenRevoked
	}
	return principal, nil
}

func (s *Authentication) Logout(ctx context.Context, principal auth.Principal) error {
	return s.KickSession(ctx, principal.UserID, principal.SessionID)
}

// KickSession is for trusted server-side callers that have already authorized
// the operation. The store scopes the revocation to the owning account.
func (s *Authentication) KickSession(ctx context.Context, userID, sessionID string) error {
	if !auth.ValidID(userID) || !auth.ValidID(sessionID) {
		return auth.ErrUnauthorized
	}
	if err := s.accounts.Revoke(ctx, userID, sessionID); err != nil {
		return err
	}
	s.recordRevocations(ctx, sessionID)
	return nil
}

// ChangePassword is the server-side entry point for an authenticated account.
// The store rechecks the acting session and current hash in its transaction.
func (s *Authentication) ChangePassword(ctx context.Context, actor auth.Principal, current, replacement string) error {
	if !auth.ValidID(actor.UserID) || !auth.ValidID(actor.SessionID) || !auth.ValidID(actor.DeviceID) {
		return auth.ErrUnauthorized
	}
	if current == "" || utf8.RuneCountInString(replacement) < 12 {
		return auth.ErrInvalidArgument
	}
	if err := s.codes.AllowPassword(ctx, actor.UserID); err != nil {
		return err
	}
	user, err := s.accounts.FindByID(ctx, actor.UserID)
	if err != nil {
		return err
	}
	valid, err := s.verifyPassword(ctx, current, user.PasswordHash)
	if err != nil {
		return err
	}
	if !valid {
		return auth.ErrUnauthorized
	}
	hash, err := s.hashPassword(ctx, auth.RegistrationPassword(replacement))
	if err != nil {
		return err
	}
	sessions, err := s.accounts.ChangePassword(ctx, actor, user.PasswordHash, hash)
	if err != nil {
		return err
	}
	s.recordRevocations(ctx, sessions...)
	return nil
}

func (s *Authentication) recordRevocations(ctx context.Context, sessions ...string) {
	cache, cancel := context.WithTimeout(context.WithoutCancel(ctx), time.Second)
	defer cancel()
	// PostgreSQL has committed. A Redis write failure cannot undo the revoke
	// or make a changed password appear to have failed. Verify checks the DB on a miss.
	_ = s.revocations.Record(cache, sessions)
}
