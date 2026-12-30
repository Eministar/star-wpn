//! Project validation. Rules run as SQL over the index (fast, no file I/O)
//! and replace the `issues` table atomically.
//!
//! Each issue carries a stable `code`, JSON `params` (for localisation in the
//! UI), an English message and a concrete suggestion.

use crate::db;
use crate::error::Result;
use crate::jobs::JobCtx;
use crate::project::Project;
use rusqlite::{params, Connection, Transaction};
use serde::Serialize;
use serde_json::{json, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[repr(u8)]
pub enum Severity {
    Critical = 0,
    Error = 1,
    Warning = 2,
    Optimization = 3,
    Info = 4,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueRow {
    pub id: i64,
    pub severity: i64,
    pub code: String,
    pub params: Value,
    pub message: String,
    pub suggestion: String,
    pub item_id: Option<i64>,
    pub file_ids: Vec<i64>,
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ValidationSummary {
    pub counts: [i64; 5],
    pub total: i64,
    pub duration_ms: u128,
}

#[derive(Debug, Clone)]
pub struct ValidationOptions {
    pub max_texture_size: u32,
}

impl Default for ValidationOptions {
    fn default() -> Self {
        Self {
            max_texture_size: 2048,
        }
    }
}

struct Sink<'a> {
    tx: &'a Transaction<'a>,
    counts: [i64; 5],
}

impl Sink<'_> {
    #[allow(clippy::too_many_arguments)]
    fn add(
        &mut self,
        sev: Severity,
        code: &str,
        params: Value,
        message: String,
        suggestion: &str,
        item_id: Option<i64>,
        file_ids: &[i64],
    ) -> Result<()> {
        self.tx.execute(
            "INSERT INTO issues(severity, code, params, message, suggestion, item_id, file_ids) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![sev as i64, code, params.to_string(), message, suggestion, item_id, json!(file_ids).to_string()],
        )?;
        self.counts[sev as usize] += 1;
        Ok(())
    }
}

fn ids(csv: Option<String>) -> Vec<i64> {
    csv.unwrap_or_default()
        .split(',')
        .filter_map(|s| s.parse().ok())
        .collect()
}

pub fn validate_project(
    project: &Project,
    opts: &ValidationOptions,
    ctx: &JobCtx,
) -> Result<ValidationSummary> {
    let started = std::time::Instant::now();
    let mut conn = project.conn()?;
    let summary = run(&mut conn, opts, ctx)?;
    db::set_meta(&conn, "last_validation", &chrono::Utc::now().to_rfc3339())?;
    Ok(ValidationSummary {
        duration_ms: started.elapsed().as_millis(),
        ..summary
    })
}

const RULES: usize = 9;

pub fn run(
    conn: &mut Connection,
    opts: &ValidationOptions,
    ctx: &JobCtx,
) -> Result<ValidationSummary> {
    let tx = conn.transaction()?;
    tx.execute("DELETE FROM issues", [])?;
    let mut s = Sink {
        tx: &tx,
        counts: [0; 5],
    };
    let mut step = 0u64;
    let mut next = |ctx: &JobCtx| -> Result<()> {
        step += 1;
        ctx.check()?;
        ctx.progress("validate", step, RULES as u64);
        Ok(())
    };

    // 1. Damaged / unreadable resources
    next(ctx)?;
    {
        let mut st =
            tx.prepare("SELECT id, file_name, parse_error, item_id FROM files WHERE parse_ok = 0")?;
        let rows: Vec<(i64, String, String, Option<i64>)> = st
            .query_map([], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    r.get(3)?,
                ))
            })?
            .collect::<Result<_, _>>()?;
        for (id, name, err, item) in rows {
            let escrow = err.contains("not an RSC7");
            s.add(
                Severity::Critical,
                if escrow { "UNREADABLE_RESOURCE" } else { "DAMAGED_FILE" },
                json!({ "file": name, "error": err }),
                format!("{name} cannot be read: {err}"),
                if escrow {
                    "The file is not a valid RSC7 resource. Re-export it from the original source. Encrypted (asset escrow) files are not supported and cannot be edited."
                } else {
                    "The file is damaged. Restore it from the original source or re-export it with CodeWalker/Sollumz."
                },
                item,
                &[id],
            )?;
        }
    }

    // 2. Models without any texture dictionary of their own
    next(ctx)?;
    {
        let mut st = tx.prepare(
            "SELECT i.id, i.name, GROUP_CONCAT(f.id) FROM items i JOIN files f ON f.item_id = i.id
             WHERE i.has_model = 1 AND i.texture_count = 0 GROUP BY i.id",
        )?;
        let rows: Vec<(i64, String, Option<String>)> = st
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<_, _>>()?;
        for (item, name, files) in rows {
            s.add(
                Severity::Info,
                "MISSING_TEXTURES",
                json!({ "item": name }),
                format!("{name} has a model but no .ytd in this resource"),
                "Fine when the game already ships the textures or they are embedded in the model. Otherwise add the matching .ytd.",
                Some(item),
                &ids(files),
            )?;
        }
    }

    // 3. Only one of the two texture dictionaries that the game swaps by distance.
    //    Magazines and attachments ship without a close-up one, so that is fine for them.
    next(ctx)?;
    {
        let mut st = tx.prepare(
            "SELECT i.id, i.name, GROUP_CONCAT(f.id), MAX(f.hi) FROM items i
             JOIN files f ON f.item_id = i.id AND f.role = 'texture'
             GROUP BY i.id HAVING MIN(f.hi) = MAX(f.hi) AND (i.kind = 'weapon' OR MAX(f.hi))",
        )?;
        let rows: Vec<(i64, String, Option<String>, bool)> = st
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<Result<_, _>>()?;
        for (item, name, files, only_hi) in rows {
            let missing = format!("{name}{}.ytd", if only_hi { "" } else { "+hi" });
            s.add(
                if only_hi { Severity::Warning } else { Severity::Info },
                if only_hi { "MISSING_BASE_YTD" } else { "MISSING_HI_YTD" },
                json!({ "item": name, "file": missing }),
                format!("{name}: {missing} is not part of this resource"),
                "The game swaps between both files depending on the distance. If the original game has the missing one, the old texture shows up again at that distance.",
                Some(item),
                &ids(files),
            )?;
        }
    }

    // 4. Same file name more than once within a resource (different folders)
    next(ctx)?;
    {
        let mut st = tx.prepare(
            "SELECT f.item_id, LOWER(f.file_name), COUNT(*), GROUP_CONCAT(f.id) FROM files f
             WHERE f.item_id IS NOT NULL GROUP BY f.source_id, LOWER(f.file_name) HAVING COUNT(*) > 1",
        )?;
        let rows: Vec<(i64, String, i64, Option<String>)> = st
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<Result<_, _>>()?;
        for (item, name, n, files) in rows {
            s.add(
                Severity::Error,
                "DUPLICATE_NAME",
                json!({ "file": name, "count": n }),
                format!("{name} exists {n} times in the same resource"),
                "The game can only use one of them. Keep the file you want and remove the others.",
                Some(item),
                &ids(files),
            )?;
        }
    }

    // 5. Stream name collisions between resources
    next(ctx)?;
    {
        let mut st = tx.prepare(
            "SELECT LOWER(file_name), COUNT(DISTINCT source_id), GROUP_CONCAT(id)
             FROM files WHERE in_stream = 1 AND ext IN ('ydr','ytd')
             GROUP BY LOWER(file_name) HAVING COUNT(DISTINCT source_id) > 1",
        )?;
        let rows: Vec<(String, i64, Option<String>)> = st
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<_, _>>()?;
        for (name, n, files) in rows {
            s.add(
                Severity::Error,
                "RESOURCE_CONFLICT",
                json!({ "file": name, "count": n }),
                format!("{name} is streamed by {n} resources; only one of them will be used"),
                "Merge both resources with the Merger and pick the version you want, or remove one file.",
                None,
                &ids(files),
            )?;
        }
    }

    // 6. Identical files (same content hash)
    next(ctx)?;
    {
        let mut st = tx.prepare(
            "SELECT hash, COUNT(*), SUM(size), GROUP_CONCAT(id), MIN(file_name) FROM files
             WHERE hash IS NOT NULL AND ext IN ('ydr','ytd')
             GROUP BY hash HAVING COUNT(*) > 1",
        )?;
        let rows: Vec<(String, i64, i64, Option<String>, String)> = st
            .query_map([], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })?
            .collect::<Result<_, _>>()?;
        for (_h, n, bytes, files, first) in rows {
            let file_ids = ids(files);
            let wasted = bytes - bytes / n;
            s.add(
                Severity::Optimization,
                "DUPLICATE_FILE",
                json!({ "file": first, "count": n, "bytes": wasted }),
                format!("{n} files are byte-identical to {first} ({} MB redundant)", wasted / 1_048_576),
                "Identical textures can usually be shared; identical files under different names are often accidental copies.",
                None,
                &file_ids,
            )?;
        }
    }

    // 7. Unexpected resource versions
    next(ctx)?;
    {
        let mut st = tx.prepare(
            "SELECT id, file_name, ext, rsc_version, item_id FROM files WHERE parse_ok = 1 AND
             ((ext = 'ytd' AND rsc_version != 13) OR (ext = 'ydr' AND rsc_version != 165))",
        )?;
        let rows: Vec<(i64, String, String, i64, Option<i64>)> = st
            .query_map([], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })?
            .collect::<Result<_, _>>()?;
        for (id, name, ext, v, item) in rows {
            let expected = if ext == "ytd" { 13 } else { 165 };
            s.add(
                Severity::Warning,
                "UNEXPECTED_VERSION",
                json!({ "file": name, "version": v, "expected": expected }),
                format!("{name} has resource version {v}, expected {expected}"),
                "The file may come from another game version or a different platform. Re-export it for GTA V PC (legacy).",
                item,
                &[id],
            )?;
        }
    }

    // 8. Texture quality / size checks
    next(ctx)?;
    {
        let max = opts.max_texture_size as i64;
        let mut st = tx.prepare(
            "SELECT f.id, f.file_name, f.item_id, t.name, t.width, t.height, t.format, t.compressed, t.levels
             FROM ytd_textures t JOIN files f ON f.id = t.file_id",
        )?;
        type Row = (
            i64,
            String,
            Option<i64>,
            String,
            i64,
            i64,
            String,
            bool,
            i64,
        );
        let rows: Vec<Row> = st
            .query_map([], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                    r.get(8)?,
                ))
            })?
            .collect::<Result<_, _>>()?;
        for (fid, file, item, name, w, h, fmt, compressed, levels) in rows {
            let p = json!({ "file": file, "texture": name, "width": w, "height": h, "format": fmt, "levels": levels, "max": max });
            // Tint palettes are lookup tables: mipmaps or compression would mix their colours.
            let palette = name.to_ascii_lowercase().ends_with("_dpal");
            let pot = |v: i64| v > 0 && (v & (v - 1)) == 0;
            if compressed && w >= 4 && h >= 4 && (w % 4 != 0 || h % 4 != 0) {
                s.add(Severity::Error, "INVALID_DIMENSIONS", p.clone(),
                    format!("{file}/{name}: {w}x{h} is not a multiple of 4, required for block compression"),
                    "Resize the texture to a multiple of 4 (ideally a power of two) and re-compress it.", item, &[fid])?;
            } else if !pot(w) || !pot(h) {
                s.add(Severity::Warning, "NPOT_TEXTURE", p.clone(),
                    format!("{file}/{name}: {w}x{h} is not a power of two"),
                    "Use power-of-two dimensions (e.g. 512, 1024, 2048) to avoid mip and streaming artefacts.", item, &[fid])?;
            }
            if !palette && levels <= 1 && w.max(h) > 4 {
                s.add(Severity::Warning, "MISSING_MIPMAPS", p.clone(),
                    format!("{file}/{name} has no mipmaps"),
                    "Generate mipmaps. Without them textures flicker at distance and use more streaming memory.", item, &[fid])?;
            }
            if w.max(h) > max {
                s.add(Severity::Optimization, "OVERSIZED_TEXTURE", p.clone(),
                    format!("{file}/{name} is {w}x{h}, larger than the configured limit of {max}"),
                    "Downscale the texture; weapons rarely benefit from more than 2048 px and large textures cause texture loss on servers.", item, &[fid])?;
            }
            if !palette && !compressed && w.max(h) >= 256 {
                s.add(Severity::Optimization, "UNCOMPRESSED_TEXTURE", p,
                    format!("{file}/{name} is stored uncompressed ({fmt})"),
                    "Compress with DXT1 (no alpha), DXT5 (alpha) or BC7. Normal maps should use ATI2/BC5 or DXT5.", item, &[fid])?;
            }
        }
    }

    // Empty texture dictionaries
    {
        let mut st = tx.prepare(
            "SELECT f.id, f.file_name, f.item_id FROM files f WHERE f.ext = 'ytd' AND f.parse_ok = 1
             AND NOT EXISTS (SELECT 1 FROM ytd_textures t WHERE t.file_id = f.id)",
        )?;
        let rows: Vec<(i64, String, Option<i64>)> = st
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<_, _>>()?;
        for (id, name, item) in rows {
            s.add(
                Severity::Error,
                "EMPTY_YTD",
                json!({ "file": name }),
                format!("{name} contains no textures"),
                "Replace it with a texture dictionary that contains the diffuse texture.",
                item,
                &[id],
            )?;
        }
    }

    // 9. Manifest checks: data_file references and loose stream files
    next(ctx)?;
    {
        let mut st =
            tx.prepare("SELECT id, resource_name, manifest_kind, manifest_json FROM sources")?;
        let rows: Vec<(i64, String, String, Option<String>)> = st
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<Result<_, _>>()?;
        for (sid, name, kind, json_s) in rows {
            if kind == "none" {
                s.add(
                    Severity::Info,
                    "NO_MANIFEST",
                    json!({ "resource": name }),
                    format!("{name} has no fxmanifest.lua (loose folder import)"),
                    "This is fine for editing. The Merger writes a manifest for you.",
                    None,
                    &[],
                )?;
                continue;
            }
            if kind == "legacy" {
                s.add(
                    Severity::Info,
                    "LEGACY_MANIFEST",
                    json!({ "resource": name }),
                    format!("{name} uses the deprecated __resource.lua"),
                    "Replace it with fxmanifest.lua (fx_version 'cerulean', game 'gta5').",
                    None,
                    &[],
                )?;
            }
            let Some(m) = json_s
                .and_then(|j| serde_json::from_str::<gta_formats::fxmanifest::FxManifest>(&j).ok())
            else {
                continue;
            };
            let file_names: Vec<String> = {
                let mut q = tx.prepare("SELECT LOWER(rel_path) FROM files WHERE source_id = ?1")?;
                let r = q.query_map([sid], |r| r.get(0))?;
                r.collect::<Result<_, _>>()?
            };
            for df in &m.data_files {
                let p = df.path.replace('\\', "/").to_ascii_lowercase();
                let ext_known = [".meta", ".ydr", ".ytd"]
                    .iter()
                    .any(|e| p.ends_with(e));
                if ext_known && !p.contains('*') && !file_names.iter().any(|f| f == &p) {
                    s.add(Severity::Error, "MISSING_DEPENDENCY", json!({ "resource": name, "path": df.path, "kind": df.kind }),
                        format!("{name}: data_file '{}' references missing file {}", df.kind, df.path),
                        "Add the referenced file to the resource or remove the data_file line from fxmanifest.lua.", None, &[])?;
                }
            }
            let loose: Vec<i64> = {
                let mut q = tx.prepare("SELECT id FROM files WHERE source_id = ?1 AND in_stream = 0 AND ext IN ('ydr','ytd')")?;
                let r = q.query_map([sid], |r| r.get(0))?;
                r.collect::<Result<_, _>>()?
            };
            if !loose.is_empty() {
                s.add(Severity::Warning, "NOT_IN_STREAM", json!({ "resource": name, "count": loose.len() }),
                    format!("{name}: {} asset files are outside a 'stream' folder and will not be streamed", loose.len()),
                    "Move the files into the resource's stream/ folder.", None, &loose)?;
            }
        }
    }

    let counts = s.counts;
    tx.commit()?;
    Ok(ValidationSummary {
        counts,
        total: counts.iter().sum(),
        duration_ms: 0,
    })
}

pub(crate) const ISSUE_SELECT: &str =
    "SELECT id, severity, code, params, message, suggestion, item_id, file_ids FROM issues";

pub(crate) fn issue_row(r: &rusqlite::Row) -> rusqlite::Result<IssueRow> {
    let params: String = r.get(3)?;
    let files: String = r.get(7)?;
    Ok(IssueRow {
        id: r.get(0)?,
        severity: r.get(1)?,
        code: r.get(2)?,
        params: serde_json::from_str(&params).unwrap_or(Value::Null),
        message: r.get(4)?,
        suggestion: r.get(5)?,
        item_id: r.get(6)?,
        file_ids: serde_json::from_str(&files).unwrap_or_default(),
    })
}

pub fn issues_for_item(conn: &Connection, item_id: i64) -> Result<Vec<IssueRow>> {
    let mut st = conn.prepare(&format!(
        "{ISSUE_SELECT} WHERE item_id = ?1 ORDER BY severity, code"
    ))?;
    let r = st.query_map([item_id], issue_row)?;
    Ok(r.collect::<Result<_, _>>()?)
}

pub fn list_issues(
    conn: &Connection,
    severity: Option<i64>,
    code: Option<&str>,
    offset: i64,
    limit: i64,
) -> Result<crate::catalog::Page<IssueRow>> {
    let offset = offset.max(0);
    let limit = limit.clamp(1, 2000);
    let sev = severity.unwrap_or(-1);
    let code = code.unwrap_or("");
    let filter = "WHERE (?1 < 0 OR severity = ?1) AND (?2 = '' OR code = ?2)";
    let total: i64 = conn.query_row(
        &format!("SELECT COUNT(*) FROM issues {filter}"),
        params![sev, code],
        |r| r.get(0),
    )?;
    let mut st = conn.prepare(&format!(
        "{ISSUE_SELECT} {filter} ORDER BY severity, code, id LIMIT {limit} OFFSET {offset}"
    ))?;
    let rows = st
        .query_map(params![sev, code], issue_row)?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(crate::catalog::Page {
        total,
        offset,
        rows,
    })
}

/// Issue counts grouped by (severity, code), for the overview.
pub fn issue_groups(conn: &Connection) -> Result<Vec<(i64, String, i64)>> {
    let mut st = conn.prepare("SELECT severity, code, COUNT(*) FROM issues GROUP BY severity, code ORDER BY severity, 3 DESC")?;
    let r = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    Ok(r.collect::<Result<_, _>>()?)
}
