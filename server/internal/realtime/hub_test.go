package realtime

import (
	"context"
	"errors"
	"testing"
	"time"

	"vanta-browser/server/internal/auth"
	"vanta-browser/server/internal/bookmark"
)

func TestAccountAndSourceIsolation(t *testing.T) {
	h := NewHub()
	defer h.Close()
	source := h.subscribe(auth.Principal{UserID: "a", DeviceID: "one"})
	foreign := h.subscribe(auth.Principal{UserID: "b", DeviceID: "two"})
	peer := h.subscribe(auth.Principal{UserID: "a", DeviceID: "two"})
	h.Publish(bookmark.Change{UserID: "a", SourceDevice: "one", ScopeID: "scope", Version: 42})
	select {
	case n := <-peer.events:
		if n.Version != 42 {
			t.Fatal(n)
		}
	default:
		t.Fatal("missing event")
	}
	for _, ch := range []<-chan Notice{source.events, foreign.events} {
		select {
		case <-ch:
			t.Fatal("event escaped its audience")
		default:
		}
	}
	h.unsubscribe(peer)
	h.unsubscribe(peer)
	if _, stopped := peer.stopped(); !stopped {
		t.Fatal("subscription still open")
	}
}

func TestCloseWaitsForRevokedSocketToExit(t *testing.T) {
	h := NewHub()
	sub := h.subscribe(auth.Principal{UserID: "account", SessionID: "session"})
	h.Revoke([]string{"session"})
	h.Close()
	cancelled, cancel := context.WithCancel(t.Context())
	cancel()
	if err := h.Wait(cancelled); !errors.Is(err, context.Canceled) {
		t.Fatal("hub reported drained before the revoked handler exited")
	}
	h.unsubscribe(sub)
	h.unsubscribe(sub)
	h.Close()
	timeout, stop := context.WithTimeout(t.Context(), time.Second)
	defer stop()
	if err := h.Wait(timeout); err != nil {
		t.Fatal("hub did not drain after socket exit")
	}
}
