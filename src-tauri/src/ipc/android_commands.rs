//! What only the Android app does.

/// How many sessions are open. While there is one, a foreground service keeps
/// Android from freezing or ending Reach when another app is in front. The
/// texts are for its notification, in the user's language.
#[tauri::command]
pub async fn android_keep_sessions(app: tauri::AppHandle, count: u32, channel_name: String, text: String) -> Result<(), String> {
    #[cfg(target_os = "android")]
    {
        use tauri::Manager;
        app.state::<tauri_plugin_reach_unlock::Unlock<tauri::Wry>>()
            .call::<serde_json::Value>(
                "keepSessions",
                serde_json::json!({ "count": count, "channelName": channel_name, "text": text }),
            )
            .await?;
    }
    #[cfg(not(target_os = "android"))]
    let _ = (app, count, channel_name, text);
    Ok(())
}
