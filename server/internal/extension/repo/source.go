package repo

import (
	"context"
	"errors"
	"io"
	"net/http"
	"net/url"
	"time"

	"vanta-browser/server/internal/extension"
)

type Catalog struct {
	base   *url.URL
	client *http.Client
}

func NewCatalog(address string) (*Catalog, error) {
	base, ok := httpsEndpoint(address)
	if !ok {
		return nil, errors.New("invalid extension catalog HTTPS URL")
	}
	return &Catalog{base: base, client: privateHTTPClient(15 * time.Second)}, nil
}

func (c *Catalog) Fetch(ctx context.Context, crxID string) (io.ReadCloser, error) {
	if !extension.ValidCRXID(crxID) {
		return nil, extension.ErrInvalid
	}
	request, err := http.NewRequestWithContext(ctx, http.MethodGet, c.base.JoinPath(crxID+".crx").String(), nil)
	if err != nil {
		return nil, extension.ErrUnavailable
	}
	response, err := c.client.Do(request)
	if err != nil {
		return nil, extension.ErrUnavailable
	}
	if response.StatusCode == http.StatusOK && response.ContentLength <= extension.MaxPackageSize {
		return response.Body, nil
	}
	response.Body.Close()
	if response.StatusCode == http.StatusNotFound {
		return nil, extension.ErrNotFound
	}
	return nil, extension.ErrUnavailable
}
