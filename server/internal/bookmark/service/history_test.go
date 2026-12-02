package service

import (
	"fmt"
	"testing"

	"vanta-browser/server/internal/bookmark"
)

func TestRankSpacingFollowsBase62Order(t *testing.T) {
	for _, tc := range []struct {
		size  int
		ranks []string
	}{
		{1, []string{"Uzzzzzzzzzzzzzzz"}},
		{2, []string{"KfKfKfKfKfKfKfKf", "fKfKfKfKfKfKfKfK"}},
		{3, []string{"FUzzzzzzzzzzzzzz", "Uzzzzzzzzzzzzzzz", "kUzzzzzzzzzzzzzz"}},
	} {
		t.Run(fmt.Sprint(tc.size), func(t *testing.T) {
			nodes := make([]bookmark.Node, tc.size)
			for i := range nodes {
				nodes[i].ID = fmt.Sprint(i)
				nodes[i].Rank = "0000000000000001"
			}
			changed := spaceRanks(nodes)
			if len(changed) != tc.size {
				t.Fatal("rank spacing did not replace all saturated keys")
			}
			for i, n := range changed {
				if n.ID != fmt.Sprint(i) || n.Rank != tc.ranks[i] || !validRank(n.Rank) {
					t.Fatal("rank spacing changed node order or encoded the wrong position")
				}
			}
			if repeated := spaceRanks(changed); len(repeated) != 0 {
				t.Fatal("already evenly spaced ranks produced a second change")
			}
		})
	}
}
