package auth

import (
	"context"
	"encoding/json"
	"errors"
	"regexp"
	"time"
)

type Principal struct {
	UserID, SessionID, DeviceID string
	ExpiresAt                   time.Time
}

type principalKey struct{}

func WithPrincipal(ctx context.Context, principal Principal) context.Context {
	return context.WithValue(ctx, principalKey{}, principal)
}

func PrincipalFromContext(ctx context.Context) (Principal, bool) {
	principal, ok := ctx.Value(principalKey{}).(Principal)
	return principal, ok
}

type VerifyFunc func(context.Context, string) (Principal, error)

type RevocationIndex interface {
	Has(ctx context.Context, sessionID string) (bool, error)
	Record(ctx context.Context, sessions []string) error
}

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

const (
	PurposeRegister = "register"
	PurposeLogin    = "login"
	AccessTTL       = 2 * time.Hour
	RefreshTTL      = 30 * 24 * time.Hour
)

type OTPMessage struct {
	Channel    string `json:"channel"`
	Target     string `json:"target"`
	Purpose    string `json:"purpose"`
	Code       string `json:"code"`
	IssuanceID string `json:"issuance_id"`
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
	ErrInvalidArgument     = errors.New("invalid authentication input")
	ErrAccountExists       = errors.New("account already exists")
	ErrUnauthorized        = errors.New("authentication required")
	ErrForbidden           = errors.New("authentication forbidden")
	ErrRefreshTokenRevoked = errors.New("device session revoked")
	ErrUnavailable         = errors.New("authentication dependency unavailable")
)

type RateLimit struct{ RetryAfter time.Duration }

func (*RateLimit) Error() string { return "authentication rate limited" }

var idPattern = regexp.MustCompile(`^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$`)

func ValidID(id string) bool { return idPattern.MatchString(id) }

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
