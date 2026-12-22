//! WASM plugins are for the desktop: the engine compiles to native code,
//! which is untested on phones. Loading one says so.

use std::collections::HashSet;
use std::path::Path;
use std::time::Duration;

use serde_json::Value;

use crate::plugin::host_api::PluginAppState;
use crate::plugin::schema::{PluginPermission, PluginUiState};

/// Never made: `load` always fails.
pub enum WasmPlugin {}

impl WasmPlugin {
    pub async fn load(
        _path: &Path,
        _granted: HashSet<PluginPermission>,
        _app: PluginAppState,
        _timeout: Duration,
    ) -> Result<Self, String> {
        Err("This plugin runs on a computer only".into())
    }

    pub fn has_ui(&self) -> bool {
        match *self {}
    }

    pub fn is_dead(&self) -> bool {
        match *self {}
    }

    pub async fn hook(&mut self, _name: &str, _data: &Value, _timeout: Duration) -> Result<(), String> {
        match *self {}
    }

    pub async fn action(&mut self, _name: &str, _params: &Value, _timeout: Duration) -> Result<(), String> {
        match *self {}
    }

    pub async fn unload(&mut self, _timeout: Duration) {
        match *self {}
    }

    pub async fn ui(&mut self, _plugin_id: &str, _timeout: Duration) -> Result<Option<PluginUiState>, String> {
        match *self {}
    }
}
