//! Safe changes to RPF archives on disk: write a new archive, check it, swap it
//! in, and keep what is needed to take the change back.
//!
//! A backup only holds the touched inner files, not the whole archive.

use crate::error::{CoreError, Result};
use crate::fsutil;
use crate::jobs::JobCtx;
use crate::rpf::{self, Edit, Rpf};
use rage_rpf::GtaKeys;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const MANIFEST: &str = "rpf-change.json";

fn bad(e: impl std::fmt::Display) -> CoreError {
    CoreError::Invalid(e.to_string())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RpfChange {
    pub archive: String,
    pub title: String,
    pub created_at: String,
    /// Edits that restore the previous content, already in execution order.
    undo: Vec<Edit>,
    /// The archive did not exist before; undo removes it.
    pub created: bool,
    size: u64,
    modified: Option<std::time::SystemTime>,
    pub files: usize,
    pub undone: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RpfHistoryEntry {
    pub id: String,
    pub archive: String,
    pub title: String,
    pub created_at: String,
    pub files: usize,
    pub undone: bool,
    /// Only the newest change of an archive can be taken back.
    pub can_undo: bool,
}

fn stamp(p: &Path) -> Result<(u64, Option<std::time::SystemTime>)> {
    let m = p.metadata().map_err(|e| CoreError::io(p, e))?;
    Ok((m.len(), m.modified().ok()))
}

/// Edits that bring back the current state after `edits` ran.
fn inverse(rpf: &mut Rpf, edits: &[Edit], keep: &Path) -> Result<Vec<Edit>> {
    let mut undo = Vec::new();
    let mut n = 0;
    let mut save = |rpf: &mut Rpf, path: &str, undo: &mut Vec<Edit>| -> Result<()> {
        n += 1;
        let file = keep.join(format!("{n:05}.bin"));
        std::fs::write(&file, rpf.read(path)?).map_err(|e| CoreError::io(&file, e))?;
        undo.push(Edit::Put { path: path.into(), source: file });
        Ok(())
    };
    for e in edits {
        match e {
            Edit::Put { path, .. } => {
                if rpf.kind_of(path)?.is_some() {
                    save(rpf, path, &mut undo)?;
                } else {
                    // also removes folders that only exist because of this file
                    undo.push(Edit::Delete { path: rpf.first_missing(path)? });
                }
            }
            Edit::Delete { path } => match rpf.kind_of(path)? {
                None => return Err(CoreError::NotFound(path.clone())),
                Some("folder") => {
                    undo.push(Edit::NewFolder { path: path.clone() });
                    for f in rpf.files_below(path)? {
                        save(rpf, &f, &mut undo)?;
                    }
                }
                Some(_) => save(rpf, path, &mut undo)?,
            },
            Edit::Rename { path, name } => {
                let path = rpf::clean(path)?;
                let (folder, old) = path.rsplit_once('/').unwrap_or(("", &path));
                let now = if folder.is_empty() { name.clone() } else { format!("{folder}/{name}") };
                undo.push(Edit::Rename { path: now, name: old.into() });
            }
            Edit::NewFolder { path } => undo.push(Edit::Delete { path: rpf.first_missing(path)? }),
        }
    }
    // Several new files can share one new folder: it is deleted once.
    let mut seen = std::collections::HashSet::new();
    undo.retain(|e| !matches!(e, Edit::Delete { path } if !seen.insert(path.to_lowercase())));
    Ok(undo)
}

fn check_result(path: &Path, edits: &[Edit]) -> Result<()> {
    let mut r = Rpf::open(path, None)?;
    r.walk(&mut |_| {})?;
    for e in edits {
        if let Edit::Put { path: inner, source } = e {
            let want = std::fs::read(source).map_err(|e| CoreError::io(source, e))?;
            let got = r.read(inner)?;
            // The RSC7 version word is rebuilt from the page flags, the rest must match.
            let same = if want.starts_with(b"RSC7") && want.len() >= 16 {
                got.get(8..) == want.get(8..)
            } else {
                got == want
            };
            if !same {
                return Err(bad(format!("{inner}: Prüfung des neuen Archivs fehlgeschlagen.")));
            }
        }
    }
    Ok(())
}

fn check_combination(edits: &[Edit]) -> Result<()> {
    if edits.is_empty() {
        return Err(bad("Keine Änderungen"));
    }
    if edits.len() > 1 && edits.iter().any(|e| matches!(e, Edit::Rename { .. } | Edit::NewFolder { .. })) {
        return Err(bad("Umbenennen und neue Ordner bitte einzeln ausführen."));
    }
    let mut seen = std::collections::HashSet::new();
    for e in edits {
        if let Edit::Put { path, .. } | Edit::Delete { path } = e {
            if !seen.insert(rpf::clean(path)?.to_lowercase()) {
                return Err(bad(format!("{path} kommt mehrfach vor.")));
            }
        }
    }
    Ok(())
}

/// Apply `edits` to `archive`. With `base`, a missing `archive` starts as a
/// copy of that one (used for the `mods` folder); without it, as a new empty one.
pub fn apply(
    archive: &Path,
    base: Option<&Path>,
    edits: &[Edit],
    title: &str,
    keys: Option<Arc<GtaKeys>>,
    backups: &Path,
    ctx: &JobCtx,
) -> Result<RpfHistoryEntry> {
    check_combination(edits)?;
    let existed = archive.is_file();
    let origin = if existed { Some(archive) } else { base };
    let dir = fsutil::unique_dir(
        backups,
        &chrono::Local::now().format("%Y%m%d-%H%M%S").to_string(),
    );
    std::fs::create_dir_all(&dir).map_err(|e| CoreError::io(&dir, e))?;
    let run = || -> Result<RpfChange> {
        let mut source = origin.map(|p| Rpf::open(p, keys.clone())).transpose()?;
        let before = origin.map(stamp).transpose()?;
        let undo = match (&mut source, existed) {
            (Some(r), true) => inverse(r, edits, &dir)?,
            _ => Vec::new(),
        };
        let tree = match &mut source {
            Some(r) => r.edited(edits)?,
            None => rpf::new_tree(edits)?,
        };
        let parent = archive.parent().ok_or_else(|| bad("Speicherort fehlt"))?;
        std::fs::create_dir_all(parent).map_err(|e| CoreError::io(parent, e))?;
        let tmp = tempfile::Builder::new()
            .prefix(".star-")
            .suffix(".tmp")
            .tempfile_in(parent)
            .map_err(|e| CoreError::io(parent, e))?
            .into_temp_path();
        rpf::write(&tree, &tmp, source.as_mut(), ctx)?;
        check_result(&tmp, edits)?;
        drop(source); // Windows cannot replace a file that is still open
        if let (Some(p), Some(b)) = (origin, before) {
            if stamp(p)? != b {
                return Err(bad(format!("{} wurde gerade von einem anderen Programm geändert.", p.display())));
            }
        }
        ctx.check()?;
        fsutil::replace(&tmp, archive)?;
        let (size, modified) = stamp(archive)?;
        Ok(RpfChange {
            archive: archive.display().to_string(),
            title: title.into(),
            created_at: chrono::Utc::now().to_rfc3339(),
            undo,
            created: !existed,
            size,
            modified,
            files: edits.len(),
            undone: false,
        })
    };
    let change = run().inspect_err(|_| {
        let _ = std::fs::remove_dir_all(&dir);
    })?;
    fsutil::write_json_atomic(&dir.join(MANIFEST), &change)?;
    let id = dir.file_name().unwrap_or_default().to_string_lossy().into_owned();
    Ok(row(id, change, true))
}

fn row(id: String, c: RpfChange, newest: bool) -> RpfHistoryEntry {
    RpfHistoryEntry {
        id,
        archive: c.archive,
        title: c.title,
        created_at: c.created_at,
        files: c.files,
        can_undo: newest && !c.undone,
        undone: c.undone,
    }
}

/// Newest first.
pub fn history(backups: &Path) -> Vec<RpfHistoryEntry> {
    let mut all: Vec<(String, RpfChange)> = std::fs::read_dir(backups)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let c = fsutil::read_json(&e.path().join(MANIFEST)).ok()?;
            Some((e.file_name().to_string_lossy().into_owned(), c))
        })
        .collect();
    all.sort_by(|a, b| b.1.created_at.cmp(&a.1.created_at));
    let mut seen = std::collections::HashSet::new();
    all.into_iter()
        .map(|(id, c)| {
            let newest = !c.undone && seen.insert(crate::txn::key(&c.archive));
            row(id, c, newest)
        })
        .collect()
}

pub fn undo(id: &str, keys: Option<Arc<GtaKeys>>, backups: &Path, ctx: &JobCtx) -> Result<String> {
    if !history(backups).iter().any(|h| h.id == id && h.can_undo) {
        return Err(bad("Nur die neueste Änderung eines Archivs lässt sich rückgängig machen."));
    }
    let manifest = backups.join(id).join(MANIFEST);
    let mut c: RpfChange = fsutil::read_json(&manifest)?;
    let archive = PathBuf::from(&c.archive);
    if stamp(&archive)? != (c.size, c.modified) {
        return Err(bad(format!("{} wurde danach noch geändert und bleibt unangetastet.", archive.display())));
    }
    if c.created {
        std::fs::remove_file(&archive).map_err(|e| CoreError::io(&archive, e))?;
    } else {
        let mut source = Rpf::open(&archive, keys)?;
        let tree = source.edited(&c.undo)?;
        let tmp = tempfile::Builder::new()
            .prefix(".star-")
            .tempfile_in(archive.parent().unwrap_or(Path::new(".")))
            .map_err(|e| CoreError::io(&archive, e))?
            .into_temp_path();
        rpf::write(&tree, &tmp, Some(&mut source), ctx)?;
        check_result(&tmp, &c.undo)?;
        drop(source);
        fsutil::replace(&tmp, &archive)?;
        // The change before this one can be taken back next.
        let (size, modified) = stamp(&archive)?;
        c.undone = true;
        fsutil::write_json_atomic(&manifest, &c)?;
        if let Some(prev) = history(backups).iter().find(|h| h.can_undo && crate::txn::key(&h.archive) == crate::txn::key(&c.archive)) {
            let file = backups.join(&prev.id).join(MANIFEST);
            let mut p: RpfChange = fsutil::read_json(&file)?;
            (p.size, p.modified) = (size, modified);
            fsutil::write_json_atomic(&file, &p)?;
        }
    }
    c.undone = true;
    fsutil::write_json_atomic(&manifest, &c)?;
    Ok(c.archive)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(path: &Path) -> Vec<(String, Vec<u8>)> {
        let mut r = Rpf::open(path, None).unwrap();
        let mut names = Vec::new();
        r.walk(&mut |e| names.push(e.path)).unwrap();
        names.sort();
        names.into_iter().map(|n| { let b = r.read(&n).unwrap(); (n, b) }).collect()
    }

    #[test]
    fn every_change_can_be_taken_back() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        let (rpf, bk, ctx) = (d.join("a.rpf"), d.join("bk"), JobCtx::detached());
        let file = |n: &str, b: &[u8]| { let p = d.join(n); std::fs::write(&p, b).unwrap(); p };
        let (one, two) = (file("1", b"one"), file("2", &[7; 5000]));
        let put = |p: &str, s: &PathBuf| Edit::Put { path: p.into(), source: s.clone() };
        let go = |e: &[Edit]| apply(&rpf, None, e, "t", None, &bk, &ctx);
        go(&[put("x64/weapons.rpf/a.txt", &one), put("b.txt", &two)]).unwrap();
        let mut states = vec![all(&rpf)];
        assert_eq!(states[0].len(), 2);
        let steps: [Vec<Edit>; 5] = [
            vec![put("x64/weapons.rpf/a.txt", &two), put("x64/new/deep/c.txt", &one)],
            vec![Edit::Rename { path: "x64/weapons.rpf".into(), name: "guns.rpf".into() }],
            vec![Edit::Delete { path: "x64".into() }],
            vec![Edit::NewFolder { path: "leer".into() }],
            vec![Edit::Delete { path: "b.txt".into() }],
        ];
        for s in &steps {
            go(s).unwrap();
            states.push(all(&rpf));
        }
        assert!(all(&rpf).is_empty());
        for want in states.iter().rev().skip(1) {
            let newest = history(&bk).into_iter().find(|h| h.can_undo).unwrap();
            undo(&newest.id, None, &bk, &ctx).unwrap();
            assert_eq!(&all(&rpf), want);
        }
        assert!(Rpf::open(&rpf, None).unwrap().kind_of("x64/new").unwrap().is_none(), "new folders are gone too");
        // the first change created the archive
        let first = history(&bk).into_iter().find(|h| h.can_undo).unwrap();
        undo(&first.id, None, &bk, &ctx).unwrap();
        assert!(!rpf.exists() && history(&bk).iter().all(|h| h.undone));
    }

    #[test]
    fn failed_edits_leave_the_archive_alone() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        let (rpf, bk, ctx) = (d.join("a.rpf"), d.join("bk"), JobCtx::detached());
        std::fs::write(d.join("1"), b"one").unwrap();
        let put = |p: &str| Edit::Put { path: p.into(), source: d.join("1") };
        apply(&rpf, None, &[put("a")], "t", None, &bk, &ctx).unwrap();
        let before = std::fs::read(&rpf).unwrap();
        for e in [
            vec![Edit::Delete { path: "nope".into() }],
            vec![put("../out")],
            vec![put("b"), put("B")],
            vec![Edit::Put { path: "c".into(), source: d.join("missing") }],
        ] {
            assert!(apply(&rpf, None, &e, "t", None, &bk, &ctx).is_err());
        }
        assert!(apply(&rpf, None, &[put("b")], "t", None, &bk, &JobCtx::cancelled()).is_err());
        assert_eq!(std::fs::read(&rpf).unwrap(), before);
        assert_eq!(history(&bk).len(), 1);
        // changed by someone else: undo refuses
        std::fs::write(&rpf, [&before[..], &[0; 512]].concat()).unwrap();
        assert!(undo(&history(&bk)[0].id, None, &bk, &ctx).is_err());
    }
}
