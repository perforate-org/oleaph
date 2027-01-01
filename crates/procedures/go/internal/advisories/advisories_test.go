package advisories

import (
	"net/http"
	"net/http/httptest"
	"slices"
	"testing"
)

// database is one with three flaws of Go, in the words of vuln.go.dev, and one of another module.
func database(t *testing.T) string {
	t.Helper()
	mux := http.NewServeMux()
	for path, said := range map[string]string{
		"/index/modules.json": `[
			{"path": "example.com/m", "vulns": [{"id": "GO-9", "modified": "2026-01-01T00:00:00Z"}]},
			{"path": "stdlib", "vulns": [
				{"id": "GO-1", "modified": "2026-01-01T00:00:00Z", "fixed": "1.28.0-rc.2"},
				{"id": "GO-2", "modified": "2026-01-01T00:00:00Z", "fixed": "1.27.4"},
				{"id": "GO-4", "modified": "2026-01-01T00:00:00Z"}]},
			{"path": "toolchain", "vulns": [
				{"id": "GO-1", "modified": "2026-01-01T00:00:00Z", "fixed": "1.28.0-rc.2"},
				{"id": "GO-3", "modified": "2026-01-01T00:00:00Z", "fixed": "1.27.6"}]}]`,
		"/ID/GO-1.json": `{"id": "GO-1", "summary": "Requests in net/http", "affected": [{
			"package": {"name": "stdlib", "ecosystem": "Go"},
			"ranges": [{"type": "SEMVER", "events": [
				{"introduced": "0"}, {"fixed": "1.26.9"},
				{"introduced": "1.27.0-0"}, {"fixed": "1.27.7"},
				{"introduced": "1.28.0-0"}, {"fixed": "1.28.0-rc.2"}]}]}]}`,
		"/ID/GO-2.json": `{"id": "GO-2", "affected": [{"package": {"name": "stdlib"},
			"ranges": [{"events": [{"introduced": "1.27.2"}, {"fixed": "1.27.4"}]}]}]}`,
		"/ID/GO-3.json": `{"id": "GO-3", "summary": "Code of cmd/go", "affected": [{"package": {"name": "toolchain"},
			"ranges": [{"events": [{"introduced": "0"}, {"fixed": "1.27.6"}]}]}]}`,
		"/ID/GO-4.json": `{"id": "GO-4", "withdrawn": "2026-01-01T00:00:00Z", "affected": [{"package": {"name": "stdlib"},
			"ranges": [{"events": [{"introduced": "0"}]}]}]}`,
	} {
		mux.HandleFunc(path, func(w http.ResponseWriter, _ *http.Request) { _, _ = w.Write([]byte(said)) })
	}
	served := httptest.NewServer(mux)
	t.Cleanup(served.Close)
	return served.URL
}

func TestAVersionHasTheFlawsOfItsLine(t *testing.T) {
	source := database(t)
	one, three := Flaw{"GO-1", "Requests in net/http", "go1.27.7"}, Flaw{"GO-3", "Code of cmd/go", "go1.27.6"}
	unfixed := three
	unfixed.Fixed = ""
	for _, c := range []struct {
		of    string
		flaws []Flaw
		fix   string
	}{
		{"go1.27.5", []Flaw{one, three}, "go1.27.7"},
		{"go1.27.3", []Flaw{one, {"GO-2", "", "go1.27.4"}, three}, "go1.27.7"},
		{"go1.27.6", []Flaw{one}, "go1.27.7"},
		{"go1.27.7", nil, ""},
		// A line in which one of them is not fixed.
		{"go1.26.9", []Flaw{unfixed}, ""},
		{"go1.28rc1", []Flaw{{"GO-1", "Requests in net/http", "go1.28rc2"}}, "go1.28rc2"},
		{"go1.28.0", nil, ""},
	} {
		flaws, err := Of(t.Context(), source, c.of)
		if err != nil {
			t.Fatal(err)
		}
		if !slices.Equal(flaws, c.flaws) || Fix(flaws) != c.fix {
			t.Errorf("%s: %+v, and %q", c.of, flaws, Fix(flaws))
		}
	}
}

func TestADatabaseThatIsNotThereIsAnError(t *testing.T) {
	gone := httptest.NewServer(http.NotFoundHandler())
	defer gone.Close()
	if flaws, err := Of(t.Context(), gone.URL, "go1.27.5"); err == nil {
		t.Errorf("%v", flaws)
	}
	if _, err := Of(t.Context(), gone.URL, "1.27.5"); err == nil {
		t.Error("it is a version")
	}
}
