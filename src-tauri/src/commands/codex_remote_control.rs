use crate::modules::codex_remote_control;

#[tauri::command]
pub async fn codex_remote_control_get_state(
) -> Result<codex_remote_control::RemoteControlState, String> {
    codex_remote_control::get_state()
}

#[tauri::command]
pub async fn codex_remote_control_save_config(
    url: String,
    pc_name: Option<String>,
    enabled: bool,
) -> Result<codex_remote_control::RemoteControlState, String> {
    codex_remote_control::save_config(url, pc_name, enabled).await
}

#[tauri::command]
pub async fn codex_remote_control_set_enabled(
    enabled: bool,
) -> Result<codex_remote_control::RemoteControlState, String> {
    codex_remote_control::set_enabled(enabled).await
}

#[tauri::command]
pub async fn codex_remote_control_reset_pairing(
) -> Result<codex_remote_control::RemoteControlState, String> {
    codex_remote_control::reset_pairing().await
}
