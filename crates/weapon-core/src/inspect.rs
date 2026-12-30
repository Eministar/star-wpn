//! Read-only detail queries used by the MCP server and the UI:
//! texture previews, duplicates, issue details.

use crate::catalog::{self, FileRow, Page};
use crate::error::{CoreError, Result};
use crate::validate::{self, IssueRow};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use std::path::Path;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TexturePreview {
    pub png: Vec<u8>,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub format: String,
    pub levels: u8,
    pub index: usize,
    pub texture_count: usize,
}

/// PNG preview of texture `index` of a YTD file.
pub fn texture_preview(path: &Path, index: usize, max_edge: u32) -> Result<TexturePreview> {
    texture_view(path, index, 0, "rgba", Some(max_edge))
}

pub fn texture_view(
    path: &Path,
    index: usize,
    mip: u8,
    channel: &str,
    max_edge: Option<u32>,
) -> Result<TexturePreview> {
    let dict = crate::preview::read_dictionary(path)?;
    let t = dict.textures.get(index).ok_or_else(|| {
        CoreError::NotFound(format!(
            "Textur {index} (die Datei hat {})",
            dict.textures.len()
        ))
    })?;
    let mut img = crate::preview::decode(t, mip, max_edge)?;
    let component = match channel {
        "rgba" | "rgb" => None,
        "red" => Some(0),
        "green" => Some(1),
        "blue" => Some(2),
        "alpha" => Some(3),
        _ => {
            return Err(CoreError::Invalid(format!(
                "Unbekannter Farbkanal: {channel}"
            )))
        }
    };
    if let Some(component) = component {
        for pixel in img.pixels_mut() {
            let value = pixel[component];
            pixel.0 = [value, value, value, 255];
        }
    } else if channel == "rgb" {
        for pixel in img.pixels_mut() {
            pixel[3] = 255;
        }
    }
    Ok(TexturePreview {
        png: texture_tools::png_bytes(&img).map_err(|e| CoreError::Invalid(e.to_string()))?,
        name: t.name.clone(),
        width: t.width as u32,
        height: t.height as u32,
        format: format!("{:?}", t.format),
        levels: t.levels,
        index,
        texture_count: dict.textures.len(),
    })
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateGroup {
    pub hash: String,
    pub ext: String,
    pub size: i64,
    pub files: Vec<DuplicateFile>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateFile {
    pub file_id: i64,
    pub item_id: Option<i64>,
    pub path: String,
}

/// Byte-identical files (models or textures) in the project, largest first.
pub fn find_duplicates(
    conn: &Connection,
    ext: Option<&str>,
    offset: i64,
    limit: i64,
) -> Result<Page<DuplicateGroup>> {
    let ext = ext.unwrap_or("").to_ascii_lowercase();
    let filter = "WHERE hash IS NOT NULL AND ext IN ('ydr','ytd') AND (?1 = '' OR ext = ?1)";
    let total: i64 = conn.query_row(
        &format!("SELECT COUNT(*) FROM (SELECT hash FROM files {filter} GROUP BY hash HAVING COUNT(*) > 1)"),
        [&ext],
        |r| r.get(0),
    )?;
    let mut st = conn.prepare(&format!(
        "SELECT hash, MIN(ext), MAX(size) FROM files {filter} GROUP BY hash HAVING COUNT(*) > 1 ORDER BY MAX(size) DESC, hash LIMIT ?2 OFFSET ?3"
    ))?;
    let groups: Vec<(String, String, i64)> = st
        .query_map(params![ext, limit.clamp(1, 500), offset.max(0)], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?
        .collect::<std::result::Result<_, _>>()?;
    let mut fs =
        conn.prepare("SELECT id, item_id, abs_path FROM files WHERE hash = ?1 ORDER BY abs_path")?;
    let mut rows = Vec::new();
    for (hash, ext, size) in groups {
        let files = fs
            .query_map([&hash], |r| {
                Ok(DuplicateFile {
                    file_id: r.get(0)?,
                    item_id: r.get(1)?,
                    path: r.get(2)?,
                })
            })?
            .collect::<std::result::Result<_, _>>()?;
        rows.push(DuplicateGroup {
            hash,
            ext,
            size,
            files,
        });
    }
    Ok(Page {
        total,
        offset,
        rows,
    })
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueDetail {
    pub issue: IssueRow,
    pub files: Vec<FileRow>,
    pub item: Option<catalog::ItemRow>,
}

pub fn issue_detail(conn: &Connection, id: i64) -> Result<IssueDetail> {
    let issue = conn
        .query_row(
            &format!("{} WHERE id = ?1", validate::ISSUE_SELECT),
            [id],
            validate::issue_row,
        )
        .optional()?
        .ok_or_else(|| CoreError::NotFound(format!("Problem {id}")))?;
    let files = issue
        .file_ids
        .iter()
        .filter_map(|f| catalog::get_file(conn, *f).ok())
        .collect();
    let item = issue
        .item_id
        .and_then(|i| catalog::get_item(conn, i).ok())
        .map(|d| d.item);
    Ok(IssueDetail { issue, files, item })
}
