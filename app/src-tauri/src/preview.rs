use super::{map, AppState, Res};
use weapon_core::error::ErrorDto;
use tauri::{Emitter, Manager, State};

#[tauri::command]
pub(crate) async fn open_weapon_preview(
    app: tauri::AppHandle,
    s: State<'_, AppState>,
    item_id: i64,
) -> Res<()> {
    let project = map(s.engine.current())?;
    let fragment = format!("weapon-preview/{}/{item_id}", project.manifest().id);
    if let Some(window) = app.get_webview_window("weapon-preview") {
        let err = |e: tauri::Error| ErrorDto {
            code: "preview".into(),
            message: e.to_string(),
        };
        let mut url = window.url().map_err(err)?;
        url.set_fragment(Some(&fragment));
        window.navigate(url).map_err(err)?;
        return window.set_focus().map_err(err);
    }
    tauri::WebviewWindowBuilder::new(
        &app,
        "weapon-preview",
        tauri::WebviewUrl::App(format!("index.html#{fragment}").into()),
    )
    .title("STAR Weapon Manager · Preview")
    .inner_size(960.0, 760.0)
    .min_inner_size(420.0, 420.0)
    .build()
    .map_err(|e| ErrorDto {
        code: "preview".into(),
        message: e.to_string(),
    })?;
    Ok(())
}

pub(super) async fn preview_task<T: Send + 'static>(
    task: impl FnOnce() -> weapon_core::Result<T> + Send + 'static,
) -> Res<T> {
    static WORKERS: std::sync::OnceLock<tokio::sync::Semaphore> = std::sync::OnceLock::new();
    let permit = WORKERS
        .get_or_init(|| tokio::sync::Semaphore::new(3))
        .acquire()
        .await
        .map_err(|e| ErrorDto {
            code: "preview".into(),
            message: e.to_string(),
        })?;
    let result = tauri::async_runtime::spawn_blocking(task).await;
    drop(permit);
    map(result.map_err(|e| ErrorDto {
        code: "preview".into(),
        message: e.to_string(),
    })?)
}

#[tauri::command]
pub(crate) async fn weapon_texture_view(
    s: State<'_, AppState>,
    file_id: i64,
    index: usize,
    mip: u8,
    channel: String,
    edge: Option<u32>,
    output: Option<String>,
) -> Res<String> {
    let e = s.engine.clone();
    preview_task(move || {
        let path = e.file_path(file_id)?;
        let preview = weapon_core::inspect::texture_view(
            std::path::Path::new(&path),
            index,
            mip,
            &channel,
            edge,
        )?;
        if let Some(output) = output {
            weapon_core::fsutil::write_atomic(std::path::Path::new(&output), &preview.png)?;
            return Ok(String::new());
        }
        Ok(weapon_core::preview::data_url(&preview.png))
    })
    .await
}

#[tauri::command]
pub(crate) async fn weapon_texture_metadata(
    s: State<'_, AppState>,
    file_id: i64,
) -> Res<Vec<weapon_core::catalog::InnerTexture>> {
    let e = s.engine.clone();
    preview_task(move || {
        let path = e.file_path(file_id)?;
        weapon_core::preview::texture_metadata(std::path::Path::new(&path))
    })
    .await
}

#[tauri::command]
pub(crate) async fn weapon_model_info(
    s: State<'_, AppState>,
    file_id: i64,
) -> Res<Vec<weapon_core::preview::DrawableInfo>> {
    let e = s.engine.clone();
    preview_task(move || e.model_info(file_id)).await
}

#[tauri::command]
pub(crate) async fn weapon_model_geometry(
    s: State<'_, AppState>,
    file_id: i64,
    drawable: usize,
    lod: String,
) -> Res<weapon_core::preview::Geometry> {
    let e = s.engine.clone();
    preview_task(move || e.model_geometry(file_id, drawable, Some(&lod))).await
}

#[tauri::command]
pub(crate) async fn weapon_model_textures(
    s: State<'_, AppState>,
    file_id: i64,
    drawable: usize,
    variant: Option<i64>,
    edge: Option<u32>,
) -> Res<weapon_core::preview::ModelTextures> {
    let e = s.engine.clone();
    preview_task(move || e.model_textures(file_id, drawable, variant, edge.unwrap_or(1024))).await
}

#[tauri::command]
pub(crate) async fn weapon_thumbnail(
    s: State<'_, AppState>,
    item_id: i64,
    variant: Option<i64>,
    mode: String,
) -> Res<serde_json::Value> {
    let e = s.engine.clone();
    preview_task(move || {
        let image = e.thumbnail(item_id, variant, &mode, false, e.settings().thumbnail_cache_mib)?;
        Ok(serde_json::json!({ "url": weapon_core::preview::data_url(&image.png), "kind": image.kind }))
    })
    .await
}

#[tauri::command]
pub(crate) async fn regenerate_thumbnails(
    app: tauri::AppHandle,
    s: State<'_, AppState>,
) -> Res<()> {
    let e = s.engine.clone();
    preview_task(move || e.invalidate_thumbnails()).await?;
    let _ = app.emit("preview-assets-changed", ());
    Ok(())
}

#[tauri::command]
pub(crate) async fn save_preview_png(path: String, png: Vec<u8>) -> Res<()> {
    preview_task(move || {
        if png.len() > 32 * 1024 * 1024 || !png.starts_with(b"\x89PNG\r\n\x1a\n") {
            return Err(weapon_core::error::CoreError::Invalid(
                "Ungültiges PNG.".into(),
            ));
        }
        weapon_core::fsutil::write_atomic(std::path::Path::new(&path), &png)
    })
    .await
}

/// Marketing profiles and templates, shared by all projects.
#[tauri::command]
pub(crate) async fn marketing_read(s: State<'_, AppState>) -> Res<serde_json::Value> {
    let path = s.engine.paths().data_dir.join("marketing.json");
    preview_task(move || {
        if !path.exists() {
            return Ok(serde_json::Value::Null);
        }
        weapon_core::fsutil::read_json(&path)
    })
    .await
}

#[tauri::command]
pub(crate) async fn marketing_save(
    s: State<'_, AppState>,
    document: serde_json::Value,
) -> Res<()> {
    let path = s.engine.paths().data_dir.join("marketing.json");
    preview_task(move || weapon_core::fsutil::write_json_atomic(&path, &document)).await
}

#[tauri::command]
pub(crate) async fn marketing_export(dir: String, name: String, image: String) -> Res<String> {
    preview_task(move || {
        let path = weapon_core::fsutil::write_new_image(std::path::Path::new(&dir), &name, &image)?;
        Ok(path.display().to_string())
    })
    .await
}
