//go:build integration

package repo_test

import (
	"bytes"
	"context"
	"crypto/rand"
	"encoding/json"
	"fmt"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"github.com/gin-gonic/gin"
	"github.com/jackc/pgx/v5/pgxpool"

	"vanta-browser/server/internal/bookmark"
	"vanta-browser/server/internal/bookmark/repo"
	"vanta-browser/server/internal/bookmark/service"
	"vanta-browser/server/internal/httpx"
	"vanta-browser/server/internal/testdb"
)

const testRank = "k000000000000000"
const otherRank = "p000000000000000"
const testURL = "https://bookmark.example.test/"

type bookmarkFixture struct {
	h         *gin.Engine
	owner     string
	token     string
	signToken func(string) string
	roots     []bookmark.Node
}

func newBookmarkFixture(t *testing.T, pool *pgxpool.Pool) bookmarkFixture {
	t.Helper()
	h, token := bookmarkGateway(t, service.New(repo.NewPostgres(pool), nil))
	owner := testdb.User(t, pool)
	f := bookmarkFixture{h: h, owner: owner, token: token(owner), signToken: token}
	first := f.pull(t, "")
	checkRoots(t, first, bookmark.SharedScope)
	f.roots = first.Nodes
	return f
}

func fixtureUUID() string {
	var b [16]byte
	rand.Read(b[:])
	b[6] = b[6]&0xf | 0x40
	b[8] = b[8]&0x3f | 0x80
	return fmt.Sprintf("%x-%x-%x-%x-%x", b[:4], b[4:6], b[6:8], b[8:10], b[10:])
}

func ref[T any](value T) *T { return &value }

func batchAt(base int64) bookmark.Batch {
	return bookmark.Batch{ScopeID: bookmark.SharedScope, BatchID: fixtureUUID(), BaseVersion: ref(base)}
}

func create(id, parent, rank, title string, url *string) bookmark.Op {
	kind := bookmark.Folder
	if url != nil {
		kind = bookmark.URL
	}
	return bookmark.Op{Kind: "create", Node: &bookmark.Draft{
		ID: id, ParentID: ref(parent), Type: kind, Title: title, URL: url, Rank: rank,
	}}
}

func nodeMap(nodes []bookmark.Node) map[string]bookmark.Node {
	items := make(map[string]bookmark.Node, len(nodes))
	for _, n := range nodes {
		items[n.ID] = n
	}
	return items
}

func jsonBody(t *testing.T, value any) []byte {
	t.Helper()
	out, err := json.Marshal(value)
	if err != nil {
		t.Fatal("could not encode fixture body")
	}
	return out
}

func postBookmark(h *gin.Engine, path, token string, body []byte) *httptest.ResponseRecorder {
	r := httptest.NewRequest("POST", path, bytes.NewReader(body))
	if token != "" {
		r.Header.Set("Authorization", "Bearer "+token)
	}
	r.Header.Set("Content-Type", "application/json")
	w := httptest.NewRecorder()
	h.ServeHTTP(w, r)
	return w
}

func (f bookmarkFixture) push(t *testing.T, batch bookmark.Batch, ops ...bookmark.Op) *httptest.ResponseRecorder {
	t.Helper()
	return postBookmark(f.h, syncPath, f.token, jsonBody(t, bookmark.Push{Batch: batch, Ops: ops}))
}

func (f bookmarkFixture) pull(t *testing.T, query string) bookmark.Pull {
	t.Helper()
	return verifyReply[bookmark.Pull](t, bookmarkRequest(f.h, "GET", syncPath+query, f.token), 200)
}

func checkFault(t *testing.T, w *httptest.ResponseRecorder, status int, code string, version int64) {
	t.Helper()
	fault := verifyReply[httpx.Fault](t, w, status)
	if fault.Code != code || (version != 0 && (fault.LatestVersion == nil || *fault.LatestVersion != version)) {
		t.Fatalf("expected %s at version %d, got %s", code, version, fault.Code)
	}
}

func TestPushConcurrentReplayAndLWWAfterRebase(t *testing.T) {
	pool := testdb.Open(t)
	f := newBookmarkFixture(t, pool)
	nodeID := fixtureUUID()
	batch := batchAt(1)
	op := create(nodeID, f.roots[0].ID, testRank, "original", ref(testURL))
	body := jsonBody(t, bookmark.Push{Batch: batch, Ops: []bookmark.Op{op}})
	checkFault(t, postBookmark(f.h, syncPath, "", body), 401, "unauthorized", 0)
	const parallel = 12
	start := make(chan struct{})
	results := make(chan *httptest.ResponseRecorder, parallel)
	for range parallel {
		go func() {
			<-start
			results <- postBookmark(f.h, syncPath, f.token, body)
		}()
	}
	close(start)
	want := bookmark.Ack{BatchID: batch.BatchID, Version: 2, Applied: 1}
	for range parallel {
		if ack := verifyReply[bookmark.Ack](t, <-results, 200); ack != want {
			t.Fatal("concurrent replay returned a different ACK")
		}
	}
	var receipts, revisions int
	err := pool.QueryRow(t.Context(), `SELECT
		(SELECT count(*) FROM bookmark_receipts WHERE user_id=$1::uuid),
		(SELECT count(*) FROM bookmark_revisions WHERE user_id=$1::uuid AND version=2)`, f.owner).
		Scan(&receipts, &revisions)
	if err != nil || receipts != 1 || revisions != 1 {
		t.Fatal("concurrent retries applied more than once")
	}
	edit := bookmark.Op{Kind: "update", NodeID: nodeID, Title: ref("edited"), URL: ref(testURL)}
	move := bookmark.Op{Kind: "move", NodeID: nodeID, NewParent: f.roots[1].ID, NewRank: otherRank}
	type outcome struct {
		op bookmark.Op
		w  *httptest.ResponseRecorder
	}
	concurrent := make(chan outcome, 2)
	for _, op := range []bookmark.Op{edit, move} {
		raw := jsonBody(t, bookmark.Push{Batch: batchAt(2), Ops: []bookmark.Op{op}})
		go func() { concurrent <- outcome{op, postBookmark(f.h, syncPath, f.token, raw)} }()
	}
	var rejected []bookmark.Op
	for range 2 {
		result := <-concurrent
		if result.w.Code == 200 {
			if ack := verifyReply[bookmark.Ack](t, result.w, 200); ack.Version != 3 {
				t.Fatal("both writers advanced from the same base")
			}
			continue
		}
		checkFault(t, result.w, 409, "version_conflict", 3)
		rejected = append(rejected, result.op)
	}
	if len(rejected) != 1 {
		t.Fatal("expected exactly one writer to rebase")
	}
	ack := verifyReply[bookmark.Ack](t, f.push(t, batchAt(3), rejected[0]), 200)
	final := nodeMap(f.pull(t, "?since_version=3").Nodes)[nodeID]
	if ack.Version != 4 || final.Title != "edited" || final.ParentID == nil ||
		*final.ParentID != f.roots[1].ID || final.Rank != otherRank || final.Version != 4 {
		t.Fatal("earlier move or edit was lost after rebase")
	}

	// A dropped ACK can be retried once a newer base has already been committed.
	// Wire formatting and UUID spelling do not affect its normalized digest.
	var reordered map[string]any
	if err := json.Unmarshal(bytes.ReplaceAll(body, []byte(batch.BatchID), []byte(strings.ToUpper(batch.BatchID))), &reordered); err != nil {
		t.Fatal("could not reorder fixture request")
	}
	canonicalReplay, _ := json.MarshalIndent(reordered, "", "  ")
	if _, err := pool.Exec(t.Context(), `UPDATE bookmark_sync_state SET min_available_version=2 WHERE user_id=$1::uuid`, f.owner); err != nil {
		t.Fatal("could not advance the fixture archive boundary")
	}
	if ack := verifyReply[bookmark.Ack](t, postBookmark(f.h, syncPath, f.token, canonicalReplay), 200); ack != want {
		t.Fatal("expired base was evaluated before a valid receipt replay")
	}
	checkFault(t, f.push(t, batch, edit), 409, "batch_id_reused", 0)
	checkFault(t, f.push(t, batchAt(1), edit), 410, "snapshot_required", 4)
	checkFault(t, f.push(t, batchAt(3), edit), 409, "version_conflict", 4)
}

func TestPushInvalidTreesRollBackAndDeleteCascades(t *testing.T) {
	pool := testdb.Open(t)
	f := newBookmarkFixture(t, pool)
	bar, other := f.roots[0].ID, f.roots[1].ID
	folder, child, item, escaped := fixtureUUID(), fixtureUUID(), fixtureUUID(), fixtureUUID()
	initial := verifyReply[bookmark.Ack](t, f.push(t, batchAt(1),
		create(folder, bar, testRank, "Folder", nil), create(child, folder, testRank, "Child", nil),
		create(item, child, testRank, "Original", ref(testURL)), create(escaped, folder, otherRank, "Escaped", ref(testURL))), 200)
	if initial.Applied != 4 || initial.Version != 2 {
		t.Fatal("ordered creates could not address earlier nodes in the same batch")
	}
	foreign := testdb.User(t, pool)
	foreignTree := verifyReply[bookmark.Pull](t, bookmarkRequest(f.h, "GET", syncPath, f.signToken(foreign)), 200)
	otherScope := isolatedProfile(t, pool, f.owner)
	profileTree := f.pull(t, "?scope_id="+otherScope)
	invalidScope := batchAt(1)
	invalidScope.ScopeID = otherScope
	foreignBody := jsonBody(t, bookmark.Push{Batch: invalidScope, Ops: []bookmark.Op{{Kind: "delete", NodeID: item}}})
	checkFault(t, postBookmark(f.h, syncPath, f.signToken(foreign), foreignBody), 404, "not_found", 0)
	prematureEdit := bookmark.Op{Kind: "update", NodeID: item, Title: ref("Rolled back"), URL: ref(testURL)}
	for _, op := range []bookmark.Op{
		{Kind: "move", NodeID: folder, NewParent: child, NewRank: testRank},
		{Kind: "move", NodeID: folder, NewParent: folder, NewRank: testRank},
		{Kind: "move", NodeID: item, NewParent: foreignTree.Nodes[0].ID, NewRank: testRank},
		{Kind: "move", NodeID: item, NewParent: profileTree.Nodes[0].ID, NewRank: testRank},
		{Kind: "move", NodeID: folder, NewParent: item, NewRank: testRank},
		{Kind: "move", NodeID: child, NewParent: other, NewRank: "0000000000000000"},
		{Kind: "update", NodeID: bar, Title: ref("root")},
		{Kind: "delete", NodeID: other},
		{Kind: "delete", NodeID: "invalid"},
		create(folder, bar, testRank, "Duplicate", nil),
	} {
		checkFault(t, f.push(t, batchAt(2), prematureEdit, op), 409, "invalid_tree", 0)
	}
	malformedBody := jsonBody(t, map[string]any{
		"scope_id": bookmark.SharedScope, "base_version": 2, "batch_id": fixtureUUID(),
		"ops": []any{prematureEdit, map[string]any{"op": "update", "node_uuid": child, "title": "URL field missing"}},
	})
	checkFault(t, postBookmark(f.h, syncPath, f.token, malformedBody), 409, "invalid_tree", 0)
	base := f.pull(t, "?since_version=2")
	if base.Version != 2 || len(base.Nodes) != 0 {
		t.Fatal("failed trees advanced the version or persisted an earlier operation")
	}
	var leaked bool
	if err := pool.QueryRow(t.Context(), `SELECT EXISTS(SELECT 1 FROM bookmark_revisions WHERE user_id=$1::uuid AND version>2)
		OR EXISTS(SELECT 1 FROM bookmark_receipts WHERE user_id=$1::uuid AND (response_json->>'new_version')::bigint>2)`, f.owner).Scan(&leaked); err != nil || leaked {
		t.Fatal("failed trees stored an afterimage or receipt")
	}
	rename := bookmark.Op{Kind: "update", NodeID: item, Title: ref("Final title"), URL: ref(testURL)}
	move := bookmark.Op{Kind: "move", NodeID: escaped, NewParent: other, NewRank: otherRank}
	remove := bookmark.Op{Kind: "delete", NodeID: folder}
	ack := verifyReply[bookmark.Ack](t, f.push(t, batchAt(2), rename, move, remove), 200)
	delta := nodeMap(f.pull(t, "?since_version=2").Nodes)
	if ack.Version != 3 || ack.Applied != 3 || len(delta) != 4 || delta[escaped].Deleted ||
		!delta[folder].Deleted || !delta[child].Deleted || !delta[item].Deleted || delta[item].Title != "Final title" {
		t.Fatal("cascade did not retain the final images or protect the previously moved child")
	}
	for _, n := range delta {
		if n.Version != 3 || !n.UpdatedAt.Equal(delta[folder].UpdatedAt) {
			t.Fatal("one batch should have one accepted version and timestamp")
		}
	}
	if ack := verifyReply[bookmark.Ack](t, f.push(t, batchAt(3), remove), 200); ack.Version != 3 || ack.Applied != 0 {
		t.Fatal("deleting a tombstone changed the watermark")
	}
	checkFault(t, f.push(t, batchAt(3), rename), 409, "invalid_tree", 0)
	checkFault(t, f.push(t, batchAt(3), create(child, bar, testRank, "Old create", nil)), 409, "invalid_tree", 0)
	restoreFolder := bookmark.Op{Kind: "update", NodeID: folder, Title: ref("Recovered")}
	if ack := verifyReply[bookmark.Ack](t, f.push(t, batchAt(3), restoreFolder), 200); ack.Version != 4 || ack.Conflicts != 1 {
		t.Fatal("explicit update did not revive the folder")
	}
	if n := nodeMap(f.pull(t, "?since_version=3").Nodes); len(n) != 1 || n[folder].Deleted {
		t.Fatal("implicit resurrection escaped the selected folder")
	}
	restoreItem := bookmark.Op{Kind: "move", NodeID: item, NewParent: other, NewRank: testRank}
	if ack := verifyReply[bookmark.Ack](t, f.push(t, batchAt(4), restoreItem), 200); ack.Version != 5 || ack.Conflicts != 1 {
		t.Fatal("explicit move did not revive the URL")
	}
	node := nodeMap(f.pull(t, "?since_version=4").Nodes)[item]
	if node.Deleted || node.ParentID == nil || *node.ParentID != other || node.Title != "Final title" {
		t.Fatal("resurrection changed untouched fields")
	}
}

func TestCancelledPushRollsBackImagesAndCanRetrySameBatch(t *testing.T) {
	pool := testdb.OpenWithTracer(t, queryGateTracer{})
	f := newBookmarkFixture(t, pool)
	svc := service.New(repo.NewPostgres(pool), nil)
	batch := batchAt(1)
	item := fixtureUUID()
	op := create(item, f.roots[0].ID, testRank, "Cancelled", ref(testURL))
	gate := &queryGate{sqlPrefix: "WITH input AS (", done: make(chan struct{}), resume: make(chan struct{})}
	ctx, stop := context.WithTimeout(t.Context(), 15*time.Second)
	defer stop()
	request, cancel := context.WithCancel(context.WithValue(ctx, queryGateKey{}, gate))
	defer cancel()
	result := make(chan error, 1)
	go func() {
		_, err := svc.Push(request, f.owner, bookmark.Push{Batch: batch, Ops: []bookmark.Op{op}})
		result <- err
	}()
	select {
	case <-gate.done:
		cancel()
	case <-ctx.Done():
		t.Fatal("push did not reach the uncommitted afterimage write")
	}
	select {
	case err := <-result:
		if err == nil {
			t.Fatal("cancelled push reported a committed receipt")
		}
	case <-ctx.Done():
		t.Fatal("cancelled push did not release the transaction")
	}
	checkRoots(t, f.pull(t, ""), bookmark.SharedScope)
	var incomplete bool
	if err := pool.QueryRow(ctx, `SELECT
		EXISTS(SELECT 1 FROM bookmark_revisions WHERE user_id=$1::uuid AND node_uuid=$2::uuid)
		OR EXISTS(SELECT 1 FROM bookmark_receipts WHERE user_id=$1::uuid AND batch_id=$3::uuid)`,
		f.owner, item, batch.BatchID).Scan(&incomplete); err != nil || incomplete {
		t.Fatal("part of a cancelled transaction committed")
	}
	if ack := verifyReply[bookmark.Ack](t, f.push(t, batch, op), 200); ack.Version != 2 || ack.Applied != 1 {
		t.Fatal("the original batch ID was not retryable after rollback")
	}
}
