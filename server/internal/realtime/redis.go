package realtime

import (
	"context"
	"encoding/json"
	"time"

	"github.com/redis/go-redis/v9"

	"vanta-browser/server/internal/auth"
	"vanta-browser/server/internal/bookmark"
)

const relayChannel = "vanta:realtime:v1"
const maxSessions = 128

type Redis struct {
	broker *redis.Client
	hub    *Hub
}

type relayMessage struct {
	Change  *bookmark.Change `json:"bookmark,omitempty"`
	Revoked []string         `json:"revoked,omitempty"`
}

func NewRedis(broker *redis.Client, hub *Hub) *Redis { return &Redis{broker: broker, hub: hub} }

func (r *Redis) Start(parent context.Context) func() {
	ctx, cancel := context.WithCancel(parent)
	done := make(chan struct{})
	go func() {
		defer close(done)
		defer r.hub.Close()
		for ctx.Err() == nil {
			r.listen(ctx)
			select {
			case <-ctx.Done():
				return
			case <-time.After(time.Second):
			}
		}
	}()
	return func() {
		cancel()
		<-done
	}
}

func (r *Redis) listen(ctx context.Context) {
	connect, cancel := context.WithTimeout(ctx, 3*time.Second)
	subscription := r.broker.Subscribe(connect, relayChannel)
	defer subscription.Close()
	_, err := subscription.Receive(connect)
	cancel()
	if err != nil {
		return
	}
	messages := subscription.Channel(redis.WithChannelSize(128), redis.WithChannelSendTimeout(time.Second))
	for {
		select {
		case <-ctx.Done():
			return
		case m, ok := <-messages:
			if !ok {
				return
			}
			r.dispatch(m.Payload)
		}
	}
}

func (r *Redis) dispatch(payload string) {
	if len(payload) > 8192 {
		return
	}
	var event relayMessage
	if err := json.Unmarshal([]byte(payload), &event); err != nil {
		return
	}
	switch {
	case event.Change != nil && len(event.Revoked) == 0:
		c := *event.Change
		if c.Version >= 1 && auth.ValidID(c.UserID) && auth.ValidID(c.SourceDevice) && auth.ValidID(c.ScopeID) {
			r.hub.Publish(c)
		}
	case event.Change == nil && len(event.Revoked) > 0 && len(event.Revoked) <= maxSessions:
		for _, sid := range event.Revoked {
			if !auth.ValidID(sid) {
				return
			}
		}
		r.hub.Revoke(event.Revoked)
	}
}

// A publish failure cannot undo a committed change. The reader always has its
// durable cursor and can pull from PostgreSQL after a reconnect or a missed hint.
func (r *Redis) Publish(ctx context.Context, change bookmark.Change) {
	r.publish(ctx, relayMessage{Change: &change})
}

func (r *Redis) publish(ctx context.Context, message relayMessage) {
	raw, err := json.Marshal(message)
	if err == nil {
		_ = r.broker.Publish(ctx, relayChannel, raw).Err()
	}
}

type notifyingRevocations struct {
	auth.RevocationIndex
	relay *Redis
}

func (r *Redis) WithRevocationBroadcast(index auth.RevocationIndex) auth.RevocationIndex {
	return notifyingRevocations{RevocationIndex: index, relay: r}
}

func (n notifyingRevocations) Record(ctx context.Context, sessions []string) error {
	// The durable store commits before invoking Record. Disconnect local
	// sessions even if Redis is down, then notify other API replicas.
	n.relay.hub.Revoke(sessions)
	err := n.RevocationIndex.Record(ctx, sessions)
	for len(sessions) > 0 && ctx.Err() == nil {
		size := min(len(sessions), maxSessions)
		n.relay.publish(ctx, relayMessage{Revoked: sessions[:size]})
		sessions = sessions[size:]
	}
	return err
}
