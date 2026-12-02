package bookmark

import (
	"bytes"
	"encoding/json"
	"testing"
)

func TestUpdateWireDistinguishesRequiredNullFromOmission(t *testing.T) {
	const valid = `{"op":"update","node_uuid":"84a236b2-1efe-412f-bd04-99e690a61d10","title":"","url":null}`
	var op Op
	if err := json.Unmarshal([]byte(valid), &op); err != nil || op.Kind != "update" || op.Title == nil || op.URL != nil {
		t.Fatal("a folder update may carry an empty title and a null URL")
	}
	canonical, err := json.Marshal(op)
	if err != nil || !bytes.Equal(canonical, []byte(valid)) {
		t.Fatal("a required explicit null was omitted from canonical JSON")
	}
	for _, malformed := range []string{
		`{"op":"update","node_uuid":"84a236b2-1efe-412f-bd04-99e690a61d10","title":""}`,
		`{"op":"update","node_uuid":"84a236b2-1efe-412f-bd04-99e690a61d10","title":"","url":null,"new_rank_key":null}`,
		`{"op":"update","node_uuid":"84a236b2-1efe-412f-bd04-99e690a61d10","title":"","url":42}`,
		`null`,
	} {
		if err := json.Unmarshal([]byte(malformed), &op); err != nil || op.Kind != "" || op.badWire == nil {
			t.Fatal("invalid variant was not marked for batch validation")
		}
		got, err := json.Marshal(op)
		if err != nil || bytes.Equal(got, canonical) {
			t.Fatal("a malformed variant became equivalent to a valid replay")
		}
	}
}
