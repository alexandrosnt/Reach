//! Plugins compiled to WebAssembly, so they can be written in Go or any other
//! language that compiles to it.
//!
//! A plugin runs in a store of its own with an empty WASI context: no files,
//! no environment, no arguments, no sockets. All it can reach is the `reach`
//! module below, and through it what [`host_calls`] allows.
//!
//! The interface, version 1, carries JSON both ways:
//!
//! - The plugin exports `reach_handle_v1(len)`. Reach calls it for each event,
//!   with an event of `len` bytes waiting to be read.
//! - `reach.read(ptr, len)` copies what is waiting into the plugin's memory.
//! - `reach.call(ptr, len) -> len` asks Reach for something and returns the
//!   size of the answer, which is then waiting.
//! - `reach.reply(ptr, len)` gives the result of the event.
//!
//! Reach never asks the plugin for memory, so nothing depends on how its
//! language allocates.

use std::collections::HashSet;
use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{json, Value};
use wasmtime::{Caller, Config, Engine, Extern, Linker, Module, Store, StoreLimits, StoreLimitsBuilder, TypedFunc};
use wasmtime_wasi::p1::{self, WasiP1Ctx};
use wasmtime_wasi::p2::pipe::MemoryOutputPipe;
use wasmtime_wasi::WasiCtxBuilder;

use crate::plugin::host_api::PluginAppState;
use crate::plugin::host_calls;
use crate::plugin::schema::{PluginPermission, PluginUiState, UiElement};

/// A Go program with the standard library is a few MB.
const MAX_MODULE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_MEMORY_BYTES: usize = 128 * 1024 * 1024;
const MAX_TABLE_ELEMENTS: usize = 200_000;
/// The largest message a plugin may send.
const MAX_MESSAGE_BYTES: usize = 16 * 1024 * 1024;
/// How much of what a plugin prints is kept, to explain a crash.
const MAX_STDERR_BYTES: usize = 64 * 1024;
/// How many instructions run before the plugin lets other tasks on. A loop
/// that never ends is stopped at one of these points once its time is up.
const YIELD_EVERY: u64 = 10_000_000;

struct Host {
    wasi: WasiP1Ctx,
    limits: StoreLimits,
    app: PluginAppState,
    granted: HashSet<PluginPermission>,
    /// Waiting for the plugin to read.
    waiting: Vec<u8>,
    /// What the plugin answered to the current event.
    reply: Vec<u8>,
}

pub struct WasmPlugin {
    store: Store<Host>,
    handle: TypedFunc<u32, ()>,
    stderr: MemoryOutputPipe,
    has_ui: bool,
    /// Stopped halfway by a crash or a timeout: its memory can't be trusted
    /// to make sense, so it is never entered again.
    dead: bool,
}

#[derive(Deserialize)]
struct Reply {
    #[serde(default)]
    result: Value,
    #[serde(default)]
    error: Option<String>,
}

fn engine() -> Result<&'static Engine, String> {
    static ENGINE: OnceLock<Result<Engine, String>> = OnceLock::new();
    ENGINE
        .get_or_init(|| {
            // Signed macOS apps may not run code they generate, so there the
            // plugin is interpreted.
            new_engine(cfg!(target_os = "macos")).map_err(|e| format!("The WebAssembly engine did not start: {e:#}"))
        })
        .as_ref()
        .map_err(Clone::clone)
}

fn new_engine(interpret: bool) -> wasmtime::Result<Engine> {
    let mut config = Config::new();
    config.consume_fuel(true);
    if interpret {
        config.target("pulley64")?;
    }
    Engine::new(&config)
}

impl WasmPlugin {
    /// Compile the plugin, start it and tell it so. `timeout` is for each
    /// step that runs the plugin's own code.
    pub async fn load(
        path: &Path,
        granted: HashSet<PluginPermission>,
        app: PluginAppState,
        timeout: Duration,
    ) -> Result<Self, String> {
        let size = std::fs::metadata(path).map_err(|e| format!("Cannot read {}: {e}", path.display()))?.len();
        if size > MAX_MODULE_BYTES {
            return Err(format!("The plugin is too large ({size} bytes, cap {MAX_MODULE_BYTES})"));
        }
        let bytes = std::fs::read(path).map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
        Self::from_bytes(engine()?, bytes, granted, app, timeout).await
    }

    async fn from_bytes(
        engine: &Engine,
        bytes: Vec<u8>,
        granted: HashSet<PluginPermission>,
        app: PluginAppState,
        timeout: Duration,
    ) -> Result<Self, String> {
        // Seconds of work for a large plugin, so not on an async worker.
        let compiler = engine.clone();
        let module = tokio::task::spawn_blocking(move || Module::from_binary(&compiler, &bytes))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| format!("Not a plugin Reach can run: {e:#}"))?;

        let stderr = MemoryOutputPipe::new(MAX_STDERR_BYTES);
        let host = Host {
            wasi: WasiCtxBuilder::new().stderr(stderr.clone()).build_p1(),
            limits: StoreLimitsBuilder::new()
                .memory_size(MAX_MEMORY_BYTES)
                .table_elements(MAX_TABLE_ELEMENTS)
                .instances(1)
                .memories(1)
                .tables(4)
                .build(),
            app,
            granted,
            waiting: Vec::new(),
            reply: Vec::new(),
        };
        let mut store = Store::new(engine, host);
        store.limiter(|h| &mut h.limits);
        store.set_fuel(u64::MAX).map_err(|e| e.to_string())?;
        store.fuel_async_yield_interval(Some(YIELD_EVERY)).map_err(|e| e.to_string())?;

        let linker = linker(engine).map_err(|e| format!("{e:#}"))?;
        let started = tokio::time::timeout(timeout, async {
            let instance = linker.instantiate_async(&mut store, &module).await?;
            // Go and other WASI "reactors" set up their runtime here.
            if let Ok(init) = instance.get_typed_func::<(), ()>(&mut store, "_initialize") {
                init.call_async(&mut store, ()).await?;
            }
            instance.get_typed_func::<u32, ()>(&mut store, "reach_handle_v1")
        })
        .await;
        let handle = match started {
            Ok(Ok(f)) => f,
            Ok(Err(e)) => return Err(with_output(format!("The plugin did not start: {e:#}"), &stderr)),
            Err(_) => return Err(timed_out(timeout)),
        };

        let mut plugin = Self { store, handle, stderr, has_ui: false, dead: false };
        let info = plugin.send(json!({ "type": "init" }), timeout).await?;
        plugin.has_ui = info["hasUi"] == true && plugin.store.data().granted.contains(&PluginPermission::Ui);
        Ok(plugin)
    }

    pub fn has_ui(&self) -> bool {
        self.has_ui
    }

    pub fn is_dead(&self) -> bool {
        self.dead
    }

    pub async fn hook(&mut self, name: &str, data: &Value, timeout: Duration) -> Result<(), String> {
        self.send(json!({ "type": "hook", "name": name, "data": data }), timeout).await.map(drop)
    }

    pub async fn action(&mut self, name: &str, params: &Value, timeout: Duration) -> Result<(), String> {
        self.send(json!({ "type": "action", "name": name, "params": params }), timeout).await.map(drop)
    }

    pub async fn unload(&mut self, timeout: Duration) {
        let _ = self.send(json!({ "type": "unload" }), timeout).await;
    }

    /// What the plugin wants shown now; `None` when it shows nothing.
    pub async fn ui(&mut self, plugin_id: &str, timeout: Duration) -> Result<Option<PluginUiState>, String> {
        #[derive(Deserialize)]
        struct Ui {
            #[serde(default)]
            title: String,
            elements: Vec<UiElement>,
        }
        if !self.has_ui {
            return Ok(None);
        }
        let v = self.send(json!({ "type": "ui" }), timeout).await?;
        let ui: Ui = serde_json::from_value(v).map_err(|e| format!("The plugin's page is not valid: {e}"))?;
        Ok(Some(PluginUiState { plugin_id: plugin_id.to_string(), title: ui.title, elements: ui.elements }))
    }

    /// Send one event and wait for the plugin's answer.
    async fn send(&mut self, event: Value, timeout: Duration) -> Result<Value, String> {
        if self.dead {
            return Err("The plugin has stopped; reload it to start it again".into());
        }
        let event = event.to_string().into_bytes();
        let len = u32::try_from(event.len()).map_err(|_| "The event is too large")?;
        let host = self.store.data_mut();
        host.waiting = event;
        host.reply.clear();
        self.store.set_fuel(u64::MAX).map_err(|e| e.to_string())?;

        // Until the call comes back whole. A caller that gives up drops this
        // future halfway, and then it stays set.
        self.dead = true;
        match tokio::time::timeout(timeout, self.handle.call_async(&mut self.store, len)).await {
            Ok(Ok(())) => self.dead = false,
            Ok(Err(e)) => return Err(with_output(format!("The plugin crashed: {e:#}"), &self.stderr)),
            Err(_) => return Err(timed_out(timeout)),
        }

        let host = self.store.data_mut();
        host.waiting = Vec::new();
        let reply = std::mem::take(&mut host.reply);
        if reply.is_empty() {
            return Ok(Value::Null);
        }
        let reply: Reply =
            serde_json::from_slice(&reply).map_err(|e| format!("The plugin's answer is not valid: {e}"))?;
        match reply.error {
            Some(e) => Err(e),
            None => Ok(reply.result),
        }
    }
}

fn timed_out(after: Duration) -> String {
    format!("The plugin took longer than {} ms and was stopped", after.as_millis())
}

/// `message` with the end of what the plugin printed, where Go puts a panic.
fn with_output(message: String, stderr: &MemoryOutputPipe) -> String {
    let printed = stderr.contents();
    let printed = String::from_utf8_lossy(&printed);
    let lines: Vec<&str> = printed.lines().filter(|l| !l.trim().is_empty()).take(5).collect();
    if lines.is_empty() {
        message
    } else {
        format!("{message}\n{}", lines.join("\n"))
    }
}

fn linker(engine: &Engine) -> wasmtime::Result<Linker<Host>> {
    let mut linker = Linker::new(engine);
    p1::add_to_linker_async(&mut linker, |h: &mut Host| &mut h.wasi)?;
    linker.func_wrap("reach", "read", |mut c: Caller<'_, Host>, ptr: u32, len: u32| -> wasmtime::Result<()> {
        let waiting = std::mem::take(&mut c.data_mut().waiting);
        if waiting.len() != len as usize {
            wasmtime::bail!("asked to read {len} bytes, {} are waiting", waiting.len());
        }
        memory(&mut c)?.write(&mut c, ptr as usize, &waiting)?;
        Ok(())
    })?;
    linker.func_wrap("reach", "reply", |mut c: Caller<'_, Host>, ptr: u32, len: u32| -> wasmtime::Result<()> {
        let reply = message(&mut c, ptr, len)?;
        c.data_mut().reply = reply;
        Ok(())
    })?;
    linker.func_wrap_async("reach", "call", |mut c: Caller<'_, Host>, (ptr, len): (u32, u32)| {
        Box::new(async move {
            let request = message(&mut c, ptr, len)?;
            let host = c.data();
            let (app, granted) = (host.app.clone(), host.granted.clone());
            let answer = host_calls::answer(&app, &granted, &request).await;
            let len = u32::try_from(answer.len())?;
            c.data_mut().waiting = answer;
            wasmtime::Result::<u32>::Ok(len)
        })
    })?;
    Ok(linker)
}

fn memory(c: &mut Caller<'_, Host>) -> wasmtime::Result<wasmtime::Memory> {
    match c.get_export("memory") {
        Some(Extern::Memory(m)) => Ok(m),
        _ => wasmtime::bail!("the plugin does not export its memory"),
    }
}

/// A message out of the plugin's memory. The size is checked before anything
/// is reserved for it, and the read before it goes past the end.
fn message(c: &mut Caller<'_, Host>, ptr: u32, len: u32) -> wasmtime::Result<Vec<u8>> {
    let (ptr, len) = (ptr as usize, len as usize);
    if len > MAX_MESSAGE_BYTES {
        wasmtime::bail!("a message of {len} bytes is over the limit of {MAX_MESSAGE_BYTES}");
    }
    let memory = memory(c)?;
    match memory.data(&*c).get(ptr..ptr.saturating_add(len)) {
        Some(bytes) => Ok(bytes.to_vec()),
        None => wasmtime::bail!("the message is outside the plugin's memory"),
    }
}

#[cfg(test)]
#[path = "wasm_tests.rs"]
mod tests;
