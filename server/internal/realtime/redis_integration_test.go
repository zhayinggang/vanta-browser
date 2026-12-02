//go:build integration

package realtime

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"reflect"
	"sync/atomic"
	"testing"
	"time"

	"github.com/gorilla/websocket"
	"github.com/jackc/pgx/v5/pgxpool"
	"github.com/redis/go-redis/v9"

	"vanta-browser/server/internal/auth"
	authrepo "vanta-browser/server/internal/auth/repo"
	authsvc "vanta-browser/server/internal/auth/service"
	"vanta-browser/server/internal/bookmark"
	bookmarkrepo "vanta-browser/server/internal/bookmark/repo"
	bookmarksvc "vanta-browser/server/internal/bookmark/service"
	"vanta-browser/server/internal/router"
	"vanta-browser/server/internal/testdb"
)

func integrationRedis(t *testing.T) *redis.Client {
	t.Helper()
	addr, password := os.Getenv("VANTA_TEST_REDIS_ADDR"), os.Getenv("REDISCLI_AUTH")
	host, _, err := net.SplitHostPort(addr)
	if err != nil || host != "127.0.0.1" || password == "" {
		t.Fatal("use make test-db to provision the disposable Redis")
	}
	client := redis.NewClient(&redis.Options{Addr: addr, Password: password, ContextTimeoutEnabled: true, MaxRetries: -1})
	t.Cleanup(func() { _ = client.Close() })
	return client
}

func testSessionRow(t *testing.T, db *pgxpool.Pool, user string, device *string) auth.Principal {
	t.Helper()
	_, digest, err := auth.NewRefreshToken()
	if err != nil {
		t.Fatal("could not generate session fixture")
	}
	p := auth.Principal{UserID: user}
	err = db.QueryRow(t.Context(), `INSERT INTO user_sessions (user_id, device_id, refresh_token_hash, expires_at)
		VALUES ($1::uuid, COALESCE($2::uuid, gen_random_uuid()), $3, now()+interval '30 days') RETURNING id::text, device_id::text`,
		user, device, digest[:]).Scan(&p.SessionID, &p.DeviceID)
	if err != nil {
		t.Fatal("could not store session fixture")
	}
	return p
}

func apiCall(t *testing.T, s *httptest.Server, token, method, path string, in, out any, status int) {
	t.Helper()
	var payload []byte
	if in != nil {
		var err error
		payload, err = json.Marshal(in)
		if err != nil {
			t.Fatal("could not encode fixture request")
		}
	}
	req, err := http.NewRequestWithContext(t.Context(), method, s.URL+"/api/v1"+path, bytes.NewReader(payload))
	if err != nil {
		t.Fatal("could not build fixture request")
	}
	req.Header.Set("Authorization", "Bearer "+token)
	if in != nil {
		req.Header.Set("Content-Type", "application/json")
	}
	res, err := s.Client().Do(req)
	if err != nil {
		t.Fatalf("%s %s transport error", method, path)
	}
	defer res.Body.Close()
	if res.StatusCode != status {
		t.Fatalf("%s %s: got %d, want %d", method, path, res.StatusCode, status)
	}
	if out != nil && json.NewDecoder(res.Body).Decode(out) != nil {
		t.Fatal("unexpected fixture response")
	}
}

func expectVersion(t *testing.T, ws *websocket.Conn, version int64) {
	t.Helper()
	_ = ws.SetReadDeadline(time.Now().Add(4 * time.Second))
	var n Notice
	if err := ws.ReadJSON(&n); err != nil || n != (Notice{Event: "bookmark_changed", ScopeID: bookmark.SharedScope, Version: version}) {
		t.Fatalf("did not receive the committed version %d", version)
	}
}

func expectSilent(t *testing.T, ws *websocket.Conn) {
	t.Helper()
	_ = ws.SetReadDeadline(time.Now().Add(150 * time.Millisecond))
	_, _, err := ws.ReadMessage()
	var timeout net.Error
	if !errors.As(err, &timeout) || !timeout.Timeout() {
		t.Fatal("nonrecipient WebSocket got a notice or closed")
	}
	_ = ws.Close()
}

func TestRedisBroadcastRevocationAndCatchUpAcrossGateways(t *testing.T) {
	db := testdb.Open(t)
	primaryCache, secondaryCache := integrationRedis(t), integrationRedis(t)
	primaryHub, secondaryHub := NewHub(), NewHub()
	primaryRelay, secondaryRelay := NewRedis(primaryCache, primaryHub), NewRedis(secondaryCache, secondaryHub)
	t.Cleanup(primaryRelay.Start(t.Context()))
	t.Cleanup(secondaryRelay.Start(t.Context()))
	until := time.Now().Add(4 * time.Second)
	for {
		counts, err := primaryCache.PubSubNumSub(t.Context(), relayChannel).Result()
		if err == nil && counts[relayChannel] == 2 {
			break
		}
		if time.Now().After(until) {
			t.Fatal("Redis subscribers did not join")
		}
		time.Sleep(10 * time.Millisecond)
	}
	account, foreign := testdb.User(t, db), testdb.User(t, db)
	a := testSessionRow(t, db, account, nil)
	b := testSessionRow(t, db, account, nil)
	sameDevice := testSessionRow(t, db, account, &a.DeviceID)
	outsider := testSessionRow(t, db, foreign, nil)
	tokens := auth.NewAccessTokens([32]byte{43}, "test-issuer", "test-aud")
	tokenA, tokenB := signAccess(t, tokens, a), signAccess(t, tokens, b)
	store, bookStore := authrepo.NewPostgres(db), bookmarkrepo.NewPostgres(db)
	authA := authsvc.NewAuthentication(nil, store, nil, nil, tokens, primaryRelay.WithRevocationBroadcast(authrepo.NewRevocations(primaryCache)))
	authB := authsvc.NewAuthentication(nil, store, nil, nil, tokens, secondaryRelay.WithRevocationBroadcast(authrepo.NewRevocations(secondaryCache)))
	makeGateway := func(hub *Hub, authentication *authsvc.Authentication, publish func(context.Context, bookmark.Change)) *httptest.Server {
		t.Helper()
		g := NewGateway(hub, authentication.Verify, bookStore.OwnsScope)
		return tlsAPI(t, router.New(router.Services{Auth: authentication, Verify: authentication.Verify,
			Bookmarks: bookmarksvc.New(bookStore, publish), WebSocket: g.Handle}))
	}
	var commits atomic.Int64
	var premature atomic.Bool
	serverA := makeGateway(primaryHub, authA, func(ctx context.Context, change bookmark.Change) {
		var version int64
		err := db.QueryRow(ctx, `SELECT latest_version FROM bookmark_sync_state
			WHERE user_id=$1::uuid AND scope_id=$2::uuid`, change.UserID, change.ScopeID).Scan(&version)
		if err != nil || version < change.Version {
			premature.Store(true)
		}
		commits.Add(1)
		primaryRelay.Publish(ctx, change)
	})
	serverB := makeGateway(secondaryHub, authB, secondaryRelay.Publish)
	peer := connectWS(t, serverB, tokenB)
	sender := connectWS(t, serverA, tokenA)
	same := connectWS(t, serverB, signAccess(t, tokens, sameDevice))
	outside := connectWS(t, serverB, signAccess(t, tokens, outsider))
	var first bookmark.Pull
	apiCall(t, serverA, tokenA, "GET", "/bookmarks/sync", nil, &first, 200)
	if first.Version != 1 || len(first.Nodes) != 2 {
		t.Fatal("initial shared scope missing")
	}
	nextID := func() string {
		var id string
		if err := db.QueryRow(t.Context(), `SELECT gen_random_uuid()::text`).Scan(&id); err != nil {
			t.Fatal("could not generate fixture ID")
		}
		return id
	}
	batch := func(since int64) bookmark.Batch {
		return bookmark.Batch{ScopeID: bookmark.SharedScope, BatchID: nextID(), BaseVersion: &since}
	}
	parent := first.Nodes[0].ID
	push := func(since int64, name string) bookmark.Push {
		return bookmark.Push{Batch: batch(since), Ops: []bookmark.Op{{Kind: "create", Node: &bookmark.Draft{
			ID: nextID(), ParentID: &parent, Type: bookmark.Folder, Rank: "k000000000000000", Title: name,
		}}}}
	}
	created := push(1, "first")
	var ack, replay bookmark.Ack
	apiCall(t, serverA, tokenA, "POST", "/bookmarks/sync", created, &ack, 200)
	expectVersion(t, peer, 2)
	apiCall(t, serverA, tokenA, "POST", "/bookmarks/sync", created, &replay, 200)
	invalid := push(2, "not committed")
	invalid.Ops = append(invalid.Ops, bookmark.Op{Kind: "delete", NodeID: parent})
	apiCall(t, serverA, tokenA, "POST", "/bookmarks/sync", invalid, nil, 409)
	if replay != ack || premature.Load() || commits.Load() != 1 {
		t.Fatal("a notification preceded commit or followed an invalid/duplicate write")
	}
	expectSilent(t, sender)
	expectSilent(t, same)
	expectSilent(t, outside)

	apiCall(t, serverA, tokenA, "POST", "/bookmarks/rebalance", bookmark.Rebalance{Batch: batch(2), ParentID: parent}, &ack, 200)
	expectVersion(t, peer, 3)
	apiCall(t, serverA, tokenA, "POST", "/bookmarks/restore", bookmark.Restore{Batch: batch(3),
		NodeID: created.Ops[0].Node.ID, SourceVersion: 2}, &ack, 200)
	expectVersion(t, peer, 4)
	// Losing a Pub/Sub publish never changes the committed ACK or the pull cursor.
	broken := integrationRedis(t)
	_ = broken.Close()
	withoutPublish := makeGateway(primaryHub, authA, NewRedis(broken, primaryHub).Publish)
	missed, seen := push(4, "missed notice"), push(5, "next notice")
	apiCall(t, withoutPublish, tokenA, "POST", "/bookmarks/sync", missed, &ack, 200)
	apiCall(t, serverA, tokenA, "POST", "/bookmarks/sync", seen, &ack, 200)
	expectVersion(t, peer, 6)
	var delta bookmark.Pull
	apiCall(t, serverB, tokenB, "GET", "/bookmarks/sync?since_version=4", nil, &delta, 200)
	if delta.Version != 6 || len(delta.Nodes) != 2 || delta.Nodes[0].ID != missed.Ops[0].Node.ID {
		t.Fatal("pull did not recover a permanently missed Pub/Sub notification")
	}

	_ = peer.Close()
	offline := push(6, "offline")
	apiCall(t, serverA, tokenA, "POST", "/bookmarks/sync", offline, &ack, 200)
	peer = connectWS(t, serverB, tokenB)
	apiCall(t, serverB, tokenB, "GET", "/bookmarks/sync?since_version=6", nil, &delta, 200)
	if delta.Version != 7 || len(delta.Nodes) != 1 || !reflect.DeepEqual(delta.Nodes[0].Draft, *offline.Ops[0].Node) {
		t.Fatal("reconnected client could not pull from its durable cursor")
	}
	apiCall(t, serverA, tokenB, "POST", "/auth/logout", nil, nil, 204)
	expectRevoked(t, peer, b.SessionID)
	if conn, code, err := dialWS(serverB, tokenB, ""); conn != nil || code != 401 || err == nil {
		t.Fatal("revoked session reconnected on another gateway")
	}
	apiCall(t, serverB, tokenA, "GET", "/bookmarks/sync", nil, &first, 200)
}
