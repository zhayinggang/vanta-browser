package bookmark

import (
	"bytes"
	"encoding/json"
)

// Keep a malformed variant distinct from a valid request with the same batch
// ID. The service rejects it in order with the other tree operations.
func (o *Op) UnmarshalJSON(data []byte) error {
	type fields Op
	var op fields
	var wire map[string]json.RawMessage
	if json.Unmarshal(data, &wire) != nil || json.Unmarshal(data, &op) != nil || !validVariant(op.Kind, wire) {
		*o = Op{badWire: bytes.Clone(data)}
		return nil
	}
	*o = Op(op)
	return nil
}

func (o Op) MarshalJSON() ([]byte, error) {
	if o.badWire != nil {
		return o.badWire, nil
	}
	if o.Kind == "update" {
		return json.Marshal(struct {
			Kind   string  `json:"op"`
			NodeID string  `json:"node_uuid"`
			Title  *string `json:"title"`
			URL    *string `json:"url"`
		}{o.Kind, o.NodeID, o.Title, o.URL})
	}
	type fields Op
	return json.Marshal(fields(o))
}

func validVariant(kind string, wire map[string]json.RawMessage) bool {
	switch kind {
	case "create":
		var draft map[string]json.RawMessage
		return hasFields(wire, "op", "node") && json.Unmarshal(wire["node"], &draft) == nil &&
			hasFields(draft, "node_uuid", "parent_uuid", "node_type", "title", "url", "rank_key") &&
			!bytes.Equal(draft["title"], []byte("null"))
	case "update":
		return hasFields(wire, "op", "node_uuid", "title", "url")
	case "move":
		return hasFields(wire, "op", "node_uuid", "new_parent_uuid", "new_rank_key")
	case "delete":
		return hasFields(wire, "op", "node_uuid")
	default:
		return false
	}
}

func hasFields(wire map[string]json.RawMessage, names ...string) bool {
	if len(wire) != len(names) {
		return false
	}
	for _, name := range names {
		if _, ok := wire[name]; !ok {
			return false
		}
	}
	return true
}
