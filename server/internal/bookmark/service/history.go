package service

import (
	"context"
	"errors"
	"math/big"
	"strings"

	"vanta-browser/server/internal/auth"
	"vanta-browser/server/internal/bookmark"
	"vanta-browser/server/internal/bookmark/repo"
)

func (s *Bookmarks) History(ctx context.Context, userID, scopeID string) ([]bookmark.Checkpoint, error) {
	if !auth.ValidID(scopeID) {
		return nil, bookmark.ErrInvalid
	}
	return s.store.History(ctx, userID, strings.ToLower(scopeID))
}

func (s *Bookmarks) Rebalance(ctx context.Context, userID string, in bookmark.Rebalance) (bookmark.Ack, error) {
	batch, err := normalizeBatch(in.Batch)
	if err != nil || !auth.ValidID(in.ParentID) {
		return bookmark.Ack{}, bookmark.ErrInvalid
	}
	in.Batch, in.ParentID = batch, strings.ToLower(in.ParentID)
	return s.commit(ctx, userID, batch, "rebalance", in, func(tx repo.WriteTx, version int64) (bookmark.Ack, error) {
		if err := liveParent(tx, &in.ParentID); err != nil {
			return bookmark.Ack{}, err
		}
		children, err := tx.LiveChildren(in.ParentID)
		if err != nil {
			return bookmark.Ack{}, err
		}
		changed := spaceRanks(children)
		if len(changed) > 0 {
			if err := writeNodes(tx, version, changed, false); err != nil {
				return bookmark.Ack{}, err
			}
		}
		return bookmark.Ack{Applied: len(changed)}, nil
	})
}

const rankAlphabet = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz"
const rankLength = 16

// Children are in (rank_key, node_uuid) order before spacing. Equal keys
// therefore get distinct new ranks without changing the displayed order.
func spaceRanks(children []bookmark.Node) []bookmark.Node {
	base := big.NewInt(int64(len(rankAlphabet)))
	maximum := new(big.Int).Exp(base, big.NewInt(rankLength), nil)
	maximum.Sub(maximum, big.NewInt(1))
	segments := big.NewInt(int64(len(children)) + 1)
	changed := children[:0]
	var index, position, remainder big.Int
	for i, node := range children {
		index.SetInt64(int64(i) + 1)
		position.Mul(maximum, &index).Quo(&position, segments)
		var encoded [rankLength]byte
		for col := len(encoded) - 1; col >= 0; col-- {
			position.QuoRem(&position, base, &remainder)
			encoded[col] = rankAlphabet[remainder.Int64()]
		}
		rank := string(encoded[:])
		if node.Rank != rank {
			node.Rank = rank
			changed = append(changed, node)
		}
	}
	return changed
}

func (s *Bookmarks) Restore(ctx context.Context, userID string, in bookmark.Restore) (bookmark.Ack, error) {
	batch, err := normalizeBatch(in.Batch)
	if err != nil || !auth.ValidID(in.NodeID) || in.SourceVersion < 1 {
		return bookmark.Ack{}, bookmark.ErrInvalid
	}
	in.Batch, in.NodeID = batch, strings.ToLower(in.NodeID)
	return s.commit(ctx, userID, batch, "restore", in, func(tx repo.WriteTx, version int64) (bookmark.Ack, error) {
		latest, _ := tx.Watermarks()
		if in.SourceVersion > latest {
			return bookmark.Ack{}, &bookmark.CursorError{LatestVersion: latest}
		}
		nodes, err := tx.HistoricalSubtree(in.NodeID, in.SourceVersion)
		if err != nil {
			return bookmark.Ack{}, err
		}
		if len(nodes) == 0 {
			return bookmark.Ack{}, bookmark.ErrNotFound
		}
		if nodes[0].RootKind != nil {
			return bookmark.Ack{}, bookmark.ErrInvalidTree
		}
		nodes, err = restoreTree(tx, nodes)
		if err != nil {
			return bookmark.Ack{}, err
		}
		if err := writeNodes(tx, version, nodes, false); err != nil {
			return bookmark.Ack{}, err
		}
		return bookmark.Ack{Applied: len(nodes)}, nil
	})
}

func restoreTree(tx repo.WriteTx, nodes []bookmark.Node) ([]bookmark.Node, error) {
	root := &nodes[0]
	current, err := tx.Load(root.ID)
	switch {
	case err == nil:
		// Keep the root's current position, even when reviving its tombstone.
		root.ParentID, root.Rank = current.ParentID, current.Rank
	case !errors.Is(err, bookmark.ErrNotFound):
		return nil, err
	}
	if err := liveParent(tx, root.ParentID); err != nil {
		if errors.Is(err, bookmark.ErrInvalidTree) {
			return nil, bookmark.ErrRestoreParent
		}
		return nil, err
	}
	selected := make(map[string]struct{}, len(nodes))
	var folders []string
	for _, n := range nodes {
		selected[n.ID] = struct{}{}
		if n.Type == bookmark.Folder {
			folders = append(folders, n.ID)
		}
	}
	ancestors, err := tx.Ancestors(*root.ParentID)
	if err != nil {
		return nil, err
	}
	for _, id := range ancestors {
		if _, wouldCycle := selected[id]; wouldCycle {
			return nil, bookmark.ErrRestoreParent
		}
	}
	if len(folders) == 0 {
		return nodes, nil
	}
	// Replace the selected subtree with its historical state. Newer children
	// of restored folders become ordinary tombstones in this same commit.
	currentChildren, err := tx.LiveDescendants(folders...)
	if err != nil {
		return nil, err
	}
	for _, n := range currentChildren {
		if _, keep := selected[n.ID]; !keep {
			n.Deleted = true
			nodes = append(nodes, n)
		}
	}
	return nodes, nil
}
