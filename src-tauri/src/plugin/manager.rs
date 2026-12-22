use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use mlua::Lua;
use tauri::Emitter;

use crate::plugin::host_api::{inject_host_api, PluginAppState};
use crate::plugin::sandbox::{create_sandbox, ExecutionLimits};
use crate::plugin::schema::*;
use crate::plugin::wasm::WasmPlugin;
use crate::ssh::client::SshManager;
use crate::tunnel::manager::TunnelManager;
use crate::vault::VaultManager;

/// A loaded plugin with what runs it: a Lua VM or a WASM instance. Neither
/// when it is off or did not start.
pub struct PluginInstance {
    pub manifest: PluginManifest,
    pub config: PluginConfig,
    pub status: PluginStatus,
    pub lua: Option<Lua>,
    pub wasm: Option<WasmPlugin>,
    pub ui_state: Option<PluginUiState>,
    pub plugin_dir: PathBuf,
    pub limits: ExecutionLimits,
}

impl PluginInstance {
    /// Per-hook execution timeout, capped at the global hard cap.
    fn hook_timeout(&self) -> Duration {
        let raw = self
            .manifest
            .hook_timeout_ms
            .unwrap_or(HOOK_TIMEOUT_DEFAULT_MS)
            .min(HOOK_TIMEOUT_HARD_CAP_MS);
        Duration::from_millis(raw)
    }
}

/// Manages all plugins: discovery, lifecycle, and hook dispatch.
pub struct PluginManager {
    pub plugins_dir: PathBuf,
    pub plugins: HashMap<String, PluginInstance>,
    pub hook_registry: HashMap<String, Vec<String>>,
}

impl PluginManager {
    pub fn new(plugins_dir: PathBuf) -> Self {
        let _ = std::fs::create_dir_all(&plugins_dir);
        Self {
            plugins_dir,
            plugins: HashMap::new(),
            hook_registry: HashMap::new(),
        }
    }

    /// Scan the plugins directory for plugin.toml manifests.
    pub fn discover_plugins(&self) -> Result<Vec<PluginManifest>, String> {
        let mut manifests = Vec::new();

        let entries = std::fs::read_dir(&self.plugins_dir)
            .map_err(|e| format!("Cannot read plugins dir: {}", e))?;

        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                let manifest_path = path.join("plugin.toml");
                if manifest_path.exists() {
                    match std::fs::read_to_string(&manifest_path) {
                        Ok(content) => match toml::from_str::<PluginManifest>(&content) {
                            Ok(manifest) => manifests.push(manifest),
                            Err(e) => {
                                tracing::warn!(
                                    "Invalid plugin.toml in {:?}: {}",
                                    path,
                                    e
                                );
                            }
                        },
                        Err(e) => {
                            tracing::warn!("Cannot read {:?}: {}", manifest_path, e);
                        }
                    }
                }
            }
        }

        Ok(manifests)
    }

    /// Load a plugin by ID, creating its sandboxed VM and calling on_init().
    pub async fn load_plugin(
        &mut self,
        plugin_id: &str,
        mut config: PluginConfig,
        ssh_manager: Arc<tokio::sync::Mutex<SshManager>>,
        tunnel_manager: Arc<tokio::sync::Mutex<TunnelManager>>,
        vault_manager: Arc<tokio::sync::Mutex<VaultManager>>,
        app_handle: Option<tauri::AppHandle>,
    ) -> Result<PluginInfo, String> {
        if !is_plain_path(plugin_id) || plugin_id.contains(['/', '\\']) {
            return Err(format!("Invalid plugin id '{}'", plugin_id));
        }
        let plugin_dir = self.plugins_dir.join(plugin_id);
        let manifest_path = plugin_dir.join("plugin.toml");

        let manifest_content =
            std::fs::read_to_string(&manifest_path).map_err(|e| e.to_string())?;
        let manifest: PluginManifest =
            toml::from_str(&manifest_content).map_err(|e| e.to_string())?;

        if !is_plain_path(&manifest.entry) {
            return Err(format!("The entry file '{}' is not inside the plugin", manifest.entry));
        }

        // If the manifest version differs from the version permissions were
        // granted under, drop the granted permissions — the user must re-grant
        // explicitly. Treats first-time load (None) as a fresh grant.
        let version_changed = config
            .version_at_grant
            .as_deref()
            .map(|v| v != manifest.version)
            .unwrap_or(false);
        if version_changed {
            tracing::warn!(
                "Plugin '{}' upgraded from {:?} to {} — clearing granted permissions",
                plugin_id,
                config.version_at_grant,
                manifest.version
            );
            config.granted_permissions.clear();
            config.version_at_grant = None;
        }

        // A plugin loaded twice would be told of every event twice.
        self.unregister_hooks(plugin_id);

        let limits = ExecutionLimits::default_limits();

        if !config.enabled {
            let instance = PluginInstance {
                manifest: manifest.clone(),
                config: config.clone(),
                status: PluginStatus::Disabled,
                lua: None,
                wasm: None,
                ui_state: None,
                plugin_dir,
                limits,
            };
            let info = make_plugin_info(&instance);
            self.plugins.insert(plugin_id.to_string(), instance);
            return Ok(info);
        }

        // Build granted permissions set — intersected with what the manifest
        // currently declares so a stored permission for an API the manifest no
        // longer requests is silently dropped.
        let declared: HashSet<PluginPermission> =
            manifest.permissions.iter().cloned().collect();
        let granted: HashSet<PluginPermission> = config
            .granted_permissions
            .iter()
            .filter(|p| declared.contains(p))
            .cloned()
            .collect();
        let plugin_app_state = PluginAppState {
            ssh_manager,
            tunnel_manager,
            vault_manager,
            app_handle,
            plugin_id: plugin_id.to_string(),
        };

        if manifest.runtime == PluginRuntime::Wasm {
            let mut instance = PluginInstance {
                manifest,
                config,
                status: PluginStatus::Running,
                lua: None,
                wasm: None,
                ui_state: None,
                plugin_dir,
                limits,
            };
            start_wasm(&mut instance, granted, plugin_app_state).await;
            self.register_hooks(&instance.manifest.hooks, plugin_id);
            let info = make_plugin_info(&instance);
            self.plugins.insert(plugin_id.to_string(), instance);
            return Ok(info);
        }

        // Create sandboxed VM
        let lua = create_sandbox(&limits).map_err(|e| format!("Sandbox creation failed: {}", e))?;

        // Inject host API
        inject_host_api(&lua, &granted, plugin_app_state)
            .map_err(|e| format!("Failed to inject host API: {}", e))?;

        // Load and execute the entry file
        let entry_path = plugin_dir.join(&manifest.entry);
        let entry_code = std::fs::read_to_string(&entry_path)
            .map_err(|e| format!("Cannot read {}: {}", manifest.entry, e))?;

        // Reset the interrupt counter before each top-level Lua execution.
        limits.reset();
        let status = match lua.load(&entry_code).set_name(&manifest.entry).exec() {
            Ok(()) => {
                // Try calling on_init if it exists
                match lua.globals().get::<mlua::Function>("on_init") {
                    Ok(func) => {
                        limits.reset();
                        match func.call::<()>(()) {
                            Ok(()) => PluginStatus::Running,
                            Err(e) => PluginStatus::Error {
                                message: format!("on_init error: {}", e),
                            },
                        }
                    }
                    Err(_) => PluginStatus::Running,
                }
            }
            Err(e) => PluginStatus::Error {
                message: format!("Load error: {}", e),
            },
        };

        // Register hooks
        self.register_hooks(&manifest.hooks, plugin_id);

        // Check if plugin has UI (has on_ui or initial render)
        let has_ui = lua.globals().get::<mlua::Function>("on_ui").is_ok();

        // Try to get initial UI state
        let ui_state = if has_ui {
            get_ui_from_lua(&lua, plugin_id)
        } else {
            None
        };

        let instance = PluginInstance {
            manifest: manifest.clone(),
            config: config.clone(),
            status,
            lua: Some(lua),
            wasm: None,
            ui_state,
            plugin_dir,
            limits,
        };

        let info = make_plugin_info(&instance);
        self.plugins.insert(plugin_id.to_string(), instance);

        Ok(info)
    }

    /// Unload a plugin, calling on_unload() first.
    pub async fn unload_plugin(&mut self, plugin_id: &str) -> Result<(), String> {
        if let Some(instance) = self.plugins.get_mut(plugin_id) {
            let timeout = instance.hook_timeout();
            if let Some(wasm) = &mut instance.wasm {
                wasm.unload(timeout).await;
            }
            if let Some(ref lua) = instance.lua {
                if let Ok(func) = lua.globals().get::<mlua::Function>("on_unload") {
                    let _ = func.call::<()>(());
                }
            }
        }

        self.unregister_hooks(plugin_id);
        self.plugins.remove(plugin_id);
        Ok(())
    }

    fn register_hooks(&mut self, hooks: &[String], plugin_id: &str) {
        for hook_name in hooks {
            self.hook_registry
                .entry(hook_name.clone())
                .or_default()
                .push(plugin_id.to_string());
        }
    }

    fn unregister_hooks(&mut self, plugin_id: &str) {
        for entries in self.hook_registry.values_mut() {
            entries.retain(|id| id != plugin_id);
        }
    }

    /// Reload a plugin.
    pub async fn reload_plugin(
        &mut self,
        plugin_id: &str,
        config: PluginConfig,
        ssh_manager: Arc<tokio::sync::Mutex<SshManager>>,
        tunnel_manager: Arc<tokio::sync::Mutex<TunnelManager>>,
        vault_manager: Arc<tokio::sync::Mutex<VaultManager>>,
        app_handle: Option<tauri::AppHandle>,
    ) -> Result<PluginInfo, String> {
        self.unload_plugin(plugin_id).await?;
        self.load_plugin(
            plugin_id,
            config,
            ssh_manager,
            tunnel_manager,
            vault_manager,
            app_handle,
        )
        .await
    }

    /// Call an action of a plugin and get the page it shows after.
    pub async fn call_action(
        &mut self,
        plugin_id: &str,
        action: &str,
        params: serde_json::Value,
    ) -> Result<Option<PluginUiState>, String> {
        let instance = self
            .plugins
            .get_mut(plugin_id)
            .ok_or_else(|| format!("Plugin not found: {}", plugin_id))?;

        let timeout = instance.hook_timeout();
        if let Some(wasm) = &mut instance.wasm {
            let mut result = wasm.action(action, &params, timeout).await;
            if result.is_ok() {
                match wasm.ui(plugin_id, timeout).await {
                    Ok(ui) => instance.ui_state = ui,
                    Err(e) => result = Err(e),
                }
            }
            if let (true, Err(message)) = (wasm.is_dead(), &result) {
                instance.status = PluginStatus::Error { message: message.clone() };
            }
            return result.map(|()| instance.ui_state.clone());
        }

        let lua = instance
            .lua
            .as_ref()
            .ok_or_else(|| "Plugin VM not loaded".to_string())?;

        let func_name = format!("on_action_{}", action);
        match lua.globals().get::<mlua::Function>(&*func_name) {
            Ok(func) => {
                let lua_val = mlua::LuaSerdeExt::to_value(lua, &params)
                    .map_err(|e| e.to_string())?;
                instance.limits.reset();
                match func.call_async::<mlua::Value>(lua_val).await {
                    Ok(result) => {
                        // Check if result is a table (UI elements)
                        if let mlua::Value::Table(_) = &result {
                            let json: serde_json::Value =
                                mlua::LuaSerdeExt::from_value(lua, result)
                                    .map_err(|e| e.to_string())?;
                            if let Ok(elements) =
                                serde_json::from_value::<Vec<UiElement>>(json)
                            {
                                let ui_state = PluginUiState {
                                    plugin_id: plugin_id.to_string(),
                                    title: instance.manifest.name.clone(),
                                    elements,
                                };
                                instance.ui_state = Some(ui_state.clone());
                                return Ok(Some(ui_state));
                            }
                        }
                        // Also check if on_ui function exists and get updated UI
                        let ui = get_ui_from_lua(lua, plugin_id);
                        if ui.is_some() {
                            instance.ui_state = ui.clone();
                        }
                        Ok(ui)
                    }
                    Err(e) => Err(format!("Action '{}' error: {}", action, e)),
                }
            }
            Err(_) => Err(format!("Action '{}' not found in plugin", action)),
        }
    }

    /// Dispatch a hook event to all registered plugins.
    ///
    /// Each plugin's hook call is wrapped in [`tokio::time::timeout`] using the
    /// plugin's manifest-declared `hook_timeout_ms` (capped at the global hard
    /// cap). On timeout or error the plugin's status flips to
    /// [`PluginStatus::Error`] and a `plugin-status-update` event is emitted so
    /// the UI can show the user which plugin misbehaved.
    pub async fn dispatch_hook(
        &mut self,
        event: &HookEvent,
        app_handle: Option<&tauri::AppHandle>,
    ) {
        let plugin_ids: Vec<String> = self
            .hook_registry
            .get(&event.event_name)
            .cloned()
            .unwrap_or_default();

        for plugin_id in plugin_ids {
            let Some(instance) = self.plugins.get_mut(&plugin_id) else {
                continue;
            };
            let timeout = instance.hook_timeout();
            if let Some(wasm) = &mut instance.wasm {
                if wasm.is_dead() {
                    continue;
                }
                let mut result = wasm.hook(&event.event_name, &event.data, timeout).await;
                if result.is_ok() {
                    match wasm.ui(&plugin_id, timeout).await {
                        Ok(ui) => {
                            if let (Some(handle), Some(_)) = (app_handle, &ui) {
                                let _ = handle.emit("plugin-ui-update", &ui);
                            }
                            instance.ui_state = ui;
                        }
                        Err(e) => result = Err(e),
                    }
                }
                if let Err(e) = result {
                    let message = format!("hook '{}' error: {}", event.event_name, e);
                    tracing::warn!("Plugin '{}' {}", plugin_id, message);
                    report_failure(instance, app_handle, &plugin_id, message);
                }
                continue;
            }
            let Some(ref lua) = instance.lua else { continue };

            let func_name = format!("on_{}", event.event_name.replace(':', "_"));
            let Ok(func) = lua.globals().get::<mlua::Function>(&*func_name) else {
                continue;
            };
            let Some(val) = mlua::LuaSerdeExt::to_value(lua, &event.data).ok() else {
                continue;
            };

            instance.limits.reset();
            let call_result = tokio::time::timeout(timeout, func.call_async::<()>(val)).await;

            let mut new_error: Option<String> = None;
            match call_result {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    let msg = format!("hook '{}' error: {}", event.event_name, e);
                    tracing::warn!("Plugin '{}' {}", plugin_id, msg);
                    new_error = Some(msg);
                }
                Err(_elapsed) => {
                    let msg = format!(
                        "hook '{}' timed out after {}ms",
                        event.event_name,
                        timeout.as_millis()
                    );
                    tracing::warn!("Plugin '{}' {}", plugin_id, msg);
                    new_error = Some(msg);
                }
            }

            // Update UI state after hook (only if VM still healthy).
            if new_error.is_none() {
                let ui = get_ui_from_lua(lua, &plugin_id);
                if ui.is_some() {
                    instance.ui_state = ui.clone();
                    if let Some(handle) = app_handle {
                        let _ = handle.emit("plugin-ui-update", &ui);
                    }
                }
            }

            if let Some(message) = new_error {
                report_failure(instance, app_handle, &plugin_id, message);
            }
        }
    }

    /// Get the current UI state for a plugin.
    pub fn get_ui_state(&self, plugin_id: &str) -> Option<PluginUiState> {
        self.plugins
            .get(plugin_id)
            .and_then(|i| i.ui_state.clone())
    }

    /// List all loaded plugins with their info.
    pub fn list_plugins(&self) -> Vec<PluginInfo> {
        self.plugins.values().map(make_plugin_info).collect()
    }

    /// Get config for a plugin.
    pub fn get_plugin_config(&self, plugin_id: &str) -> Option<PluginConfig> {
        self.plugins.get(plugin_id).map(|i| i.config.clone())
    }

    /// Get plugins directory.
    pub fn get_plugins_dir(&self) -> PathBuf {
        self.plugins_dir.clone()
    }

    /// Set plugins directory.
    pub fn set_plugins_dir(&mut self, dir: PathBuf) {
        let _ = std::fs::create_dir_all(&dir);
        self.plugins_dir = dir;
    }
}

/// Whether `path` stays inside the folder it is joined to.
fn is_plain_path(path: &str) -> bool {
    !path.is_empty()
        && !path.contains(':')
        && std::path::Path::new(path)
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)))
}

/// Start a WASM plugin and get its first page. A plugin that fails is kept,
/// so the user sees why.
async fn start_wasm(
    instance: &mut PluginInstance,
    granted: HashSet<PluginPermission>,
    app: PluginAppState,
) {
    let plugin_id = app.plugin_id.clone();
    let path = instance.plugin_dir.join(&instance.manifest.entry);
    let timeout = instance.hook_timeout();
    let started = async {
        let mut wasm = WasmPlugin::load(&path, granted, app, timeout).await?;
        let ui = wasm.ui(&plugin_id, timeout).await?;
        Ok::<_, String>((wasm, ui))
    };
    match started.await {
        Ok((wasm, ui)) => {
            instance.wasm = Some(wasm);
            instance.ui_state = ui;
        }
        Err(message) => {
            tracing::warn!("Plugin '{}' did not start: {}", plugin_id, message);
            instance.status = PluginStatus::Error { message };
        }
    }
}

/// Mark a plugin as failed and tell the window which one it was.
fn report_failure(
    instance: &mut PluginInstance,
    app_handle: Option<&tauri::AppHandle>,
    plugin_id: &str,
    message: String,
) {
    if let Some(handle) = app_handle {
        let _ = handle.emit(
            "plugin-status-update",
            serde_json::json!({
                "pluginId": plugin_id,
                "status": "error",
                "message": message,
            }),
        );
    }
    instance.status = PluginStatus::Error { message };
}

fn make_plugin_info(instance: &PluginInstance) -> PluginInfo {
    let has_ui = match (&instance.lua, &instance.wasm) {
        (Some(lua), _) => lua.globals().get::<mlua::Function>("on_ui").is_ok(),
        (_, Some(wasm)) => wasm.has_ui(),
        _ => false,
    };

    PluginInfo {
        manifest: instance.manifest.clone(),
        status: instance.status.clone(),
        granted_permissions: instance.config.granted_permissions.clone(),
        has_ui,
    }
}

/// Try to call on_ui() in the Lua VM and parse the result as UI elements.
fn get_ui_from_lua(lua: &Lua, plugin_id: &str) -> Option<PluginUiState> {
    let func = lua.globals().get::<mlua::Function>("on_ui").ok()?;
    let result = func.call::<mlua::Value>(()).ok()?;

    if let mlua::Value::Table(ref tbl) = result {
        // Check for title and elements keys
        let title: String = tbl.get("title").unwrap_or_default();
        let elements_val: mlua::Value = tbl.get("elements").ok()?;
        let json: serde_json::Value =
            mlua::LuaSerdeExt::from_value(lua, elements_val).ok()?;
        let elements: Vec<UiElement> = serde_json::from_value(json).ok()?;

        Some(PluginUiState {
            plugin_id: plugin_id.to_string(),
            title,
            elements,
        })
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_entry_outside_the_plugin_is_refused() {
        for ok in ["main.lua", "src/main.lua", "my-plugin"] {
            assert!(is_plain_path(ok), "{ok}");
        }
        for bad in ["", "../main.lua", "a/../../b", "/etc/passwd", "C:x", r"C:\x"] {
            assert!(!is_plain_path(bad), "{bad:?}");
        }
    }

    /// Code of a plugin nobody turned on must not run, whatever it asks for.
    #[tokio::test]
    async fn a_plugin_without_settings_stays_off() {
        let dir = std::env::temp_dir().join(format!("reach-plugin-off-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("p")).unwrap();
        std::fs::write(
            dir.join("p/plugin.toml"),
            "id = 'p'\nname = 'P'\nversion = '1'\npermissions = ['ssh_exec']\n",
        )
        .unwrap();
        std::fs::write(dir.join("p/main.lua"), "error('ran')").unwrap();

        let mut manager = PluginManager::new(dir.clone());
        let info = manager
            .load_plugin(
                "p",
                PluginConfig::off("p"),
                Arc::new(tokio::sync::Mutex::new(SshManager::new())),
                Arc::new(tokio::sync::Mutex::new(TunnelManager::new())),
                Arc::new(tokio::sync::Mutex::new(VaultManager::new(dir.clone()))),
                None,
            )
            .await;
        let _ = std::fs::remove_dir_all(&dir);
        let info = info.unwrap();
        assert!(matches!(info.status, PluginStatus::Disabled), "{:?}", info.status);
        assert!(info.granted_permissions.is_empty());
        assert!(manager.plugins["p"].lua.is_none());
    }

    /// A plugin folder as a user has it, from being turned on to unloaded.
    #[cfg(not(target_os = "android"))]
    #[tokio::test]
    #[ignore = "needs the plugins in sdk/go built"]
    async fn a_go_plugin_is_loaded_from_its_folder() {
        let dir = std::env::temp_dir().join(format!("reach-plugin-go-{}", std::process::id()));
        let id = "go-connections";
        let from = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../sdk/go/examples/connections");
        std::fs::create_dir_all(dir.join(id)).unwrap();
        for file in ["plugin.toml", "plugin.wasm"] {
            std::fs::copy(from.join(file), dir.join(id).join(file)).unwrap();
        }

        let mut manager = PluginManager::new(dir.clone());
        let manifest = manager.discover_plugins().unwrap().remove(0);
        let mut config = PluginConfig::off(id);
        config.enabled = true;
        config.granted_permissions = manifest.permissions;
        // Twice, as a second Discover does: it must not hear events twice.
        for _ in 0..2 {
            let info = manager
                .load_plugin(
                    id,
                    config.clone(),
                    Arc::new(tokio::sync::Mutex::new(SshManager::new())),
                    Arc::new(tokio::sync::Mutex::new(TunnelManager::new())),
                    Arc::new(tokio::sync::Mutex::new(VaultManager::new(dir.clone()))),
                    None,
                )
                .await
                .unwrap();
            assert!(matches!(info.status, PluginStatus::Running), "{:?}", info.status);
            assert!(info.has_ui);
        }
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(manager.hook_registry["session:connected"], [id]);
        assert_eq!(manager.get_ui_state(id).unwrap().title, "Connections");
        let event = HookEvent { event_name: "session:connected".into(), data: serde_json::json!({}) };
        manager.dispatch_hook(&event, None).await;
        let status = &manager.plugins[id].status;
        assert!(matches!(status, PluginStatus::Running), "{status:?}");
        assert!(manager.call_action(id, "count", serde_json::json!({})).await.unwrap().is_some());

        manager.unload_plugin(id).await.unwrap();
        assert!(manager.hook_registry["session:connected"].is_empty());
        assert!(manager.list_plugins().is_empty());
    }
}
