package socket

import (
	"encoding/json"
	"errors"
	"os"
	"reflect"
	"slices"
	"testing"
)

type requestCase struct {
	ID     string         `json:"id"`
	Patch  map[string]any `json:"patch"`
	Remove []string       `json:"remove"`
	Expect struct {
		Valid    bool     `json:"valid"`
		Problems []string `json:"problems"`
	} `json:"expect"`
}

func read(t *testing.T, name string, v any) {
	t.Helper()
	data, err := os.ReadFile("../spec/vectors/" + name)
	if err != nil {
		t.Fatal(err)
	}
	if err := json.Unmarshal(data, v); err != nil {
		t.Fatal(err)
	}
}

func TestRequestVectors(t *testing.T) {
	var file struct {
		Base  map[string]any `json:"base"`
		Cases []requestCase  `json:"cases"`
	}
	read(t, "request.json", &file)
	if len(file.Cases) == 0 {
		t.Fatal("no request cases")
	}
	for _, c := range file.Cases {
		t.Run(c.ID, func(t *testing.T) {
			doc := map[string]any{}
			for k, v := range file.Base {
				doc[k] = v
			}
			for k, v := range c.Patch {
				doc[k] = v
			}
			for _, k := range c.Remove {
				delete(doc, k)
			}
			raw, err := json.Marshal(doc)
			if err != nil {
				t.Fatal(err)
			}
			got, err := DecodeRequest(raw)
			var invalid *Invalid
			switch {
			case c.Expect.Valid && err != nil:
				t.Fatalf("want valid, got %v", err)
			case c.Expect.Valid:
				if err := got.Validate(); err != nil {
					t.Fatalf("decoded request does not validate: %v", err)
				}
			case !errors.As(err, &invalid):
				t.Fatalf("want problems %v, got %v", c.Expect.Problems, err)
			default:
				want := slices.Clone(c.Expect.Problems)
				have := slices.Clone(invalid.Problems)
				slices.Sort(want)
				slices.Sort(have)
				if !slices.Equal(want, have) {
					t.Fatalf("want problems %v, got %v", want, have)
				}
			}
		})
	}
}

func TestGateAndPresenceVectorsDecode(t *testing.T) {
	var gates struct {
		Cases []struct {
			ID       string          `json:"id"`
			Presence json.RawMessage `json:"presence"`
			Feature  json.RawMessage `json:"feature"`
		} `json:"cases"`
	}
	read(t, "gate.json", &gates)
	for _, c := range gates.Cases {
		if _, err := DecodeModelPresence(c.Presence); err != nil {
			t.Errorf("%s presence: %v", c.ID, err)
		}
		gate, err := DecodeFeatureGate(c.Feature)
		if err != nil {
			t.Errorf("%s feature: %v", c.ID, err)
			continue
		}
		if err := gate.Validate(); err != nil {
			t.Errorf("%s feature round trip: %v", c.ID, err)
		}
	}
	var presence struct {
		Cases []struct {
			ID     string          `json:"id"`
			Config json.RawMessage `json:"config"`
			Expect json.RawMessage `json:"expect"`
		} `json:"cases"`
	}
	read(t, "presence.json", &presence)
	for _, c := range presence.Cases {
		config, err := DecodePresenceConfig(c.Config)
		if err != nil {
			t.Errorf("%s config: %v", c.ID, err)
		}
		if config.WithDefaults().Enabled == nil {
			t.Errorf("%s config: enabled has no default", c.ID)
		}
		if _, err := DecodeModelPresence(c.Expect); err != nil {
			t.Errorf("%s expect: %v", c.ID, err)
		}
	}
}

func TestStrictAndLenient(t *testing.T) {
	if _, err := DecodeFeatureGate([]byte(`{"needs": ["claude"], "extra": 1}`)); err == nil || err.Error() != "unknown field extra" {
		t.Fatalf("strict FeatureGate: %v", err)
	}
	if _, err := DecodeResponse([]byte(`{"socket": "1", "call_id": "c", "outcome": "answered", "later": true}`)); err != nil {
		t.Fatalf("lenient Response refused an unknown field: %v", err)
	}
	if _, err := DecodeFeatureGate([]byte(`{"needs": 3}`)); err == nil || err.Error() != "needs is a string or a list" {
		t.Fatalf("sum arm: %v", err)
	}
	if _, err := DecodeFeatureGate([]byte(`{"needs": []}`)); err == nil || err.Error() != "needs has at least 1 entries" {
		t.Fatalf("minItems: %v", err)
	}
	if _, err := DecodeCacheKey([]byte(`{"canonical_b3": "x", "scope": "tenant:"}`)); err == nil || err.Error() != "scope matches ^(public|local|tenant:.+)$" {
		t.Fatalf("pattern: %v", err)
	}
	if _, err := DecodeRequest([]byte(`{`)); err == nil || err.Error() != "the request is not JSON" {
		t.Fatalf("not JSON: %v", err)
	}
	if !DepthHigh.Valid() || Depth("extreme").Valid() {
		t.Fatal("Depth.Valid")
	}
}

func TestRoundtripVectors(t *testing.T) {
	var file struct {
		Cases []struct {
			ID    string          `json:"id"`
			Def   string          `json:"def"`
			Value json.RawMessage `json:"value"`
		} `json:"cases"`
	}
	read(t, "roundtrip.json", &file)
	if len(file.Cases) != 2 {
		t.Fatalf("roundtrip.json has %d cases, want 2", len(file.Cases))
	}
	for _, c := range file.Cases {
		t.Run(c.ID, func(t *testing.T) {
			row, err := DecodeLedgerRow(c.Value)
			if err != nil {
				t.Fatal(err)
			}
			out, err := json.Marshal(row)
			if err != nil {
				t.Fatal(err)
			}
			var want, got map[string]any
			if err := json.Unmarshal(c.Value, &want); err != nil {
				t.Fatal(err)
			}
			if err := json.Unmarshal(out, &got); err != nil {
				t.Fatal(err)
			}
			if !reflect.DeepEqual(got, want) {
				t.Fatalf("round trip gives %s, want %s", out, c.Value)
			}
		})
	}
}
