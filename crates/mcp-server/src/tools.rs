//! Tool definitions. Each tool validates its arguments against its schema
//! (done by the server), then calls existing engine / core functions.
//! Only functions that exist in the core are registered.

use crate::schema::{arr, bool_, en, int, obj, s};
use crate::CallCtx;
use base64::Engine as _;
use weapon_core::catalog::{ItemFilter, TextureFilter};
use weapon_core::fixes::{FixLevel, FixPlan};
use weapon_core::archives::RpfAction;
use weapon_core::merge::{Output, Request};
use weapon_core::settings::McpPermission;
use weapon_core::{inspect, CoreError};
use serde_json::{json, Value};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

pub type Handler = fn(&CallCtx, &Value) -> Result<ToolOutput, String>;

pub struct ToolDef {
    pub name: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub level: McpPermission,
    pub read_only: bool,
    pub destructive: bool,
    pub input_schema: Value,
    pub handler: Handler,
}

pub enum PlanPayload {
    SafeSync(String,String,String,bool),
    Fix(Box<FixPlan>),
    Skin {
        change: Box<weapon_core::txn::Change>,
        title: String,
    },
    Merge(Box<Request>),
    Rpf {
        archive: String,
        action: RpfAction,
    },
    RpfUndo(String),
    Undo {
        source: String,
        dir: String,
    },
    RestoreBackup {
        file: String,
    },
}

pub struct ToolOutput {
    pub data: Value,
    pub images: Vec<(Vec<u8>, String)>,
}

const MAX_TEXT: usize = 200_000;

impl ToolOutput {
    pub fn json(data: Value) -> Self {
        Self {
            data,
            images: Vec::new(),
        }
    }
    pub fn into_result(self) -> Value {
        let structured = if self.data.is_object() {
            self.data.clone()
        } else {
            json!({ "result": self.data })
        };
        let mut text = serde_json::to_string_pretty(&structured).unwrap_or_default();
        if text.len() > MAX_TEXT {
            let mut cut = MAX_TEXT;
            while !text.is_char_boundary(cut) {
                cut -= 1;
            }
            text.truncate(cut);
            text.push_str("\n… (gekürzt – bitte mit offset/limit oder Filtern genauer abfragen)");
        }
        let mut content = vec![json!({ "type": "text", "text": text })];
        for (png, caption) in self.images {
            content.push(json!({ "type": "text", "text": caption }));
            content.push(json!({ "type": "image", "data": base64::engine::general_purpose::STANDARD.encode(png), "mimeType": "image/png" }));
        }
        json!({ "content": content, "structuredContent": structured, "isError": false })
    }
}

type R = Result<ToolOutput, String>;

fn err(e: CoreError) -> String {
    match e {
        CoreError::NoProject => "Es ist kein Projekt geöffnet. Mit list_projects und open_project ein Projekt öffnen (oder create_project).".into(),
        other => other.to_string(),
    }
}
fn ok<T: serde::Serialize>(v: T) -> R {
    Ok(ToolOutput::json(
        serde_json::to_value(v).map_err(|e| e.to_string())?,
    ))
}

fn a_str<'a>(a: &'a Value, k: &str) -> Option<&'a str> {
    a.get(k).and_then(Value::as_str)
}
fn a_i64(a: &Value, k: &str) -> Option<i64> {
    a.get(k).and_then(Value::as_i64)
}
fn a_bool(a: &Value, k: &str, d: bool) -> bool {
    a.get(k).and_then(Value::as_bool).unwrap_or(d)
}
fn req_str<'a>(a: &'a Value, k: &str) -> Result<&'a str, String> {
    a_str(a, k).ok_or_else(|| format!("{k} fehlt"))
}
fn page(a: &Value) -> (i64, i64) {
    (
        a_i64(a, "offset").unwrap_or(0).max(0),
        a_i64(a, "limit").unwrap_or(50).clamp(1, 200),
    )
}
fn paged<T: serde::Serialize>(p: weapon_core::catalog::Page<T>, limit: i64) -> R {
    let n = p.rows.len() as i64;
    let next = (p.offset + n < p.total).then_some(p.offset + n);
    let _ = limit;
    ok(
        json!({ "total": p.total, "offset": p.offset, "count": n, "nextOffset": next, "rows": p.rows }),
    )
}

fn paging_props() -> Vec<(&'static str, Value)> {
    vec![
        ("offset", int("Erster Eintrag (Standard 0)", 0, i64::MAX)),
        ("limit", int("Anzahl (Standard 50, höchstens 200)", 1, 200)),
    ]
}
fn props(list: Vec<(&'static str, Value)>) -> Value {
    Value::Object(list.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

// ---------------------------------------------------------------- paths

fn key(p: &Path) -> String {
    weapon_core::txn::key(&p.display().to_string())
}

/// Folders the assistant may use: projects folder, released folders, the open
/// project and its sources, recent projects, the private staging folder.
pub fn allowed_roots(e: &weapon_core::Engine) -> Vec<PathBuf> {
    let s = e.settings();
    let mut v: Vec<PathBuf> = vec![e.default_projects_dir(), e.paths().data_dir.join("staging")];
    v.extend(s.mcp.allowed_folders.iter().map(PathBuf::from));
    v.extend(
        e.recent_projects()
            .into_iter()
            .map(|r| PathBuf::from(r.entry.path)),
    );
    if let Ok(p) = e.current() {
        v.push(p.root.clone());
        if let Ok(src) = p
            .conn()
            .and_then(|c| weapon_core::catalog::list_sources(&c))
        {
            v.extend(src.into_iter().map(|s| PathBuf::from(s.root_path)));
        }
    }
    let mut seen = std::collections::HashSet::new();
    v.retain(|p| seen.insert(p.clone()));
    v
}

/// Resolve and check a path argument.
fn check_path(ctx: &CallCtx, p: &str) -> Result<PathBuf, String> {
    let raw = PathBuf::from(p);
    if !raw.is_absolute() {
        return Err(format!("{p}: bitte einen absoluten Pfad angeben"));
    }
    if raw.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(format!("{p}: „..“ ist in Pfaden nicht erlaubt"));
    }
    let abs = std::path::absolute(&raw).map_err(|e| e.to_string())?;
    let k = key(&abs);
    let allowed = allowed_roots(&ctx.server.engine);
    if allowed.iter().any(|r| {
        let rk = key(r);
        k == rk || k.starts_with(&format!("{rk}\\"))
    }) {
        Ok(abs)
    } else {
        Err(format!(
            "{p} liegt außerhalb der freigegebenen Ordner. Freigegeben sind der Projektordner, die Quellordner des geöffneten Projekts und die in der App unter Integrationen → MCP freigegebenen Ordner."
        ))
    }
}

// ---------------------------------------------------------------- jobs

fn job_json(j: &weapon_core::jobs::JobInfo) -> Value {
    serde_json::to_value(j).unwrap_or(Value::Null)
}

/// Wait for a job (progress notifications, cancellation, timeout).
fn wait_job(ctx: &CallCtx, id: u64, timeout_s: u64) -> R {
    let jobs = &ctx.server.engine.jobs;
    let start = Instant::now();
    let mut last = (u64::MAX, String::new());
    loop {
        let j = jobs
            .get(id)
            .ok_or_else(|| format!("Aufgabe {id} unbekannt"))?;
        if j.status != weapon_core::jobs::JobStatus::Running {
            let failed = j.status == weapon_core::jobs::JobStatus::Failed;
            let mut v = job_json(&j);
            if failed {
                v["hint"] = json!("Die Aufgabe ist fehlgeschlagen; Details in error. Es wurde nichts als erfolgreich gemeldet.");
            }
            return ok(json!({ "job": v, "finished": true }));
        }
        if ctx.cancelled() {
            jobs.cancel(id);
        }
        if (j.done, j.phase.clone()) != last {
            ctx.progress(j.done, j.total, &j.phase);
            last = (j.done, j.phase.clone());
        }
        if start.elapsed().as_secs() >= timeout_s {
            return ok(
                json!({ "job": job_json(&j), "finished": false, "hint": "Läuft noch – mit wait_for_job oder get_job_status weiter verfolgen." }),
            );
        }
        std::thread::sleep(Duration::from_millis(150));
    }
}

fn started(ctx: &CallCtx, id: Result<u64, CoreError>, a: &Value) -> R {
    let id = id.map_err(err)?;
    if a_bool(a, "wait", true) {
        wait_job(
            ctx,
            id,
            a_i64(a, "timeoutSeconds").unwrap_or(600).clamp(1, 3600) as u64,
        )
    } else {
        ok(json!({ "jobId": id, "finished": false }))
    }
}

fn wait_props() -> Vec<(&'static str, Value)> {
    vec![
        (
            "wait",
            bool_("Auf das Ende warten (Standard true). false = sofort mit jobId zurückkehren."),
        ),
        (
            "timeoutSeconds",
            int("Maximale Wartezeit (Standard 600)", 1, 3600),
        ),
    ]
}

// ---------------------------------------------------------------- plans

fn plan_reply(
    ctx: &CallCtx,
    kind: &str,
    destructive: bool,
    payload: PlanPayload,
    summary: Value,
    errors: &[String],
    apply_tool: &str,
) -> R {
    if !errors.is_empty() {
        return ok(json!({ "executable": false, "errors": errors, "summary": summary }));
    }
    let (id, token) = ctx.server.store_plan(kind, destructive, payload);
    let level_ok = !destructive || ctx.server.permission() >= McpPermission::Full;
    ok(json!({
        "executable": level_ok,
        "planId": id,
        "confirmationToken": token,
        "destructive": destructive,
        "applyWith": apply_tool,
        "summary": summary,
        "note": if level_ok {
            "Zeige dem Nutzer diese Zusammenfassung und führe den Plan erst nach seiner Zustimmung aus. Der Plan ist 30 Minuten gültig; ändern sich Dateien vorher, wird die Ausführung abgelehnt."
        } else {
            "Destruktiver Plan: Ausführung erst mit der Berechtigung „Erweiterter Zugriff“ möglich (Einstellung in der App)."
        },
    }))
}

fn apply_payload(ctx: &CallCtx, p: crate::StoredPlan, a: &Value) -> R {
    let e = &ctx.server.engine;
    let id = match p.payload {
        PlanPayload::SafeSync(root,id,digest,probe)=>{
            let project=e.current().map_err(err)?;
            if root!=project.root.display().to_string(){return Err("Projekt gewechselt".into())}
            let link=weapon_core::sync::find(&project.root,&id).map_err(err)?;
            if probe{return ok(json!({"hardlinks":weapon_core::deploy::probe_link(&link)?}))}
            return ok(weapon_core::deploy::stage(&link,&[],&digest,&weapon_core::jobs::JobCtx::detached())?)
        }
        PlanPayload::Fix(plan) => e.start_fixes(*plan),
        PlanPayload::Skin { change, title } => e.start_skin(*change, &title),
        PlanPayload::Rpf { archive, action } => e.start_rpf_action(&archive, action),
        PlanPayload::RpfUndo(id) => e.start_rpf_undo(vec![id]),
        PlanPayload::Merge(plan) => e.start_merge(*plan),
        PlanPayload::Undo { source, dir } => match source.as_str() {
            "fix" => e.start_undo_fixes(&dir),
            _ => e.start_undo_change(&dir),
        },
        PlanPayload::RestoreBackup { file } => {
            let info = e.restore_backup(&file).map_err(err)?;
            return ok(json!({ "finished": true, "project": info }));
        }
    };
    started(ctx, id, a)
}

fn apply_props() -> Value {
    obj(
        props(
            [
                ("planId", s("planId aus der Vorschau")),
                (
                    "confirmationToken",
                    s("confirmationToken aus derselben Vorschau"),
                ),
            ]
            .into_iter()
            .chain(wait_props())
            .collect(),
        ),
        &["planId", "confirmationToken"],
    )
}

fn apply_kinds(ctx: &CallCtx, a: &Value, kinds: &[&str]) -> R {
    let p = ctx.server.take_plan(
        req_str(a, "planId")?,
        req_str(a, "confirmationToken")?,
        kinds,
    )?;
    apply_payload(ctx, p, a)
}

// ---------------------------------------------------------------- tool impls

fn t_app_info(ctx: &CallCtx, _a: &Value) -> R {
    let e = &ctx.server.engine;
    ok(json!({
        "name": "STAR Weapon Manager",
        "version": env!("CARGO_PKG_VERSION"),
        "host": ctx.server.host,
        "dataDir": e.paths().data_dir,
        "logsDir": e.paths().logs_dir(),
        "protocolVersions": crate::SUPPORTED_VERSIONS,
        "permission": ctx.server.permission(),
        "projectOpen": e.current().is_ok(),
        "validationNote": "Alle Funktionen sind technisch implementiert und automatisiert getestet, aber noch nicht im Spiel bestätigt.",
    }))
}

fn t_capabilities(ctx: &CallCtx, _a: &Value) -> R {
    let level = ctx.server.permission();
    let available: Vec<&str> = ctx
        .server
        .tool_defs()
        .iter()
        .filter(|t| t.level <= level)
        .map(|t| t.name)
        .collect();
    let locked: Vec<Value> = ctx
        .server
        .tool_defs()
        .iter()
        .filter(|t| t.level > level)
        .map(|t| json!({ "tool": t.name, "needs": t.level }))
        .collect();
    ok(json!({
        "permission": level,
        "permissionName": crate::level_name(level),
        "allowedFolders": allowed_roots(&ctx.server.engine),
        "tools": available,
        "lockedTools": locked,
        "features": {
            "autoFix": true, "texturePreview": true, "beforeAfterPreview": true, "render3d": true,
            "weaponTintPreview": true, "rpfEdit": true, "merge": true, "gameWeapons": ctx.server.engine.game_status().unlocked,
            "inGameTest": false,
        },
        "note": "Funktionen mit false sind noch nicht implementiert und daher nicht als Werkzeuge registriert.",
    }))
}

fn t_formats(_ctx: &CallCtx, _a: &Value) -> R {
    ok(json!({
        "read": {
            ".ydr": "Waffenmodell (RSC7), auch _hi",
            ".ytd": "Texture Dictionary (RSC7) – vollständig, alle Mip-Stufen, auch +hi",
            ".rpf": "RPF7-Archive, auch verschachtelt; die des Spiels nach dem Freischalten in den Einstellungen",
            ".oiv / .zip": "als Quelle beim Zusammenführen",
            ".meta": "Waffendaten, werden beim Zusammenführen übernommen",
            "fxmanifest.lua / __resource.lua": "Manifest",
        },
        "write": { ".ytd": "ja (eigener Writer)", ".rpf": "ja (Spielarchive nur als Kopie in mods)", "fxmanifest.lua": "ja" },
        "imageImport": ["png", "jpg", "jpeg", "tga", "bmp", "webp", "dds"],
        "textureFormats": ["DXT1/BC1", "DXT3", "DXT5/BC3", "ATI1/BC4", "ATI2/BC5", "BC7", "A8R8G8B8", "A1R5G5B5", "R5G6B5", "L8", "A8"],
        "encode": ["DXT1", "DXT5", "ATI2", "BC7", "A8R8G8B8"],
        "export": ["png", "dds", "ytd", "rpf"],
    }))
}

fn t_diagnose(ctx: &CallCtx, _a: &Value) -> R {
    let e = &ctx.server.engine;
    let project = e.project_info().ok().flatten();
    let running: Vec<Value> = e
        .jobs
        .list()
        .into_iter()
        .filter(|j| j.status == weapon_core::jobs::JobStatus::Running)
        .map(|j| job_json(&j))
        .collect();
    let s = e.settings();
    ok(json!({
        "ok": true,
        "server": { "host": ctx.server.host, "pid": std::process::id(), "sessions": ctx.server.sessions().len() },
        "session": ctx.session,
        "permission": ctx.server.permission(),
        "project": project,
        "runningJobs": running,
        "http": { "enabled": s.mcp.http_enabled, "port": s.mcp.port, "network": s.mcp.allow_network, "tokenRequired": s.mcp.require_token || s.mcp.allow_network },
        "dataDirWritable": std::fs::metadata(&e.paths().data_dir).map(|m| !m.permissions().readonly()).unwrap_or(false),
    }))
}

fn t_logs(ctx: &CallCtx, a: &Value) -> R {
    let dir = ctx.server.engine.paths().logs_dir();
    let n = a_i64(a, "lines").unwrap_or(100).clamp(1, 1000) as usize;
    let filter = a_str(a, "contains").map(str::to_ascii_lowercase);
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .collect();
    files.sort_by_key(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok());
    let mut lines: Vec<String> = Vec::new();
    for f in files.iter().rev().take(3) {
        let text = std::fs::read_to_string(f).unwrap_or_default();
        for l in text.lines().rev() {
            if filter
                .as_ref()
                .map(|x| l.to_ascii_lowercase().contains(x))
                .unwrap_or(true)
            {
                lines.push(l.to_string());
                if lines.len() >= n {
                    break;
                }
            }
        }
        if lines.len() >= n {
            break;
        }
    }
    lines.reverse();
    ok(json!({ "dir": dir, "lines": lines }))
}

fn t_list_projects(ctx: &CallCtx, _a: &Value) -> R {
    let e = &ctx.server.engine;
    let recent = e.recent_projects();
    let dir = e.default_projects_dir();
    let mut found = Vec::new();
    for d in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
        if d.path()
            .join(weapon_core::project::PROJECT_FILE)
            .is_file()
        {
            found.push(d.path().display().to_string());
        }
    }
    ok(
        json!({ "current": e.project_info().ok().flatten(), "recent": recent, "projectsDir": dir, "inProjectsDir": found }),
    )
}

fn t_get_project(ctx: &CallCtx, _a: &Value) -> R {
    match ctx.server.engine.project_info().map_err(err)? {
        Some(p) => ok(p),
        None => Err(err(CoreError::NoProject)),
    }
}

fn t_project_stats(ctx: &CallCtx, _a: &Value) -> R {
    let e = &ctx.server.engine;
    let info = e
        .project_info()
        .map_err(err)?
        .ok_or_else(|| err(CoreError::NoProject))?;
    ok(json!({
        "project": info,
        "textureFormats": e.texture_formats().map_err(err)?,
        "issueGroups": e.issue_groups().map_err(err)?,
        "sources": e.list_sources().map_err(err)?.into_iter().map(|s| json!({ "id": s.id, "name": s.resource_name, "path": s.root_path, "files": s.files, "items": s.items, "bytes": s.bytes })).collect::<Vec<_>>(),
    }))
}

fn t_create_project(ctx: &CallCtx, a: &Value) -> R {
    let parent = match a_str(a, "parentDir") {
        Some(p) => Some(check_path(ctx, p)?.display().to_string()),
        None => None,
    };
    ok(ctx
        .server
        .engine
        .create_project(parent.as_deref(), req_str(a, "name")?)
        .map_err(err)?)
}

fn t_open_project(ctx: &CallCtx, a: &Value) -> R {
    let p = check_path(ctx, req_str(a, "path")?)?;
    let e = &ctx.server.engine;
    if e.jobs
        .list()
        .iter()
        .any(|j| j.status == weapon_core::jobs::JobStatus::Running)
    {
        return Err(
            "Es läuft noch eine Aufgabe – das Projekt kann erst danach gewechselt werden.".into(),
        );
    }
    ok(e.open_project(&p.display().to_string()).map_err(err)?)
}

fn t_close_project(ctx: &CallCtx, _a: &Value) -> R {
    ctx.server.engine.close_project().map_err(err)?;
    ok(json!({ "closed": true }))
}

fn t_get_settings(ctx: &CallCtx, _a: &Value) -> R {
    let mut s = serde_json::to_value(ctx.server.engine.settings()).map_err(|e| e.to_string())?;
    if let Some(m) = s.get_mut("mcp") {
        m["token"] = json!(if m["token"].as_str().unwrap_or("").is_empty() {
            ""
        } else {
            "***"
        });
    }
    ok(s)
}

fn t_update_settings(ctx: &CallCtx, a: &Value) -> R {
    let e = &ctx.server.engine;
    let mut s = e.settings();
    if let Some(v) = a_i64(a, "maxTextureSize") {
        s.max_texture_size = v as u32;
    }
    if let Some(v) = a_i64(a, "workerThreads") {
        s.worker_threads = v as usize;
    }
    if let Some(v) = a.get("watchSources").and_then(Value::as_bool) {
        s.watch_sources = v;
    }
    if let Some(v) = a_i64(a, "autoBackupHours") {
        s.auto_backup_hours = v as u32;
    }
    if let Some(v) = a_i64(a, "backupsToKeep") {
        s.backups_to_keep = v as usize;
    }
    if let Some(v) = a_str(a, "language") {
        s.language = v.into();
    }
    let s = e.update_settings(s).map_err(err)?;
    ok(
        json!({ "maxTextureSize": s.max_texture_size, "workerThreads": s.worker_threads, "watchSources": s.watch_sources, "autoBackupHours": s.auto_backup_hours, "backupsToKeep": s.backups_to_keep, "language": s.language, "note": "MCP-Einstellungen (Berechtigungen, Ordner) lassen sich nur in der App ändern." }),
    )
}

fn t_list_backups(ctx: &CallCtx, _a: &Value) -> R {
    ok(json!({ "backups": ctx.server.engine.list_backups().map_err(err)? }))
}
fn t_create_backup(ctx: &CallCtx, _a: &Value) -> R {
    ok(ctx.server.engine.create_backup().map_err(err)?)
}
fn t_preview_restore(ctx: &CallCtx, a: &Value) -> R {
    let file = req_str(a, "fileName")?;
    let list = ctx.server.engine.list_backups().map_err(err)?;
    let b = list
        .iter()
        .find(|b| b.file_name == file)
        .ok_or_else(|| format!("Sicherung {file} gibt es nicht"))?;
    let summary = json!({ "restore": b, "effect": "Die Projektdatenbank wird durch diese Sicherung ersetzt (vorher wird automatisch eine Sicherung des aktuellen Stands angelegt). Pack-Dateien bleiben unverändert." });
    plan_reply(
        ctx,
        "restoreBackup",
        true,
        PlanPayload::RestoreBackup { file: file.into() },
        summary,
        &[],
        "apply_plan",
    )
}

fn item_filter(a: &Value) -> ItemFilter {
    ItemFilter {
        search: a_str(a, "search").map(str::to_string),
        category: a_str(a, "category").map(str::to_string),
        kind: a_str(a, "kind").map(str::to_string),
        weapon: a_str(a, "weapon").map(str::to_string),
        source_id: a_i64(a, "resourceId"),
        order:a_str(a,"order").map(str::to_string),
        with_issues: a_bool(a, "onlyWithIssues", false),
    }
}

fn t_export_resources(ctx:&CallCtx,a:&Value)->R{
 let p=ctx.server.engine.current().map_err(err)?;
 let ids:Vec<i64>=serde_json::from_value(a["resources"].clone()).map_err(|e|e.to_string())?;
 let out=check_path(ctx,req_str(a,"outputPath")?)?;
 let count=weapon_core::archive::export(&p,&ids,&out).map_err(err)?;
 ok(json!({"written":out,"files":count}))
}
fn t_groups(ctx:&CallCtx,a:&Value)->R{
 let c=ctx.server.engine.current().map_err(err)?.conn().map_err(err)?;
 let groups=weapon_core::catalog::resource_groups(&c,a_i64(a,"resourceId").ok_or("resourceId")?).map_err(err)?;
 let (offset,limit)=page(a);
 let total=groups.len();
 let rows:Vec<_>=groups.into_iter().skip(offset as usize).take(limit as usize).collect();
 ok(json!({"total":total,"offset":offset,"rows":rows}))
}
fn t_list_weapons(ctx: &CallCtx, a: &Value) -> R {
    let (o, l) = page(a);
    paged(
        ctx.server
            .engine
            .list_items(&item_filter(a), o, l)
            .map_err(err)?,
        l,
    )
}

fn t_get_weapon(ctx: &CallCtx, a: &Value) -> R {
    let e = &ctx.server.engine;
    let id = a_i64(a, "itemId").ok_or("itemId fehlt")?;
    let d = e.get_item(id).map_err(err)?;
    let conn=e.current().map_err(err)?.conn().map_err(err)?;
    let annotation=weapon_core::organization::get(&conn,id).map_err(err)?;
    ok(json!({ "item": d, "annotation":annotation }))
}

fn t_annotate(ctx:&CallCtx,a:&Value)->R{
    let conn=ctx.server.engine.current().map_err(err)?.conn().map_err(err)?;
    let doc=serde_json::from_value(a["annotation"].clone()).map_err(|e|e.to_string())?;
    let result=weapon_core::organization::save(&conn,vec![(item_id(a)?,doc)]).map_err(err)?;
    ok(json!({"annotation":result[0]}))
}

fn t_rename_weapon(ctx: &CallCtx, a: &Value) -> R {
    let id = a_i64(a, "itemId").ok_or("itemId fehlt")?;
    let label = a_str(a, "label").map(str::trim).filter(|s| !s.is_empty());
    ctx.server.engine.set_item_label(id, label).map_err(err)?;
    ok(
        json!({ "itemId": id, "label": label, "note": "Anzeigename im Projekt gesetzt; Dateinamen und IDs bleiben unverändert." }),
    )
}

fn t_import(ctx: &CallCtx, a: &Value) -> R {
    let paths: Vec<String> = a["paths"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .map(|p| check_path(ctx, p).map(|x| x.display().to_string()))
        .collect::<Result<_, _>>()?;
    let r = ctx.server.engine.start_import(paths);
    started(ctx, r, a)
}

fn t_validate(ctx: &CallCtx, a: &Value) -> R {
    let r = ctx.server.engine.start_validation();
    started(ctx, r, a)
}

fn t_list_resources(ctx: &CallCtx, _a: &Value) -> R {
    ok(json!({ "resources": ctx.server.engine.list_sources().map_err(err)? }))
}

fn t_get_resource(ctx: &CallCtx, a: &Value) -> R {
    let id = a_i64(a, "resourceId").ok_or("resourceId fehlt")?;
    let src = ctx
        .server
        .engine
        .list_sources()
        .map_err(err)?
        .into_iter()
        .find(|s| s.id == id)
        .ok_or_else(|| format!("Resource {id} gibt es nicht"))?;
    ok(json!({ "resource": src }))
}

fn tex_filter(a: &Value) -> TextureFilter {
    TextureFilter {
        search: a_str(a, "search").map(str::to_string),
        format: a_str(a, "format").map(str::to_string),
        problem: a_str(a, "problem").map(str::to_string),
        max_size: a_i64(a, "minEdge"),
        ..Default::default()
    }
}

fn t_list_textures(ctx: &CallCtx, a: &Value) -> R {
    let (o, l) = page(a);
    paged(
        ctx.server
            .engine
            .list_textures(&tex_filter(a), o, l)
            .map_err(err)?,
        l,
    )
}

fn file_by_id(ctx: &CallCtx, id: i64) -> Result<PathBuf, String> {
    Ok(PathBuf::from(ctx.server.engine.file_path(id).map_err(err)?))
}

fn t_get_texture(ctx: &CallCtx, a: &Value) -> R {
    let id = a_i64(a, "fileId").ok_or("fileId fehlt")?;
    let p = ctx.server.engine.current().map_err(err)?;
    let conn = p.conn().map_err(err)?;
    let f = weapon_core::catalog::get_file(&conn, id).map_err(err)?;
    let mut st = conn.prepare("SELECT idx, name, width, height, format, compressed, levels, data_size FROM ytd_textures WHERE file_id = ?1 ORDER BY idx").map_err(|e| e.to_string())?;
    let tex: Vec<Value> = st
        .query_map([id], |r| {
            Ok(json!({ "index": r.get::<_, i64>(0)?, "name": r.get::<_, String>(1)?, "width": r.get::<_, i64>(2)?, "height": r.get::<_, i64>(3)?, "format": r.get::<_, String>(4)?, "compressed": r.get::<_, bool>(5)?, "mipLevels": r.get::<_, i64>(6)?, "dataSize": r.get::<_, Option<i64>>(7)? }))
        })
        .map_err(|e| e.to_string())?
        .filter_map(|r| r.ok())
        .collect();
    ok(json!({ "file": f, "textures": tex }))
}

fn t_preview(ctx: &CallCtx, a: &Value) -> R {
    let path = match (a_i64(a, "fileId"), a_str(a, "path")) {
        (Some(id), _) => file_by_id(ctx, id)?,
        (None, Some(p)) => check_path(ctx, p)?,
        _ => return Err("fileId oder path angeben".into()),
    };
    let idx = a_i64(a, "textureIndex").unwrap_or(0) as usize;
    let pv = inspect::texture_view(&path, idx, a_i64(a, "mip").unwrap_or(0) as u8,
        a_str(a, "channel").unwrap_or("rgba"), Some(a_i64(a, "maxEdge").unwrap_or(512) as u32))
        .map_err(err)?;
    let caption = format!(
        "{} [{}] {}×{} {} · {} Mips",
        path.file_name().unwrap_or_default().to_string_lossy(),
        pv.name,
        pv.width,
        pv.height,
        pv.format,
        pv.levels
    );
    Ok(ToolOutput {
        data: json!({ "file": path, "name": pv.name, "width": pv.width, "height": pv.height, "format": pv.format, "mipLevels": pv.levels, "textureIndex": idx, "texturesInFile": pv.texture_count }),
        images: vec![(pv.png, caption)],
    })
}


fn model_id(ctx: &CallCtx, a: &Value) -> Result<i64, String> {
    if let Some(id) = a_i64(a, "fileId") { return Ok(id); }
    let id = a_i64(a, "itemId").ok_or("fileId oder itemId angeben")?;
    let item = ctx.server.engine.get_item(id).map_err(err)?;
    item.drawables
        .first()
        .map(|f| f.id)
        .or(item.game_model)
        .ok_or("Kein Modell gefunden. Mit der Freischaltung der Spieldateien in den Einstellungen wird das Originalmodell verwendet.".into())
}

fn t_model_info(ctx: &CallCtx, a: &Value) -> R {
    let file = model_id(ctx, a)?;
    ok(json!({ "fileId": file, "drawables": ctx.server.engine.model_info(file).map_err(err)?, "limitations": weapon_core::preview::SHADER_LIMIT }))
}

fn t_model_render(ctx: &CallCtx, a: &Value) -> R {
    let file = model_id(ctx, a)?;
    let drawable = a_i64(a, "drawable").unwrap_or(0).clamp(0, 65535) as usize;
    let variant = a_i64(a, "variantFileId");
    let view = a_str(a, "view").unwrap_or("front");
    let lod = a_str(a, "lod");
    let edge = a_i64(a, "maxEdge").unwrap_or(512).clamp(64, 1024) as u32;
    let image = ctx.server.engine.render_model(file, drawable, lod, variant, view, edge).map_err(err)?;
    Ok(ToolOutput { data: json!({
        "fileId": file, "drawable": drawable, "variantFileId": variant, "view": view, "lod": image.lod,
        "triangles": image.triangles, "untexturedMeshes": image.untextured_meshes, "warnings": image.warnings,
        "limitations": weapon_core::preview::SHADER_LIMIT
    }), images: vec![(image.png, format!("Waffe · {view}"))] })
}

fn t_render_skin(ctx: &CallCtx, a: &Value) -> R {
    a_i64(a, "variantFileId").ok_or("variantFileId fehlt")?;
    t_model_render(ctx, a)
}

fn t_batch_thumbnails(ctx: &CallCtx, a: &Value) -> R {
    let ids = serde_json::from_value(a["itemIds"].clone()).map_err(|e| e.to_string())?;
    let out = a_str(a, "outputDir").map(|d| check_path(ctx, d)).transpose()?;
    let job = ctx.server.engine.start_thumbnails(req_str(a,"projectId")?, ids,
        a_str(a, "mode").unwrap_or("auto").into(), a_bool(a,"variants",false), out);
    started(ctx, job, a)
}

#[path = "design_tool.rs"]
mod design_tool;
#[path = "layer_tools.rs"]
mod layer_tools;
fn t_stream(ctx: &CallCtx, a: &Value) -> R {
    let out = a_str(a,"outputPath").map(|p|check_path(ctx,p)).transpose()?;
    started(ctx,ctx.server.engine.start_streaming(req_str(a,"projectId")?,a_i64(a,"resourceId").ok_or("resourceId")?,out),a)
}

fn t_set_cover(ctx: &CallCtx, a: &Value) -> R {
    let p = ctx.server.engine.current().map_err(err)?;
    let file = a_str(a, "path").map(|d| check_path(ctx, d)).transpose()?;
    if p.manifest().id != req_str(a,"projectId")? || a_bool(a,"clear",false) == file.is_some() {
        return Err("Projekt-ID prüfen und entweder path oder clear=true angeben".into());
    }
    weapon_core::preview::gallery::cover(&p, a_i64(a,"itemId").ok_or("itemId")?,
        req_str(a,"revision")?, file.as_deref()).map_err(err)?;
    ok(json!({"updated":true}))
}

fn t_thumbnail(ctx: &CallCtx, a: &Value) -> R {
    let id = a_i64(a, "itemId").ok_or("itemId fehlt")?;
    let variant = a_i64(a, "variantFileId");
    let engine = &ctx.server.engine;
    let thumb = engine.thumbnail(id, variant, a_str(a, "mode").unwrap_or("auto"), false, engine.settings().thumbnail_cache_mib).map_err(err)?;
    Ok(ToolOutput { data: json!({ "itemId": id, "variantFileId": variant, "kind": thumb.kind }), images: vec![(thumb.png, thumb.kind.into())] })
}

fn t_compare_textures(ctx: &CallCtx, a: &Value) -> R {
    let get = |file_key, index_key| -> Result<inspect::TexturePreview, String> {
        let path = file_by_id(ctx, a_i64(a, file_key).ok_or_else(|| format!("{file_key} fehlt"))?)?;
        inspect::texture_view(&path, a_i64(a, index_key).unwrap_or(0).clamp(0, 4095) as usize,
            a_i64(a, "mip").unwrap_or(0).clamp(0, 15) as u8,
            a_str(a, "channel").unwrap_or("rgba"), Some(512)).map_err(err)
    };
    let left = get("leftFileId", "leftTextureIndex")?;
    let right = get("rightFileId", "rightTextureIndex")?;
    Ok(ToolOutput {
        data: json!({ "left": left.name, "right": right.name }),
        images: vec![(left.png, left.name), (right.png, right.name)],
    })
}

fn t_render_capabilities(_: &CallCtx, _: &Value) -> R {
    ok(json!({
        "formats": ["YDR RSC7 165", "YTD RSC7 13"], "imageFormat": "image/png",
        "views": ["front", "back", "left", "right", "top", "iso", "azimuth:elevation"],
        "lods": ["high", "medium", "low", "verylow"], "desktopRenderer": "WebGL 2",
        "mcpRenderer": "CPU", "sideView": "front", "limitations": weapon_core::preview::SHADER_LIMIT,
    }))
}

fn model_preview_props() -> Vec<(&'static str, Value)> {
    vec![
        ("fileId", int("Modell-ID (YDR); negative IDs sind Originalmodelle des Spiels", i64::MIN, i64::MAX)),
        ("itemId", int("Waffen-ID (verwendet deren erstes Modell)", 1, i64::MAX)),
        ("drawable", int("Drawable-Index", 0, 65535)),
        ("variantFileId", int("YTD-Datei-ID eines Skins derselben Waffe", 1, i64::MAX)),
        ("lod", en("LOD-Stufe (Standard: beste verfügbare)", &["high", "medium", "low", "verylow"])),
        ("view", s("front (Seitenansicht), back (andere Seite), left, right (vorne/hinten), top, iso oder Azimut:Elevation in Grad")),
        ("maxEdge", int("Bildgröße in Pixeln (Standard 512)", 64, 1024)),
    ]
}

fn t_export_texture(ctx: &CallCtx, a: &Value) -> R {
    let src = file_by_id(ctx, a_i64(a, "fileId").ok_or("fileId fehlt")?)?;
    let out = check_path(ctx, req_str(a, "outputPath")?)?;
    if out.exists() {
        return Err(format!(
            "{} existiert bereits – Exporte überschreiben keine Dateien.",
            out.display()
        ));
    }
    let idx = a_i64(a, "textureIndex").unwrap_or(0) as usize;
    let data = std::fs::read(&src).map_err(|e| e.to_string())?;
    let dict = weapon_core::gta_formats::ytd_write::Dictionary::read(&data)
        .map_err(|e| e.to_string())?;
    let t = dict
        .textures
        .get(idx)
        .ok_or("textureIndex außerhalb der Datei")?;
    let ext = out
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "png" => weapon_core::texture_tools::export_png(t, &out).map_err(|e| e.to_string())?,
        "dds" => weapon_core::fsutil::write_atomic(
            &out,
            &weapon_core::texture_tools::to_dds(t).map_err(|e| e.to_string())?,
        )
        .map_err(err)?,
        _ => return Err("outputPath muss auf .png oder .dds enden".into()),
    }
    ok(json!({ "written": out, "texture": t.name }))
}

fn encode_opts(a: &Value) -> weapon_core::texture_tools::EncodeOptions {
    let mut o = weapon_core::texture_tools::EncodeOptions::default();
    if let Some(p) = a_str(a, "profile") {
        if let Ok(p) = serde_json::from_value(json!(p)) {
            o.profile = p;
        }
    }
    if let Some(m) = a_i64(a, "maxEdge") {
        o.max_edge = Some(m as u32);
    }
    o
}

fn t_convert(ctx: &CallCtx, a: &Value) -> R {
    let files: Vec<String> = match (a.get("files").and_then(Value::as_array), a_str(a, "file")) {
        (Some(v), _) => v
            .iter()
            .filter_map(Value::as_str)
            .map(|p| check_path(ctx, p).map(|x| x.display().to_string()))
            .collect::<Result<_, _>>()?,
        (None, Some(f)) => vec![check_path(ctx, f)?.display().to_string()],
        _ => return Err("file oder files angeben".into()),
    };
    let out = check_path(ctx, req_str(a, "outputDir")?)?;
    let r = ctx
        .server
        .engine
        .start_convert(files, out.display().to_string(), encode_opts(a));
    started(ctx, r, a)
}

// ---- skins

fn item_id(a: &Value) -> Result<i64, String> {
    a_i64(a, "itemId").ok_or_else(|| "itemId fehlt".into())
}

fn ops_json(change: &weapon_core::txn::Change) -> Vec<Value> {
    change.ops.iter().map(|o| json!({ "kind": o.kind(), "path": o.target() })).collect()
}

fn described(description: &str, properties: Value, required: &[&str]) -> Value {
    let mut o = obj(properties, required);
    o["description"] = json!(description);
    o
}

fn t_preview_skin(ctx: &CallCtx, a: &Value) -> R {
    let id = a_i64(a, "fileId").ok_or("fileId fehlt")?;
    let index = a_i64(a, "textureIndex").unwrap_or(0) as usize;
    let skin = a_str(a, "file").map(|p| check_path(ctx, p)).transpose()?;
    let neutral = a_bool(a, "neutralTint", false);
    let change = ctx.server.engine.plan_skin(id, index, skin.as_deref(), neutral).map_err(err)?;
    let name = file_by_id(ctx, id)?.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let summary = json!({
        "file": name, "textureIndex": index, "skin": skin, "neutralTint": neutral, "changes": ops_json(&change),
        "effect": "Die normale und die Nahansicht-Textur (+hi) werden zusammen geändert. Vorher wird gesichert.",
    });
    plan_reply(ctx, "skin", false, PlanPayload::Skin { change: Box::new(change), title: format!("Skin: {name}") }, summary, &[], "apply_skin")
}

// ---- game files, archives, merger

/// Archives and sources may also be read from the game and FiveM's mods folder.
fn check_source(ctx: &CallCtx, p: &str) -> Result<PathBuf, String> {
    check_path(ctx, p).or_else(|e| {
        let raw = PathBuf::from(p);
        let plain = raw.is_absolute() && !raw.components().any(|c| matches!(c, Component::ParentDir));
        let status = ctx.server.engine.game_status();
        let inside = [status.gta_dir, status.fivem_mods_dir]
            .into_iter()
            .flatten()
            .any(|r| key(&raw).starts_with(&format!("{}\\", key(Path::new(&r)))));
        if plain && inside { Ok(raw) } else { Err(e) }
    })
}
fn source_arg(ctx: &CallCtx, a: &Value, k: &str) -> Result<String, String> {
    Ok(check_source(ctx, req_str(a, k)?)?.display().to_string())
}
fn strings(a: &Value, k: &str) -> Vec<String> {
    a.get(k).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect()
}
fn paged_list<T: serde::Serialize>(rows: Vec<T>, a: &Value) -> Value {
    let (offset, limit) = page(a);
    let total = rows.len();
    let rows: Vec<T> = rows.into_iter().skip(offset as usize).take(limit as usize).collect();
    json!({ "total": total, "offset": offset, "count": rows.len(), "rows": rows })
}

fn t_game_status(ctx: &CallCtx, _: &Value) -> R {
    let mut v = serde_json::to_value(ctx.server.engine.game_status()).map_err(|e| e.to_string())?;
    if v["unlocked"] == json!(false) {
        v["hint"] = json!("Einmalig in der App unter Einstellungen → GTA V freischalten; erst danach sind die Spielarchive lesbar.");
    }
    ok(v)
}
fn t_game_weapons(ctx: &CallCtx, a: &Value) -> R {
    let search = a_str(a, "search").unwrap_or("").to_lowercase();
    let category = a_str(a, "category");
    let rows: Vec<_> = ctx
        .server
        .engine
        .game_files()
        .map_err(err)?
        .weapons()
        .into_iter()
        .filter(|w| w.weapon.contains(&search) && category.is_none_or(|c| c == w.category))
        .collect();
    ok(paged_list(rows, a))
}
fn t_copy_game_weapons(ctx: &CallCtx, a: &Value) -> R {
    started(ctx, ctx.server.engine.start_game_copy(strings(a, "models")), a)
}

fn t_list_rpf(ctx: &CallCtx, a: &Value) -> R {
    let f = ctx.server.engine.rpf_list(&source_arg(ctx, a, "archive")?, a_str(a, "folder").unwrap_or("")).map_err(err)?;
    let head = json!({ "archive": f.archive, "folder": f.folder, "writeTo": f.write_to, "original": f.original });
    let mut v = paged_list(f.entries, a);
    v["info"] = head;
    ok(v)
}
fn t_search_rpf(ctx: &CallCtx, a: &Value) -> R {
    ok(paged_list(ctx.server.engine.rpf_search(&source_arg(ctx, a, "archive")?, req_str(a, "search")?).map_err(err)?, a))
}
fn t_extract_rpf(ctx: &CallCtx, a: &Value) -> R {
    let out = check_path(ctx, req_str(a, "outputDir")?)?.display().to_string();
    started(ctx, ctx.server.engine.start_rpf_extract(&source_arg(ctx, a, "archive")?, strings(a, "paths"), &out), a)
}
fn t_create_rpf(ctx: &CallCtx, a: &Value) -> R {
    let path = check_path(ctx, req_str(a, "archive")?)?.display().to_string();
    ctx.server.engine.rpf_create(&path).map_err(err)?;
    ok(json!({ "written": path }))
}
fn t_preview_rpf(ctx: &CallCtx, a: &Value) -> R {
    let archive = source_arg(ctx, a, "archive")?;
    let mut raw = a["action"].clone();
    for k in ["file", "files"] {
        let checked = |v: &Value| Ok::<_, String>(json!(check_path(ctx, v.as_str().unwrap_or_default())?));
        match raw.get(k) {
            Some(Value::Array(list)) => raw[k] = list.iter().map(checked).collect::<Result<Vec<_>, _>>()?.into(),
            Some(v @ Value::String(_)) => raw[k] = checked(v)?,
            _ => {}
        }
    }
    let action: RpfAction = serde_json::from_value(raw.clone()).map_err(|e| format!("action: {e}"))?;
    let info = ctx.server.engine.rpf_list(&archive, "").map_err(err)?;
    // Everything can be undone, but touching the game folder or removing files needs the higher level.
    let destructive = info.original || check_path(ctx, &archive).is_err() || !matches!(action, RpfAction::Add { .. } | RpfAction::NewFolder { .. });
    let summary = json!({ "archive": archive, "writesTo": info.write_to, "action": raw, "effect": "Vorher wird gesichert; rückgängig über get_change_history und preview_undo." });
    plan_reply(ctx, "rpf", destructive, PlanPayload::Rpf { archive, action }, summary, &[], "apply_rpf_change")
}

fn t_scan_sources(ctx: &CallCtx, a: &Value) -> R {
    let paths = strings(a, "sources").iter().map(|p| Ok(check_source(ctx, p)?.display().to_string())).collect::<Result<_, String>>()?;
    started(ctx, ctx.server.engine.start_merge_scan(paths), a)
}
fn t_preview_merge(ctx: &CallCtx, a: &Value) -> R {
    let mut req: Request = serde_json::from_value(a.clone()).map_err(|e| e.to_string())?;
    match &mut req.output {
        Output::Resource { folder, .. } => *folder = check_path(ctx, folder)?.display().to_string(),
        Output::FivemMod { path } | Output::Rpf { path } => *path = check_source(ctx, path)?.display().to_string(),
        Output::Game => {}
    }
    let destructive = matches!(req.output, Output::Game);
    let plan = ctx.server.engine.plan_merge(&req).map_err(err)?;
    let count = |k: &str| plan.entries.iter().filter(|e| e.action == k).count();
    let summary = json!({
        "target": plan.target, "bytes": plan.bytes, "warnings": plan.warnings,
        "new": count("new"), "replaced": count("replace"), "unchanged": count("same"),
        "files": plan.entries.iter().take(200).collect::<Vec<_>>(), "moreFiles": plan.entries.len().saturating_sub(200),
    });
    plan_reply(ctx, "merge", destructive, PlanPayload::Merge(Box::new(req)), summary, &[], "merge_weapons")
}

// ---- issues / fixes

fn t_get_errors(ctx: &CallCtx, a: &Value) -> R {
    let (o, l) = page(a);
    let e = &ctx.server.engine;
    let groups = e.issue_groups().map_err(err)?;
    let p = e
        .list_issues(a_i64(a, "severity"), a_str(a, "code"), o, l)
        .map_err(err)?;
    let n = p.rows.len() as i64;
    ok(json!({
        "severityNames": ["critical", "error", "warning", "optimization", "info"],
        "groups": groups,
        "total": p.total, "offset": p.offset, "count": n,
        "nextOffset": (p.offset + n < p.total).then_some(p.offset + n),
        "rows": p.rows,
    }))
}

fn t_error_details(ctx: &CallCtx, a: &Value) -> R {
    let p = ctx.server.engine.current().map_err(err)?;
    ok(inspect::issue_detail(
        &p.conn().map_err(err)?,
        a_i64(a, "issueId").ok_or("issueId fehlt")?,
    )
    .map_err(err)?)
}

fn t_duplicates(ctx: &CallCtx, a: &Value) -> R {
    let (o, l) = page(a);
    let p = ctx.server.engine.current().map_err(err)?;
    paged(
        inspect::find_duplicates(&p.conn().map_err(err)?, a_str(a, "ext"), o, l).map_err(err)?,
        l,
    )
}

fn fix_level(s: Option<&str>) -> FixLevel {
    match s {
        Some("standard") => FixLevel::Standard,
        Some("maximum") => FixLevel::Maximum,
        _ => FixLevel::Safe,
    }
}

fn fix_preview(ctx: &CallCtx, level: FixLevel) -> R {
    let plan = ctx.server.engine.plan_fixes(level).map_err(err)?;
    let destructive = plan.lossy_count > 0;
    let summary = json!({
        "level": plan.level,
        "files": plan.actions.len(),
        "textures": plan.texture_count,
        "lossy": plan.lossy_count,
        "actions": plan.actions.iter().take(100).collect::<Vec<_>>(),
        "moreActions": plan.actions.len().saturating_sub(100),
        "notFixed": plan.not_fixed,
        "hint": "Mit compare_fix_preview lassen sich Vorher/Nachher-Bilder einzelner Texturen ansehen.",
    });
    let errors = if plan.actions.is_empty() {
        vec!["Für diese Stufe gibt es nichts zu korrigieren.".to_string()]
    } else {
        Vec::new()
    };
    plan_reply(
        ctx,
        "fix",
        destructive,
        PlanPayload::Fix(Box::new(plan)),
        summary,
        &errors,
        "fix_errors",
    )
}

fn t_preview_fixes(ctx: &CallCtx, a: &Value) -> R {
    fix_preview(ctx, fix_level(a_str(a, "level")))
}
fn t_preview_optimization(ctx: &CallCtx, _a: &Value) -> R {
    fix_preview(ctx, FixLevel::Safe)
}

fn t_compare_fix(ctx: &CallCtx, a: &Value) -> R {
    let plan_id = req_str(a, "planId")?;
    let file_id = a_i64(a, "fileId");
    let ai = a_i64(a, "actionIndex").unwrap_or(0) as usize;
    let ti = a_i64(a, "textureIndex").unwrap_or(0) as usize;
    let (path, fix) = ctx.server.with_plan(plan_id, |p| match &p.payload {
        PlanPayload::Fix(plan) => {
            let act = match file_id {
                Some(f) => plan.actions.iter().find(|x| x.file_id == f),
                None => plan.actions.get(ai),
            };
            act.and_then(|x| x.textures.get(ti).map(|t| (x.path.clone(), t.clone())))
                .ok_or_else(|| "Aktion/Textur nicht im Plan".to_string())
        }
        _ => Err("Kein Korrekturplan".into()),
    })??;
    let max = a_i64(a, "maxEdge").unwrap_or(512) as u32;
    let (before, after, psnr) =
        weapon_core::fixes::preview_texture_fix(Path::new(&path), &fix, max).map_err(err)?;
    Ok(ToolOutput {
        data: json!({ "file": path, "texture": fix.texture, "change": fix.change, "before": format!("{}×{} {}", fix.width, fix.height, fix.format), "after": fix.result, "lossy": fix.lossy, "psnrDb": (psnr * 100.0).round() / 100.0, "note": "PSNR ist nur ein grober Anhaltspunkt; Transparenz und Normal Maps bitte zusätzlich im Bild prüfen." }),
        images: vec![
            (before, format!("Vorher: {}", fix.texture)),
            (after, format!("Nachher: {}", fix.result)),
        ],
    })
}

fn t_build_report(ctx: &CallCtx, _a: &Value) -> R {
    let p = ctx.server.engine.current().map_err(err)?;
    ok(weapon_core::report::build_report(&p).map_err(err)?)
}
fn t_export_report(ctx: &CallCtx, a: &Value) -> R {
    let out = check_path(ctx, req_str(a, "outputPath")?)?;
    ctx.server
        .engine
        .export_report(&out.display().to_string())
        .map_err(err)?;
    ok(json!({ "written": out }))
}

// ---- jobs / history

fn t_list_jobs(ctx: &CallCtx, _a: &Value) -> R {
    ok(json!({ "jobs": ctx.server.engine.jobs.list().iter().map(job_json).collect::<Vec<_>>() }))
}
fn t_job_status(ctx: &CallCtx, a: &Value) -> R {
    let id = a_i64(a, "jobId").ok_or("jobId fehlt")? as u64;
    let j = ctx
        .server
        .engine
        .jobs
        .get(id)
        .ok_or_else(|| format!("Aufgabe {id} unbekannt"))?;
    let mut v = job_json(&j);
    if !a_bool(a, "includeResult", true) {
        v["result"] = Value::Null;
    }
    ok(v)
}
fn t_cancel_job(ctx: &CallCtx, a: &Value) -> R {
    let id = a_i64(a, "jobId").ok_or("jobId fehlt")? as u64;
    ok(
        json!({ "cancelRequested": ctx.server.engine.jobs.cancel(id), "note": "Änderungen werden beim Abbruch zurückgerollt." }),
    )
}
fn t_wait_job(ctx: &CallCtx, a: &Value) -> R {
    wait_job(
        ctx,
        a_i64(a, "jobId").ok_or("jobId fehlt")? as u64,
        a_i64(a, "timeoutSeconds").unwrap_or(300).clamp(1, 3600) as u64,
    )
}

fn t_history(ctx: &CallCtx, _a: &Value) -> R {
    let e = &ctx.server.engine;
    ok(json!({
        "changes": e.change_history(None),
        "fixes": e.fix_history(),
        "archives": e.rpf_history(),
        "hint": "Mit preview_undo(backupDir, bei archives die id) und undo_operation rückgängig machen; Neueste zuerst rückgängig machen.",
    }))
}

fn t_preview_undo(ctx: &CallCtx, a: &Value) -> R {
    let dir = req_str(a, "backupDir")?.to_string();
    let e = &ctx.server.engine;
    let (source, summary) = if let Some(h) = e
        .change_history(None)
        .into_iter()
        .find(|h| h.backup_dir == dir)
    {
        (
            "change",
            json!({ "undo": h, "effect": "Dateien werden auf den Stand vor der Änderung zurückgesetzt; später veränderte Dateien bleiben unberührt." }),
        )
    } else if let Some(h) = e.fix_history().into_iter().find(|h| h.backup_dir == dir) {
        (
            "fix",
            json!({ "undo": h, "effect": "Korrigierte Dateien werden aus der Sicherung wiederhergestellt; später veränderte Dateien bleiben unberührt." }),
        )
    } else if let Some(h) = e.rpf_history().into_iter().find(|h| h.id == dir && h.can_undo) {
        let summary = json!({ "undo": h, "effect": "Das Archiv wird auf den Stand vor der Änderung zurückgesetzt." });
        return plan_reply(ctx, "undo", false, PlanPayload::RpfUndo(dir), summary, &[], "undo_operation");
    } else {
        return Err(
            "backupDir nicht in get_change_history gefunden (oder bereits rückgängig gemacht)"
                .into(),
        );
    };
    plan_reply(
        ctx,
        "undo",
        false,
        PlanPayload::Undo {
            source: source.into(),
            dir,
        },
        summary,
        &[],
        "undo_operation",
    )
}

fn t_apply_plan(ctx: &CallCtx, a: &Value) -> R {
    apply_kinds(ctx, a, &[])
}
fn t_fix_errors(ctx: &CallCtx, a: &Value) -> R {
    apply_kinds(ctx, a, &["fix"])
}
fn t_apply_skin(ctx: &CallCtx, a: &Value) -> R {
    apply_kinds(ctx, a, &["skin"])
}
fn t_apply_rpf(ctx: &CallCtx, a: &Value) -> R {
    apply_kinds(ctx, a, &["rpf"])
}
fn t_apply_merge(ctx: &CallCtx, a: &Value) -> R {
    apply_kinds(ctx, a, &["merge"])
}
fn t_undo(ctx: &CallCtx, a: &Value) -> R {
    apply_kinds(ctx, a, &["undo"])
}

// ---------------------------------------------------------------- registry

#[allow(clippy::too_many_arguments)]
fn def(
    name: &'static str,
    title: &'static str,
    level: McpPermission,
    read_only: bool,
    destructive: bool,
    description: &'static str,
    input_schema: Value,
    handler: Handler,
) -> ToolDef {
    ToolDef {
        name,
        title,
        description,
        level,
        read_only,
        destructive,
        input_schema,
        handler,
    }
}

const CATEGORIES: &[&str] = &["ar", "sb", "pi", "sg", "mg", "sr", "lr", "ex", "me", "am", "at", "other"];

fn none() -> Value {
    obj(json!({}), &[])
}

pub fn all() -> Vec<ToolDef> {
    use McpPermission::{Edit, Full, Read};
    let item = || {
        (
            "itemId",
            int("ID der Waffe (aus list_weapons)", 1, i64::MAX),
        )
    };
    let item_filter_props = || {
        let mut v = vec![
            (
                "search",
                s("Suchtext (Name wie w_ar_carbinerifle, Anzeigename; auch type:, kind:, weapon:, tag:)"),
            ),
            ("category", en("Waffenart: ar Sturmgewehr, sb MP, pi Pistole, sg Schrotflinte, mg MG, sr Scharfschützen, lr schwer, ex Explosiv, me Nahkampf, am Munition, at Aufsatz", CATEGORIES)),
            ("kind", en("Waffe, Bauteil oder Sonstiges", &["weapon", "component", "other"])),
            ("weapon", s("Nur Teile dieser Waffe, z. B. w_ar_carbinerifle")),
            (
                "resourceId",
                int("Nur diese Resource (aus list_resources)", 1, i64::MAX),
            ),
            ("order",en("Sortierung",&["name","index","textures"])),
            ("onlyWithIssues", bool_("Nur Teile mit Problemen")),
        ];
        v.extend(paging_props());
        v
    };
    vec![
        // ---- application / diagnostics
        def("get_application_info", "Anwendungsinfo", Read, true, false, "Version, Datenordner, Berechtigungsstufe und ob ein Projekt geöffnet ist.", none(), t_app_info),
        def("get_capabilities", "Fähigkeiten", Read, true, false, "Freigegebene Werkzeuge, Berechtigungsstufe, erlaubte Ordner und welche Funktionen (noch) nicht implementiert sind.", none(), t_capabilities),
        def("get_supported_formats", "Unterstützte Formate", Read, true, false, "Lesbare/schreibbare GTA-Dateiformate, Texturformate, Bildformate.", none(), t_formats),
        def("diagnose_connection", "Verbindung prüfen", Read, true, false, "Prüft Server, Sitzung, Projekt, laufende Aufgaben und HTTP-Konfiguration.", none(), t_diagnose),
        def("get_logs", "Protokoll lesen", Read, true, false, "Letzte Zeilen der Anwendungs- und MCP-Protokolle.", obj(props(vec![("lines", int("Anzahl Zeilen (Standard 100)", 1, 1000)), ("contains", s("Nur Zeilen mit diesem Text, z. B. ERROR"))]), &[]), t_logs),
        // ---- projects
        def("list_projects", "Projekte auflisten", Read, true, false, "Geöffnetes Projekt, zuletzt verwendete Projekte und Projekte im Projektordner.", none(), t_list_projects),
        def("get_project", "Projekt", Read, true, false, "Kennzahlen des geöffneten Projekts (Dateien, Teile, Probleme je Schwere, Größe).", none(), t_get_project),
        def("get_project_stats", "Projektstatistik", Read, true, false, "Projektkennzahlen plus Texturformate, Problemgruppen und Resources.", none(), t_project_stats),
        def("create_project", "Projekt erstellen", Edit, false, false, "Neues leeres Projekt anlegen und öffnen.", obj(props(vec![("name", s("Projektname")), ("parentDir", s("Übergeordneter Ordner (Standard: Projektordner)"))]), &["name"]), t_create_project),
        def("open_project", "Projekt öffnen", Edit, false, false, "Projekt öffnen (Ordner oder project.json). Wechselt auch das Projekt in der Desktop-App, wenn der Server dort läuft.", obj(props(vec![("path", s("Projektordner"))]), &["path"]), t_open_project),
        def("close_project", "Projekt schließen", Edit, false, false, "Geöffnetes Projekt schließen.", none(), t_close_project),
        def("get_project_settings", "Einstellungen lesen", Read, true, false, "Anwendungseinstellungen (ohne geheime Werte).", none(), t_get_settings),
        def("update_project_settings", "Einstellungen ändern", Edit, false, false, "Analyse- und Arbeitseinstellungen ändern. MCP-Berechtigungen sind ausgenommen.", obj(props(vec![
            ("maxTextureSize", int("Ab dieser Kantenlänge gilt eine Textur als zu groß", 256, 16384)),
            ("workerThreads", int("Arbeits-Threads, 0 = automatisch", 0, 64)),
            ("watchSources", bool_("Quellordner überwachen")),
            ("autoBackupHours", int("Automatische Datenbanksicherung nach Stunden", 0, 720)),
            ("backupsToKeep", int("Aufzubewahrende Sicherungen", 1, 500)),
            ("language", en("Sprache", &["system", "de", "en"])),
        ]), &[]), t_update_settings),
        def("list_backups", "Sicherungen auflisten", Read, true, false, "Datenbanksicherungen des Projekts.", none(), t_list_backups),
        def("create_backup", "Sicherung erstellen", Edit, false, false, "Sicherung der Projektdatenbank anlegen.", none(), t_create_backup),
        def("preview_restore_backup", "Wiederherstellung planen", Read, true, false, "Plan zum Wiederherstellen einer Datenbanksicherung (destruktiv; Ausführung mit apply_plan und Erweitertem Zugriff).", obj(props(vec![("fileName", s("Dateiname aus list_backups"))]), &["fileName"]), t_preview_restore),
        // ---- game & archives
        def("get_game_status", "GTA V", Read, true, false, "Lokale GTA-V-Installation, Freischaltung der Spielarchive, Mod-Loader und FiveM-mods-Ordner.", none(), t_game_status),
        def("list_game_weapons", "Waffen im Spiel", Read, true, false, "Alle Waffen der installierten GTA-V-Version mit ihren Modellen.", obj(props(vec![("search", s("Teil des Namens")), ("category", en("Waffenart", CATEGORIES))].into_iter().chain(paging_props()).collect()), &[]), t_game_weapons),
        def("copy_game_weapons", "Spielwaffen kopieren", Edit, false, false, "Originalmodelle und Texturen aus dem Spiel in das Projekt kopieren, um darauf Skins zu gestalten. Das Spiel bleibt unverändert.", obj(props([("models", arr("Modelle aus list_game_weapons", s("Modell"), 500))].into_iter().chain(wait_props()).collect()), &["models"]), t_copy_game_weapons),
        def("list_rpf", "RPF anzeigen", Read, true, false, "Inhalt eines Ordners in einem RPF-Archiv. Verschachtelte Archive wie Ordner angeben, z. B. x64/models/cdimages/weapons.rpf.", obj(props(vec![("archive", s("Pfad der .rpf")), ("folder", s("Ordner im Archiv, leer = oberste Ebene"))].into_iter().chain(paging_props()).collect()), &["archive"]), t_list_rpf),
        def("search_rpf", "RPF durchsuchen", Read, true, false, "Dateien nach Namen suchen, auch in verschachtelten Archiven.", obj(props(vec![("archive", s("Pfad der .rpf")), ("search", s("Teil des Dateinamens"))].into_iter().chain(paging_props()).collect()), &["archive", "search"]), t_search_rpf),
        def("extract_rpf", "RPF entpacken", Edit, false, false, "Dateien und Ordner aus einem Archiv in einen Ordner kopieren (überschreibt nichts).", obj(props([("archive", s("Pfad der .rpf")), ("paths", arr("Pfade im Archiv", s("Pfad"), 5000)), ("outputDir", s("Zielordner"))].into_iter().chain(wait_props()).collect()), &["archive", "paths", "outputDir"]), t_extract_rpf),
        def("create_rpf", "RPF erstellen", Edit, false, false, "Neues leeres RPF-Archiv anlegen.", obj(props(vec![("archive", s("Pfad der neuen .rpf"))]), &["archive"]), t_create_rpf),
        def("preview_rpf_change", "RPF-Änderung planen", Read, true, false, "Dateien hinzufügen, ersetzen, löschen, umbenennen oder Ordner anlegen. Archive des Spiels werden nie direkt geändert, sondern als Kopie im Ordner mods.", obj(json!({
            "archive": s("Pfad der .rpf"),
            "action": described("Angaben je Art: add folder+files, replace path+file, delete paths, rename path+name, newFolder path", json!({
                "op": en("Art", &["add", "replace", "delete", "rename", "newFolder"]),
                "folder": s("Zielordner im Archiv, leer = oberste Ebene"), "files": arr("Dateien oder Ordner auf der Festplatte", s("Pfad"), 5000),
                "path": s("Pfad im Archiv"), "file": s("Neue Datei"), "paths": arr("Pfade im Archiv", s("Pfad"), 5000), "name": s("Neuer Name"),
            }), &["op"]),
        }), &["archive", "action"]), t_preview_rpf),
        def("apply_rpf_change", "RPF ändern", Edit, false, true, "Führt einen Plan aus preview_rpf_change aus (Sicherung, Rückgängig möglich).", apply_props(), t_apply_rpf),
        // ---- merger
        def("scan_merge_sources", "Quellen einlesen", Edit, false, false, "Waffen-Mods einlesen und vergleichen: Ordner, Resources, .rpf, .zip, .oiv, einzelne Dateien. Liefert scanId, Dateien und Konflikte (mehrere Quellen für dieselbe Datei).", obj(props([("sources", arr("Quellen; bei Konflikten gewinnt die letzte", s("Pfad"), 200))].into_iter().chain(wait_props()).collect()), &["sources"]), t_scan_sources),
        def("preview_merge", "Zusammenführen planen", Read, true, false, "Plant das Ergebnis aus scan_merge_sources als FiveM-Resource, FiveM-Client-Mod, RPF oder für den Einzelspieler.", obj(json!({
            "scanId": s("id aus scan_merge_sources"),
            "picks": json!({ "type": "object", "properties": {}, "additionalProperties": true, "description": "Bei Konflikten: Dateischlüssel (key) → Nummer der Quelle" }),
            "skip": arr("Auszulassende Dateischlüssel", s("key"), 5000),
            "fillHi": bool_("Fehlende Nahansicht-Texturen (+hi) mitliefern (Standard true)"),
            "output": described("Ziel. resource: folder+name; fivemMod und rpf: path; game: Kopie im Ordner mods des Spiels", json!({
                "kind": en("Art", &["resource", "fivemMod", "rpf", "game"]), "folder": s("Ordner der Resource"), "name": s("Name der Resource"), "path": s("Pfad der .rpf"),
            }), &["kind"]),
        }), &["scanId", "output"]), t_preview_merge),
        def("merge_weapons", "Zusammenführen", Edit, false, true, "Führt einen Plan aus preview_merge aus (Sicherung, Rückgängig möglich).", apply_props(), t_apply_merge),
        // ---- weapons & resources
        def("export_resources_zip","Resource-ZIP",Edit,false,false,"Vollständig indexierte Resources als neues ZIP speichern, ohne Überschreiben.",obj(json!({"resources":arr("Resource-IDs",int("Resource",1,i64::MAX),256),"outputPath":s("Absoluter ZIP-Pfad")}),&["resources","outputPath"]),t_export_resources),
        def("resource_groups","Resource Explorer",Read,true,false,"Waffen und Kategorien mit Modell- und Texturzahlen, Größe und Problemfällen.",obj(props([("resourceId",int("Resource",1,i64::MAX))].into_iter().chain(paging_props()).collect()),&["resourceId"]),t_groups),
        def("list_weapons", "Waffen auflisten", Read, true, false, "Waffen und Bauteile des Projekts mit Filtern und Seiten (höchstens 200 je Aufruf).", obj(props(item_filter_props()), &[]), t_list_weapons),
        def("search_weapons", "Waffen suchen", Read, true, false, "Volltextsuche über Waffen (Modellname, Anzeigename).", obj(props(item_filter_props()), &["search"]), t_list_weapons),
        def("get_weapon", "Waffe", Read, true, false, "Details einer Waffe: Modelle, Texturdateien mit Formaten, Probleme.", obj(props(vec![item()]), &["itemId"]), t_get_weapon),
        def("annotate_weapon","Organisation",Edit,false,false,"Projektmetadaten mit aktueller Revision aus get_weapon speichern.",obj(props(vec![item(),("annotation",json!({"description":"Vollständige Projektmetadaten","type":"object","additionalProperties":false,"properties":json!({"revision":s("Revision"),"tags":arr("Tags",s("Tag"),32),"notes":s("Notizen"),"description":s("Beschreibung"),"favorite":bool_("Favorit")}),"required":["revision","tags","notes","description","favorite"]}))]),&["itemId","annotation"]),t_annotate),
        def("rename_weapon", "Anzeigename setzen", Edit, false, false, "Anzeigenamen einer Waffe im Projekt setzen (Dateinamen bleiben gleich).", obj(props(vec![item(), ("label", s("Neuer Anzeigename; leer = entfernen"))]), &["itemId"]), t_rename_weapon),
        def("import_weapons", "Waffen importieren", Edit, false, false, "Ordner oder Dateien ins Projekt einlesen und analysieren (die Dateien selbst werden nicht verändert). Archive vorher mit extract_rpf entpacken oder mit merge_weapons zu einer Resource machen.", obj(props([("paths", arr("Ordner oder Dateien", s("Pfad"), 100))].into_iter().chain(wait_props()).collect()), &["paths"]), t_import),
        def("list_resources", "Resources auflisten", Read, true, false, "Importierte Resources (Quellordner) mit Manifest, Dateien, Teilen, Größe.", none(), t_list_resources),
        def("get_resource", "Resource", Read, true, false, "Eine Resource mit Manifest und Kennzahlen.", obj(props(vec![("resourceId", int("ID aus list_resources", 1, i64::MAX))]), &["resourceId"]), t_get_resource),
        // ---- textures
        def("list_textures", "Texturen auflisten", Read, true, false, "Texturen aller YTDs mit Format, Größe, Mipmaps; filterbar nach Problemen.", obj(props(vec![
            ("search", s("Datei- oder Texturname")),
            ("format", s("Format, z. B. DXT1, BC7, A8R8G8B8")),
            ("problem", en("Problemfilter", &["oversized", "uncompressed", "nomips", "npot"])),
            ("minEdge", int("Nur Texturen ab dieser Kantenlänge", 1, 16384)),
        ].into_iter().chain(paging_props()).collect()), &[]), t_list_textures),
        def("get_texture", "Texturdatei", Read, true, false, "Eine Texturdatei (YTD) mit allen enthaltenen Texturen.", obj(props(vec![("fileId", int("fileId aus list_textures / get_weapon", 1, i64::MAX))]), &["fileId"]), t_get_texture),
        def("get_render_capabilities", "Vorschaufunktionen", Read, true, false, "Verfügbare Formate, Renderer und Grenzen.", obj(props(vec![]), &[]), t_render_capabilities),
        def("get_model_info", "Modelldaten", Read, true, false, "Drawables, LODs und Materialien eines Modells.", obj(props(model_preview_props().into_iter().take(2).collect()), &[]), t_model_info),
        def("list_model_materials", "Modellmaterialien", Read, true, false, "Materialien und Texturverweise pro Drawable.", obj(props(model_preview_props().into_iter().take(2).collect()), &[]), t_model_info),
        def("list_model_lods", "Modell-LODs", Read, true, false, "Verfügbare LOD-Stufen pro Drawable.", obj(props(model_preview_props().into_iter().take(2).collect()), &[]), t_model_info),
        def("get_model_preview", "Modellvorschau", Read, true, false, "Gerendertes PNG des Modells mit seinen Texturen und der Waffenfarbe des Spiels.", obj(props(model_preview_props()), &[]), t_model_render),
        def("render_weapon", "Waffe rendern", Read, true, false, "Rendert eine Waffe mit Kamera und optionalem Skin (YTD).", obj(props(model_preview_props()), &[]), t_model_render),
        def("render_skin", "Skin rendern", Read, true, false, "Rendert eine Waffe mit einer bestimmten YTD.", obj(props(model_preview_props()), &["variantFileId"]), t_render_skin),
        def("batch_thumbnails","Vorschaubilder erstellen",Edit,false,false,"PNG für Auswahl vorbereiten oder in vorhandenen Ordner exportieren. Keine Überschreibungen.",obj(props([vec![("projectId",s("Projekt-ID")),("itemIds",arr("Auswahl",int("Item",1,i64::MAX),500)),("mode",en("Typ",&["auto","model","texture"])),("variants",bool_("Alle Texturdateien")),("outputDir",s("Absoluter Ausgabeordner"))],wait_props()].concat()),&["projectId","itemIds"]),t_batch_thumbnails),
        def("set_cover","Titelbild",Edit,false,false,"PNG/JPEG als Titelbild setzen oder mit clear entfernen.",obj(props(vec![item(),("projectId",s("Projekt-ID")),("revision",s("Revision des Items")),("path",s("Bildpfad")),("clear",bool_("Zurücksetzen"))]),&["projectId","itemId","revision"]),t_set_cover),
        def("get_weapon_thumbnail", "Waffenvorschaubild", Read, true, false, "Liefert ein zwischengespeichertes Vorschau-PNG.", obj(props(vec![item(), ("variantFileId", int("YTD-Datei-ID", 1, i64::MAX)), ("mode", en("Vorschaubildtyp", &["auto", "model", "texture"]))]), &["itemId"]), t_thumbnail),
        def("compare_textures", "Texturen vergleichen", Read, true, false, "Gibt zwei YTD-Texturen als PNG zur visuellen Prüfung aus.", obj(props(vec![
            ("leftFileId", int("Linke YTD-Datei-ID", 1, i64::MAX)), ("rightFileId", int("Rechte YTD-Datei-ID", 1, i64::MAX)),
            ("leftTextureIndex", int("Linker Texturindex", 0, 4095)), ("rightTextureIndex", int("Rechter Texturindex", 0, 4095)),
            ("mip", int("Mip-Stufe", 0, 15)), ("channel", en("Farbkanal", &["rgba", "rgb", "alpha", "red", "green", "blue"])),
        ]), &["leftFileId", "rightFileId"]), t_compare_textures),
        def("get_texture_preview", "Texturvorschau", Read, true, false, "PNG-Vorschau einer Textur (als Bild).", obj(props(vec![
            ("mip", int("Mip-Stufe", 0, 15)), ("channel", en("Farbkanal", &["rgba", "rgb", "alpha", "red", "green", "blue"])),
            ("fileId", int("fileId der YTD", 1, i64::MAX)),
            ("path", s("Alternativ: Pfad einer YTD")),
            ("textureIndex", int("Textur in der Datei (Standard 0)", 0, 1023)),
            ("maxEdge", int("Größte Kante der Vorschau (Standard 512)", 16, 2048)),
        ]), &[]), t_preview),
        def("export_texture", "Textur exportieren", Edit, false, false, "Eine Textur als PNG oder DDS speichern (überschreibt nichts).", obj(props(vec![
            ("fileId", int("fileId der YTD", 1, i64::MAX)),
            ("textureIndex", int("Textur in der Datei (Standard 0)", 0, 1023)),
            ("outputPath", s("Zieldatei .png oder .dds")),
        ]), &["fileId", "outputPath"]), t_export_texture),
        def("convert_image_to_ytd", "Bild zu YTD", Edit, false, false, "Ein Bild in eine YTD umwandeln (Kompression nach Profil, Mipmaps).", obj(props([
            ("file", s("Bilddatei")), ("outputDir", s("Zielordner")),
            ("profile", en("Qualität (BC7, 4096) / Ausgewogen (DXT1/5, 2048) / Klein (1024)", &["quality", "balanced", "small"])),
            ("maxEdge", int("Größte Kante", 16, 8192)),
        ].into_iter().chain(wait_props()).collect()), &["file", "outputDir"]), t_convert),
        def("batch_convert_textures", "Bilder zu YTD (Stapel)", Edit, false, false, "Mehrere Bilder in YTDs umwandeln.", obj(props([
            ("files", arr("Bilddateien", s("Pfad"), 1000)), ("outputDir", s("Zielordner")),
            ("profile", en("Kompressionsprofil", &["quality", "balanced", "small"])),
            ("maxEdge", int("Größte Kante", 16, 8192)),
        ].into_iter().chain(wait_props()).collect()), &["files", "outputDir"]), t_convert),
        // ---- skins
        def("preview_skin", "Skin planen", Read, true, false, "Setzt ein Bild (z. B. stagedFile aus design_weapon) oder eine YTD als Textur einer Waffendatei. Die Nahansicht (+hi) wird mitgeändert. neutralTint macht die Farbpalette weiß, damit der Skin in seinen eigenen Farben erscheint.", obj(props(vec![
            ("fileId", int("YTD-Datei-ID", 1, i64::MAX)), ("textureIndex", int("Textur in der Datei (Standard 0)", 0, 1023)),
            ("file", s("Bild (png, jpg, tga, bmp, webp, dds) oder .ytd")), ("neutralTint", bool_("Waffenfarbe des Spiels neutralisieren")),
        ]), &["fileId"]), t_preview_skin),
        def("apply_skin", "Skin übernehmen", Edit, false, true, "Führt einen Plan aus preview_skin aus (Sicherung, Rückgängig möglich).", apply_props(), t_apply_skin),
        // ---- issues & fixes
        def("validate_project", "Projekt analysieren", Edit, false, false, "Fehleranalyse neu ausführen.", obj(props(wait_props()), &[]), t_validate),
        def("get_errors", "Probleme auflisten", Read, true, false, "Gefundene Probleme mit Filtern (Schwere 0 kritisch … 4 Hinweis, Code) und Gruppenübersicht.", obj(props(vec![("severity", int("0 kritisch, 1 Fehler, 2 Warnung, 3 Optimierung, 4 Hinweis", 0, 4)), ("code", s("Problemcode, z. B. MISSING_MIPMAPS"))].into_iter().chain(paging_props()).collect()), &[]), t_get_errors),
        def("get_error_details", "Problemdetails", Read, true, false, "Ein Problem mit betroffenen Dateien und Waffe.", obj(props(vec![("issueId", int("id aus get_errors", 1, i64::MAX))]), &["issueId"]), t_error_details),
        def("find_duplicates", "Duplikate finden", Read, true, false, "Byte-identische Modelle/Texturen im Projekt.", obj(props(vec![("ext", en("Nur diese Dateiart", &["ydr", "ytd"]))].into_iter().chain(paging_props()).collect()), &[]), t_duplicates),
        def("preview_fixes", "Korrekturen planen", Read, true, false, "Plan der automatischen Korrekturen: safe = nur verlustfrei (Mipmaps), standard = + Kompression/Zweierpotenz, maximum = + Verkleinern.", obj(props(vec![("level", en("Stufe", &["safe", "standard", "maximum"]))]), &[]), t_preview_fixes),
        def("preview_optimization", "Optimierung planen", Read, true, false, "Wie preview_fixes mit Stufe safe. Für weitere Änderungen die gewünschte Stufe bei preview_fixes angeben.", none(), t_preview_optimization),
        def("compare_fix_preview", "Vorher/Nachher", Read, true, false, "Bilder einer Textur vor und nach der geplanten Korrektur plus PSNR.", obj(props(vec![
            ("planId", s("planId aus preview_fixes")),
            ("fileId", int("Datei im Plan", 1, i64::MAX)),
            ("actionIndex", int("Alternativ: Position im Plan", 0, 1_000_000)),
            ("textureIndex", int("Textur innerhalb der Aktion", 0, 1023)),
            ("maxEdge", int("Vorschaugröße (Standard 512)", 16, 2048)),
        ]), &["planId"]), t_compare_fix),
        def("fix_errors", "Korrekturen ausführen", Edit, false, true, "Führt einen Korrekturplan aus (Sicherung, erneute Analyse, Rückgängig möglich). Verlustbehaftete Pläne brauchen Erweiterten Zugriff.", apply_props(), t_fix_errors),
        def("optimize_project", "Optimierung ausführen", Edit, false, true, "Führt einen Plan aus preview_optimization aus.", apply_props(), t_fix_errors),
        layer_tools::read_tool(), layer_tools::save_tool(), design_tool::tool(),
        def("streaming_report","Streaming",Edit,false,false,"Geschätzter Speicher, LODs, Duplikate, 15 größte Einträge. Optional vollständiger JSON-Export.",obj(props([("projectId",s("Projekt-ID")),("resourceId",int("Resource",1,i64::MAX)),("outputPath",s("Neuer JSON-Pfad"))].into_iter().chain(wait_props()).collect()),&["projectId","resourceId"]),t_stream),
        def("get_build_report", "Build-Bericht", Read, true, false, "Bericht über Projekt, Quellen, Texturformate, Waffenarten und Probleme.", none(), t_build_report),
        def("export_build_report", "Bericht exportieren", Edit, false, false, "Bericht als .html, .json oder .csv speichern.", obj(props(vec![("outputPath", s("Zieldatei"))]), &["outputPath"]), t_export_report),
        // ---- jobs
        def("list_jobs", "Aufgaben", Read, true, false, "Laufende und letzte Hintergrundaufgaben.", none(), t_list_jobs),
        def("get_job_status", "Aufgabenstatus", Read, true, false, "Status, Fortschritt, Fehler und Ergebnis einer Aufgabe.", obj(props(vec![("jobId", int("jobId", 1, i64::MAX)), ("includeResult", bool_("Ergebnis mitliefern (Standard true)"))]), &["jobId"]), t_job_status),
        def("get_job_result", "Aufgabenergebnis", Read, true, false, "Ergebnis einer abgeschlossenen Aufgabe.", obj(props(vec![("jobId", int("jobId", 1, i64::MAX))]), &["jobId"]), t_job_status),
        def("wait_for_job", "Auf Aufgabe warten", Read, true, false, "Wartet mit Fortschrittsmeldungen auf das Ende einer Aufgabe.", obj(props(vec![("jobId", int("jobId", 1, i64::MAX)), ("timeoutSeconds", int("Maximale Wartezeit (Standard 300)", 1, 3600))]), &["jobId"]), t_wait_job),
        def("cancel_job", "Aufgabe abbrechen", Edit, false, false, "Bricht eine laufende Aufgabe ab; begonnene Änderungen werden zurückgerollt.", obj(props(vec![("jobId", int("jobId", 1, i64::MAX))]), &["jobId"]), t_cancel_job),
        // ---- history
        def("get_change_history", "Änderungsverlauf", Read, true, false, "Rückgängig machbare Änderungen: Skins, Korrekturen, Zusammenführungen und RPF-Archive.", none(), t_history),
        def("preview_undo", "Rückgängig planen", Read, true, false, "Plan zum Rückgängigmachen einer Änderung aus get_change_history.", obj(props(vec![("backupDir", s("backupDir (bei archives: id) aus get_change_history"))]), &["backupDir"]), t_preview_undo),
        def("undo_operation", "Rückgängig machen", Edit, false, false, "Führt einen Plan aus preview_undo aus.", apply_props(), t_undo),
        def("apply_plan", "Plan ausführen", Edit, false, true, "Führt einen beliebigen bestätigten Plan aus (planId + confirmationToken). Destruktive Pläne brauchen Erweiterten Zugriff.", apply_props(), t_apply_plan),
    ]
    .into_iter()
    .chain([def("safe_sync","Safe Sync",McpPermission::Full,true,false,
        "Ohne linkId Verknüpfungen lesen. status prüft die Integrität, probe plant einen Kompatibilitätstest und stage plant den Upload neben die Resource. Änderungen nur nach apply_plan. Aktivierung separat beim Serverstart.",
        obj(json!({"linkId":s("Verknüpfung"),"action":en("Aktion",&["status","probe","stage"])}),&[]),
        |ctx,a|{
          let e=&ctx.server.engine;
          let Some(id)=a_str(a,"linkId") else{return ok(e.sync_links().map_err(err)?)};
          let project=e.current().map_err(err)?;
          let link=weapon_core::sync::find(&project.root,id).map_err(err)?;
          let action=a_str(a,"action").unwrap_or("status");
          let probe=action=="probe";
          let report=if probe{None}else{Some(weapon_core::deploy::plan(&link,&[],&weapon_core::jobs::JobCtx::detached())?)};
          if action=="status"{return ok(report)}
          let digest=report.as_ref().map(|p|p.digest.clone()).unwrap_or_default();
          plan_reply(ctx,"safe_sync",true,PlanPayload::SafeSync(project.root.display().to_string(),id.into(),digest,probe),json!({"action":action,"target":link.remote,"plan":report}),&[],"apply_plan")
        })])
    .map(|mut t| {
        // restoring a backup is the only full-only preview consumer; all apply tools check per plan
        if t.name == "preview_restore_backup" {
            t.level = Full;
        }
        t
    })
    .collect()
}
