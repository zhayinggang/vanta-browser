package repo

import (
	"context"
	"encoding/base64"
	"encoding/hex"
	"errors"
	"io"
	"net/http"
	"net/url"
	"regexp"
	"time"

	"github.com/aliyun/alibabacloud-oss-go-sdk-v2/oss"
	osscredentials "github.com/aliyun/alibabacloud-oss-go-sdk-v2/oss/credentials"
	"github.com/aws/aws-sdk-go-v2/aws"
	"github.com/aws/aws-sdk-go-v2/service/s3"
	"github.com/aws/aws-sdk-go-v2/service/s3/types"

	"vanta-browser/server/internal/extension"
)

const crxContentType = "application/x-chrome-extension"
const nonCacheable = "private, no-store"

type ObjectOptions struct {
	Provider, Bucket, Region, Endpoint   string
	AccessKeyID, SecretKey, SessionToken string
}

var bucketName = regexp.MustCompile(`^[a-z0-9][a-z0-9.-]{1,61}[a-z0-9]$`)
var regionName = regexp.MustCompile(`^[a-z0-9][a-z0-9-]{0,62}$`)

func NewObjects(in ObjectOptions) (ObjectStore, error) {
	return newObjects(in, privateHTTPClient(20*time.Second))
}

func newObjects(in ObjectOptions, client *http.Client) (ObjectStore, error) {
	if !bucketName.MatchString(in.Bucket) || !regionName.MatchString(in.Region) || in.AccessKeyID == "" || in.SecretKey == "" {
		return nil, errors.New("invalid extension object storage configuration")
	}
	if in.Endpoint != "" {
		endpoint, valid := httpsEndpoint(in.Endpoint)
		if !valid || (endpoint.Path != "" && endpoint.Path != "/") {
			return nil, errors.New("invalid extension object storage endpoint")
		}
	}
	switch in.Provider {
	case "s3":
		options := s3.Options{
			Region: in.Region, HTTPClient: client,
			Credentials: aws.CredentialsProviderFunc(func(context.Context) (aws.Credentials, error) {
				return aws.Credentials{AccessKeyID: in.AccessKeyID, SecretAccessKey: in.SecretKey, SessionToken: in.SessionToken, Source: "Vanta"}, nil
			}),
		}
		if in.Endpoint != "" {
			options.BaseEndpoint, options.UsePathStyle = aws.String(in.Endpoint), true
		}
		sdk := s3.New(options)
		return &s3Objects{bucket: in.Bucket, client: sdk, signer: s3.NewPresignClient(sdk)}, nil
	case "oss":
		cfg := oss.LoadDefaultConfig().WithRegion(in.Region).WithHttpClient(client).
			WithCredentialsProvider(osscredentials.NewStaticCredentialsProvider(in.AccessKeyID, in.SecretKey, in.SessionToken)).
			WithSignatureVersion(oss.SignatureVersionV4)
		if in.Endpoint != "" {
			cfg.WithEndpoint(in.Endpoint).WithUsePathStyle(true)
		}
		return &ossObjects{bucket: in.Bucket, client: oss.NewClient(cfg)}, nil
	default:
		return nil, errors.New("invalid extension object storage provider")
	}
}

func privateHTTPClient(timeout time.Duration) *http.Client {
	return &http.Client{Timeout: timeout, CheckRedirect: func(*http.Request, []*http.Request) error {
		return http.ErrUseLastResponse
	}}
}

func httpsEndpoint(raw string) (*url.URL, bool) {
	endpoint, err := url.Parse(raw)
	return endpoint, err == nil && endpoint.Scheme == "https" && endpoint.Hostname() != "" &&
		endpoint.User == nil && endpoint.Fragment == "" && endpoint.RawQuery == "" && !endpoint.ForceQuery
}

type s3Objects struct {
	bucket string
	client *s3.Client
	signer *s3.PresignClient
}

func (s *s3Objects) Put(ctx context.Context, key string, source io.ReadSeeker, size int64, digest [32]byte) error {
	_, err := s.client.PutObject(ctx, &s3.PutObjectInput{
		Bucket: &s.bucket, Key: &key, Body: source, ContentLength: &size, IfNoneMatch: aws.String("*"),
		ContentType: aws.String(crxContentType), CacheControl: aws.String(nonCacheable),
		ChecksumSHA256: aws.String(base64.StdEncoding.EncodeToString(digest[:])),
	})
	if err == nil {
		return nil
	}
	var fault interface{ HTTPStatusCode() int }
	if errors.As(err, &fault) && fault.HTTPStatusCode() == http.StatusPreconditionFailed {
		_, err = s.checkedHead(ctx, key, digest)
		return err
	}
	return extension.ErrUnavailable
}

func (s *s3Objects) checkedHead(ctx context.Context, key string, digest [32]byte) (*s3.HeadObjectOutput, error) {
	stored, err := s.client.HeadObject(ctx, &s3.HeadObjectInput{Bucket: &s.bucket, Key: &key, ChecksumMode: types.ChecksumModeEnabled})
	if err != nil || aws.ToString(stored.ChecksumSHA256) != base64.StdEncoding.EncodeToString(digest[:]) {
		return nil, extension.ErrUnavailable
	}
	return stored, nil
}

func (s *s3Objects) PresignGet(ctx context.Context, key string, digest [32]byte, lifetime time.Duration) (string, error) {
	object, err := s.checkedHead(ctx, key, digest)
	if err != nil {
		return "", err
	}
	signed, err := s.signer.PresignGetObject(ctx, &s3.GetObjectInput{
		Bucket: &s.bucket, Key: &key, VersionId: object.VersionId,
	}, s3.WithPresignExpires(lifetime))
	if err != nil {
		return "", extension.ErrUnavailable
	}
	return signed.URL, nil
}

type ossObjects struct {
	bucket string
	client *oss.Client
}

func (s *ossObjects) Put(ctx context.Context, key string, source io.ReadSeeker, size int64, digest [32]byte) error {
	_, err := s.client.PutObject(ctx, &oss.PutObjectRequest{
		Bucket: &s.bucket, Key: &key, Body: source, ContentLength: &size, ForbidOverwrite: oss.Ptr("true"),
		ContentType: oss.Ptr(crxContentType), CacheControl: oss.Ptr(nonCacheable),
		Metadata: map[string]string{"sha256": hex.EncodeToString(digest[:])},
	})
	if err == nil {
		return nil
	}
	var fault *oss.ServiceError
	if errors.As(err, &fault) && fault.Code == "FileAlreadyExists" {
		_, err = s.checkedHead(ctx, key, digest)
		return err
	}
	return extension.ErrUnavailable
}

func (s *ossObjects) checkedHead(ctx context.Context, key string, digest [32]byte) (*oss.HeadObjectResult, error) {
	stored, err := s.client.HeadObject(ctx, &oss.HeadObjectRequest{Bucket: &s.bucket, Key: &key})
	if err != nil || stored.Metadata["sha256"] != hex.EncodeToString(digest[:]) {
		return nil, extension.ErrUnavailable
	}
	return stored, nil
}

func (s *ossObjects) PresignGet(ctx context.Context, key string, digest [32]byte, lifetime time.Duration) (string, error) {
	object, err := s.checkedHead(ctx, key, digest)
	if err != nil {
		return "", err
	}
	signed, err := s.client.Presign(ctx, &oss.GetObjectRequest{Bucket: &s.bucket, Key: &key, VersionId: object.VersionId}, func(opts *oss.PresignOptions) {
		opts.Expires = lifetime
	})
	if err != nil {
		return "", extension.ErrUnavailable
	}
	return signed.URL, nil
}
