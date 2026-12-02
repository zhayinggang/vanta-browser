//go:build rehearsal

package ops

import (
	"bytes"
	"context"
	"crypto/rand"
	"crypto/tls"
	"crypto/x509"
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"regexp"
	"strconv"
	"strings"
	"sync"
	"syscall"
	"testing"
	"time"

	"github.com/gorilla/websocket"
	"github.com/jackc/pgx/v5/pgxpool"
	"github.com/redis/go-redis/v9"
	"golang.org/x/crypto/argon2"

	"vanta-browser/server/internal/auth"
	"vanta-browser/server/internal/bookmark"
	"vanta-browser/server/internal/observability"
)

const syncPath = "/api/v1/bookmarks/sync"
const fixtureEmail = "gateway-fixture@example.invalid"
const fixturePassword = "gateway-fixture-password-private"
const fixtureSite = "https://private-bookmark-fixture.example.invalid/page?private-query-fixture=1"

type logBuffer struct {
	mu   sync.Mutex
	data bytes.Buffer
}

func (l *logBuffer) Write(p []byte) (int, error) {
	l.mu.Lock()
	defer l.mu.Unlock()
	return l.data.Write(p)
}

func (l *logBuffer) contents() string {
	l.mu.Lock()
	defer l.mu.Unlock()
	return l.data.String()
}

type replica struct {
	cmd    *exec.Cmd
	done   chan struct{}
	result error
	log    logBuffer
	origin string
}

type drill struct {
	t         *testing.T
	ctx       context.Context
	pool      *pgxpool.Pool
	redis     *redis.Client
	redisID   string
	binary    string
	env       []string
	client    *http.Client
	tls       *tls.Config
	processes []*replica
}

func newDrill(t *testing.T) *drill {
	t.Helper()
	pgURL, redisURL := os.Getenv("VANTA_DRILL_PG_URL"), os.Getenv("VANTA_DRILL_REDIS_URL")
	work, tag, redisID := os.Getenv("VANTA_DRILL_WORK"), os.Getenv("VANTA_DRILL_TAG"), os.Getenv("VANTA_DRILL_REDIS")
	pgConfig, pgErr := pgxpool.ParseConfig(pgURL)
	redisConfig, redisErr := redis.ParseURL(redisURL)
	if pgErr != nil || redisErr != nil || work == "" || !regexp.MustCompile(`^vanta-gateway-[0-9a-f]{16}$`).MatchString(tag) ||
		!regexp.MustCompile(`^[0-9a-f]{64}$`).MatchString(redisID) ||
		pgConfig.ConnConfig.Host != "127.0.0.1" || pgConfig.ConnConfig.Database != "vanta_gateway_test" ||
		!strings.HasPrefix(redisConfig.Addr, "127.0.0.1:") {
		t.Fatal("use server/ops/gateway_failover.sh with disposable services")
	}
	ctx, stop := context.WithTimeout(t.Context(), 75*time.Second)
	t.Cleanup(stop)
	label, err := exec.CommandContext(ctx, "docker", "inspect", "--format", `{{ index .Config.Labels "vanta.drill" }}`, redisID).Output()
	if err != nil || strings.TrimSpace(string(label)) != tag {
		t.Fatal("Redis is outside this drill")
	}
	pool, err := pgxpool.NewWithConfig(ctx, pgConfig)
	if err != nil {
		t.Fatal("could not open drill database")
	}
	t.Cleanup(pool.Close)
	cache := redis.NewClient(redisConfig)
	t.Cleanup(func() { _ = cache.Close() })
	certPath := filepath.Join(work, "server.crt")
	cert, err := os.ReadFile(certPath)
	roots := x509.NewCertPool()
	if err != nil || !roots.AppendCertsFromPEM(cert) {
		t.Fatal("invalid drill TLS certificate")
	}
	security := &tls.Config{MinVersion: tls.VersionTLS13, RootCAs: roots}
	transport := &http.Transport{TLSClientConfig: security}
	t.Cleanup(transport.CloseIdleConnections)
	var env []string
	for _, entry := range os.Environ() {
		if !strings.HasPrefix(entry, "VANTA_") {
			env = append(env, entry)
		}
	}
	randomKey := func() string {
		var key [32]byte
		rand.Read(key[:])
		return base64.StdEncoding.EncodeToString(key[:])
	}
	env = append(env, "VANTA_LISTEN=127.0.0.1:0", "VANTA_TLS_CERT="+certPath,
		"VANTA_TLS_KEY="+filepath.Join(work, "server.key"), "VANTA_DATABASE_URL="+pgURL, "VANTA_REDIS_ADDR="+redisURL,
		"VANTA_OTP_HMAC_KEY="+randomKey(), "VANTA_JWT_ED25519_SEED="+randomKey(),
		"VANTA_JWT_ISSUER=vanta-drill", "VANTA_JWT_AUDIENCE=vanta-api")
	return &drill{t: t, ctx: ctx, pool: pool, redis: cache, redisID: redisID, binary: filepath.Join(work, "vanta-api"),
		env: env, client: &http.Client{Transport: transport, Timeout: 7 * time.Second}, tls: security}
}

func (d *drill) start() *replica {
	d.t.Helper()
	p := &replica{cmd: exec.CommandContext(d.ctx, d.binary), done: make(chan struct{})}
	p.cmd.Env, p.cmd.Stdout, p.cmd.Stderr = d.env, &p.log, &p.log
	if err := p.cmd.Start(); err != nil {
		d.t.Fatal("could not start API replica")
	}
	d.processes = append(d.processes, p)
	go func() {
		p.result = p.cmd.Wait()
		close(p.done)
	}()
	d.t.Cleanup(func() { p.stop(d.t) })
	listening := regexp.MustCompile(`Vanta API listening on (127\.0\.0\.1:[0-9]+) \(TLS 1\.3\)`)
	d.await("API replica did not become healthy", func() bool {
		select {
		case <-p.done:
			d.t.Fatal("API replica stopped during startup")
		default:
		}
		match := listening.FindStringSubmatch(p.log.contents())
		if len(match) == 0 {
			return false
		}
		p.origin = "https://" + match[1]
		res, err := d.client.Get(p.origin + "/healthz")
		if err != nil {
			return false
		}
		res.Body.Close()
		return res.StatusCode == http.StatusOK
	})
	return p
}

func (p *replica) stop(t *testing.T) {
	t.Helper()
	select {
	case <-p.done:
	default:
		err := p.cmd.Process.Signal(syscall.SIGTERM)
		if err != nil && !errors.Is(err, os.ErrProcessDone) {
			t.Error("could not signal API replica")
		}
		select {
		case <-p.done:
		case <-time.After(10 * time.Second):
			_ = p.cmd.Process.Kill()
			<-p.done
			t.Error("API replica missed the graceful shutdown deadline")
		}
	}
	if p.result != nil {
		t.Error("API replica did not exit cleanly")
	}
}

func (d *drill) await(message string, ready func() bool) {
	d.t.Helper()
	deadline := time.NewTimer(10 * time.Second)
	defer deadline.Stop()
	ticker := time.NewTicker(30 * time.Millisecond)
	defer ticker.Stop()
	for !ready() {
		select {
		case <-d.ctx.Done():
			d.t.Fatal(message)
		case <-deadline.C:
			d.t.Fatal(message)
		case <-ticker.C:
		}
	}
}

func (d *drill) relayReady() {
	d.t.Helper()
	const channel = "vanta:realtime:v1"
	d.await("both Redis subscriptions did not become ready", func() bool {
		num, err := d.redis.PubSubNumSub(d.ctx, channel).Result()
		return err == nil && num[channel] == 2
	})
}

func (d *drill) redisControl(operation string) {
	d.t.Helper()
	if err := exec.CommandContext(d.ctx, "docker", operation, d.redisID).Run(); err != nil {
		d.t.Fatal("could not change disposable Redis process state")
	}
}

func (d *drill) request(p *replica, method, path, token string, body []byte, catchup bool, status int) []byte {
	d.t.Helper()
	req, err := http.NewRequestWithContext(d.ctx, method, p.origin+path, bytes.NewReader(body))
	if err != nil {
		d.t.Fatal("invalid fixture request")
	}
	if token != "" {
		req.Header.Set("Authorization", "Bearer "+token)
	}
	if body != nil {
		req.Header.Set("Content-Type", "application/json")
	}
	if catchup {
		req.Header.Set(observability.ReplayHeader, "offline")
	}
	res, err := d.client.Do(req)
	if err != nil {
		d.t.Fatal("HTTPS request failed")
	}
	defer res.Body.Close()
	if res.StatusCode != status {
		d.t.Fatalf("%s returned HTTP %d, want %d", method, res.StatusCode, status)
	}
	raw, err := io.ReadAll(io.LimitReader(res.Body, 2<<20))
	if err != nil {
		d.t.Fatal("could not receive fixture response")
	}
	return raw
}

func unmarshal[T any](t *testing.T, raw []byte) T {
	t.Helper()
	var result T
	if json.Unmarshal(raw, &result) != nil {
		t.Fatal("invalid response data")
	}
	return result
}

func marshal(t *testing.T, value any) []byte {
	t.Helper()
	raw, err := json.Marshal(value)
	if err != nil {
		t.Fatal("invalid fixture input")
	}
	return raw
}

func (d *drill) uuid() string {
	d.t.Helper()
	var id string
	if err := d.pool.QueryRow(d.ctx, `SELECT gen_random_uuid()::text`).Scan(&id); err != nil {
		d.t.Fatal("could not generate fixture ID")
	}
	return id
}

func (d *drill) prepareAccount() {
	d.t.Helper()
	var salt [16]byte
	rand.Read(salt[:])
	hash := argon2.IDKey([]byte(fixturePassword), salt[:], 3, 64<<10, 4, 32)
	encode := base64.RawStdEncoding.EncodeToString
	phc := "$argon2id$v=19$m=65536,t=3,p=4$" + encode(salt[:]) + "$" + encode(hash)
	if _, err := d.pool.Exec(d.ctx, `INSERT INTO users (email,password_hash) VALUES ($1,$2)`, fixtureEmail, phc); err != nil {
		d.t.Fatal("could not create fixture account")
	}
}

func (d *drill) login(p *replica) auth.Tokens {
	d.t.Helper()
	body := marshal(d.t, auth.Login{Method: "password", Account: fixtureEmail, Password: fixturePassword,
		Device: auth.Device{ID: d.uuid(), Platform: "macos"}})
	out := unmarshal[auth.Tokens](d.t, d.request(p, "POST", "/api/v1/auth/login", "", body, false, 200))
	if out.AccessToken == "" || out.RefreshToken == "" {
		d.t.Fatal("login did not issue tokens")
	}
	return out
}

func (d *drill) connect(p *replica, token string) *websocket.Conn {
	d.t.Helper()
	dialer := websocket.Dialer{TLSClientConfig: d.tls, HandshakeTimeout: 5 * time.Second}
	header := http.Header{"Authorization": {"Bearer " + token}}
	ws, response, err := dialer.DialContext(d.ctx, "wss"+strings.TrimPrefix(p.origin, "https")+"/api/v1/ws", header)
	if response != nil {
		response.Body.Close()
	}
	if err != nil {
		d.t.Fatal("WSS upgrade failed")
	}
	d.t.Cleanup(func() { _ = ws.Close() })
	return ws
}

func notice(t *testing.T, ws *websocket.Conn, version int64) {
	t.Helper()
	var event struct {
		Kind    string `json:"event"`
		Scope   string `json:"scope_id"`
		Version int64  `json:"version"`
	}
	_ = ws.SetReadDeadline(time.Now().Add(5 * time.Second))
	if err := ws.ReadJSON(&event); err != nil || event.Kind != "bookmark_changed" ||
		event.Scope != bookmark.SharedScope || event.Version != version {
		t.Fatal("gateway did not deliver the committed version")
	}
}

func restartClose(t *testing.T, ws *websocket.Conn) {
	t.Helper()
	_ = ws.SetReadDeadline(time.Now().Add(4 * time.Second))
	_, _, err := ws.ReadMessage()
	var frame *websocket.CloseError
	if !errors.As(err, &frame) || frame.Code != websocket.CloseTryAgainLater {
		t.Fatal("restarting replica did not close its old WebSocket")
	}
}

type projection struct {
	cursor int64
	nodes  map[string]bookmark.Node
}

func (d *drill) pull(p *replica, token string, view *projection) {
	d.t.Helper()
	path := syncPath + "?since_version=" + strconv.FormatInt(view.cursor, 10)
	out := unmarshal[bookmark.Pull](d.t, d.request(p, "GET", path, token, nil, false, 200))
	if out.ScopeID != bookmark.SharedScope || out.Version < view.cursor {
		d.t.Fatal("bookmark pull returned an invalid scope or cursor")
	}
	if view.cursor == 0 {
		view.nodes = make(map[string]bookmark.Node)
	}
	for _, node := range out.Nodes {
		if node.Deleted {
			delete(view.nodes, node.ID)
		} else {
			view.nodes[node.ID] = node
		}
	}
	view.cursor = out.Version
}

func (d *drill) createBatch(base int64, parent string) bookmark.Push {
	d.t.Helper()
	site := fixtureSite
	return bookmark.Push{
		Batch: bookmark.Batch{ScopeID: bookmark.SharedScope, BatchID: d.uuid(), BaseVersion: &base},
		Ops: []bookmark.Op{{Kind: "create", Node: &bookmark.Draft{
			ID: d.uuid(), ParentID: &parent, Type: bookmark.URL, Title: "fixture bookmark", URL: &site, Rank: "k000000000000000",
		}}},
	}
}

func assertMetrics(t *testing.T, raw []byte, pushes, conflicts, offline, acked int) {
	t.Helper()
	samples := make(map[string]float64)
	for _, line := range strings.Split(string(raw), "\n") {
		fields := strings.Fields(line)
		if len(fields) == 2 {
			if value, err := strconv.ParseFloat(fields[1], 64); err == nil {
				samples[fields[0]] = value
			}
		}
	}
	for name, expected := range map[string]float64{
		"vanta_bookmark_push_attempts_total":           float64(pushes),
		"vanta_bookmark_push_conflicts_total":          float64(conflicts),
		"vanta_bookmark_push_conflict_ratio":           float64(conflicts) / float64(pushes),
		"vanta_bookmark_offline_replay_attempts_total": float64(offline),
		"vanta_bookmark_offline_replay_acks_total":     float64(acked),
		"vanta_bookmark_offline_replay_success_ratio":  float64(acked) / float64(offline),
	} {
		if value, ok := samples[name]; !ok || value != expected {
			t.Errorf("metric %s did not match the drill", name)
		}
	}
	if samples["vanta_bookmark_sync_duration_p95_seconds"] <= 0 || samples["vanta_bookmark_sync_duration_seconds_count"] < 2 {
		t.Error("successful sync requests did not contribute to the latency histogram")
	}
}

func TestGatewayFailover(t *testing.T) {
	d := newDrill(t)
	d.prepareAccount()
	first, second := d.start(), d.start()
	d.relayReady()
	a, b := d.login(first), d.login(second)
	if a.UserID != b.UserID || a.SessionID == b.SessionID {
		t.Fatal("expected two device sessions in one account")
	}
	var viewA, viewB projection
	d.pull(first, a.AccessToken, &viewA)
	d.pull(second, b.AccessToken, &viewB)
	var root string
	for _, node := range viewA.nodes {
		if node.RootKind != nil && *node.RootKind == "bookmark_bar" {
			root = node.ID
		}
	}
	if viewA.cursor != 1 || viewB.cursor != 1 || root == "" {
		t.Fatal("expected a version-one shared projection")
	}
	oldWS := d.connect(second, b.AccessToken)
	firstBatch, queued := d.createBatch(1, root), d.createBatch(2, root)
	bytesWithoutACK, frozenOffline := marshal(t, firstBatch), marshal(t, queued)
	// The first client never consumes the ACK. The peer sees the post-commit hint.
	d.request(first, "POST", syncPath, a.AccessToken, bytesWithoutACK, false, 200)
	notice(t, oldWS, 2)

	d.redisControl("pause")
	d.request(second, "POST", syncPath, b.AccessToken, frozenOffline, true, 503)
	d.redisControl("unpause")
	t.Log("Redis interruption returned 503 for the frozen batch")

	first.stop(t)
	first = d.start()
	second.stop(t)
	restartClose(t, oldWS)
	second = d.start()
	d.relayReady()
	newWS := d.connect(first, a.AccessToken)
	d.connect(second, b.AccessToken)
	d.pull(second, b.AccessToken, &viewB)
	if viewB.cursor != 2 || viewB.nodes[firstBatch.Ops[0].Node.ID].ID == "" {
		t.Fatal("restarted gateway did not recover the missed version from PostgreSQL")
	}
	var stored bookmark.Ack
	err := d.pool.QueryRow(d.ctx, `SELECT response_json FROM bookmark_receipts
		WHERE user_id=$1::uuid AND scope_id=$2::uuid AND batch_id=$3::uuid`, a.UserID, bookmark.SharedScope, firstBatch.BatchID).Scan(&stored)
	if err != nil || stored.Version != 2 || stored.Applied != 1 {
		t.Fatal("durable original ACK missing")
	}
	replay := unmarshal[bookmark.Ack](t, d.request(first, "POST", syncPath, a.AccessToken, bytesWithoutACK, false, 200))
	if replay != stored {
		t.Fatal("replayed original bytes did not return the durable ACK")
	}
	d.request(first, "POST", syncPath, a.AccessToken, marshal(t, d.createBatch(1, root)), true, 409)
	queuedAck := unmarshal[bookmark.Ack](t, d.request(second, "POST", syncPath, b.AccessToken, frozenOffline, true, 200))
	if queuedAck.Version != 3 || queuedAck.Applied != 1 || queuedAck.BatchID != queued.BatchID {
		t.Fatal("queued bytes did not commit exactly once")
	}
	notice(t, newWS, 3)
	d.pull(first, a.AccessToken, &viewA)
	d.pull(second, b.AccessToken, &viewB)
	if viewA.cursor != 3 || viewB.cursor != 3 || len(viewA.nodes) != 4 || !reflect.DeepEqual(viewA, viewB) {
		t.Fatal("the two clients did not converge on the same tree and cursor")
	}
	var receipts int
	err = d.pool.QueryRow(d.ctx, `SELECT count(*) FROM bookmark_receipts
		WHERE user_id=$1::uuid AND scope_id=$2::uuid`, a.UserID, bookmark.SharedScope).Scan(&receipts)
	if err != nil || receipts != 2 {
		t.Fatal("a duplicate or rejected batch changed durable receipts")
	}
	t.Log("Two restarted API replicas recovered both batches and converged at version 3")

	rawMetricsA := d.request(first, "GET", "/metrics", "", nil, false, 200)
	rawMetricsB := d.request(second, "GET", "/metrics", "", nil, false, 200)
	assertMetrics(t, rawMetricsA, 2, 1, 2, 1)
	assertMetrics(t, rawMetricsB, 1, 0, 1, 1)
	first.stop(t)
	second.stop(t)
	var logs strings.Builder
	for _, process := range d.processes {
		logs.WriteString(process.log.contents())
	}
	if !strings.Contains(logs.String(), `api_request route="/api/v1/auth/login"`) ||
		!strings.Contains(logs.String(), `api_request route="/api/v1/bookmarks/sync"`) {
		t.Fatal("drill did not emit request summaries")
	}
	telemetry := fmt.Sprintf("%s\n%s\n%s", logs.String(), rawMetricsA, rawMetricsB)
	for _, value := range []string{
		fixturePassword, fixtureEmail, fixtureSite, "private-query-fixture",
		a.AccessToken, a.RefreshToken, b.AccessToken, b.RefreshToken, a.UserID, a.SessionID, b.SessionID,
	} {
		if strings.Contains(telemetry, value) {
			t.Fatal("telemetry leaked fixture credentials or identifying data")
		}
	}
	t.Log("Observed P95, conflict rate and offline replay metrics with redacted API logs")
}
