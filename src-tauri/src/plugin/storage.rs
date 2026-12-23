//! Which plugins are on and what each may use.
//!
//! Kept in the settings vault, which is opened with every unlock. That vault
//! syncs to the account's other devices, and a plugin turned on here must not
//! start on another computer, so each device has entries of its own.

use std::path::Path;

use crate::ipc::settings_commands::{read_setting_by_key, write_setting_by_key};
use crate::plugin::schema::PluginConfig;
use crate::vault::VaultManager;

/// Save a plugin's settings. The vault must be unlocked.
pub async fn save_plugin_config(manager: &mut VaultManager, config: &PluginConfig) -> Result<(), String> {
    save_for(&device_id(&crate::app_data_dir())?, manager, config).await
}

/// A plugin's settings; `None` when it has none on this device.
pub async fn load_plugin_config(manager: &VaultManager, plugin_id: &str) -> Result<Option<PluginConfig>, String> {
    Ok(load_for(&device_id(&crate::app_data_dir())?, manager, plugin_id).await)
}

async fn save_for(device: &str, manager: &mut VaultManager, config: &PluginConfig) -> Result<(), String> {
    let json = serde_json::to_string(config).map_err(|e| e.to_string())?;
    write_setting_by_key(manager, &key(device, &config.id), &json).await
}

async fn load_for(device: &str, manager: &VaultManager, plugin_id: &str) -> Option<PluginConfig> {
    let json = read_setting_by_key(manager, &key(device, plugin_id)).await?;
    serde_json::from_str(&json).ok()
}

fn key(device: &str, plugin_id: &str) -> String {
    format!("plugin.{device}.{plugin_id}")
}

/// This device's random name, made the first time it is asked for. It is in a
/// plain file, not the vault, so that it does not sync.
fn device_id(dir: &Path) -> Result<String, String> {
    let path = dir.join("plugin-device-id");
    if let Ok(text) = std::fs::read_to_string(&path) {
        if let Ok(id) = uuid::Uuid::parse_str(text.trim()) {
            return Ok(id.to_string());
        }
    }
    let id = uuid::Uuid::new_v4().to_string();
    std::fs::write(&path, &id).map_err(|e| format!("Cannot write {}: {e}", path.display()))?;
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin::schema::PluginPermission;

    /// What was turned on is still on after Reach is closed and opened again,
    /// and only on the device where that was done.
    #[tokio::test]
    async fn settings_outlive_a_restart() {
        let dir = std::env::temp_dir().join(format!("reach-plugin-settings-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let here = device_id(&dir).unwrap();
        let password = uuid::Uuid::new_v4().to_string();
        assert_eq!(device_id(&dir).unwrap(), here);

        let mut config = PluginConfig::off("p");
        config.enabled = true;
        config.granted_permissions = vec![PluginPermission::Notify];
        {
            let mut manager = VaultManager::new(dir.clone());
            manager.init_identity(&password).await.unwrap();
            save_for(&here, &mut manager, &config).await.unwrap();
        }

        let mut manager = VaultManager::new(dir.clone());
        assert!(load_for(&here, &manager, "p").await.is_none(), "readable while locked");
        manager.unlock(&password).await.unwrap();
        let found = load_for(&here, &manager, "p").await.expect("the settings are gone");
        assert!(found.enabled);
        assert_eq!(found.granted_permissions, [PluginPermission::Notify]);
        assert!(load_for("another-device", &manager, "p").await.is_none());

        save_for(&here, &mut manager, &PluginConfig::off("p")).await.unwrap();
        assert!(!load_for(&here, &manager, "p").await.unwrap().enabled);
        drop(manager);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
