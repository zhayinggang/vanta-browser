package service

import (
	"context"
	"crypto/sha256"
	"encoding/json"
	"errors"
	"math"
	"regexp"
	"slices"
	"strings"
	"time"
	"unicode/utf8"

	"vanta-browser/server/internal/auth"
	"vanta-browser/server/internal/bookmark"
	"vanta-browser/server/internal/bookmark/repo"
	"vanta-browser/server/internal/observability"
)

type Bookmarks struct {
	Puller
	store   repo.Repository
	publish func(context.Context, bookmark.Change)
}

var _ Service = (*Bookmarks)(nil)

func New(store repo.Repository, publish func(context.Context, bookmark.Change)) *Bookmarks {
	return &Bookmarks{Puller: NewPuller(store), store: store, publish: publish}
}

func (s *Bookmarks) Push(ctx context.Context, userID string, req bookmark.Push) (bookmark.Ack, error) {
	batch, err := normalizeBatch(req.Batch)
	if err != nil || len(req.Ops) == 0 || len(req.Ops) > 256 {
		return bookmark.Ack{}, bookmark.ErrInvalid
	}
	req.Batch = batch
	req.Ops = slices.Clone(req.Ops)
	for i, op := range req.Ops {
		op.NodeID = strings.ToLower(op.NodeID)
		op.NewParent = strings.ToLower(op.NewParent)
		if op.Node != nil {
			node := *op.Node
			node.ID = strings.ToLower(node.ID)
			if node.ParentID != nil {
				parent := strings.ToLower(*node.ParentID)
				node.ParentID = &parent
			}
			op.Node = &node
		}
		req.Ops[i] = op
	}
	return s.commit(ctx, userID, batch, "push", req, func(tx repo.WriteTx, version int64) (bookmark.Ack, error) {
		var ack bookmark.Ack
		for _, op := range req.Ops {
			changed, revived, err := applyOp(tx, version, op)
			if err != nil {
				return bookmark.Ack{}, err
			}
			if changed {
				ack.Applied++
			}
			if revived {
				ack.Conflicts++
			}
		}
		return ack, nil
	})
}

func normalizeBatch(batch bookmark.Batch) (bookmark.Batch, error) {
	if !auth.ValidID(batch.ScopeID) || !auth.ValidID(batch.BatchID) ||
		batch.BaseVersion == nil || *batch.BaseVersion < 0 {
		return bookmark.Batch{}, bookmark.ErrInvalid
	}
	batch.ScopeID = strings.ToLower(batch.ScopeID)
	batch.BatchID = strings.ToLower(batch.BatchID)
	return batch, nil
}

// All batch endpoints share the receipt namespace. Include the endpoint in the
// digest and use the typed, normalized JSON so formatting does not affect replay.
func (s *Bookmarks) commit(ctx context.Context, userID string, batch bookmark.Batch, kind string, request any,
	apply func(repo.WriteTx, int64) (bookmark.Ack, error)) (bookmark.Ack, error) {
	raw, err := json.Marshal(request)
	if err != nil {
		return bookmark.Ack{}, bookmark.ErrInvalid
	}
	digest := sha256.Sum256(append([]byte(kind+"\x00"), raw...))
	var ack bookmark.Ack
	var advanced bool
	err = s.store.WithScopeLock(ctx, userID, batch.ScopeID, func(tx repo.WriteTx) error {
		priorHash, prior, err := tx.Receipt(batch.BatchID)
		if err != nil {
			return err
		}
		if prior != nil {
			observability.MarkReceiptReplay(ctx)
			if priorHash != digest {
				return bookmark.ErrBatchIDReused
			}
			ack = *prior
			return nil
		}
		latest, minimum := tx.Watermarks()
		if *batch.BaseVersion < minimum {
			return &bookmark.CursorError{LatestVersion: latest, SnapshotRequired: true}
		}
		if *batch.BaseVersion != latest {
			return &bookmark.CursorError{LatestVersion: latest}
		}
		if latest == math.MaxInt64 {
			return bookmark.ErrUnavailable
		}
		ack, err = apply(tx, latest+1)
		if err != nil {
			return err
		}
		ack.BatchID, ack.Version = batch.BatchID, latest
		if ack.Applied > 0 {
			ack.Version++
			advanced = true
		}
		return tx.SaveWatermarkAndReceipt(digest, ack)
	})
	if err != nil {
		return bookmark.Ack{}, err
	}
	if advanced && s.publish != nil {
		if principal, ok := auth.PrincipalFromContext(ctx); ok &&
			strings.EqualFold(principal.UserID, userID) && auth.ValidID(principal.DeviceID) {
			publishCtx, cancel := context.WithTimeout(context.WithoutCancel(ctx), 500*time.Millisecond)
			defer cancel()
			s.publish(publishCtx, bookmark.Change{
				UserID: strings.ToLower(userID), ScopeID: batch.ScopeID,
				SourceDevice: strings.ToLower(principal.DeviceID), Version: ack.Version,
			})
		}
	}
	return ack, nil
}

var rankKey = regexp.MustCompile(`^[0-9A-Za-z]{16}$`)

func validRank(rank string) bool {
	return rankKey.MatchString(rank) && rank != "0000000000000000" && rank != "zzzzzzzzzzzzzzzz"
}

func validContent(kind bookmark.NodeType, title string, url *string) bool {
	if utf8.RuneCountInString(title) > 4096 || strings.ContainsRune(title, 0) {
		return false
	}
	switch kind {
	case bookmark.Folder:
		return url == nil
	case bookmark.URL:
		return url != nil && *url != "" && !strings.ContainsRune(*url, 0)
	default:
		return false
	}
}

func applyOp(tx repo.WriteTx, version int64, op bookmark.Op) (changed, revived bool, err error) {
	if op.Kind == "create" {
		err := createNode(tx, version, op.Node)
		return err == nil, false, err
	}
	if !auth.ValidID(op.NodeID) {
		return false, false, bookmark.ErrInvalidTree
	}
	node, err := tx.Load(op.NodeID)
	if errors.Is(err, bookmark.ErrNotFound) || (err == nil && node.RootKind != nil) {
		return false, false, bookmark.ErrInvalidTree
	}
	if err != nil {
		return false, false, err
	}
	switch op.Kind {
	case "delete":
		if node.Deleted {
			return false, false, nil
		}
		return true, false, deleteSubtree(tx, version, node)
	case "update":
		if op.Title == nil || !validContent(node.Type, *op.Title, op.URL) {
			return false, false, bookmark.ErrInvalidTree
		}
		if err := liveParent(tx, node.ParentID); err != nil {
			return false, false, err
		}
		if !node.Deleted && node.Title == *op.Title && equalStrings(node.URL, op.URL) {
			return false, false, nil
		}
		node.Title, node.URL = *op.Title, op.URL
	case "move":
		samePosition := equalStrings(node.ParentID, &op.NewParent) && node.Rank == op.NewRank
		if err := moveNode(tx, &node, op.NewParent, op.NewRank); err != nil {
			return false, false, err
		}
		if !node.Deleted && samePosition {
			return false, false, nil
		}
	default:
		return false, false, bookmark.ErrInvalidTree
	}
	revived, node.Deleted = node.Deleted, false
	return true, revived, writeNodes(tx, version, []bookmark.Node{node}, false)
}

func createNode(tx repo.WriteTx, version int64, draft *bookmark.Draft) error {
	if draft == nil || !auth.ValidID(draft.ID) || !validRank(draft.Rank) ||
		!validContent(draft.Type, draft.Title, draft.URL) {
		return bookmark.ErrInvalidTree
	}
	if err := liveParent(tx, draft.ParentID); err != nil {
		return err
	}
	return writeNodes(tx, version, []bookmark.Node{{Draft: *draft, CreatedAt: tx.AcceptedAt()}}, true)
}

func deleteSubtree(tx repo.WriteTx, version int64, node bookmark.Node) error {
	nodes := []bookmark.Node{node}
	if node.Type == bookmark.Folder {
		descendants, err := tx.LiveDescendants(node.ID)
		if err != nil {
			return err
		}
		nodes = append(nodes, descendants...)
	}
	for i := range nodes {
		nodes[i].Deleted = true
	}
	return writeNodes(tx, version, nodes, false)
}

func liveParent(tx repo.WriteTx, parentID *string) error {
	if parentID == nil || !auth.ValidID(*parentID) {
		return bookmark.ErrInvalidTree
	}
	parent, err := tx.Load(*parentID)
	if errors.Is(err, bookmark.ErrNotFound) || (err == nil && (parent.Deleted || parent.Type != bookmark.Folder)) {
		return bookmark.ErrInvalidTree
	}
	return err
}

func moveNode(tx repo.WriteTx, node *bookmark.Node, parent, rank string) error {
	if parent == node.ID || !validRank(rank) {
		return bookmark.ErrInvalidTree
	}
	if err := liveParent(tx, &parent); err != nil {
		return err
	}
	if node.Type == bookmark.Folder {
		ancestors, err := tx.Ancestors(parent)
		if err != nil {
			return err
		}
		if slices.Contains(ancestors, node.ID) {
			return bookmark.ErrInvalidTree
		}
	}
	node.ParentID, node.Rank = &parent, rank
	return nil
}

func writeNodes(tx repo.WriteTx, version int64, nodes []bookmark.Node, createOnly bool) error {
	acceptedAt := tx.AcceptedAt()
	for i := range nodes {
		nodes[i].Version = version
		nodes[i].UpdatedAt = acceptedAt
	}
	return tx.WriteNodes(nodes, createOnly)
}

func equalStrings(a, b *string) bool {
	if a == nil || b == nil {
		return a == b
	}
	return *a == *b
}
