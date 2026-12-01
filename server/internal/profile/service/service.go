package service

import (
	"context"
	"encoding/json"

	"vanta-browser/server/internal/profile"
)

type Service interface {
	ListTemplates(ctx context.Context, userID string) ([]profile.Template, error)
	SaveTemplate(ctx context.Context, userID string, req profile.SaveTemplate) (profile.Template, error)
	Generate(ctx context.Context, userID string, req profile.Generate) (json.RawMessage, error)
	List(ctx context.Context, userID string) ([]profile.Profile, error)
	Get(ctx context.Context, userID, id string) (profile.Profile, error)
	Runtime(ctx context.Context, userID, id string) (profile.Runtime, error)
	Create(ctx context.Context, userID string, req profile.Write) (profile.Profile, error)
	Update(ctx context.Context, userID, id string, req profile.Write) (profile.Profile, error)
	Delete(ctx context.Context, userID, id string) error
}
