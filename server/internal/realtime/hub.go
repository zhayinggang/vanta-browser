// Package realtime relays committed bookmark changes and session revocations.
package realtime

import (
	"context"
	"strings"
	"sync"

	"vanta-browser/server/internal/auth"
	"vanta-browser/server/internal/bookmark"
)

type Notice struct {
	Event   string `json:"event"`
	ScopeID string `json:"scope_id"`
	Version int64  `json:"version"`
}

type closeCause uint8

const (
	closeNormal closeCause = iota
	closeSlow
	closeRevoked
	closeUnavailable
	closeExpired
	closeUnexpectedData
)

const queueSize = 16

type subscriber struct {
	principal auth.Principal
	events    chan Notice
	done      chan struct{}
	cause     closeCause // Read only after done closes.
	tracked   bool       // Protected by the hub mutex. A removed client still has a socket.
}

func (s *subscriber) stopped() (closeCause, bool) {
	select {
	case <-s.done:
		return s.cause, true
	default:
		return closeNormal, false
	}
}

type Hub struct {
	mu       sync.Mutex
	accounts map[string]map[*subscriber]struct{}
	closed   bool
	active   int
	drained  chan struct{}
}

func NewHub() *Hub {
	return &Hub{accounts: make(map[string]map[*subscriber]struct{}), drained: make(chan struct{})}
}

func (h *Hub) subscribe(p auth.Principal) *subscriber {
	p.UserID, p.SessionID, p.DeviceID = strings.ToLower(p.UserID), strings.ToLower(p.SessionID), strings.ToLower(p.DeviceID)
	s := &subscriber{principal: p, events: make(chan Notice, queueSize), done: make(chan struct{})}
	h.mu.Lock()
	defer h.mu.Unlock()
	if h.closed {
		s.cause = closeUnavailable
		close(s.done)
		return s
	}
	if h.accounts[p.UserID] == nil {
		h.accounts[p.UserID] = make(map[*subscriber]struct{})
	}
	h.accounts[p.UserID][s] = struct{}{}
	s.tracked = true
	h.active++
	return s
}

func (h *Hub) unsubscribe(s *subscriber) {
	h.mu.Lock()
	defer h.mu.Unlock()
	h.remove(s, closeNormal)
	if s.tracked {
		s.tracked = false
		h.active--
		if h.closed && h.active == 0 {
			close(h.drained)
		}
	}
}

func (h *Hub) remove(s *subscriber, cause closeCause) {
	user := s.principal.UserID
	peers := h.accounts[user]
	if _, exists := peers[s]; !exists {
		return
	}
	delete(peers, s)
	if len(peers) == 0 {
		delete(h.accounts, user)
	}
	s.cause = cause
	close(s.done)
}

func (h *Hub) Publish(change bookmark.Change) {
	event := Notice{Event: "bookmark_changed", ScopeID: change.ScopeID, Version: change.Version}
	h.mu.Lock()
	defer h.mu.Unlock()
	for peer := range h.accounts[strings.ToLower(change.UserID)] {
		if strings.EqualFold(peer.principal.DeviceID, change.SourceDevice) {
			continue
		}
		select {
		case peer.events <- event:
		default:
			h.remove(peer, closeSlow)
		}
	}
}

func (h *Hub) Revoke(sessions []string) {
	revoked := make(map[string]struct{}, len(sessions))
	for _, sid := range sessions {
		revoked[strings.ToLower(sid)] = struct{}{}
	}
	h.mu.Lock()
	defer h.mu.Unlock()
	for _, peers := range h.accounts {
		for peer := range peers {
			if _, ok := revoked[peer.principal.SessionID]; ok {
				h.remove(peer, closeRevoked)
			}
		}
	}
}

func (h *Hub) Close() {
	h.mu.Lock()
	defer h.mu.Unlock()
	if h.closed {
		return
	}
	h.closed = true
	for _, peers := range h.accounts {
		for peer := range peers {
			h.remove(peer, closeUnavailable)
		}
	}
	if h.active == 0 {
		close(h.drained)
	}
}

// Wait waits for the handlers to close the upgraded sockets after Close.
func (h *Hub) Wait(ctx context.Context) error {
	select {
	case <-h.drained:
		return nil
	case <-ctx.Done():
		return ctx.Err()
	}
}
