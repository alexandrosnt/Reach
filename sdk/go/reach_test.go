package reach

import (
	"encoding/json"
	"errors"
	"testing"
)

func TestHandle(t *testing.T) {
	var got string
	Register(Plugin{
		Hooks: map[string]func(json.RawMessage) error{
			"session:connected": func(data json.RawMessage) error {
				got = string(data)
				return nil
			},
		},
		Actions: map[string]func(json.RawMessage) error{
			"fail": func(json.RawMessage) error { return errors.New("no") },
		},
		UI: func() Page { return Page{Title: "T", Elements: []Element{Text("a")}} },
	})
	defer Register(Plugin{})

	for _, c := range []struct{ event, want string }{
		{`{"type":"init"}`, `{"result":{"hasUi":true}}`},
		{`{"type":"hook","name":"session:connected","data":{"id":1}}`, `{}`},
		{`{"type":"hook","name":"other"}`, `{}`},
		{`{"type":"action","name":"fail"}`, `{"error":"no"}`},
		{`{"type":"action","name":"x"}`, `{"error":"action \"x\" not found in plugin"}`},
		{`{"type":"ui"}`, `{"result":{"title":"T","elements":[{"content":"a","type":"text"}]}}`},
		{`{"type":"later"}`, `{}`},
	} {
		if r := string(handle([]byte(c.event))); r != c.want {
			t.Errorf("%s: got %s, want %s", c.event, r, c.want)
		}
	}
	if got != `{"id":1}` {
		t.Errorf("hook data: %s", got)
	}
}
