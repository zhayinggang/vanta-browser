package repo

import (
	"bytes"
	"crypto/sha256"
	"encoding/base64"
	"encoding/hex"
	"errors"
	"io"
	"net/http"
	"net/http/httptest"
	"net/url"
	"strconv"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"vanta-browser/server/internal/extension"
)

func TestObjectAdaptersBindPrivateDownloadToVerifiedDigest(t *testing.T) {
	for _, provider := range []string{"s3", "oss"} {
		t.Run(provider, func(t *testing.T) {
			const bucket, key = "vanta-fixture", "extensions/owner/file.crx"
			const revision = "fixture-version"
			body := []byte("private fixture object")
			digest := sha256.Sum256(body)
			var writes atomic.Int32
			var damaged atomic.Bool
			handler := http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
				if r.URL.Path != "/"+bucket+"/"+key {
					t.Error("incorrect bucket or object path")
					w.WriteHeader(404)
					return
				}
				switch r.Method {
				case "PUT":
					data, err := io.ReadAll(r.Body)
					if err != nil || !bytes.Equal(data, body) || r.Header.Get("Cache-Control") != nonCacheable {
						t.Error("incorrect or cacheable upload")
					}
					if provider == "s3" {
						if !strings.HasPrefix(r.Header.Get("Authorization"), "AWS4-HMAC-SHA256 ") ||
							r.Header.Get("If-None-Match") != "*" ||
							r.Header.Get("X-Amz-Checksum-Sha256") != base64.StdEncoding.EncodeToString(digest[:]) {
							t.Error("S3 upload did not carry a signed checksum and write-once condition")
						}
						if writes.Add(1) > 1 {
							w.WriteHeader(http.StatusPreconditionFailed)
							return
						}
					} else {
						if !strings.HasPrefix(r.Header.Get("Authorization"), "OSS4-HMAC-SHA256 ") ||
							r.Header.Get("X-Oss-Forbid-Overwrite") != "true" ||
							r.Header.Get("X-Oss-Meta-Sha256") != hex.EncodeToString(digest[:]) {
							t.Error("OSS upload did not carry native authentication and verified metadata")
						}
						if writes.Add(1) > 1 {
							w.WriteHeader(http.StatusConflict)
							_, _ = io.WriteString(w, "<Error><Code>FileAlreadyExists</Code></Error>")
							return
						}
					}
					w.WriteHeader(http.StatusOK)
				case "HEAD":
					stored := digest
					if damaged.Load() {
						stored[0] ^= 1
					}
					w.Header().Set("Content-Length", strconv.Itoa(len(body)))
					if provider == "s3" {
						if r.Header.Get("X-Amz-Checksum-Mode") != "ENABLED" {
							t.Error("S3 did not request the native checksum")
						}
						w.Header().Set("X-Amz-Checksum-Sha256", base64.StdEncoding.EncodeToString(stored[:]))
						w.Header().Set("X-Amz-Version-Id", revision)
					} else {
						w.Header().Set("X-Oss-Meta-Sha256", hex.EncodeToString(stored[:]))
						w.Header().Set("X-Oss-Version-Id", revision)
					}
				case "GET":
					query := r.URL.Query()
					signature, expiry := query.Get("X-Amz-Signature"), query.Get("X-Amz-Expires")
					if provider == "oss" {
						signature, expiry = query.Get("x-oss-signature"), query.Get("x-oss-expires")
					}
					seconds, err := strconv.Atoi(expiry)
					if err != nil || seconds < 295 || seconds > 300 || len(signature) != 64 || query.Get("versionId") != revision {
						t.Error("download was not pinned to a verified revision with a five-minute signature")
						w.WriteHeader(http.StatusForbidden)
						return
					}
					_, _ = w.Write(body)
				default:
					w.WriteHeader(http.StatusMethodNotAllowed)
				}
			})
			server := httptest.NewTLSServer(handler)
			t.Cleanup(server.Close)
			httpClient := privateHTTPClient(2 * time.Second)
			httpClient.Transport = server.Client().Transport
			objects, err := newObjects(ObjectOptions{Provider: provider, Bucket: bucket, Region: "us-east-1",
				Endpoint: server.URL, AccessKeyID: "fixture-key", SecretKey: "fixture-secret"}, httpClient)
			if err != nil {
				t.Fatal(err)
			}
			for range 2 {
				if err := objects.Put(t.Context(), key, bytes.NewReader(body), int64(len(body)), digest); err != nil {
					t.Fatalf("private object upload or safe retry failed: %v", err)
				}
			}
			link, err := objects.PresignGet(t.Context(), key, digest, 5*time.Minute)
			if err != nil {
				t.Fatal(err)
			}
			res, err := httpClient.Get(link)
			if err != nil {
				t.Fatal("presigned object download failed")
			}
			defer res.Body.Close()
			got, err := io.ReadAll(res.Body)
			if err != nil || res.StatusCode != 200 || sha256.Sum256(got) != digest {
				t.Fatal("presigned link returned a different object")
			}
			damaged.Store(true)
			if link, err := objects.PresignGet(t.Context(), key, digest, 5*time.Minute); link != "" || !errors.Is(err, extension.ErrUnavailable) {
				t.Fatal("a mismatched object digest was signed")
			}
		})
	}
}

func TestCatalogOnlyReadsConfiguredHTTPSOrigin(t *testing.T) {
	var redirected atomic.Bool
	other := httptest.NewTLSServer(http.HandlerFunc(func(http.ResponseWriter, *http.Request) { redirected.Store(true) }))
	defer other.Close()
	const fixtureID = "abcdefghijklmnopabcdefghijklmnop"
	var redirect atomic.Bool
	server := httptest.NewTLSServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path != "/catalog/"+fixtureID+".crx" {
			w.WriteHeader(http.StatusNotFound)
			return
		}
		if redirect.Load() {
			http.Redirect(w, r, other.URL, http.StatusTemporaryRedirect)
			return
		}
		_, _ = io.WriteString(w, "signed package fixture")
	}))
	defer server.Close()
	source, err := NewCatalog(server.URL + "/catalog")
	if err != nil {
		t.Fatal(err)
	}
	source.client.Transport = server.Client().Transport
	body, err := source.Fetch(t.Context(), fixtureID)
	if err != nil {
		t.Fatal(err)
	}
	defer body.Close()
	raw, err := io.ReadAll(body)
	if err != nil || string(raw) != "signed package fixture" {
		t.Fatal("catalog did not return the requested package")
	}
	if _, err := source.Fetch(t.Context(), strings.Repeat("p", 32)); !errors.Is(err, extension.ErrNotFound) {
		t.Fatal("unknown store ID did not return not_found")
	}
	if _, err := source.Fetch(t.Context(), "../object"); !errors.Is(err, extension.ErrInvalid) {
		t.Fatal("catalog accepted a path in place of an extension ID")
	}
	redirect.Store(true)
	if _, err := source.Fetch(t.Context(), fixtureID); !errors.Is(err, extension.ErrUnavailable) || redirected.Load() {
		t.Fatal("catalog followed a redirect outside its origin")
	}
	if _, err := NewCatalog("https://example.test?" + url.Values{"token": {"fixture-only"}}.Encode()); err == nil {
		t.Fatal("catalog accepted a query-bearing URL")
	}
}
