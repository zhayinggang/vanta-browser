package auth

import (
	"context"
	"encoding/json"
	"errors"
)

type Principal struct {
	UserID, SessionID, DeviceID string
}

type VerifyFunc func(context.Context, string) (Principal, error)

type Device struct {
	ID       string `json:"device_id" binding:"required,uuid"`
	Platform string `json:"platform" binding:"oneof=windows macos android ios"`
}

type Login struct {
	Method   string `json:"method" binding:"oneof=password otp"`
	Account  string `json:"account,omitempty" binding:"required_if=Method password,excluded_if=Method otp"`
	Password string `json:"password,omitempty" binding:"required_if=Method password,excluded_if=Method otp"`
	Target   string `json:"target,omitempty" binding:"required_if=Method otp,excluded_if=Method password"`
	Code     string `json:"code,omitempty" binding:"required_if=Method otp,excluded_if=Method password,omitempty,len=6,numeric"`
	Device   Device `json:"device" binding:"required"`
}

type OTPRequest struct {
	Target  string `json:"target" binding:"required"`
	Purpose string `json:"purpose" binding:"oneof=register login"`
}

type Register struct {
	Target   string               `json:"target" binding:"required"`
	Code     string               `json:"code" binding:"required,len=6,numeric"`
	Password RegistrationPassword `json:"password,omitempty" binding:"omitempty,min=12"`
}

// An omitted password selects OTP-only registration. An explicit null or empty
// string is invalid under the registration API.
type RegistrationPassword string

func (p *RegistrationPassword) UnmarshalJSON(data []byte) error {
	var value string
	if err := json.Unmarshal(data, &value); err != nil || value == "" {
		return ErrInvalidRegistration
	}
	*p = RegistrationPassword(value)
	return nil
}

var (
	ErrInvalidRegistration = errors.New("invalid registration")
	ErrAccountExists       = errors.New("account already exists")
	ErrUnavailable         = errors.New("authentication dependency unavailable")
)

// ConsumeRegistrationCode redeems exactly the issuance validated by Verify.
// Expiry, replacement, or a previous redemption invalidate the proof.
type ConsumeRegistrationCode func(context.Context) error

type RegistrationCodeVerifier interface {
	Verify(ctx context.Context, target, code string) (ConsumeRegistrationCode, error)
}

type Refresh struct {
	Token string `json:"refresh_token" binding:"required"`
}
type AccountID struct {
	ID string `json:"id"`
}
type Tokens struct {
	UserID           string `json:"user_id"`
	SessionID        string `json:"session_id"`
	TokenType        string `json:"token_type"`
	AccessToken      string `json:"access_token"`
	RefreshToken     string `json:"refresh_token"`
	ExpiresIn        int64  `json:"expires_in"`
	RefreshExpiresIn int64  `json:"refresh_expires_in"`
}
