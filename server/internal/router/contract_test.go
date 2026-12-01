package router

import (
	"os"
	"strings"
	"testing"

	"gopkg.in/yaml.v3"
)

func checkRefs(t *testing.T, root map[string]any, node any) {
	t.Helper()
	switch obj := node.(type) {
	case map[string]any:
		for k, v := range obj {
			if k == "$ref" {
				ref, ok := v.(string)
				if !ok || !strings.HasPrefix(ref, "#/") {
					t.Fatalf("invalid reference %v", v)
				}
				var target any = root
				for _, part := range strings.Split(ref[2:], "/") {
					m, _ := target.(map[string]any)
					target = m[part]
				}
				if target == nil {
					t.Fatalf("missing %s", ref)
				}
			}
			checkRefs(t, root, v)
		}
	case []any:
		for _, child := range obj {
			checkRefs(t, root, child)
		}
	}
}
func TestOpenAPIContract(t *testing.T) {
	data, err := os.ReadFile("../../../docs/design/api-spec.yaml")
	if err != nil {
		t.Fatal(err)
	}
	var spec map[string]any
	if err := yaml.Unmarshal(data, &spec); err != nil {
		t.Fatal(err)
	}
	if spec["openapi"] != "3.1.1" {
		t.Fatal("unexpected OpenAPI version")
	}
	checkRefs(t, spec, spec)
	routes := map[string]bool{}
	for _, r := range New(Services{}).Routes() {
		if path, ok := strings.CutPrefix(r.Path, "/api/v1"); ok {
			routes[r.Method+" "+strings.ReplaceAll(path, ":id", "{id}")] = true
		}
	}
	for path, item := range spec["paths"].(map[string]any) {
		for method := range item.(map[string]any) {
			key := strings.ToUpper(method) + " " + path
			if !routes[key] {
				t.Errorf("missing route %s", key)
			}
			delete(routes, key)
		}
	}
	if len(routes) > 0 {
		t.Fatalf("undocumented routes: %v", routes)
	}
}
