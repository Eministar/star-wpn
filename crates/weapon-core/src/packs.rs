//! Open packs in a disposable index. Never run pack scripts or write to originals.
use crate::{import, jobs::JobCtx, CoreError, Engine, Result};
use gta_formats::naming;
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};

fn bad(e: impl std::fmt::Display) -> CoreError {
    CoreError::Invalid(e.to_string())
}
fn ext(p: &Path) -> String {
    p.extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}
pub fn supported(p: &Path) -> bool {
    p.is_dir() || (p.is_file() && (asset(p) || crate::expand::is_archive(p))) || archive_source(p).is_some()
}

// Explorer may expose a virtual ZIP folder with or without the .zip suffix.
// Never guess past an existing directory, or widen a subfolder to the whole ZIP.
fn archive_source(path: &Path) -> Option<(PathBuf, PathBuf)> {
    if path
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return None;
    }
    for parent in path.ancestors() {
        if parent.is_dir() {
            break;
        }
        let archive = if ext(parent) == "zip" {
            parent.to_owned()
        } else {
            if parent.exists() {
                break;
            }
            let mut name = parent.file_name()?.to_owned();
            name.push(".zip");
            parent.with_file_name(name)
        };
        if archive.is_file() {
            return Some((archive, path.strip_prefix(parent).ok()?.to_owned()));
        }
    }
    None
}
fn asset(p: &Path) -> bool {
    matches!(ext(p).as_str(), "ydr" | "ytd")
}
pub(crate) fn safe_path(s: &str) -> Result<PathBuf> {
    let s = s.replace('\\', "/");
    if s.len() > 512
        || s.split('/').any(|p| {
            let stem = p
                .split('.')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_uppercase();
            p.is_empty()
                || p.ends_with(['.', ' '])
                || p.chars().any(|c| c.is_control() || "<>:\"|?*".contains(c))
                || matches!(
                    stem.as_str(),
                    "CON" | "PRN" | "NUL" | "AUX" | "CONIN$" | "CONOUT$"
                )
                || ((stem.starts_with("COM") || stem.starts_with("LPT"))
                    && stem.chars().count() == 4)
        })
    {
        return Err(bad("Unsafe ZIP path"));
    }
    Ok(s.into())
}
/// `wanted` picks the entries by name; everything else in the ZIP is ignored.
pub(crate) fn unpack(
    path: &Path,
    scope: &Path,
    root: &Path,
    wanted: &dyn Fn(&Path) -> bool,
    ctx: &JobCtx,
) -> Result<Vec<PathBuf>> {
    let file = fs::File::open(path).map_err(|e| CoreError::io(path, e))?;
    let mut zip = zip::ZipArchive::new(file).map_err(bad)?;
    let total = zip.len();
    if total > 350_000 {
        return Err(bad("ZIP entry limit"));
    }
    let mut budget = 8u64 << 30;
    let mut seen = HashSet::new();
    let mut paths = Vec::new();
    for i in 0..total {
        ctx.check()?;
        if i % 64 == 0 {
            ctx.progress("ZIP", i as u64, total as u64)
        }
        let entry = zip.by_index(i).map_err(bad)?;
        let name = entry.name().map_err(bad)?;
        if entry.is_dir() || !wanted(Path::new(name.as_ref())) {
            continue;
        }
        let relative = safe_path(&name)?;
        if !relative.starts_with(scope) {
            continue;
        }
        if !entry.is_file()
            || entry.is_symlink()
            || entry.encrypted()
            || !seen.insert(relative.to_string_lossy().to_lowercase())
        {
            return Err(bad("ZIP contains an unsafe, encrypted or duplicate path"));
        }
        let size = entry.size();
        if size > 128 << 20 && asset(&relative) {
            return Err(bad("ZIP entry exceeds 128 MiB"));
        }
        budget = budget
            .checked_sub(size)
            .ok_or_else(|| bad("ZIP exceeds 8 GiB"))?;
        let dest = root.join(relative);
        let write = || -> std::io::Result<()> {
            fs::create_dir_all(dest.parent().unwrap())?;
            let mut out = fs::File::create_new(&dest)?;
            let n = std::io::copy(&mut entry.take(size + 1), &mut out)?;
            if n != size {
                return Err(std::io::ErrorKind::InvalidData.into());
            }
            out.flush()
        };
        write().map_err(|e| CoreError::io(&dest, e))?;
        paths.push(dest);
    }
    if paths.is_empty() {
        return Err(bad("No YDR/YTD assets in ZIP"));
    }
    Ok(paths)
}

// Permanent ZIP imports are isolated working copies. Keep each parent separate
// to avoid collisions between unrelated loose packs sharing the same slot/id.
pub(crate) fn inputs(
    paths: &[PathBuf],
    dd: &Path,
    keys: Option<std::sync::Arc<rage_rpf::GtaKeys>>,
    ctx: &JobCtx,
) -> Result<(Vec<PathBuf>, Vec<tempfile::TempDir>)> {
    let mut result = vec![];
    let mut dirs = vec![];
    for path in paths {
        let whole = path.is_file() && crate::expand::is_archive(path);
        let source = archive_source(path);
        if !whole && source.is_none() {
            result.push(path.clone());
            continue;
        }
        let base = dd.join("imports");
        fs::create_dir_all(&base).map_err(|e| CoreError::io(&base, e))?;
        let name = crate::fsutil::sanitize_file_name(
            path.file_stem().and_then(|s| s.to_str()).unwrap_or("zip"),
        );
        let dir = tempfile::Builder::new()
            .prefix(&format!("{}-", name.chars().take(40).collect::<String>()))
            .tempdir_in(&base)
            .map_err(|e| CoreError::io(&base, e))?;
        match source {
            Some((archive, scope)) if !whole => result.extend(unpack(&archive, &scope, dir.path(), &asset, ctx)?),
            _ => {
                let e = crate::expand::expand(std::slice::from_ref(path), dir.path(), keys.clone())?;
                if e.sources.is_empty() || !e.warnings.is_empty() {
                    return Err(bad(e.warnings.first().cloned().unwrap_or_else(|| "Archiv ist leer".into())));
                }
                result.extend(e.sources.into_iter().map(PathBuf::from));
            }
        }
        dirs.push(dir);
    }
    Ok((result, dirs))
}

fn loose(path: &Path) -> Result<Vec<PathBuf>> {
    if path.is_dir() {
        let mut files = Vec::new();
        for entry in walkdir::WalkDir::new(path).follow_links(false) {
            let entry = entry.map_err(bad)?;
            if entry.file_type().is_file() && asset(entry.path()) {
                files.push(entry.into_path());
            }
        }
        return Ok(files);
    }
    let mut files = vec![path.to_owned()];
    let Some(parent) = path.parent() else {
        return Ok(files);
    };
    let parse = |p: &Path| {
        naming::parse_file_name(p.file_name()?.to_str()?).map(|x| x.model)
    };
    if let Some(key) = parse(path) {
        for e in fs::read_dir(parent)
            .map_err(|e| CoreError::io(parent, e))?
            .flatten()
        {
            if e.file_type().is_ok_and(|t| t.is_file())
                && e.path() != path
                && parse(&e.path()).as_ref() == Some(&key)
            {
                files.push(e.path())
            }
        }
    }
    Ok(files)
}
pub fn quick(engine: &Engine, path: &Path) -> Result<Value> {
    if !supported(path) || !path.is_absolute() {
        return Err(bad("ZIP / RPF / YDR / YTD"));
    }
    let ctx = JobCtx::detached();
    let root = &engine.paths().data_dir;
    let files = if path.is_file() && crate::expand::is_archive(path) {
        let into = root.join("files");
        let e = crate::expand::expand(&[path.to_owned()], &into, engine.game_keys())?;
        if let (true, Some(w)) = (e.sources.is_empty(), e.warnings.first()) {
            return Err(bad(w));
        }
        crate::expand::walk_files(&into).into_iter().filter(|p| asset(p)).collect()
    } else if let Some((archive, scope)) = archive_source(path) {
        unpack(&archive, &scope, &root.join("files"), &asset, &ctx)?
    } else {
        loose(path)?
    };
    if files.is_empty() {
        return Err(bad("No weapon files"));
    }
    engine.create_project(Some(root.to_str().ok_or_else(|| bad("path"))?), "Quick")?;
    let p = engine.current()?;
    import::import_paths(&p, &files, engine.settings().effective_workers(), &ctx)?;
    let c = p.conn()?;
    let mut item = None;
    let mut variant = None;
    if path.is_file() && asset(path) {
        let (i, v): (Option<i64>, Option<i64>) = c.query_row(
            "SELECT item_id,CASE WHEN ext='ytd' THEN id END FROM files WHERE abs_path=?",
            [path.to_string_lossy().as_ref()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        item = i;
        variant = v;
    }
    Ok(
        json!({"project":p.info()?,"selected":item,"variant":variant,"files":files.len()}),
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn explorer_zip_folders() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().join("Goldstein_Shirt_FiveM");
        let archive = base.with_extension("zip");
        fs::File::create(&archive).unwrap();
        for path in [&base, &archive] {
            let folder = path.join("goldstein_shirt");
            assert!(supported(&folder));
            assert_eq!(
                archive_source(&folder),
                Some((archive.clone(), "goldstein_shirt".into()))
            );
            assert!(!supported(&folder.join("../outside")));
        }
        fs::create_dir(&base).unwrap();
        assert_eq!(archive_source(&base), None);
        assert_eq!(archive_source(&base.join("missing")), None);
    }

    #[test]
    fn archive_paths() {
        for x in [
            "../bad.ytd",
            "C:/bad.ydr",
            "con.ytd",
            r"..\bad.ytd",
            "safe:stream.ytd",
            "//x/a.ytd",
            "x./f.ytd",
        ] {
            assert!(safe_path(x).is_err(), "{x}")
        }
        assert!(safe_path("pack/stream/w_ar_carbinerifle+hi.ytd").is_ok())
    }
}
