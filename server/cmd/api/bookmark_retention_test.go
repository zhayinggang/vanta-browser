package main

import (
	"context"
	"testing"
	"time"
)

func TestBookmarkRetentionStopsAnInFlightSweep(t *testing.T) {
	ctx, cancel := context.WithTimeout(t.Context(), 5*time.Second)
	defer cancel()
	started, stopped := make(chan struct{}), make(chan struct{})
	stop := startBookmarkRetention(ctx, func(jobCtx context.Context) error {
		close(started)
		<-jobCtx.Done()
		close(stopped)
		return jobCtx.Err()
	}, 0, time.Hour)
	defer stop()
	select {
	case <-started:
	case <-ctx.Done():
		t.Fatal("retention did not start")
	}
	finished := make(chan struct{})
	go func() {
		stop()
		close(finished)
	}()
	select {
	case <-finished:
	case <-ctx.Done():
		t.Fatal("stopping retention did not cancel the active sweep")
	}
	select {
	case <-stopped:
	default:
		t.Fatal("retention returned before the active sweep stopped")
	}
}
