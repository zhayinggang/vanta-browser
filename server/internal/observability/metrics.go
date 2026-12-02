// Package observability records bounded, process-local bookmark measurements.
package observability

import (
	"context"
	"errors"
	"fmt"
	"log"
	"net"
	"net/http"
	"sync"
	"sync/atomic"
	"time"

	"github.com/gin-gonic/gin"

	"vanta-browser/server/internal/auth"
	"vanta-browser/server/internal/httpx"
)

const syncRoute = "/api/v1/bookmarks/sync"
const ReplayHeader = "X-Vanta-Sync-Replay"

// The histogram bounds are seconds. Its count and buckets can be summed across replicas.
var syncBounds = [...]float64{.001, .005, .01, .025, .05, .1, .25, .5, 1, 2, 5, 10, 30}

type counters struct {
	buckets [len(syncBounds)]uint64
	samples uint64
	sum     float64
	max     float64

	pushes, conflicts            uint64
	offlineAttempts, offlineAcks uint64
}

type Metrics struct {
	mu     sync.Mutex
	counts counters
	logger *log.Logger
}

func New(logger *log.Logger) *Metrics { return &Metrics{logger: logger} }

type replayKey struct{}

// MarkReceiptReplay counts a request that found its durable batch ID, including
// rejected attempts to reuse that ID. There are no account or batch labels.
func MarkReceiptReplay(ctx context.Context) {
	if replay, ok := ctx.Value(replayKey{}).(*atomic.Bool); ok {
		replay.Store(true)
	}
}

func (m *Metrics) Middleware(c *gin.Context) {
	start := time.Now()
	route := c.FullPath()
	method := safeMethod(c.Request.Method)
	var replay atomic.Bool
	if route == syncRoute && method == http.MethodPost {
		// Explicit hints also cover queued batches that never reached a server.
		// This signal only affects counters and never changes request handling.
		replay.Store(c.GetHeader(ReplayHeader) == "offline")
		c.Request = c.Request.WithContext(context.WithValue(c.Request.Context(), replayKey{}, &replay))
	}
	defer func() {
		if recover() != nil {
			m.log("api_panic route=%q", route)
			if c.Writer.Written() {
				c.Abort()
			} else {
				httpx.Fail(c, errors.New("internal error"))
			}
		}
		elapsed, status := time.Since(start), c.Writer.Status()
		if _, authenticated := auth.PrincipalFromContext(c.Request.Context()); authenticated && route == syncRoute {
			m.observe(method, status, elapsed, replay.Load())
		}
		if route != "/metrics" && route != "/healthz" {
			if route == "" {
				route = "unmatched"
			}
			m.log("api_request route=%q method=%s status=%d duration_ms=%d", route, method, status, elapsed.Milliseconds())
		}
	}()
	c.Next()
}

func safeMethod(method string) string {
	switch method {
	case http.MethodGet, http.MethodPost, http.MethodPut, http.MethodPatch, http.MethodDelete, http.MethodHead, http.MethodOptions:
		return method
	default:
		return "OTHER"
	}
}

func (m *Metrics) observe(method string, status int, elapsed time.Duration, offline bool) {
	success := status >= 200 && status < 300
	m.mu.Lock()
	defer m.mu.Unlock()
	s := &m.counts
	if success && (method == http.MethodGet || method == http.MethodPost) {
		seconds := elapsed.Seconds()
		s.samples++
		s.sum += seconds
		s.max = max(s.max, seconds)
		for i, bound := range syncBounds {
			if seconds <= bound {
				s.buckets[i]++
				break
			}
		}
	}
	if method != http.MethodPost {
		return
	}
	s.pushes++
	if status == http.StatusConflict {
		s.conflicts++
	}
	if offline {
		s.offlineAttempts++
		if success {
			s.offlineAcks++
		}
	}
}

func (s counters) p95() float64 {
	if s.samples == 0 {
		return 0
	}
	wanted := s.samples - s.samples/20
	var seen uint64
	for i, n := range s.buckets {
		seen += n
		if seen >= wanted {
			return syncBounds[i]
		}
	}
	return s.max
}

func ratio(part, total uint64) float64 {
	if total == 0 {
		return 0
	}
	return float64(part) / float64(total)
}

func (m *Metrics) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	host, _, err := net.SplitHostPort(r.RemoteAddr)
	if err != nil || !net.ParseIP(host).IsLoopback() {
		http.NotFound(w, r)
		return
	}
	m.mu.Lock()
	s := m.counts
	m.mu.Unlock()
	w.Header().Set("Content-Type", "text/plain; version=0.0.4; charset=utf-8")
	w.Header().Set("Cache-Control", "no-store")
	_, _ = fmt.Fprintln(w, "# TYPE vanta_bookmark_sync_duration_seconds histogram")
	var count uint64
	for i, bound := range syncBounds {
		count += s.buckets[i]
		_, _ = fmt.Fprintf(w, "vanta_bookmark_sync_duration_seconds_bucket{le=\"%g\"} %d\n", bound, count)
	}
	_, _ = fmt.Fprintf(w, "vanta_bookmark_sync_duration_seconds_bucket{le=\"+Inf\"} %d\n", s.samples)
	_, _ = fmt.Fprintf(w, "vanta_bookmark_sync_duration_seconds_sum %g\nvanta_bookmark_sync_duration_seconds_count %d\n", s.sum, s.samples)
	metric(w, "vanta_bookmark_sync_duration_p95_seconds", "gauge", s.p95())
	metric(w, "vanta_bookmark_push_attempts_total", "counter", s.pushes)
	metric(w, "vanta_bookmark_push_conflicts_total", "counter", s.conflicts)
	metric(w, "vanta_bookmark_push_conflict_ratio", "gauge", ratio(s.conflicts, s.pushes))
	metric(w, "vanta_bookmark_offline_replay_attempts_total", "counter", s.offlineAttempts)
	metric(w, "vanta_bookmark_offline_replay_acks_total", "counter", s.offlineAcks)
	metric(w, "vanta_bookmark_offline_replay_success_ratio", "gauge", ratio(s.offlineAcks, s.offlineAttempts))
}

func metric(w http.ResponseWriter, name, kind string, value any) {
	_, _ = fmt.Fprintf(w, "# TYPE %s %s\n%s %v\n", name, kind, name, value)
}

func (m *Metrics) log(format string, values ...any) {
	if m.logger != nil {
		m.logger.Printf(format, values...)
	}
}

// Go's HTTP server and the Redis library can attach untrusted text to their
// errors. Keep the warning category while discarding the transport payload.
func (m *Metrics) HTTPErrorLog() *log.Logger {
	return log.New(httpWarnings{m}, "", 0)
}

type httpWarnings struct{ metrics *Metrics }

func (w httpWarnings) Write(p []byte) (int, error) {
	w.metrics.log("api_transport_warning")
	return len(p), nil
}

type RedisWarnings struct{ Metrics *Metrics }

func (w RedisWarnings) Printf(_ context.Context, _ string, _ ...any) {
	w.Metrics.log("redis_transport_warning")
}
