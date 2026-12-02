package observability

import (
	"bytes"
	"log"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/gin-gonic/gin"

	"vanta-browser/server/internal/auth"
)

func TestHistogramAndRatiosAcrossConcurrentObservations(t *testing.T) {
	m := New(nil)
	var group sync.WaitGroup
	for i := range 20 {
		group.Add(1)
		go func() {
			defer group.Done()
			elapsed := 9 * time.Millisecond
			if i == 19 {
				elapsed = time.Second
			}
			m.observe(http.MethodGet, http.StatusOK, elapsed, false)
		}()
	}
	group.Wait()
	m.observe(http.MethodPost, http.StatusOK, time.Millisecond, true)
	m.observe(http.MethodPost, http.StatusConflict, time.Millisecond, true)
	m.observe(http.MethodPost, http.StatusServiceUnavailable, time.Millisecond, false)

	read := httptest.NewRecorder()
	request := httptest.NewRequest("GET", "/metrics", nil)
	request.RemoteAddr = "[::1]:1234"
	m.ServeHTTP(read, request)
	for _, line := range []string{
		"vanta_bookmark_sync_duration_seconds_bucket{le=\"0.01\"} 20",
		"vanta_bookmark_sync_duration_seconds_bucket{le=\"+Inf\"} 21",
		"vanta_bookmark_sync_duration_p95_seconds 0.01",
		"vanta_bookmark_push_attempts_total 3",
		"vanta_bookmark_push_conflicts_total 1",
		"vanta_bookmark_offline_replay_attempts_total 2",
		"vanta_bookmark_offline_replay_acks_total 1",
		"vanta_bookmark_offline_replay_success_ratio 0.5",
	} {
		if !strings.Contains(read.Body.String(), line+"\n") {
			t.Errorf("missing metric %s", line)
		}
	}
}

func TestRequestPanicAndTransportLoggingIsRedacted(t *testing.T) {
	gin.SetMode(gin.TestMode)
	const site = "https://privacy-fixture.example.invalid/path?secret=test"
	const token = "private-authorization-fixture"
	const password = "private-password-fixture"
	const query = "private-query-fixture"
	const rawPath = "private-resource-fixture"
	const account = "private-account-fixture"
	const sent = `{"url":"` + site + `","password":"` + password + `"}`
	var logs bytes.Buffer
	m := New(log.New(&logs, "", 0))
	r := gin.New()
	r.Use(m.Middleware)
	r.GET("/metrics", gin.WrapH(m))
	r.POST(syncRoute, func(c *gin.Context) {
		if c.GetHeader("Fixture-Reject") != "" {
			c.Status(http.StatusUnauthorized)
			return
		}
		c.Request = c.Request.WithContext(auth.WithPrincipal(c.Request.Context(), auth.Principal{UserID: account}))
		switch c.GetHeader("Fixture-Case") {
		case "replay":
			MarkReceiptReplay(c.Request.Context())
			c.Status(http.StatusOK)
		case "conflict":
			c.Status(http.StatusConflict)
		default:
			c.Status(http.StatusOK)
		}
	})
	r.GET("/api/v1/profiles/:id", func(c *gin.Context) {
		panic(site + " " + password + " " + c.GetHeader("Authorization"))
	})
	r.NoRoute(func(c *gin.Context) { c.Status(http.StatusNotFound) })

	for _, item := range []struct {
		mode, hint string
		blocked    bool
		status     int
	}{
		{"replay", "offline", false, 200}, {"conflict", "offline", false, 409},
		{"normal", token, false, 200}, {"replay", "offline", true, 401},
	} {
		req := httptest.NewRequest("POST", syncRoute+"?tag="+query, strings.NewReader(sent))
		req.Header.Set("Authorization", "Bearer "+token)
		req.Header.Set(ReplayHeader, item.hint)
		req.Header.Set("Fixture-Case", item.mode)
		if item.blocked {
			req.Header.Set("Fixture-Reject", "1")
		}
		res := httptest.NewRecorder()
		r.ServeHTTP(res, req)
		if res.Code != item.status {
			t.Fatal("unexpected fixture request status")
		}
	}
	req := httptest.NewRequest("GET", "/api/v1/profiles/"+rawPath+"?tag="+query, nil)
	req.Header.Set("Authorization", "Bearer "+token)
	res := httptest.NewRecorder()
	r.ServeHTTP(res, req)
	if res.Code != http.StatusInternalServerError || strings.Contains(res.Body.String(), password) {
		t.Fatal("panic recovery did not return a sanitized 500")
	}
	req = httptest.NewRequest("CUSTOM-FIXTURE", "/"+rawPath, nil)
	r.ServeHTTP(httptest.NewRecorder(), req)
	m.HTTPErrorLog().Printf("transport %s %s", site, token)
	(RedisWarnings{Metrics: m}).Printf(t.Context(), "redis %s", password)

	read := httptest.NewRecorder()
	req = httptest.NewRequest("GET", "/metrics", nil)
	req.RemoteAddr = "127.0.0.1:8080"
	r.ServeHTTP(read, req)
	if read.Code != 200 || !strings.Contains(read.Body.String(), "vanta_bookmark_push_attempts_total 3\n") ||
		!strings.Contains(read.Body.String(), "vanta_bookmark_offline_replay_attempts_total 2\n") ||
		!strings.Contains(read.Body.String(), "vanta_bookmark_offline_replay_acks_total 1\n") {
		t.Fatal("scrape counted unauthenticated, duplicate, or unknown hints")
	}
	if !strings.Contains(logs.String(), `api_panic route="/api/v1/profiles/:id"`) ||
		!strings.Contains(logs.String(), "api_transport_warning") || !strings.Contains(logs.String(), "redis_transport_warning") {
		t.Fatal("missing redacted request and transport diagnostics")
	}
	telemetry := logs.String() + read.Body.String()
	for _, marker := range []string{site, token, password, query, rawPath, account, "CUSTOM-FIXTURE"} {
		if strings.Contains(telemetry, marker) {
			t.Fatal("telemetry leaked a request field")
		}
	}
	read = httptest.NewRecorder()
	req = httptest.NewRequest("GET", "/metrics", nil)
	req.Header.Set("X-Forwarded-For", "127.0.0.1")
	req.RemoteAddr = "192.0.2.1:8080"
	r.ServeHTTP(read, req)
	if read.Code != http.StatusNotFound {
		t.Fatal("non-loopback request bypassed metrics access")
	}
}
