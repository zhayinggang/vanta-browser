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
