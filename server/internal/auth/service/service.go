package service

import (
	"context"

	"vanta-browser/server/internal/auth"
)

type Service interface {
	RequestOTP(context.Context, auth.OTPRequest) error
	Register(context.Context, auth.Register) (auth.AccountID, error)
	Login(context.Context, auth.Login) (auth.Tokens, error)
	Refresh(context.Context, auth.Refresh) (auth.Tokens, error)
	Logout(context.Context, auth.Principal) error
}
