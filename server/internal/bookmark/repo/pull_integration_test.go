//go:build integration

package repo_test

import (
	"context"
	"encoding/json"
	"fmt"
	"net/http/httptest"
	"reflect"
	"strings"
	"testing"
	"time"

	"github.com/gin-gonic/gin"
	"github.com/jackc/pgx/v5/pgxpool"

	"vanta-browser/server/internal/auth"
	"vanta-browser/server/internal/bookmark"
	"vanta-browser/server/internal/bookmark/repo"
	"vanta-browser/server/internal/bookmark/service"
	"vanta-browser/server/internal/httpx"
	"vanta-browser/server/internal/router"
	"vanta-browser/server/internal/testdb"
)

const syncPath = "/api/v1/bookmarks/sync"

func bookmarkGateway(t *testing.T, svc service.Puller) (*gin.Engine, func(string) string) {
	t.Helper()
	gin.SetMode(gin.TestMode)
	tokens := auth.NewAccessTokens([32]byte{12}, "https://vanta.example.test", "bookmark-fixture")
	syncer, _ := svc.(service.Syncer)
	return router.New(router.Services{
			BookmarkPull: svc,
			Bookmarks:    syncer,
			Verify: func(_ context.Context, token string) (auth.Principal, error) {
				return tokens.Parse(token, time.Now())
			},
		}), func(userID string) string {
			t.Helper()
			const device = "23ea5e51-8826-481d-a8aa-b183b12955db"
			token, err := tokens.Sign(auth.Principal{UserID: userID, SessionID: device, DeviceID: device}, time.Now())
			if err != nil {
				t.Fatal("could not sign the fixture JWT")
			}
			return token
		}
}

func bookmarkRequest(h *gin.Engine, method, path, token string) *httptest.ResponseRecorder {
	r := httptest.NewRequest(method, path, nil)
	if token != "" {
		r.Header.Set("Authorization", "Bearer "+token)
	}
	w := httptest.NewRecorder()
	h.ServeHTTP(w, r)
	return w
}

func verifyReply[T any](t *testing.T, w *httptest.ResponseRecorder, status int) T {
	t.Helper()
	var parsed T
	if w.Code != status {
		t.Fatalf("got HTTP %d, want %d", w.Code, status)
	}
	if err := json.Unmarshal(w.Body.Bytes(), &parsed); err != nil {
		t.Fatal("could not decode bookmark response")
	}
	return parsed
}

func isolatedProfile(t *testing.T, pool *pgxpool.Pool, owner string) string {
	t.Helper()
	var id string
	err := pool.QueryRow(t.Context(), `INSERT INTO browser_profiles (user_id,name,fingerprint_json,bookmark_sync_mode)
		VALUES ($1::uuid,'Fixture','{"schema_version":1}','profile_isolated') RETURNING id::text`, owner).Scan(&id)
	if err != nil {
		t.Fatal("could not create the fixture profile")
	}
	return id
}

func TestFirstPullCreatesExactlyTwoRootsPerOwnedScope(t *testing.T) {
	pool := testdb.Open(t)
	svc := service.NewPuller(repo.NewPostgres(pool))
	h, token := bookmarkGateway(t, svc)
	owner, foreign := testdb.User(t, pool), testdb.User(t, pool)
	scope, otherScope := isolatedProfile(t, pool, owner), isolatedProfile(t, pool, owner)
	ownerAuth, foreignAuth := token(owner), token(foreign)
	verifyReply[httpx.Fault](t, bookmarkRequest(h, "GET", syncPath, ""), 401)
	verifyReply[httpx.Fault](t, bookmarkRequest(h, "GET", syncPath+"?scope_id=invalid", ownerAuth), 400)
	verifyReply[httpx.Fault](t, bookmarkRequest(h, "GET", syncPath+"?since_version=-1", ownerAuth), 400)
	verifyReply[httpx.Fault](t, bookmarkRequest(h, "GET", syncPath+"?since_version=9223372036854775808", ownerAuth), 400)
	verifyReply[httpx.Fault](t, bookmarkRequest(h, "POST", syncPath, ownerAuth), 501)
	foreignPath := syncPath + "?user_id=" + owner + "&scope_id=" + scope
	verifyReply[httpx.Fault](t, bookmarkRequest(h, "GET", foreignPath, foreignAuth), 404)
	path := syncPath + "?scope_id=" + strings.ToUpper(scope)
	const parallel = 16
	start := make(chan struct{})
	responses := make(chan *httptest.ResponseRecorder, parallel)
	for range parallel {
		go func() {
			<-start
			responses <- bookmarkRequest(h, "GET", path, ownerAuth)
		}()
	}
	close(start)
	first := verifyReply[bookmark.Pull](t, <-responses, 200)
	checkRoots(t, first, scope)
	for range parallel - 1 {
		got := verifyReply[bookmark.Pull](t, <-responses, 200)
		if !reflect.DeepEqual(got, first) {
			t.Fatal("concurrent initialization returned different root identities or watermarks")
		}
	}
	verifyReply[httpx.Fault](t, bookmarkRequest(h, "GET", foreignPath, foreignAuth), 404)
	seen := map[string]bool{first.Nodes[0].ID: true, first.Nodes[1].ID: true}
	for _, tc := range []struct{ url, token, scope string }{
		{syncPath, ownerAuth, bookmark.SharedScope},
		{syncPath + "?user_id=" + owner, foreignAuth, bookmark.SharedScope},
		{syncPath + "?scope_id=" + otherScope, ownerAuth, otherScope},
	} {
		got := verifyReply[bookmark.Pull](t, bookmarkRequest(h, "GET", tc.url, tc.token), 200)
		checkRoots(t, got, tc.scope)
		for _, n := range got.Nodes {
			if seen[n.ID] {
				t.Fatal("a root was visible in more than one account or space")
			}
			seen[n.ID] = true
		}
	}
	var roots, revisions int
	var watermark int64
	err := pool.QueryRow(t.Context(), `SELECT latest_version,
		(SELECT count(*) FROM bookmark_nodes WHERE user_id=s.user_id AND scope_id=s.scope_id),
		(SELECT count(*) FROM bookmark_revisions WHERE user_id=s.user_id AND scope_id=s.scope_id
		 AND version=1 AND node_image->>'node_uuid'=node_uuid::text AND node_image->>'root_kind' IS NOT NULL)
		FROM bookmark_sync_state s WHERE user_id=$1::uuid AND scope_id=$2::uuid`, owner, scope).
		Scan(&watermark, &roots, &revisions)
	if err != nil || watermark != 1 || roots != 2 || revisions != 2 {
		t.Fatal("scope, roots and version-1 afterimages were not initialized together")
	}
	got := verifyReply[bookmark.Pull](t, bookmarkRequest(h, "GET", path+"&since_version=1", ownerAuth), 200)
	if got.Version != 1 || got.Mode != "delta" || got.Nodes == nil || len(got.Nodes) != 0 {
		t.Fatal("at-watermark delta must contain an empty node array")
	}
	if _, err := pool.Exec(t.Context(), `DELETE FROM browser_profiles WHERE id=$1::uuid AND user_id=$2::uuid`, scope, owner); err != nil {
		t.Fatal("could not delete the fixture profile")
	}
	verifyReply[httpx.Fault](t, bookmarkRequest(h, "GET", path, ownerAuth), 404)
}

func checkRoots(t *testing.T, result bookmark.Pull, scope string) {
	t.Helper()
	if result.ScopeID != scope || result.Mode != "full" || result.Version != 1 || len(result.Nodes) != 2 {
		t.Fatal("expected a full version-1 snapshot with exactly two roots")
	}
	for i, root := range []struct{ kind, title, rank string }{
		{"bookmark_bar", "书签栏", "F000000000000000"},
		{"other", "其他书签", "V000000000000000"},
	} {
		n := result.Nodes[i]
		if !auth.ValidID(n.ID) || n.RootKind == nil || *n.RootKind != root.kind || n.Title != root.title ||
			n.Rank != root.rank || n.Type != bookmark.Folder || n.URL != nil || n.ParentID != nil ||
			n.Deleted || n.Version != 1 || n.CreatedAt.IsZero() || n.UpdatedAt.IsZero() {
			t.Fatalf("root %s did not match the sync contract", root.kind)
		}
	}
}

func TestScopeInitializationRollsBackWhenAfterImagesFail(t *testing.T) {
	pool := testdb.Open(t)
	owner := testdb.User(t, pool)
	const remove = `ALTER TABLE bookmark_revisions DROP CONSTRAINT IF EXISTS fixture_reject_root_image`
	add := fmt.Sprintf(`ALTER TABLE bookmark_revisions ADD CONSTRAINT fixture_reject_root_image
		CHECK (user_id <> '%s'::uuid) NOT VALID`, owner)
	if _, err := pool.Exec(t.Context(), add); err != nil {
		t.Fatal("could not install the afterimage failure fixture")
	}
	t.Cleanup(func() {
		ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
		defer cancel()
		if _, err := pool.Exec(ctx, remove); err != nil {
			t.Error("could not remove the afterimage failure fixture")
		}
	})
	svc := service.NewPuller(repo.NewPostgres(pool))
	h, token := bookmarkGateway(t, svc)
	verifyReply[httpx.Fault](t, bookmarkRequest(h, "GET", syncPath, token(owner)), 503)
	var state, nodes, revisions int
	err := pool.QueryRow(t.Context(), `SELECT
		(SELECT count(*) FROM bookmark_sync_state WHERE user_id=$1::uuid),
		(SELECT count(*) FROM bookmark_nodes WHERE user_id=$1::uuid),
		(SELECT count(*) FROM bookmark_revisions WHERE user_id=$1::uuid)`, owner).Scan(&state, &nodes, &revisions)
	if err != nil || state != 0 || nodes != 0 || revisions != 0 {
		t.Fatal("failed initialization persisted partial scope data")
	}
	if _, err := pool.Exec(t.Context(), remove); err != nil {
		t.Fatal("could not restore normal database writes")
	}
	checkRoots(t, verifyReply[bookmark.Pull](t, bookmarkRequest(h, "GET", syncPath, token(owner)), 200), bookmark.SharedScope)
}
