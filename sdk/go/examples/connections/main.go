// Shows the open SSH connections and says when a new one opens.
package main

import (
	"encoding/json"
	"fmt"
	"strconv"

	reach "github.com/alexandrosnt/Reach/sdk/go"
)

func init() {
	reach.Register(reach.Plugin{
		Hooks: map[string]func(json.RawMessage) error{
			"session:connected": func(json.RawMessage) error { return count() },
		},
		Actions: map[string]func(json.RawMessage) error{
			"count": func(json.RawMessage) error { return count() },
		},
		UI: page,
	})
}

func count() error {
	list, err := reach.Connections()
	if err != nil {
		return err
	}
	return reach.Notify(reach.Info, fmt.Sprintf("Open connections: %d", len(list)))
}

func page() reach.Page {
	p := reach.Page{Title: "Connections"}
	list, err := reach.Connections()
	if err != nil {
		p.Elements = []reach.Element{reach.Alert(reach.Error, err.Error())}
		return p
	}
	rows := make([][]string, 0, len(list))
	for _, c := range list {
		rows = append(rows, []string{c.Host, strconv.Itoa(c.Port), c.Username})
	}
	p.Elements = []reach.Element{
		reach.Table([]string{"Host", "Port", "User"}, rows),
		reach.Button("Count them", "count"),
	}
	return p
}

func main() {}
