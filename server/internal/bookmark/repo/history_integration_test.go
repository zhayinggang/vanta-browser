//go:build integration

package repo_test

import (
	"sort"
	"strings"
	"testing"

	"vanta-browser/server/internal/bookmark"
	"vanta-browser/server/internal/httpx"
	"vanta-browser/server/internal/testdb"
)

const historyPath = "/api/v1/bookmarks/history"
const restorePath = "/api/v1/bookmarks/restore"
const rebalancePath = "/api/v1/bookmarks/rebalance"

func (f bookmarkFixture) restore(t *testing.T, in bookmark.Restore) bookmark.Ack {
	t.Helper()
	return verifyReply[bookmark.Ack](t, postBookmark(f.h, restorePath, f.token, jsonBody(t, in)), 200)
}

func TestRebalanceStablySpacesEqualAndExhaustedRanks(t *testing.T) {
	pool := testdb.Open(t)
	f := newBookmarkFixture(t, pool)
	bar, other := f.roots[0].ID, f.roots[1].ID
	equalA, equalB, tight, last, removed, outside := fixtureUUID(), fixtureUUID(), fixtureUUID(), fixtureUUID(), fixtureUUID(), fixtureUUID()
	firstRank := "0000000000000001"
	verifyReply[bookmark.Ack](t, f.push(t, batchAt(1),
		create(equalA, bar, firstRank, "Equal one", ref(testURL)), create(equalB, bar, firstRank, "Equal two", ref(testURL)),
		create(tight, bar, "0000000000000002", "Adjacent", ref(testURL)), create(last, bar, "zzzzzzzzzzzzzzzy", "Tail", ref(testURL)),
		create(removed, bar, testRank, "Tombstone", ref(testURL)), create(outside, other, firstRank, "Outside", ref(testURL))), 200)
	verifyReply[bookmark.Ack](t, f.push(t, batchAt(2), bookmark.Op{Kind: "delete", NodeID: removed}), 200)

	req := bookmark.Rebalance{Batch: batchAt(3), ParentID: bar}
	w := postBookmark(f.h, rebalancePath, f.token, jsonBody(t, bookmark.Rebalance{Batch: batchAt(3), ParentID: removed}))
	checkFault(t, w, 409, "invalid_tree", 0)
	reqBody := jsonBody(t, req)
	ack := verifyReply[bookmark.Ack](t, postBookmark(f.h, rebalancePath, f.token, reqBody), 200)
	if ack.Version != 4 || ack.Applied != 4 {
		t.Fatal("rebalance did not change precisely the live siblings")
	}
	delta := f.pull(t, "?since_version=3")
	ranked := nodeMap(delta.Nodes)
	if delta.Version != 4 || len(ranked) != 4 {
		t.Fatal("rank afterimages were missing or spilled into another parent")
	}
	wanted := []string{equalA, equalB}
	sort.Strings(wanted)
	wanted = append(wanted, tight, last)
	for i, rank := range []string{"COnbCOnbCOnbCOnb", "OnbCOnbCOnbCOnbC", "bCOnbCOnbCOnbCOn", "nbCOnbCOnbCOnbCO"} {
		n := ranked[wanted[i]]
		if n.Version != 4 || n.Rank != rank || n.ParentID == nil || *n.ParentID != bar {
			t.Fatal("rebalance did not preserve order or the 16-character spacing")
		}
	}
	if replay := verifyReply[bookmark.Ack](t, postBookmark(f.h, rebalancePath, f.token, reqBody), 200); replay != ack {
		t.Fatal("rebalance replay did not return its receipt")
	}
	checkFault(t, f.push(t, req.Batch, bookmark.Op{Kind: "delete", NodeID: outside}), 409, "batch_id_reused", 0)
	req.Batch = batchAt(4)
	if again := verifyReply[bookmark.Ack](t, postBookmark(f.h, rebalancePath, f.token, jsonBody(t, req)), 200); again.Applied != 0 || again.Version != 4 {
		t.Fatal("already evenly spaced siblings advanced the version")
	}
}

func TestHistoryRestoresAnExactSubtreeAtItsCurrentPosition(t *testing.T) {
	pool := testdb.Open(t)
	f := newBookmarkFixture(t, pool)
	bar, other := f.roots[0].ID, f.roots[1].ID
	folder, child, item, onceDeleted := fixtureUUID(), fixtureUUID(), fixtureUUID(), fixtureUUID()
	verifyReply[bookmark.Ack](t, f.push(t, batchAt(1),
		create(folder, bar, testRank, "Historical folder", nil),
		create(child, folder, testRank, "Historical child", nil),
		create(item, child, testRank, "Historical item", ref(testURL)),
		create(onceDeleted, folder, otherRank, "Already gone", ref(testURL))), 200)
	verifyReply[bookmark.Ack](t, f.push(t, batchAt(2), bookmark.Op{Kind: "delete", NodeID: onceDeleted}), 200)
	newChild, movedChildAddition, outside := fixtureUUID(), fixtureUUID(), fixtureUUID()
	verifyReply[bookmark.Ack](t, f.push(t, batchAt(3),
		bookmark.Op{Kind: "move", NodeID: folder, NewParent: other, NewRank: otherRank},
		bookmark.Op{Kind: "move", NodeID: child, NewParent: bar, NewRank: otherRank},
		bookmark.Op{Kind: "update", NodeID: item, Title: ref("New title"), URL: ref(testURL + "new")},
		create(newChild, folder, testRank, "New child", ref(testURL)),
		create(movedChildAddition, child, otherRank, "New child of moved folder", ref(testURL)),
		create(outside, other, testRank, "Unaffected sibling", ref(testURL))), 200)

	request := bookmark.Restore{Batch: batchAt(4), NodeID: folder, SourceVersion: 3}
	ack := f.restore(t, request)
	if ack.Version != 5 || ack.Applied != 5 || f.restore(t, request) != ack {
		t.Fatal("subtree restoration did not commit once")
	}
	delta := nodeMap(f.pull(t, "?since_version=4").Nodes)
	gotFolder, gotChild, gotItem := delta[folder], delta[child], delta[item]
	if len(delta) != 5 || gotFolder.ParentID == nil || *gotFolder.ParentID != other || gotFolder.Rank != otherRank ||
		gotFolder.Title != "Historical folder" || gotChild.ParentID == nil || *gotChild.ParentID != folder ||
		gotItem.ParentID == nil || *gotItem.ParentID != child || gotItem.Title != "Historical item" ||
		gotItem.URL == nil || *gotItem.URL != testURL || !delta[newChild].Deleted || !delta[movedChildAddition].Deleted {
		t.Fatal("the restored subtree did not match its source version")
	}
	full := nodeMap(f.pull(t, "").Nodes)
	if _, revived := full[onceDeleted]; revived || full[outside].Version != 4 {
		t.Fatal("restore revived a historical tombstone or modified a sibling")
	}
	checkpoints := verifyReply[[]bookmark.Checkpoint](t, bookmarkRequest(f.h, "GET", historyPath, f.token), 200)
	if len(checkpoints) != 5 || checkpoints[0].Version != 5 || checkpoints[4].Version != 1 {
		t.Fatal("history did not include the restore as a new checkpoint")
	}
	foreign := f.signToken(testdb.User(t, pool))
	scope := isolatedProfile(t, pool, f.owner)
	checkFault(t, bookmarkRequest(f.h, "GET", historyPath+"?scope_id="+scope, foreign), 404, "not_found", 0)
	checkFault(t, bookmarkRequest(f.h, "GET", historyPath+"?scope_id=malformed", f.token), 400, "invalid_argument", 0)
	checkFault(t, postBookmark(f.h, restorePath, f.token, jsonBody(t,
		bookmark.Restore{Batch: batchAt(5), NodeID: onceDeleted, SourceVersion: 3})), 404, "not_found", 0)
	checkFault(t, postBookmark(f.h, restorePath, f.token, jsonBody(t,
		bookmark.Restore{Batch: batchAt(5), NodeID: folder, SourceVersion: 6})), 409, "version_conflict", 5)
	checkFault(t, postBookmark(f.h, restorePath, f.token, jsonBody(t,
		bookmark.Restore{Batch: batchAt(5), NodeID: bar, SourceVersion: 3})), 409, "invalid_tree", 0)

	verifyReply[bookmark.Ack](t, f.push(t, batchAt(5),
		bookmark.Op{Kind: "move", NodeID: child, NewParent: bar, NewRank: testRank},
		bookmark.Op{Kind: "move", NodeID: folder, NewParent: child, NewRank: testRank}), 200)
	cyclic := bookmark.Restore{Batch: batchAt(6), NodeID: folder, SourceVersion: 3}
	fault := verifyReply[httpx.Fault](t, postBookmark(f.h, restorePath, f.token, jsonBody(t, cyclic)), 409)
	if fault.Code != "invalid_tree" || !strings.Contains(fault.Message, "cycle") {
		t.Fatal("restore did not explain a destination cycle")
	}
	deadParent := fixtureUUID()
	verifyReply[bookmark.Ack](t, f.push(t, batchAt(6),
		create(deadParent, bar, testRank, "Temporary parent", nil),
		bookmark.Op{Kind: "move", NodeID: folder, NewParent: deadParent, NewRank: testRank},
		bookmark.Op{Kind: "delete", NodeID: deadParent}), 200)
	orphan := bookmark.Restore{Batch: batchAt(7), NodeID: folder, SourceVersion: 3}
	fault = verifyReply[httpx.Fault](t, postBookmark(f.h, restorePath, f.token, jsonBody(t, orphan)), 409)
	if fault.Code != "invalid_tree" || !strings.Contains(fault.Message, "Restore the parent") {
		t.Fatal("restore did not explain an unavailable parent")
	}
	if result := f.pull(t, "?since_version=7"); result.Version != 7 || len(result.Nodes) != 0 {
		t.Fatal("failed restoration changed the scope")
	}
}
