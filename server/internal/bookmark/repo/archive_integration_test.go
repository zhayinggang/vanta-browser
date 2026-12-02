//go:build integration

package repo_test

import (
	"context"
	"errors"
	"fmt"
	"slices"
	"testing"
	"time"

	"github.com/jackc/pgx/v5/pgxpool"

	"vanta-browser/server/internal/bookmark"
	"vanta-browser/server/internal/bookmark/repo"
	"vanta-browser/server/internal/testdb"
)

func TestArchivePrunesOldImagesAndAdvancesOnlySafeTombstones(t *testing.T) {
	pool := testdb.Open(t)
	store := repo.NewPostgres(pool)
	f := newBookmarkFixture(t, pool)
	bar := f.roots[0].ID
	snapshotRoot, stable := fixtureUUID(), fixtureUUID()
	parent, leaf, lone, young := fixtureUUID(), fixtureUUID(), fixtureUUID(), fixtureUUID()
	firstBatch := batchAt(1)
	creates := []bookmark.Op{
		create(snapshotRoot, bar, testRank, "History folder", nil),
		create(stable, snapshotRoot, testRank, "Oldest image", ref(testURL)),
		create(parent, bar, testRank, "Pending parent", nil), create(leaf, parent, testRank, "Old leaf", ref(testURL)),
		create(lone, bar, otherRank, "Old single node", ref(testURL)), create(young, bar, otherRank, "Still retained", ref(testURL)),
	}
	first := verifyReply[bookmark.Ack](t, f.push(t, firstBatch, creates...), 200)
	verifyReply[bookmark.Ack](t, f.push(t, batchAt(2),
		bookmark.Op{Kind: "update", NodeID: stable, Title: ref("Window baseline"), URL: ref(testURL)},
		bookmark.Op{Kind: "delete", NodeID: leaf}), 200)
	verifyReply[bookmark.Ack](t, f.push(t, batchAt(3), bookmark.Op{Kind: "delete", NodeID: lone}), 200)
	verifyReply[bookmark.Ack](t, f.push(t, batchAt(4), bookmark.Op{Kind: "delete", NodeID: parent}), 200)
	verifyReply[bookmark.Ack](t, f.push(t, batchAt(5), bookmark.Op{Kind: "delete", NodeID: young}), 200)
	verifyReply[bookmark.Ack](t, f.push(t, batchAt(6), bookmark.Op{Kind: "update", NodeID: snapshotRoot, Title: ref("29-day checkpoint")}), 200)
	verifyReply[bookmark.Ack](t, f.push(t, batchAt(7),
		bookmark.Op{Kind: "update", NodeID: stable, Title: ref("Recent edit"), URL: ref(testURL)}), 200)
	if _, err := pool.Exec(t.Context(), `UPDATE bookmark_revisions SET recorded_at = statement_timestamp() -
		CASE WHEN version <= 5 THEN interval '91 days' WHEN version=6 THEN interval '89 days' ELSE interval '29 days' END
		WHERE user_id=$1::uuid AND version <= 7`, f.owner); err != nil {
		t.Fatal("could not age checkpoint fixtures")
	}
	if _, err := pool.Exec(t.Context(), `UPDATE bookmark_nodes SET updated_at = statement_timestamp() -
		CASE WHEN version=6 THEN interval '89 days' ELSE interval '91 days' END
		WHERE user_id=$1::uuid AND is_deleted`, f.owner); err != nil {
		t.Fatal("could not age tombstone fixtures")
	}
	before := f.pull(t, "?since_version=1")
	if len(before.Nodes) != 6 || before.Version != 8 {
		t.Fatal("expected all pre-archive nodes and tombstones")
	}
	rejectArchiveWatermark(t, pool, f.owner)
	if err := store.Archive(t.Context()); !errors.Is(err, bookmark.ErrUnavailable) {
		t.Fatal("archive failure did not surface")
	}
	if watermarkMinimum(t, pool, f.owner) != 0 || len(f.pull(t, "?since_version=1").Nodes) != len(before.Nodes) ||
		!slices.Equal(revisionVersions(t, pool, f.owner, stable), []int64{2, 3, 8}) {
		t.Fatal("failed archive lost nodes, historical images, or its cursor bound")
	}
	removeArchiveRejection(t, pool)

	if err := store.Archive(t.Context()); err != nil {
		t.Fatal(err)
	}
	checkFault(t, bookmarkRequest(f.h, "GET", syncPath+"?since_version=3", f.token), 410, "snapshot_required", 8)
	after := nodeMap(f.pull(t, "?since_version=4").Nodes)
	if watermarkMinimum(t, pool, f.owner) != 4 || !after[parent].Deleted || !after[young].Deleted {
		t.Fatal("archive did not retain the referenced parent, younger tombstone, or exact boundary")
	}
	var purged int
	if err := pool.QueryRow(t.Context(), `SELECT count(*) FROM bookmark_nodes WHERE user_id=$1::uuid
		AND node_uuid IN ($2::uuid,$3::uuid)`, f.owner, leaf, lone).Scan(&purged); err != nil || purged != 0 {
		t.Fatal("unreferenced tombstones beyond 90 days were not pruned")
	}
	if !slices.Equal(revisionVersions(t, pool, f.owner, stable), []int64{3, 8}) {
		t.Fatal("pruning did not keep the last pre-window image for an unchanged child")
	}
	history := verifyReply[[]bookmark.Checkpoint](t, bookmarkRequest(f.h, "GET", historyPath, f.token), 200)
	if len(history) != 2 || history[0].Version != 8 || history[1].Version != 7 {
		t.Fatal("history should only list checkpoints from the last 30 days")
	}
	checkFault(t, postBookmark(f.h, restorePath, f.token, jsonBody(t,
		bookmark.Restore{Batch: batchAt(8), NodeID: snapshotRoot, SourceVersion: 6})), 410, "snapshot_required", 8)
	if replay := verifyReply[bookmark.Ack](t, f.push(t, firstBatch, creates...), 200); replay != first {
		t.Fatal("archive dropped a receipt needed by an offline client")
	}
	checkFault(t, f.push(t, batchAt(8), create(leaf, bar, testRank, "Reused ID", ref(testURL))), 409, "invalid_tree", 0)
	if ack := f.restore(t, bookmark.Restore{Batch: batchAt(8), NodeID: snapshotRoot, SourceVersion: 7}); ack.Version != 9 || ack.Applied != 2 {
		t.Fatal("recent checkpoint could not restore through the window baseline")
	}
	if n := nodeMap(f.pull(t, "?since_version=8").Nodes)[stable]; n.Version != 9 || n.Title != "Window baseline" {
		t.Fatal("restored subtree lost the retained image from before the history window")
	}
	if err := store.Archive(t.Context()); err != nil {
		t.Fatal(err)
	}
	checkFault(t, bookmarkRequest(f.h, "GET", syncPath+"?since_version=4", f.token), 410, "snapshot_required", 9)
	if watermarkMinimum(t, pool, f.owner) != 5 || !nodeMap(f.pull(t, "?since_version=5").Nodes)[young].Deleted {
		t.Fatal("later sweep did not advance after the parent became unreferenced")
	}
}

func watermarkMinimum(t *testing.T, pool *pgxpool.Pool, owner string) int64 {
	t.Helper()
	var minimum int64
	err := pool.QueryRow(t.Context(), `SELECT min_available_version FROM bookmark_sync_state
		WHERE user_id=$1::uuid AND scope_id=$2::uuid`, owner, bookmark.SharedScope).Scan(&minimum)
	if err != nil {
		t.Fatal("could not read the archive watermark")
	}
	return minimum
}

func revisionVersions(t *testing.T, pool *pgxpool.Pool, owner, nodeID string) []int64 {
	t.Helper()
	var versions []int64
	err := pool.QueryRow(t.Context(), `SELECT array_agg(version ORDER BY version) FROM bookmark_revisions
		WHERE user_id=$1::uuid AND scope_id=$2::uuid AND node_uuid=$3::uuid`, owner, bookmark.SharedScope, nodeID).Scan(&versions)
	if err != nil {
		t.Fatal("could not read retained revisions")
	}
	return versions
}

const dropArchiveRejection = `ALTER TABLE bookmark_sync_state DROP CONSTRAINT IF EXISTS fixture_reject_archive_bound`

func rejectArchiveWatermark(t *testing.T, pool *pgxpool.Pool, owner string) {
	t.Helper()
	add := fmt.Sprintf(`ALTER TABLE bookmark_sync_state ADD CONSTRAINT fixture_reject_archive_bound
		CHECK (user_id <> '%s'::uuid OR min_available_version=0) NOT VALID`, owner)
	if _, err := pool.Exec(t.Context(), add); err != nil {
		t.Fatal("could not install the archive rollback fixture")
	}
	t.Cleanup(func() {
		ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
		defer cancel()
		if _, err := pool.Exec(ctx, dropArchiveRejection); err != nil {
			t.Error("could not remove the archive rollback fixture")
		}
	})
}

func removeArchiveRejection(t *testing.T, pool *pgxpool.Pool) {
	t.Helper()
	if _, err := pool.Exec(t.Context(), dropArchiveRejection); err != nil {
		t.Fatal("could not restore normal watermark updates")
	}
}
