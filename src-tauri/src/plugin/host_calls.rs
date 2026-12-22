//! What a WASM plugin can ask Reach to do. A plugin has no other way out of
//! its sandbox, so every call is checked here against what the user granted.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::Emitter;

use crate::plugin::host_api::{http_client, PluginAppState};
use crate::plugin::schema::PluginPermission;
use crate::ssh::client::SharedHandle;

/// The most of an HTTP answer a plugin is given.
const MAX_HTTP_BODY: usize = 8 * 1024 * 1024;

/// One request, as `{"fn": "ssh.exec", "args": {...}}`. The names are part of
/// the plugin interface: add to them, never change them.
#[derive(Debug, Deserialize)]
#[serde(tag = "fn", content = "args")]
enum Call {
    #[serde(rename = "log")]
    Log { level: LogLevel, message: String },
    #[serde(rename = "ssh.exec")]
    SshExec { connection: String, command: String },
    #[serde(rename = "ssh.connections")]
    SshConnections {},
    #[serde(rename = "sftp.list")]
    SftpList { connection: String, path: String },
    #[serde(rename = "sftp.read")]
    SftpRead { connection: String, path: String },
    #[serde(rename = "sftp.write")]
    SftpWrite { connection: String, path: String, content: String },
    #[serde(rename = "vault.list")]
    VaultList {},
    #[serde(rename = "http.get")]
    HttpGet { url: String },
    #[serde(rename = "http.post")]
    HttpPost { url: String, body: String },
    #[serde(rename = "notify")]
    Notify { message: String, level: LogLevel },
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum LogLevel {
    Info,
    Warning,
    Error,
}

impl Call {
    /// The permission it takes; `None` for what every plugin may do.
    fn needs(&self) -> Option<PluginPermission> {
        Some(match self {
            Call::Log { .. } => return None,
            Call::SshExec { .. } => PluginPermission::SshExec,
            Call::SshConnections {} => PluginPermission::SshListConnections,
            Call::SftpList { .. } => PluginPermission::SftpList,
            Call::SftpRead { .. } => PluginPermission::SftpRead,
            Call::SftpWrite { .. } => PluginPermission::SftpWrite,
            Call::VaultList {} => PluginPermission::VaultRead,
            Call::HttpGet { .. } | Call::HttpPost { .. } => PluginPermission::Http,
            Call::Notify { .. } => PluginPermission::Notify,
        })
    }
}

/// Answer one request: `{"result": ...}`, or `{"error": "..."}`.
pub async fn answer(state: &PluginAppState, granted: &HashSet<PluginPermission>, request: &[u8]) -> Vec<u8> {
    let answer = match run(state, granted, request).await {
        Ok(v) => json!({ "result": v }),
        Err(e) => json!({ "error": e }),
    };
    answer.to_string().into_bytes()
}

async fn run(state: &PluginAppState, granted: &HashSet<PluginPermission>, request: &[u8]) -> Result<Value, String> {
    let call: Call = serde_json::from_slice(request).map_err(|e| format!("Not a call Reach knows: {e}"))?;
    if let Some(p) = call.needs() {
        if !granted.contains(&p) {
            return Err(format!("The plugin does not have the {p} permission"));
        }
    }
    match call {
        Call::Log { level, message } => {
            let id = &state.plugin_id;
            match level {
                LogLevel::Info => tracing::info!("[plugin {id}] {message}"),
                LogLevel::Warning => tracing::warn!("[plugin {id}] {message}"),
                LogLevel::Error => tracing::error!("[plugin {id}] {message}"),
            }
            Ok(Value::Null)
        }
        Call::SshExec { connection, command } => {
            let h = connection_handle(state, &connection).await?;
            let out = crate::ssh::client::exec_on_connection(&h, &command).await.map_err(|e| e.to_string())?;
            Ok(out.into())
        }
        Call::SshConnections {} => {
            let manager = state.ssh_manager.lock().await;
            let list = manager
                .list_connections()
                .iter()
                .map(|c| json!({ "id": c.id, "host": c.host, "port": c.port, "username": c.username }))
                .collect();
            Ok(Value::Array(list))
        }
        Call::SftpList { connection, path } => {
            let h = connection_handle(state, &connection).await?;
            let entries = crate::sftp::browser::list_directory(&h, &path).await.map_err(|e| e.to_string())?;
            let list = entries
                .iter()
                .map(|e| json!({ "name": e.name, "path": e.path, "isDirectory": e.is_dir, "size": e.size }))
                .collect();
            Ok(Value::Array(list))
        }
        Call::SftpRead { connection, path } => {
            let h = connection_handle(state, &connection).await?;
            let text = crate::sftp::browser::read_text_file(&h, &path).await.map_err(|e| e.to_string())?;
            Ok(text.into())
        }
        Call::SftpWrite { connection, path, content } => {
            let h = connection_handle(state, &connection).await?;
            crate::sftp::browser::write_text_file(&h, &path, &content).await.map_err(|e| e.to_string())?;
            Ok(Value::Null)
        }
        Call::VaultList {} => {
            let manager = state.vault_manager.lock().await;
            let vaults = manager.list_vaults().await.map_err(|e| e.to_string())?;
            Ok(vaults.iter().map(|v| json!({ "id": v.id, "name": v.name })).collect())
        }
        Call::HttpGet { url } => body_of(http_client().get(&url)).await,
        Call::HttpPost { url, body } => {
            body_of(http_client().post(&url).header("Content-Type", "application/json").body(body)).await
        }
        Call::Notify { message, level } => {
            if let Some(app) = &state.app_handle {
                let _ = app.emit(
                    "plugin-notify",
                    json!({ "pluginId": state.plugin_id, "message": message, "level": level }),
                );
            }
            Ok(Value::Null)
        }
    }
}

async fn connection_handle(state: &PluginAppState, id: &str) -> Result<SharedHandle, String> {
    state.ssh_manager.lock().await.get_handle(id).map_err(|e| e.to_string())
}

async fn body_of(request: reqwest::RequestBuilder) -> Result<Value, String> {
    let mut resp = request.send().await.map_err(|e| e.to_string())?;
    let mut body = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
        if body.len() + chunk.len() > MAX_HTTP_BODY {
            return Err("The answer is too large".into());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(String::from_utf8_lossy(&body).into())
}
