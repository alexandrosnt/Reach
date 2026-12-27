---
title: "Decision: WebAssembly Plugins"
description: "Why Reach runs Go plugins as WebAssembly in Wasmtime, how the interface works, and what other projects do."
---

Status: prototype.

## Context

Plugins could only be written in Lua. Go is a common language among people who run servers, but a Go plugin built as a program or a shared library would have every right the user has. It had to run isolated, on the three desktops, without asking the user to install anything.

## Decision

- Plugins are compiled to WebAssembly and run in the app by [Wasmtime](https://docs.wasmtime.dev/security.html), used directly. `runtime = "wasm"` in the manifest selects it; Lua stays the default.
- Everything else is shared with Lua plugins: the manifest, permissions, hooks, settings and the marketplace with its checksums.
- The engine stays on Wasmtime's long-term line, every twelfth release, which has [security fixes for two years](https://docs.wasmtime.dev/stability-release.html).
- Android is left out until the engine is tested there.

## Interface, version 1

Go's compiler makes core modules, not components, so the interface is a few functions that carry JSON.

| Function | Side | What it does |
|----------|------|--------------|
| `reach_handle_v1(len)` | plugin | Handle an event of `len` bytes, waiting to be read |
| `reach.read(ptr, len)` | Reach | Copy what is waiting to `ptr` |
| `reach.call(ptr, len) -> len` | Reach | Make a request; its answer is then waiting |
| `reach.reply(ptr, len)` | Reach | Give the result of the event |

Events are `{"type": "init" | "hook" | "action" | "ui" | "unload", ...}`, requests `{"fn": "ssh.exec", "args": {...}}`, and answers `{"result": ...}` or `{"error": "..."}`. An incompatible change gets a new export name, so old plugins keep working.

Reach never asks the plugin to reserve memory. That keeps it independent of the plugin's language and its garbage collector.

## Isolation

- WASI is present because Go needs it to start, but its context is empty: no folders, variables, arguments or sockets.
- Every request is checked against the granted permissions in one place, `host_calls.rs`.
- Memory is capped. Instructions are counted so that a loop gives control back regularly, which is when a timeout can end it.
- A plugin that was stopped halfway is never entered again.
- On macOS plugins are interpreted, by the interpreter that comes with Wasmtime. A signed app there may not run code it generated unless it gives up part of its protection. It is slower, which matters little for plugins.

A sandbox escape would need a bug in the engine. These happen, in Wasmtime too, so its security releases have to be followed.

## Industry practice

| Who | What they do |
|-----|--------------|
| [Zed](https://zed.dev/blog/zed-decoded-extensions) | Wasmtime directly, with WIT components, for extensions in Rust |
| [Helm 4](https://helm.sh/community/hips/hip-0026) | WebAssembly plugins through Extism, on a Go engine |
| [Zellij](https://zellij.dev/documentation/plugins) | WASI plugins with permissions the user grants |
| [Go](https://go.dev/blog/wasmexport) | Core modules with exports since 1.24, built as WASI reactors |

## Alternatives

- **Extism** gives ready-made plugin kits for many languages. It adds a layer that has to follow each Wasmtime release before Reach can.
- **wasmi** is a small interpreter that would also suit Android, but runs code much slower.
- **Components with WIT** give typed interfaces. The standard Go compiler does not make them yet; they can become a second interface version.
- **Separate processes**, as in Terraform, would need an operating system sandbox on each platform to isolate anything.
