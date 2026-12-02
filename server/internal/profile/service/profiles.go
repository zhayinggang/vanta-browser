package service

import (
	"context"
	"crypto/rand"
	"encoding/json"
	"fmt"
	"math/big"
	"net/netip"
	"regexp"
	"strings"
	"unicode"
	"unicode/utf8"

	"vanta-browser/server/internal/auth"
	"vanta-browser/server/internal/profile"
	"vanta-browser/server/internal/profile/crypt"
	"vanta-browser/server/internal/profile/repo"
)

type Profiles struct {
	store  repo.Repository
	cipher crypt.Cipher
}

var _ Service = (*Profiles)(nil)

func New(store repo.Repository, keys crypt.KeyProvider) *Profiles {
	return &Profiles{store: store, cipher: crypt.NewCipher(keys)}
}

func (s *Profiles) ListTemplates(ctx context.Context, userID string) ([]profile.Template, error) {
	items, err := s.store.ListTemplates(ctx, userID)
	if err != nil {
		return nil, err
	}
	for _, item := range items {
		if err := checkStoredFingerprint(item.Fingerprint); err != nil {
			return nil, err
		}
	}
	if items == nil {
		items = []profile.Template{}
	}
	return items, nil
}

func (s *Profiles) SaveTemplate(ctx context.Context, userID string, in profile.SaveTemplate) (profile.Template, error) {
	in.Name = strings.TrimSpace(in.Name)
	if !validName(in.Name) {
		return profile.Template{}, profile.ErrInvalid
	}
	raw, err := canonicalFingerprint(in.Fingerprint)
	if err != nil {
		return profile.Template{}, err
	}
	in.Fingerprint = raw
	return s.store.InsertTemplate(ctx, userID, in)
}

var localePresets = [...]struct{ language, timezone string }{
	{"en-US", "America/New_York"},
	{"en-GB", "Europe/London"},
	{"ja-JP", "Asia/Tokyo"},
	{"zh-CN", "Asia/Shanghai"},
}

func (s *Profiles) Generate(ctx context.Context, userID string, in profile.Generate) (json.RawMessage, error) {
	switch in.Platform {
	case "windows", "macos", "android":
	default:
		return nil, profile.ErrInvalid
	}
	if in.TemplateID == "" {
		i, err := rand.Int(rand.Reader, big.NewInt(int64(len(localePresets))))
		if err != nil {
			return nil, profile.ErrUnavailable
		}
		locale := localePresets[i.Int64()]
		return json.Marshal(map[string]any{
			"schema_version": 1, "platform": in.Platform, "locale_source": "template",
			"languages": []string{locale.language}, "timezone": locale.timezone,
		})
	}
	if !auth.ValidID(in.TemplateID) {
		return nil, profile.ErrInvalid
	}
	item, err := s.store.GetTemplate(ctx, userID, in.TemplateID)
	if err != nil {
		return nil, err
	}
	fields, err := fingerprintObject(item.Fingerprint)
	if err != nil {
		return nil, profile.ErrUnavailable
	}
	if platform, ok := fields["platform"]; ok && platform != in.Platform {
		return nil, profile.ErrInvalid
	}
	fields["platform"] = in.Platform
	fields["template_id"] = item.ID
	return json.Marshal(fields)
}

func (s *Profiles) List(ctx context.Context, userID string) ([]profile.Profile, error) {
	items, err := s.store.List(ctx, userID)
	if err != nil {
		return nil, err
	}
	for _, item := range items {
		if err := checkStoredFingerprint(item.Fingerprint); err != nil {
			return nil, err
		}
	}
	if items == nil {
		items = []profile.Profile{}
	}
	return items, nil
}

func (s *Profiles) Get(ctx context.Context, userID, id string) (profile.Profile, error) {
	if !auth.ValidID(id) {
		return profile.Profile{}, profile.ErrInvalid
	}
	item, err := s.store.Get(ctx, userID, id)
	if err != nil {
		return profile.Profile{}, err
	}
	if err := checkStoredFingerprint(item.Fingerprint); err != nil {
		return profile.Profile{}, err
	}
	return item, nil
}

func (s *Profiles) Runtime(ctx context.Context, userID, id string) (profile.Runtime, error) {
	if !auth.ValidID(id) {
		return profile.Runtime{}, profile.ErrInvalid
	}
	record, err := s.store.GetRuntime(ctx, userID, id)
	if err != nil {
		return profile.Runtime{}, err
	}
	if err := checkStoredFingerprint(record.Profile.Fingerprint); err != nil {
		return profile.Runtime{}, err
	}
	proxy, err := s.cipher.Decrypt(ctx, userID, record.Profile.ID, record.Proxy)
	if err != nil {
		return profile.Runtime{}, err
	}
	return profile.Runtime{Profile: record.Profile, Proxy: proxy}, nil
}

func (s *Profiles) Create(ctx context.Context, userID string, in profile.Write) (profile.Profile, error) {
	id, err := newProfileID()
	if err != nil {
		return profile.Profile{}, err
	}
	record, err := s.record(ctx, userID, id, in)
	if err != nil {
		return profile.Profile{}, err
	}
	return s.store.Insert(ctx, userID, record)
}

func (s *Profiles) Update(ctx context.Context, userID, id string, in profile.Write) (profile.Profile, error) {
	if !auth.ValidID(id) {
		return profile.Profile{}, profile.ErrInvalid
	}
	item, err := s.store.Get(ctx, userID, id)
	if err != nil {
		return profile.Profile{}, err
	}
	record, err := s.record(ctx, userID, item.ID, in)
	if err != nil {
		return profile.Profile{}, err
	}
	return s.store.Update(ctx, userID, record)
}

func (s *Profiles) Delete(ctx context.Context, userID, id string) error {
	if !auth.ValidID(id) {
		return profile.ErrInvalid
	}
	return s.store.Delete(ctx, userID, id)
}

func (s *Profiles) record(ctx context.Context, userID, id string, in profile.Write) (repo.Record, error) {
	name := strings.TrimSpace(in.Name)
	if !validName(name) || (in.Mode != profile.AccountShared && in.Mode != profile.ProfileIsolated) || !validProxy(in.Proxy) {
		return repo.Record{}, profile.ErrInvalid
	}
	raw, err := canonicalFingerprint(in.Fingerprint)
	if err != nil {
		return repo.Record{}, err
	}
	envelope, err := s.cipher.Encrypt(ctx, userID, id, in.Proxy)
	if err != nil {
		return repo.Record{}, err
	}
	return repo.Record{
		Profile: profile.Profile{ID: id, Name: name, Fingerprint: raw, Mode: in.Mode, HasProxy: envelope != nil},
		Proxy:   envelope,
	}, nil
}

func validName(s string) bool {
	return s != "" && utf8.RuneCountInString(s) <= 128 && !strings.ContainsRune(s, 0)
}

var dnsLabel = regexp.MustCompile(`^[A-Za-z0-9]([A-Za-z0-9-]{0,61}[A-Za-z0-9])?$`)

func validProxy(p *profile.Proxy) bool {
	if p == nil {
		return true
	}
	if p.Port == 0 || (p.Scheme != "http" && p.Scheme != "https" && p.Scheme != "socks5") ||
		strings.IndexFunc(p.Username, unicode.IsControl) >= 0 || strings.IndexFunc(p.Password, unicode.IsControl) >= 0 {
		return false
	}
	host := p.Host
	if strings.HasPrefix(host, "[") && strings.HasSuffix(host, "]") {
		address, err := netip.ParseAddr(host[1 : len(host)-1])
		return err == nil && address.Is6() && address.Zone() == ""
	}
	if address, err := netip.ParseAddr(host); err == nil {
		return address.Zone() == ""
	}
	host = strings.TrimSuffix(host, ".")
	if len(host) > 253 {
		return false
	}
	for _, label := range strings.Split(host, ".") {
		if !dnsLabel.MatchString(label) {
			return false
		}
	}
	return true
}

func newProfileID() (string, error) {
	var b [16]byte
	if _, err := rand.Read(b[:]); err != nil {
		return "", profile.ErrUnavailable
	}
	b[6] = (b[6] & 0x0f) | 0x40
	b[8] = (b[8] & 0x3f) | 0x80
	return fmt.Sprintf("%x-%x-%x-%x-%x", b[:4], b[4:6], b[6:8], b[8:10], b[10:]), nil
}
