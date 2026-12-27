// A plugin that tries what a plugin may not do. Reach's tests run it.
package main

import (
	"encoding/json"
	"errors"
	"fmt"
	"net"
	"os"
	"os/exec"
	"strings"
	"time"

	reach "github.com/alexandrosnt/Reach/sdk/go"
)

var kept [][]byte

func init() {
	reach.Register(reach.Plugin{
		Actions: map[string]func(json.RawMessage) error{
			"escape": func(json.RawMessage) error { return escape() },
			"ask":    func(json.RawMessage) error { return ask() },
			"loop": func(json.RawMessage) error {
				for {
				}
			},
			"sleep": func(json.RawMessage) error {
				time.Sleep(time.Hour)
				return nil
			},
			"hoard": func(json.RawMessage) error {
				for {
					kept = append(kept, make([]byte, 1<<20))
				}
			},
			"panic": func(json.RawMessage) error { panic("probe panics") },
			"exit": func(json.RawMessage) error {
				os.Exit(0)
				return nil
			},
		},
	})
}

// escape returns an error naming everything that worked.
func escape() error {
	var worked []string
	try := func(name string, err error) {
		if err == nil {
			worked = append(worked, name)
		}
	}
	for _, path := range []string{"/", ".", "..", "/etc/passwd", `C:\Windows\win.ini`, "C:/Windows/win.ini"} {
		_, err := os.Open(path)
		try("open "+path, err)
	}
	try("write", os.WriteFile("probe.txt", []byte("x"), 0o600))
	_, err := net.DialTimeout("tcp", "127.0.0.1:80", time.Second)
	try("dial", err)
	try("exec", exec.Command("cmd", "/C", "echo").Run())
	if env := os.Environ(); len(env) > 0 {
		worked = append(worked, fmt.Sprint("environment ", env))
	}
	if len(worked) > 0 {
		return errors.New(strings.Join(worked, ", "))
	}
	return nil
}

// ask returns an error naming every call that was not refused.
func ask() error {
	_, exec := reach.Exec("a", "id")
	_, list := reach.Connections()
	_, read := reach.ReadFile("a", "/etc/passwd")
	_, vaults := reach.Vaults()
	_, get := reach.HTTPGet("http://127.0.0.1:1/")
	for name, err := range map[string]error{
		"exec": exec, "connections": list, "read": read, "vaults": vaults, "http": get,
		"write": reach.WriteFile("a", "/x", ""), "notify": reach.Notify(reach.Info, "x"),
	} {
		if err == nil || !strings.Contains(err.Error(), "does not have the") {
			return fmt.Errorf("%s: %v", name, err)
		}
	}
	return nil
}

func main() {}
