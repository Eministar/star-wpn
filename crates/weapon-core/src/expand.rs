//! Unpack every archive in a selection, also archives inside archives, into a
//! private folder. Only weapon files and manifests are written; nothing in them is run.

use crate::error::{CoreError, Result};
use crate::jobs::JobCtx;
use crate::packs;
use crate::rpf::Rpf;
use rage_rpf::GtaKeys;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

const MAX_DEPTH: usize = 5;
const MAX_BYTES: u64 = 8 << 30;
/// Everything a weapon pack may consist of. `lua` is only read for `data_file`
/// lines, scripts are never run or copied.
const TYPES: [&str; 12] =
    ["ydr", "ytd", "yft", "ydd", "ycd", "ytyp", "meta", "lua", "zip", "rar", "7z", "rpf"];

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Expanded {
    /// Folders and files to search for weapon files.
    pub sources: Vec<String>,
    pub warnings: Vec<String>,
}

fn bad(e: impl std::fmt::Display) -> CoreError {
    CoreError::Invalid(e.to_string())
}

pub fn is_archive(p: &Path) -> bool {
    let name = p.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
    [".zip", ".rar", ".7z", ".rpf", ".tar", ".tgz", ".tar.gz", ".tar.xz", ".tar.bz2"].iter().any(|e| name.ends_with(e))
}

fn wanted(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| TYPES.contains(&e.to_ascii_lowercase().as_str()))
}

/// `into`: a new private folder; archives keep their name and folder below it,
/// because these often say what is inside ("Pistolen/Gold.zip").
pub fn expand(paths: &[PathBuf], into: &Path, keys: Option<Arc<GtaKeys>>) -> Result<Expanded> {
    let mut out = Expanded::default();
    for (i, path) in paths.iter().enumerate() {
        if !path.exists() {
            return Err(bad(format!("Nicht gefunden: {}", path.display())));
        }
        let private = into.join(i.to_string());
        if is_archive(path) && path.is_file() {
            let dest = private.join(folder_name(path));
            unpack(path, &dest, 0, &keys, &mut out.warnings);
            if dest.is_dir() {
                out.sources.push(dest.display().to_string());
            }
            continue;
        }
        out.sources.push(path.display().to_string());
        if path.is_dir() {
            let root = private.join(path.file_name().unwrap_or_default());
            for a in walk_files(path).iter().filter(|p| is_archive(p)) {
                let rel = a.strip_prefix(path).ok().and_then(Path::parent).unwrap_or(Path::new(""));
                unpack(a, &root.join(rel).join(folder_name(a)), 0, &keys, &mut out.warnings);
            }
            if root.is_dir() {
                out.sources.push(root.display().to_string());
            }
        }
    }
    Ok(out)
}

fn folder_name(archive: &Path) -> String {
    let stem = archive.file_stem().unwrap_or_default().to_string_lossy();
    crate::fsutil::sanitize_file_name(&stem).chars().take(60).collect()
}

/// A broken or protected archive is reported and does not stop the others.
fn unpack(archive: &Path, dest: &Path, depth: usize, keys: &Option<Arc<GtaKeys>>, warnings: &mut Vec<String>) {
    if depth > MAX_DEPTH {
        warnings.push(format!("{}: zu tief verschachtelt", archive.display()));
        return;
    }
    let ext = archive.extension().unwrap_or_default().to_string_lossy().to_lowercase();
    let r = std::fs::create_dir_all(dest).map_err(|e| CoreError::io(dest, e)).and_then(|_| match ext.as_str() {
        "zip" => packs::unpack(archive, Path::new(""), dest, &wanted, &JobCtx::detached()).map(|_| ()),
        "rpf" => rpf(archive, dest, keys.clone()),
        _ => system_tar(archive, dest),
    });
    if let Err(e) = r {
        let name = archive.file_name().unwrap_or_default().to_string_lossy();
        warnings.push(format!("{name}: konnte nicht vollständig entpackt werden ({e})"));
    }
    for inner in walk_files(dest).iter().filter(|p| is_archive(p)) {
        unpack(inner, &inner.with_file_name(format!("{}_", folder_name(inner))), depth + 1, keys, warnings);
        let _ = std::fs::remove_file(inner);
    }
}

/// bsdtar is part of Windows and macOS and reads RAR, 7z and TAR. It refuses
/// absolute paths, `..` and writing through links by itself.
fn system_tar(archive: &Path, dest: &Path) -> Result<()> {
    let tar = if cfg!(windows) {
        PathBuf::from(std::env::var_os("SystemRoot").unwrap_or("C:\\Windows".into())).join("System32\\tar.exe")
    } else {
        PathBuf::from("/usr/bin/tar")
    };
    let run = |arg: &str, types: &[&str]| {
        let mut c = Command::new(&tar);
        c.arg(arg).arg(archive).arg("-C").arg(dest).stdin(Stdio::null());
        // Extensions in any case, e.g. *.[yY][tT][dD]
        for t in types {
            let any_case: String = t
                .chars()
                .map(|c| if c.is_alphabetic() { format!("[{c}{}]", c.to_ascii_uppercase()) } else { c.to_string() })
                .collect();
            c.arg("--include").arg(format!("*.{any_case}"));
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            c.creation_flags(0x0800_0000); // no console window
        }
        let o = c.output().map_err(|e| CoreError::io(&tar, e))?;
        if o.status.success() {
            Ok(o.stdout)
        } else {
            Err(bad(String::from_utf8_lossy(&o.stderr).lines().next().unwrap_or("beschädigt oder mit Passwort geschützt")))
        }
    };
    let list = String::from_utf8_lossy(&run("-tvf", &[])?).to_lowercase();
    // tar fails for patterns without a match, so only ask for what is there.
    let types: Vec<&str> = TYPES.into_iter().filter(|t| list.lines().any(|l| l.ends_with(&format!(".{t}")))).collect();
    if types.is_empty() {
        return Err(bad("keine Waffendateien enthalten"));
    }
    // `-rw-r--r--  0 user group  1234 Jan 01 12:00 name`
    let total: u64 = list
        .lines()
        .filter_map(|l| l.split_whitespace().nth(4)?.parse::<u64>().ok())
        .fold(0, u64::saturating_add);
    if total > MAX_BYTES {
        return Err(bad("größer als 8 GiB"));
    }
    run("-xf", &types).map(|_| ())
}

fn rpf(archive: &Path, dest: &Path, keys: Option<Arc<GtaKeys>>) -> Result<()> {
    let mut r = Rpf::open(archive, keys)?;
    let mut todo = Vec::new();
    let mut total = 0u64;
    // nested archives are part of the walk
    r.walk(&mut |e| {
        if wanted(Path::new(&e.name)) {
            total += e.size;
            todo.push(e.path);
        }
    })?;
    if total > MAX_BYTES {
        return Err(bad("größer als 8 GiB"));
    }
    for inner in todo {
        let path = dest.join(packs::safe_path(&inner)?);
        let folder = path.parent().unwrap_or(dest);
        let data = r.read(&inner)?;
        std::fs::create_dir_all(folder).and_then(|_| std::fs::write(&path, data)).map_err(|e| CoreError::io(&path, e))?;
    }
    Ok(())
}

pub fn walk_files(dir: &Path) -> Vec<PathBuf> {
    walkdir::WalkDir::new(dir)
        .follow_links(false)
        .sort_by_file_name()
        .into_iter()
        .flatten()
        .filter(|e| e.file_type().is_file() && !crate::fsutil::is_apple_double(e.path()))
        .map(|e| e.into_path())
        .collect()
}
