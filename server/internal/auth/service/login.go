package service

import (
	"context"
	"crypto/rand"
	"errors"
	"fmt"
	"math/big"
	"strings"
	"time"

	"vanta-browser/server/internal/auth"
	"vanta-browser/server/internal/auth/repo"
)

type OTPSender interface {
	Send(context.Context, auth.OTPMessage) error
}

type Authentication struct {
	*Registration
	accounts    repo.Repository
	codes       *repo.OTPCodes
	sender      OTPSender
	tokens      *auth.AccessTokens
	revocations auth.RevocationIndex
}

func NewAuthentication(registration *Registration, accounts repo.Repository, codes *repo.OTPCodes,
	sender OTPSender, tokens *auth.AccessTokens, revocations auth.RevocationIndex) *Authentication {
	return &Authentication{Registration: registration, accounts: accounts, codes: codes,
		sender: sender, tokens: tokens, revocations: revocations}
}

func (s *Authentication) RequestOTP(ctx context.Context, in auth.OTPRequest) error {
	target, err := normalizeTarget(in.Target)
	if err != nil || (in.Purpose != auth.PurposeLogin && in.Purpose != auth.PurposeRegister) {
		return auth.ErrInvalidArgument
	}
	if s.sender == nil {
		return auth.ErrUnavailable
	}
	channel := "sms"
	if strings.Contains(target, "@") {
		channel = "email"
	}
	number, err := rand.Int(rand.Reader, big.NewInt(1_000_000))
	if err != nil {
		return auth.ErrUnavailable
	}
	message := auth.OTPMessage{Channel: channel, Target: target, Purpose: in.Purpose,
		Code: fmt.Sprintf("%06d", number.Int64()), IssuanceID: rand.Text()}
	err = s.codes.Issue(ctx, message)
	if err == nil {
		if sendErr := s.sender.Send(ctx, message); sendErr != nil {
			err = auth.ErrUnavailable
		}
	}
	// Delivery does not query account existence. A failed delivery cannot
	// erase a replacement issuance or refund the request's rate limit. Also
	// discard a reservation whose Redis acknowledgement may have been lost.
	if errors.Is(err, auth.ErrUnavailable) {
		cleanup, cancel := context.WithTimeout(context.WithoutCancel(ctx), time.Second)
		defer cancel()
		_ = s.codes.Discard(cleanup, message)
	}
	return err
}

func (s *Authentication) Login(ctx context.Context, in auth.Login) (auth.Tokens, error) {
	if !auth.ValidID(in.Device.ID) || !validPlatform(in.Device.Platform) {
		return auth.Tokens{}, auth.ErrInvalidArgument
	}
	var target string
	var err error
	switch in.Method {
	case "password":
		target, err = normalizeTarget(in.Account)
		if err != nil || in.Password == "" || in.Target != "" || in.Code != "" {
			return auth.Tokens{}, auth.ErrInvalidArgument
		}
		err = s.codes.AllowPassword(ctx, target)
	case "otp":
		target, err = normalizeTarget(in.Target)
		if err != nil || !otpCode.MatchString(in.Code) || in.Account != "" || in.Password != "" {
			return auth.Tokens{}, auth.ErrInvalidArgument
		}
		err = s.codes.ConsumeLogin(ctx, target, in.Code)
	default:
		return auth.Tokens{}, auth.ErrInvalidArgument
	}
	if err != nil {
		return auth.Tokens{}, err
	}
	user, lookupErr := s.accounts.FindByAccount(ctx, target)
	if lookupErr != nil && !errors.Is(lookupErr, auth.ErrUnauthorized) {
		return auth.Tokens{}, lookupErr
	}
	if in.Method == "password" {
		valid, err := s.verifyPassword(ctx, in.Password, user.PasswordHash)
		if err != nil {
			return auth.Tokens{}, err
		}
		if !valid {
			return auth.Tokens{}, auth.ErrUnauthorized
		}
	}
	if lookupErr != nil {
		return auth.Tokens{}, lookupErr
	}
	if user.Status != "active" {
		return auth.Tokens{}, auth.ErrForbidden
	}
	refresh, hash, err := auth.NewRefreshToken()
	if err != nil {
		return auth.Tokens{}, auth.ErrUnavailable
	}
	session, err := s.accounts.CreateSession(ctx, repo.Session{UserID: user.ID, DeviceID: in.Device.ID,
		RefreshHash: hash, ExpiresAt: time.Now().Add(auth.RefreshTTL)}, user.PasswordHash)
	if err != nil {
		return auth.Tokens{}, err
	}
	return s.tokenPair(session, refresh)
}

func (s *Authentication) tokenPair(session repo.Session, refresh string) (auth.Tokens, error) {
	access, err := s.tokens.Sign(auth.Principal{UserID: session.UserID, SessionID: session.ID, DeviceID: session.DeviceID}, time.Now())
	if err != nil {
		return auth.Tokens{}, auth.ErrUnavailable
	}
	return auth.Tokens{UserID: session.UserID, SessionID: session.ID, TokenType: "Bearer", AccessToken: access,
		RefreshToken: refresh, ExpiresIn: int64(auth.AccessTTL.Seconds()), RefreshExpiresIn: int64(auth.RefreshTTL.Seconds())}, nil
}

func validPlatform(platform string) bool {
	switch platform {
	case "windows", "macos", "android", "ios":
		return true
	default:
		return false
	}
}
