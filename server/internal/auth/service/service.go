package service

import (
	"context"

	"vanta-browser/server/internal/auth"
)

type Registrar interface {
	Register(context.Context, auth.Register) (auth.AccountID, error)
}

type Service interface {
	Registrar
	RequestOTP(context.Context, auth.OTPRequest) error
	Login(context.Context, auth.Login) (auth.Tokens, error)
	Refresh(context.Context, auth.Refresh) (auth.Tokens, error)
	Logout(context.Context, auth.Principal) error
}

// A future OAuth 2.0 or enterprise SSO adapter verifies its provider's
// callback before returning a stable issuer/subject identity. Account linking
// and local token issuance remain separate service decisions.
type FederatedProvider interface {
	VerifyCallback(ctx context.Context, callback string) (FederatedIdentity, error)
}

type FederatedIdentity struct{ Issuer, Subject string }
