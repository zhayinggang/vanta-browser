// Package realtime owns delivery within one gateway. Redis and WSS adapters attach here.
package realtime

import "sync"

type Notice struct {
	Event   string `json:"event"`
	ScopeID string `json:"scope_id"`
	Version int64  `json:"version"`
}
type subscriber struct {
	user, device string
	events       chan Notice
}
type Hub struct {
	mu      sync.Mutex
	clients map[*subscriber]struct{}
}

func NewHub() *Hub { return &Hub{clients: make(map[*subscriber]struct{})} }
func (h *Hub) Subscribe(user, device string) (<-chan Notice, func()) {
	s := &subscriber{user: user, device: device, events: make(chan Notice, 16)}
	h.mu.Lock()
	h.clients[s] = struct{}{}
	h.mu.Unlock()
	return s.events, func() {
		h.mu.Lock()
		defer h.mu.Unlock()
		if _, ok := h.clients[s]; ok {
			delete(h.clients, s)
			close(s.events)
		}
	}
}

// Slow consumers reconnect and pull from their durable cursor.
func (h *Hub) Publish(user, sourceDevice string, event Notice) {
	h.mu.Lock()
	defer h.mu.Unlock()
	for s := range h.clients {
		if s.user != user || s.device == sourceDevice {
			continue
		}
		select {
		case s.events <- event:
		default:
			delete(h.clients, s)
			close(s.events)
		}
	}
}
