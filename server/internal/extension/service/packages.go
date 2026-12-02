package service

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"io"
	"net/url"
	"os"
	"strings"
	"time"

	"vanta-browser/server/internal/auth"
	"vanta-browser/server/internal/extension"
	"vanta-browser/server/internal/extension/crx"
	"vanta-browser/server/internal/extension/repo"
)

const downloadTTL = 5 * time.Minute
const publishTimeout = 20 * time.Second
const presignTimeout = 5 * time.Second

type StoreSource interface {
	Fetch(ctx context.Context, crxID string) (io.ReadCloser, error)
}

type Packages struct {
	repository repo.Repository
	objects    repo.ObjectStore
	source     StoreSource
}

var _ Service = (*Packages)(nil)

func New(repository repo.Repository, objects repo.ObjectStore, source StoreSource) *Packages {
	return &Packages{repository: repository, objects: objects, source: source}
}

func (s *Packages) ListPackages(ctx context.Context, userID string) ([]extension.Package, error) {
	return s.repository.ListPackages(ctx, userID)
}

func (s *Packages) Upload(ctx context.Context, userID string, source io.Reader) (extension.Package, error) {
	if s.objects == nil {
		return extension.Package{}, extension.ErrUnavailable
	}
	return s.publish(ctx, userID, "", source)
}

func (s *Packages) Favorite(ctx context.Context, userID string, in extension.Favorite) (extension.Package, error) {
	if !extension.ValidCRXID(in.CRXID) {
		return extension.Package{}, extension.ErrInvalid
	}
	if s.objects == nil || s.source == nil {
		return extension.Package{}, extension.ErrUnavailable
	}
	source, err := s.source.Fetch(ctx, in.CRXID)
	if err != nil {
		return extension.Package{}, err
	}
	defer source.Close()
	return s.publish(ctx, userID, in.CRXID, source)
}

func (s *Packages) publish(ctx context.Context, userID, expectedID string, src io.Reader) (extension.Package, error) {
	file, err := os.CreateTemp("", "vanta-crx-")
	if err != nil {
		return extension.Package{}, extension.ErrUnavailable
	}
	defer os.Remove(file.Name())
	defer file.Close()

	invalid := extension.ErrInvalid
	if expectedID != "" {
		invalid = extension.ErrUnavailable
	}
	hash := sha256.New()
	size, err := io.Copy(io.MultiWriter(file, hash), io.LimitReader(src, extension.MaxPackageSize+1))
	if err != nil || size > extension.MaxPackageSize {
		return extension.Package{}, invalid
	}
	id, version, err := crx.Verify(file, size)
	if err != nil || (expectedID != "" && id != expectedID) {
		return extension.Package{}, invalid
	}
	var digest [32]byte
	copy(digest[:], hash.Sum(nil))
	pkg := extension.Package{CRXID: id, Version: version, SHA256: hex.EncodeToString(digest[:])}
	key := objectKey(userID, pkg.SHA256)
	if _, err := file.Seek(0, io.SeekStart); err != nil {
		return extension.Package{}, extension.ErrUnavailable
	}
	timeout, cancel := context.WithTimeout(ctx, publishTimeout)
	defer cancel()
	if err := s.repository.PublishPackage(timeout, userID, key, pkg, func() error {
		return s.objects.Put(timeout, key, file, size, digest)
	}); err != nil {
		return extension.Package{}, err
	}
	return pkg, nil
}

func (s *Packages) List(ctx context.Context, userID, profileID string) ([]extension.Item, error) {
	if profileID != "" && !auth.ValidID(profileID) {
		return nil, extension.ErrInvalid
	}
	rows, err := s.repository.List(ctx, userID, strings.ToLower(profileID))
	if err != nil {
		return nil, err
	}
	out := make([]extension.Item, 0, len(rows))
	for _, row := range rows {
		item, err := s.item(ctx, userID, row)
		if err != nil {
			return nil, err
		}
		out = append(out, item)
	}
	return out, nil
}

func (s *Packages) Assign(ctx context.Context, userID string, in extension.Assignment) (extension.Item, error) {
	return s.save(ctx, userID, "", in)
}

func (s *Packages) Update(ctx context.Context, userID, id string, in extension.Assignment) (extension.Item, error) {
	if !auth.ValidID(id) {
		return extension.Item{}, extension.ErrInvalid
	}
	return s.save(ctx, userID, id, in)
}

func (s *Packages) save(ctx context.Context, userID, id string, in extension.Assignment) (extension.Item, error) {
	if !extension.ValidCRXID(in.CRXID) || !extension.ValidVersion(in.Version) {
		return extension.Item{}, extension.ErrInvalid
	}
	switch in.Scope {
	case "profile":
		if in.ProfileID == nil || !auth.ValidID(*in.ProfileID) {
			return extension.Item{}, extension.ErrInvalid
		}
		profileID := strings.ToLower(*in.ProfileID)
		in.ProfileID = &profileID
	case "global":
		if in.ProfileID != nil {
			return extension.Item{}, extension.ErrInvalid
		}
	default:
		return extension.Item{}, extension.ErrInvalid
	}
	var item extension.Item
	err := s.repository.Save(ctx, userID, id, in, func(row repo.Stored) error {
		var err error
		item, err = s.item(ctx, userID, row)
		return err
	})
	if err != nil {
		return extension.Item{}, err
	}
	return item, nil
}

func (s *Packages) Delete(ctx context.Context, userID, id string) error {
	if !auth.ValidID(id) {
		return extension.ErrInvalid
	}
	return s.repository.Delete(ctx, userID, id)
}

func (s *Packages) Download(ctx context.Context, userID, id string) (extension.Download, error) {
	if !auth.ValidID(id) {
		return extension.Download{}, extension.ErrInvalid
	}
	row, err := s.repository.Find(ctx, userID, id)
	if err != nil {
		return extension.Download{}, err
	}
	return s.presign(ctx, userID, row)
}

func (s *Packages) item(ctx context.Context, userID string, row repo.Stored) (extension.Item, error) {
	download, err := s.presign(ctx, userID, row)
	if err != nil {
		return extension.Item{}, err
	}
	return extension.Item{ID: row.ID, Assignment: row.Assignment, Download: download}, nil
}

func (s *Packages) presign(ctx context.Context, userID string, row repo.Stored) (extension.Download, error) {
	digest := row.Package.SHA256
	if s.objects == nil || !extension.ValidCRXID(row.Package.CRXID) || !extension.ValidVersion(row.Package.Version) ||
		len(digest) != 64 || row.ObjectKey != objectKey(userID, digest) {
		return extension.Download{}, extension.ErrUnavailable
	}
	var hash [32]byte
	if _, err := hex.Decode(hash[:], []byte(digest)); err != nil {
		return extension.Download{}, extension.ErrUnavailable
	}
	timeout, cancel := context.WithTimeout(ctx, presignTimeout)
	defer cancel()
	expires := time.Now().UTC().Add(downloadTTL).Truncate(time.Second)
	signed, err := s.objects.PresignGet(timeout, row.ObjectKey, hash, downloadTTL)
	if err != nil {
		return extension.Download{}, extension.ErrUnavailable
	}
	endpoint, err := url.Parse(signed)
	if err != nil || endpoint.Scheme != "https" || endpoint.Hostname() == "" || endpoint.User != nil || endpoint.Fragment != "" {
		return extension.Download{}, extension.ErrUnavailable
	}
	return extension.Download{URL: signed, ExpiresAt: expires, SHA256: digest}, nil
}

func objectKey(userID, digest string) string {
	return "extensions/" + strings.ToLower(userID) + "/" + digest + ".crx"
}
