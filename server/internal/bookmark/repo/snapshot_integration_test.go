//go:build integration

package repo_test

import (
	"context"
	"strconv"
	"strings"
	"testing"
	"time"

	"github.com/jackc/pgx/v5"

	"vanta-browser/server/internal/bookmark"
	"vanta-browser/server/internal/bookmark/repo"
	"vanta-browser/server/internal/bookmark/service"
	"vanta-browser/server/internal/httpx"
	"vanta-browser/server/internal/testdb"
)

type queryGate struct {
	sqlPrefix    string
	done, resume chan struct{}
}

type queryGateKey struct{}
type gatedQueryKey struct{}
type queryGateTracer struct{}

func (queryGateTracer) TraceQueryStart(ctx context.Context, _ *pgx.Conn, data pgx.TraceQueryStartData) context.Context {
	if gate, ok := ctx.Value(queryGateKey{}).(*queryGate); ok && strings.HasPrefix(data.SQL, gate.sqlPrefix) {
		return context.WithValue(ctx, gatedQueryKey{}, gate)
	}
	return ctx
}

func (queryGateTracer) TraceQueryEnd(ctx context.Context, _ *pgx.Conn, data pgx.TraceQueryEndData) {
	if gate, ok := ctx.Value(gatedQueryKey{}).(*queryGate); ok && data.Err == nil {
		close(gate.done)
		select {
		case <-gate.resume:
		case <-ctx.Done():
		}
	}
}

// The writer commits after the watermarks were read and before the node query.
// Read Committed would drop the v2 image once the current row moves to v3.
func TestPullKeepsWatermarksAndNodesInTheSamePostgresSnapshot(t *testing.T) {
	pool := testdb.OpenWithTracer(t, queryGateTracer{})
	svc := service.NewPuller(repo.NewPostgres(pool))
	h, token := bookmarkGateway(t, svc)
	for _, since := range []int64{0, 1} {
		t.Run("since="+strconv.FormatInt(since, 10), func(t *testing.T) {
			ctx, cancel := context.WithTimeout(t.Context(), 15*time.Second)
			defer cancel()
			owner := testdb.User(t, pool)
			scope := bookmark.SharedScope
			init, err := svc.Pull(ctx, owner, scope, 0)
			if err != nil {
				t.Fatal(err)
			}
			checkRoots(t, init, scope)
			var nodeID string
			err = pgx.BeginFunc(ctx, pool, func(tx pgx.Tx) error {
				err := tx.QueryRow(ctx, `INSERT INTO bookmark_nodes (node_uuid,user_id,scope_id,parent_uuid,node_type,title,url,rank_key,version)
					VALUES (gen_random_uuid(),$1::uuid,$2::uuid,$3::uuid,'url','before','https://bookmark.example.test','k000000000000000',2)
					RETURNING node_uuid::text`, owner, scope, init.Nodes[0].ID).Scan(&nodeID)
				if err != nil {
					return err
				}
				_, err = tx.Exec(ctx, `UPDATE bookmark_sync_state SET latest_version=2 WHERE user_id=$1::uuid AND scope_id=$2::uuid`, owner, scope)
				return err
			})
			if err != nil {
				t.Fatal("could not commit v2 fixture")
			}
			gate := &queryGate{
				sqlPrefix: "SELECT latest_version, min_available_version FROM bookmark_sync_state",
				done:      make(chan struct{}), resume: make(chan struct{}),
			}
			type outcome struct {
				reply bookmark.Pull
				err   error
			}
			finished := make(chan outcome, 1)
			go func() {
				reply, err := svc.Pull(context.WithValue(ctx, queryGateKey{}, gate), owner, scope, since)
				finished <- outcome{reply, err}
			}()
			select {
			case <-gate.done:
			case <-ctx.Done():
				t.Fatal("snapshot did not pause after the watermark query")
			}
			err = pgx.BeginFunc(ctx, pool, func(tx pgx.Tx) error {
				_, err := tx.Exec(ctx, `UPDATE bookmark_nodes SET is_deleted=true, title='deleted', version=3, updated_at=now()
					WHERE user_id=$1::uuid AND scope_id=$2::uuid AND node_uuid=$3::uuid`, owner, scope, nodeID)
				if err != nil {
					return err
				}
				_, err = tx.Exec(ctx, `UPDATE bookmark_sync_state SET latest_version=3, min_available_version=2
					WHERE user_id=$1::uuid AND scope_id=$2::uuid`, owner, scope)
				return err
			})
			if err != nil {
				t.Fatal("writer could not commit while the pull was paused")
			}
			close(gate.resume)
			var old outcome
			select {
			case old = <-finished:
			case <-ctx.Done():
				t.Fatal("paused pull did not finish")
			}
			wantMode, wantNodes := "full", 3
			if since > 0 {
				wantMode, wantNodes = "delta", 1
			}
			if old.err != nil || old.reply.Version != 2 || old.reply.Mode != wantMode || len(old.reply.Nodes) != wantNodes {
				t.Fatal("watermark and nodes were read from different commits")
			}
			if n := old.reply.Nodes[len(old.reply.Nodes)-1]; n.ID != nodeID || n.Title != "before" || n.Deleted || n.Version != 2 {
				t.Fatal("snapshot lost the live v2 image during concurrent deletion")
			}
			ownerToken := token(owner)
			full := verifyReply[bookmark.Pull](t, bookmarkRequest(h, "GET", syncPath+"?since_version=0", ownerToken), 200)
			if full.Version != 3 || full.Mode != "full" || len(full.Nodes) != 2 {
				t.Fatal("fresh full snapshot included a tombstone or stale watermark")
			}
			delta := verifyReply[bookmark.Pull](t, bookmarkRequest(h, "GET", syncPath+"?since_version=2", ownerToken), 200)
			if delta.Version != 3 || delta.Mode != "delta" || len(delta.Nodes) != 1 {
				t.Fatal("fresh delta was missing a v3 image")
			}
			if n := delta.Nodes[0]; n.ID != nodeID || !n.Deleted || n.Version != 3 || n.Title != "deleted" || n.URL == nil {
				t.Fatal("incremental pull did not return the final tombstone image")
			}
			for _, tc := range []struct {
				since, code string
				status      int
			}{{"1", "snapshot_required", 410}, {"4", "version_conflict", 409}} {
				fault := verifyReply[httpx.Fault](t,
					bookmarkRequest(h, "GET", syncPath+"?since_version="+tc.since, ownerToken), tc.status)
				if fault.Code != tc.code || fault.LatestVersion == nil || *fault.LatestVersion != 3 {
					t.Fatal("cursor failure lacks the protocol code or latest version")
				}
			}
		})
	}
}

func TestPullReturnsFiveThousandNodesWithStableSiblingOrdering(t *testing.T) {
	pool := testdb.Open(t)
	svc := service.NewPuller(repo.NewPostgres(pool))
	owner, scope := testdb.User(t, pool), bookmark.SharedScope
	if _, err := pool.Exec(t.Context(), `INSERT INTO bookmark_sync_state (user_id,scope_id) VALUES ($1::uuid,$2::uuid)`, owner, scope); err != nil {
		t.Fatal("could not create an empty preexisting scope")
	}
	base, err := svc.Pull(t.Context(), owner, scope, 0)
	if err != nil {
		t.Fatal(err)
	}
	checkRoots(t, base, scope)
	err = pgx.BeginFunc(t.Context(), pool, func(tx pgx.Tx) error {
		_, err := tx.Exec(t.Context(), `INSERT INTO bookmark_nodes (node_uuid,user_id,scope_id,parent_uuid,node_type,title,url,rank_key,version)
			SELECT gen_random_uuid(),$1::uuid,$2::uuid,$3::uuid,'url','Bookmark '||n,'https://bookmark.example.test/'||n,'k000000000000000',2
			FROM generate_series(1,5000) AS n`, owner, scope, base.Nodes[0].ID)
		if err != nil {
			return err
		}
		_, err = tx.Exec(t.Context(), `UPDATE bookmark_sync_state SET latest_version=2 WHERE user_id=$1::uuid AND scope_id=$2::uuid`, owner, scope)
		return err
	})
	if err != nil {
		t.Fatal("could not populate the large tree fixture")
	}
	h, token := bookmarkGateway(t, svc)
	result := verifyReply[bookmark.Pull](t, bookmarkRequest(h, "GET", syncPath, token(owner)), 200)
	if result.Version != 2 || len(result.Nodes) != 5002 {
		t.Fatal("full snapshot truncated a 5,000-bookmark tree")
	}
	last := ""
	for _, n := range result.Nodes[2:] {
		if n.ParentID == nil || *n.ParentID != base.Nodes[0].ID || n.Version != 2 || n.ID <= last || n.Deleted {
			t.Fatal("siblings with the same rank were returned out of UUID order")
		}
		last = n.ID
	}
}
