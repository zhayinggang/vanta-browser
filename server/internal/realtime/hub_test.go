package realtime

import "testing"

func TestAccountAndSourceIsolation(t *testing.T) {
	h := NewHub()
	source, leave := h.Subscribe("a", "one")
	defer leave()
	foreign, cancel := h.Subscribe("b", "two")
	defer cancel()
	peer, closePeer := h.Subscribe("a", "two")
	h.Publish("a", "one", Notice{Event: "bookmark_changed", ScopeID: "scope", Version: 42})
	select {
	case n := <-peer:
		if n.Version != 42 {
			t.Fatal(n)
		}
	default:
		t.Fatal("missing event")
	}
	for _, ch := range []<-chan Notice{source, foreign} {
		select {
		case <-ch:
			t.Fatal("event escaped its audience")
		default:
		}
	}
	closePeer()
	closePeer()
	if _, ok := <-peer; ok {
		t.Fatal("subscription still open")
	}
}
