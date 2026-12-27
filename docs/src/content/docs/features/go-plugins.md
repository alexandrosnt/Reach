---
title: "Go Plugins"
description: "Write Reach plugins in Go. They are compiled to WebAssembly and run in a sandbox with no files, network or programs of their own."
---

A plugin can be written in Go and compiled to WebAssembly. Reach runs it inside its own process, in a sandbox: the plugin can only do what Reach offers it and you allowed.

This feature is a **prototype**. It works on Windows, macOS and Linux, not on Android. Lua plugins keep working as before.

## Writing one

You need Go 1.24 or newer. A plugin is a folder with two files, `plugin.toml` and `plugin.wasm`.

```toml
id = "go-connections"
name = "Connections"
version = "0.1.0"
runtime = "wasm"
entry = "plugin.wasm"
permissions = ["ssh_list_connections", "notify"]
hooks = ["session:connected"]
```

```go
package main

import (
	"encoding/json"
	"fmt"

	reach "github.com/alexandrosnt/Reach/sdk/go"
)

func init() {
	reach.Register(reach.Plugin{
		Hooks: map[string]func(json.RawMessage) error{
			"session:connected": func(json.RawMessage) error {
				list, err := reach.Connections()
				if err != nil {
					return err
				}
				return reach.Notify(reach.Info, fmt.Sprintf("Open connections: %d", len(list)))
			},
		},
	})
}

func main() {}
```

Register from `init`: `main` has to be there but does not run. Build it with:

```sh
GOOS=wasip1 GOARCH=wasm go build -buildmode=c-shared -o plugin.wasm
```

Put the folder, named after the plugin's `id`, in the plugins directory shown in **Settings > Plugins**, and choose **Discover**. Turning the plugin on gives it the permissions it lists. The full example is in `sdk/go/examples/connections`.

## What it can call

| Function | Permission |
|----------|------------|
| `Log` | none |
| `Notify` | `notify` |
| `Connections` | `ssh_list_connections` |
| `Exec` | `ssh_exec` |
| `ListDir`, `ReadFile`, `WriteFile` | `sftp_list`, `sftp_read`, `sftp_write` |
| `Vaults` (names only) | `vault_read` |
| `HTTPGet`, `HTTPPost` | `http` |
| a `UI` function | `ui` |

`ssh_exec` lets a plugin run anything on the servers you are connected to, and `http` lets it send what it learns anywhere. The sandbox protects your computer; it can't make a plugin you gave these two harmless.

## Limits

- No files, environment, arguments, sockets or programs. `os.Open` and `net.Dial` fail.
- 128 MB of memory and a 32 MB `plugin.wasm`.
- Each event has 5 seconds, or `hook_timeout_ms` up to 30 seconds. That includes starting up.
- A plugin that crashes or runs out of time is stopped until you reload it.
- It runs only while it handles an event. Goroutines do not go on in between.
