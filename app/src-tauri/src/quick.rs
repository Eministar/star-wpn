use super::{AppState, State, Value};
use std::path::PathBuf;

#[tauri::command]
pub(super) fn quick_launch(path: PathBuf) -> Result<(), String> {
    if !path.is_absolute() || !weapon_core::packs::supported(&path) {
        return Err("ZIP / YDR / YTD".into());
    }
    std::process::Command::new(std::env::current_exe().map_err(|e| e.to_string())?)
        .arg(path)
        .spawn()
        .map_err(|e| e.to_string())?;
    Ok(())
}
#[tauri::command]
pub(super) async fn quick_index(s: State<'_, AppState>) -> Result<Value, String> {
    let path = s.quick.clone().ok_or("Quick preview only")?;
    let engine = s.engine.clone();
    tauri::async_runtime::spawn_blocking(move || weapon_core::packs::quick(&engine, &path))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}
