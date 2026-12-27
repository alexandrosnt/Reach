// Package reach is for writing Reach plugins in Go.
//
// A plugin registers itself from an init function, because main does not run
// in a plugin:
//
//	func init() {
//		reach.Register(reach.Plugin{ ... })
//	}
//
//	func main() {}
//
// Build it with:
//
//	GOOS=wasip1 GOARCH=wasm go build -buildmode=c-shared -o plugin.wasm
//
// A plugin has no files, network, environment or programs of its own. What it
// may do is what this package offers and the user granted. Reach runs it only
// while it handles an event, so goroutines do not go on in between.
package reach

import (
	"encoding/json"
	"errors"
	"fmt"
)

// Plugin is what Reach calls. Every field may be left out.
type Plugin struct {
	// Init runs once, when the plugin starts.
	Init func() error
	// Hooks are by event name, such as "session:connected". The manifest
	// has to list them too.
	Hooks map[string]func(data json.RawMessage) error
	// Actions are by the name a Button gives.
	Actions map[string]func(params json.RawMessage) error
	// UI returns what the plugin shows. Reach asks again after every hook
	// and action. It takes the ui permission.
	UI func() Page
	// Unload runs before the plugin is stopped.
	Unload func()
}

var plugin Plugin

// Register sets what Reach calls. Call it once, from an init function.
func Register(p Plugin) { plugin = p }

type event struct {
	Type   string          `json:"type"`
	Name   string          `json:"name"`
	Data   json.RawMessage `json:"data"`
	Params json.RawMessage `json:"params"`
}

type reply struct {
	Result any    `json:"result,omitempty"`
	Error  string `json:"error,omitempty"`
}

// handle answers one event with one reply.
func handle(raw []byte) []byte {
	var r reply
	result, err := dispatch(raw)
	if err != nil {
		r.Error = err.Error()
	} else {
		r.Result = result
	}
	out, err := json.Marshal(r)
	if err != nil {
		out, _ = json.Marshal(reply{Error: err.Error()})
	}
	return out
}

func dispatch(raw []byte) (any, error) {
	var e event
	if err := json.Unmarshal(raw, &e); err != nil {
		return nil, err
	}
	switch e.Type {
	case "init":
		if plugin.Init != nil {
			if err := plugin.Init(); err != nil {
				return nil, err
			}
		}
		return map[string]bool{"hasUi": plugin.UI != nil}, nil
	case "hook":
		if f := plugin.Hooks[e.Name]; f != nil {
			return nil, f(e.Data)
		}
	case "action":
		f := plugin.Actions[e.Name]
		if f == nil {
			return nil, fmt.Errorf("action %q not found in plugin", e.Name)
		}
		return nil, f(e.Params)
	case "ui":
		if plugin.UI != nil {
			return plugin.UI(), nil
		}
	case "unload":
		if plugin.Unload != nil {
			plugin.Unload()
		}
	}
	// An event of a newer Reach is not an error.
	return nil, nil
}

// call asks Reach for fn and puts the answer in result, unless that is nil.
func call(fn string, args, result any) error {
	request, err := json.Marshal(map[string]any{"fn": fn, "args": args})
	if err != nil {
		return err
	}
	var answer struct {
		Result json.RawMessage `json:"result"`
		Error  string          `json:"error"`
	}
	if err := json.Unmarshal(hostCall(request), &answer); err != nil {
		return err
	}
	if answer.Error != "" {
		return errors.New(answer.Error)
	}
	if result == nil {
		return nil
	}
	return json.Unmarshal(answer.Result, result)
}
