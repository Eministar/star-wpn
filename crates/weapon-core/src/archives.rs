//! Engine API for RPF archives (explorer) and the merger.

use crate::error::{CoreError, Result};
use crate::jobs::JobCtx;
use crate::merge::{self, Context, Output, Plan, Request, Scan};
use crate::rpf::{self, Edit, Rpf, RpfEntry as Entry};
use crate::rpfedit::{self, RpfHistoryEntry};
use crate::{fsutil, packs, txn, Engine};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const MAX_HITS: usize = 500;
/// Next to a texture file that was opened from inside an archive.
const ORIGIN: &str = "origin.json";

fn bad(e: impl std::fmt::Display) -> CoreError {
    CoreError::Invalid(e.to_string())
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RpfFolder {
    pub archive: String,
    pub folder: String,
    pub entries: Vec<Entry>,
    /// Archive that changes are written to. For the game's own archives this
    /// is the copy in `mods`, which is created on the first change.
    pub write_to: String,
    pub original: bool,
}

/// What the explorer can do; paths are relative to the archive.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum RpfAction {
    /// Files and folders from disk into `folder`.
    Add { folder: String, files: Vec<String> },
    Replace { path: String, file: String },
    Delete { paths: Vec<String> },
    Rename { path: String, name: String },
    NewFolder { path: String },
}

#[derive(Serialize, Deserialize)]
struct Origin {
    archive: String,
    /// (file next to this one, path in the archive)
    files: Vec<(String, String)>,
}

impl Engine {
    pub fn rpf_backup_root(&self) -> PathBuf {
        self.paths().data_dir.join("rpf-backups")
    }

    /// Where changes to `archive` go and, for a missing `mods` copy, its source.
    fn write_target(&self, archive: &Path) -> Result<(PathBuf, Option<PathBuf>)> {
        if let Some(game) = self.gta_dir() {
            let mods = game.join("mods");
            if let (Ok(rel), Err(_)) = (archive.strip_prefix(&game), archive.strip_prefix(&mods)) {
                return Ok((mods.join(rel), Some(archive.to_path_buf())));
            }
        }
        self.check_writable_archive(archive)?;
        Ok((archive.to_path_buf(), None))
    }

    fn archive_path(path: &str) -> Result<PathBuf> {
        let p = PathBuf::from(path);
        let plain = p.components().all(|c| !matches!(c, std::path::Component::ParentDir | std::path::Component::CurDir));
        if !p.is_absolute() || !plain || !rpf::is_rpf(path) {
            return Err(bad("Bitte eine .rpf-Datei mit vollständigem Pfad angeben."));
        }
        Ok(p)
    }

    pub fn rpf_list(&self, archive: &str, folder: &str) -> Result<RpfFolder> {
        let path = Self::archive_path(archive)?;
        let entries = Rpf::open(&path, self.game_keys())?.list(folder)?;
        let (target, base) = self.write_target(&path)?;
        Ok(RpfFolder {
            archive: archive.into(),
            folder: rpf::clean(folder)?,
            entries,
            write_to: target.display().to_string(),
            original: base.is_some(),
        })
    }

    /// Files whose name contains `query`, also inside nested archives.
    pub fn rpf_search(&self, archive: &str, query: &str) -> Result<Vec<Entry>> {
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            return Ok(Vec::new());
        }
        let mut hits = Vec::new();
        Rpf::open(&Self::archive_path(archive)?, self.game_keys())?.walk(&mut |e| {
            if hits.len() < MAX_HITS && e.name.to_lowercase().contains(&q) {
                hits.push(e);
            }
        })?;
        Ok(hits)
    }

    pub fn rpf_create(&self, archive: &str) -> Result<()> {
        let path = Self::archive_path(archive)?;
        self.check_writable_archive(&path)?;
        if path.exists() {
            return Err(CoreError::AlreadyExists(archive.into()));
        }
        rpf::write(&rpf::Tree::default(), &path, None, &JobCtx::detached()).map(|_| ())
    }

    /// Copy files and folders out of an archive. Existing files are kept.
    pub fn start_rpf_extract(&self, archive: &str, paths: Vec<String>, target: &str) -> Result<u64> {
        let path = Self::archive_path(archive)?;
        let target = PathBuf::from(target);
        if !target.is_absolute() || paths.is_empty() {
            return Err(bad("Dateien und Zielordner auswählen"));
        }
        let keys = self.game_keys();
        Ok(self.jobs.spawn("rpf-extract", "RPF entpacken", move |ctx| {
            let mut r = Rpf::open(&path, keys)?;
            let mut todo = Vec::new(); // (inside, below the target)
            for p in &paths {
                let p = rpf::clean(p)?;
                let cut = p.rfind('/').map_or(0, |i| i + 1);
                match r.kind_of(&p)? {
                    None => return Err(CoreError::NotFound(p)),
                    Some("folder") => todo.extend(r.files_below(&p)?.into_iter().map(|f| (f.clone(), f[cut..].to_string()))),
                    Some(_) => todo.push((p.clone(), p[cut..].to_string())),
                }
            }
            let (mut written, mut skipped) = (0, Vec::new());
            for (i, (inner, rel)) in todo.iter().enumerate() {
                ctx.check()?;
                ctx.progress("extract", i as u64, todo.len() as u64);
                let to = target.join(packs::safe_path(rel)?);
                if to.exists() {
                    skipped.push(rel.clone());
                    continue;
                }
                fsutil::write_atomic(&to, &r.read(inner)?)?;
                written += 1;
            }
            Ok(json!({ "target": target, "written": written, "skipped": skipped }))
        }))
    }

    fn edits(archive: &Path, keys: Option<Arc<rage_rpf::GtaKeys>>, action: RpfAction) -> Result<(String, Vec<Edit>)> {
        Ok(match action {
            RpfAction::Add { folder, files } => {
                let folder = rpf::clean(&folder)?;
                let at = |rel: &str| if folder.is_empty() { rel.to_string() } else { format!("{folder}/{rel}") };
                let mut edits = Vec::new();
                for f in files.iter().map(PathBuf::from) {
                    let base = f.parent().unwrap_or(&f).to_path_buf();
                    let all = if f.is_dir() { crate::expand::walk_files(&f) } else { vec![f] };
                    for x in all {
                        let rel = x.strip_prefix(&base).unwrap_or(&x).to_string_lossy().replace('\\', "/");
                        edits.push(Edit::Put { path: at(&rel), source: x });
                    }
                }
                (format!("{} hinzugefügt", edits.len()), edits)
            }
            RpfAction::Replace { path, file } => {
                if Rpf::open(archive, keys)?.kind_of(&path)?.is_none() {
                    return Err(CoreError::NotFound(path));
                }
                (format!("{path} ersetzt"), vec![Edit::Put { path, source: file.into() }])
            }
            RpfAction::Delete { paths } => (
                format!("{} gelöscht", paths.len()),
                paths.into_iter().map(|path| Edit::Delete { path }).collect(),
            ),
            RpfAction::Rename { path, name } => (format!("{path} → {name}"), vec![Edit::Rename { path, name }]),
            RpfAction::NewFolder { path } => (format!("Ordner {path}"), vec![Edit::NewFolder { path }]),
        })
    }

    pub fn start_rpf_action(&self, archive: &str, action: RpfAction) -> Result<u64> {
        let path = Self::archive_path(archive)?;
        let (target, base) = self.write_target(&path)?;
        let (keys, backups, dd) = (self.game_keys(), self.rpf_backup_root(), self.paths().data_dir.clone());
        Ok(self.jobs.spawn("rpf", "RPF ändern", move |ctx| {
            let _lock = crate::locks::try_lock(&dd, &target.display().to_string(), "Das Archiv")?;
            let read = if target.is_file() { &target } else { &path };
            let (title, edits) = Self::edits(read, keys.clone(), action)?;
            let done = rpfedit::apply(&target, base.as_deref(), &edits, &title, keys, &backups, ctx)?;
            Ok(serde_json::to_value(done)?)
        }))
    }

    pub fn rpf_history(&self) -> Vec<RpfHistoryEntry> {
        rpfedit::history(&self.rpf_backup_root())
    }

    pub fn start_rpf_undo(&self, ids: Vec<String>) -> Result<u64> {
        let (keys, backups, dd) = (self.game_keys(), self.rpf_backup_root(), self.paths().data_dir.clone());
        Ok(self.jobs.spawn("rpf", "RPF-Änderung rückgängig", move |ctx| {
            let history = rpfedit::history(&backups);
            let mut out = Vec::new();
            for id in ids.iter().rev() {
                let entry = history.iter().find(|h| h.id == *id).ok_or_else(|| CoreError::NotFound(id.clone()))?;
                let _lock = crate::locks::try_lock(&dd, &entry.archive, "Das Archiv")?;
                out.push(rpfedit::undo(id, keys.clone(), &backups, ctx)?);
            }
            Ok(json!({ "restored": out }))
        }))
    }

    /// Copy a texture file (with its close-up version) out of an archive for
    /// the Texture Studio. Saving there writes both back.
    pub fn rpf_open_texture(&self, archive: &str, inner: &str) -> Result<String> {
        let path = Self::archive_path(archive)?;
        self.write_target(&path)?;
        let inner = rpf::clean(inner)?;
        let mut r = Rpf::open(&path, self.game_keys())?;
        let (folder, name) = inner.rsplit_once('/').unwrap_or(("", &inner));
        let model = gta_formats::naming::parse_file_name(name)
            .filter(|n| n.role == gta_formats::naming::Role::Texture)
            .ok_or_else(|| bad("Im Textur-Studio lassen sich nur .ytd-Dateien öffnen."))?
            .model;
        let dir = self.paths().data_dir.join("rpf-work").join(uuid::Uuid::new_v4().simple().to_string());
        let mut files = Vec::new();
        for e in r.list(folder)? {
            let same = gta_formats::naming::parse_file_name(&e.name)
                .is_some_and(|n| n.role == gta_formats::naming::Role::Texture && n.model == model);
            if same {
                fsutil::write_atomic(&dir.join(&e.name), &r.read(&e.path)?)?;
                files.push((e.name, e.path));
            }
        }
        fsutil::write_json_atomic(&dir.join(ORIGIN), &Origin { archive: archive.into(), files })?;
        Ok(dir.join(name).display().to_string())
    }

    /// After saving a texture file that came from an archive.
    pub(crate) fn put_back_into_rpf(&self, saved: &Path) -> Result<()> {
        let Some(dir) = saved.parent().filter(|d| d.starts_with(self.paths().data_dir.join("rpf-work"))) else {
            return Ok(());
        };
        let origin: Origin = fsutil::read_json(&dir.join(ORIGIN))?;
        let archive = Self::archive_path(&origin.archive)?;
        let (target, base) = self.write_target(&archive)?;
        let _lock = crate::locks::try_lock(&self.paths().data_dir, &target.display().to_string(), "Das Archiv")?;
        let mut r = Rpf::open(if target.is_file() { &target } else { &archive }, self.game_keys())?;
        let mut edits = Vec::new();
        for (name, inner) in origin.files {
            let source = dir.join(name);
            let now = std::fs::read(&source).map_err(|e| CoreError::io(&source, e))?;
            if r.kind_of(&inner)?.is_none() || r.read(&inner)?.get(8..) != now.get(8..) {
                edits.push(Edit::Put { path: inner, source });
            }
        }
        drop(r);
        if edits.is_empty() {
            return Ok(());
        }
        rpfedit::apply(&target, base.as_deref(), &edits, "Textur-Studio", self.game_keys(), &self.rpf_backup_root(), &JobCtx::detached())
            .map(|_| ())
    }

    // ---- merger ----------------------------------------------------------

    /// Unpack and compare sources. The result stays available for planning.
    pub fn start_merge_scan(self: &Arc<Self>, paths: Vec<String>) -> Result<u64> {
        let inputs: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
        let (staging, keys) = (self.staging_dir(), self.game_keys());
        let engine = Arc::downgrade(self);
        Ok(self.jobs.spawn("merge-scan", "Quellen prüfen", move |ctx| {
            let scan = Arc::new(merge::scan(&inputs, &staging, keys, ctx)?);
            if let Some(e) = engine.upgrade() {
                *e.merge_scan.lock().unwrap_or_else(|e| e.into_inner()) = Some(scan.clone());
            }
            Ok(serde_json::to_value(&*scan)?)
        }))
    }

    fn scan(&self, id: &str) -> Result<Arc<Scan>> {
        let s = self.merge_scan.lock().unwrap_or_else(|e| e.into_inner());
        s.clone().filter(|s| s.id == id).ok_or_else(|| bad("Die Quellen wurden neu eingelesen. Bitte Vorschau neu erstellen."))
    }

    fn merge_context(&self, output: &Output) -> Result<Context> {
        let game = match output {
            Output::Game => Some(self.game_files()?),
            _ => self.game_keys().and_then(|_| self.game_files().ok()),
        };
        Ok(Context { game, keys: self.game_keys() })
    }

    pub fn plan_merge(&self, req: &Request) -> Result<Plan> {
        match &req.output {
            Output::FivemMod { path } | Output::Rpf { path } => self.check_writable_archive(&Self::archive_path(path)?)?,
            Output::Resource { folder, .. } => self.check_writable_archive(&PathBuf::from(folder).join("x"))?,
            Output::Game => {}
        }
        merge::plan(&*self.scan(&req.scan_id)?, req, &self.merge_context(&req.output)?)
    }

    /// Plan again and write. The project index follows if the target is part of it.
    pub fn start_merge(&self, req: Request) -> Result<u64> {
        self.ensure_no_index_job()?;
        let plan = self.plan_merge(&req)?;
        let cx = self.merge_context(&req.output)?;
        let paths = self.paths().clone();
        let project = self.current().ok();
        let s = self.settings();
        let (workers, opts) = (
            s.effective_workers(),
            crate::validate::ValidationOptions { max_texture_size: s.max_texture_size },
        );
        Ok(self.jobs.spawn("merge", "Zusammenführen", move |ctx| {
            let _lock = crate::locks::try_lock(&paths.data_dir, &plan.target, "Das Ziel")?;
            let result = merge::run(&plan, &req, &cx, &paths, ctx)?;
            if let (Some(p), Output::Resource { .. }) = (&project, &req.output) {
                let touched: Vec<PathBuf> = crate::catalog::list_sources(&p.conn()?)?
                    .into_iter()
                    .map(|s| s.root_path)
                    .filter(|r| txn::key(r) == txn::key(&plan.target))
                    .map(PathBuf::from)
                    .collect();
                if !touched.is_empty() {
                    let _project = crate::locks::try_lock(&paths.data_dir, &crate::engine::project_key(p), "Das Projekt")?;
                    let inner = JobCtx::detached();
                    crate::import::import_paths(p, &touched, workers, &inner)?;
                    crate::validate::validate_project(p, &opts, &inner)?;
                }
            }
            Ok(result)
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::JobStatus;
    use crate::settings::AppPaths;

    fn wait(e: &Engine, id: u64) -> serde_json::Value {
        let j = e.jobs.wait(id).unwrap();
        assert_eq!(j.status, JobStatus::Completed, "{:?}", j.error);
        j.result.unwrap()
    }

    #[test]
    fn explorer_edits_game_archives_only_as_a_copy() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        let e = Engine::new(AppPaths::at(d.join("data")));
        let gta = d.join("gta");
        std::fs::create_dir_all(gta.join("x64/audio")).unwrap();
        for f in ["GTA5.exe", "x64v.rpf"] {
            std::fs::write(gta.join(f), b"MZ").unwrap();
        }
        let archive = gta.join("x64e.rpf").display().to_string();
        e.rpf_create(&archive).unwrap(); // no game folder is set yet
        let mut s = e.settings();
        s.gta_dir = Some(gta.display().to_string());
        e.update_settings(s).unwrap();
        assert_eq!(e.gta_dir(), Some(gta.clone()));
        let before = std::fs::read(&archive).unwrap();
        assert!(e.rpf_create(&gta.join("new.rpf").display().to_string()).is_err());

        std::fs::create_dir_all(d.join("in/sub")).unwrap();
        std::fs::write(d.join("in/sub/a.txt"), b"a").unwrap();
        let add = RpfAction::Add { folder: "x".into(), files: vec![d.join("in").display().to_string()] };
        let r = wait(&e, e.start_rpf_action(&archive, add).unwrap());
        assert_eq!(std::fs::read(&archive).unwrap(), before, "the original is never written");
        let copy = e.rpf_list(&archive, "").unwrap().write_to;
        assert!(copy.contains("mods"));
        assert_eq!(e.rpf_search(&copy, "A.TX").unwrap()[0].path, "x/in/sub/a.txt");

        let out = d.join("out");
        let r2 = wait(&e, e.start_rpf_extract(&copy, vec!["x/in".into()], &out.display().to_string()).unwrap());
        assert_eq!((r2["written"].as_u64(), std::fs::read(out.join("in/sub/a.txt")).unwrap()), (Some(1), b"a".to_vec()));
        wait(&e, e.start_rpf_undo(vec![r["id"].as_str().unwrap().into()]).unwrap());
        assert!(!Path::new(&copy).exists());
    }

    #[test]
    fn textures_from_an_archive_are_saved_back() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        let e = Engine::new(AppPaths::at(d.join("data")));
        let ytd = |c: u8| {
            let img = image::RgbaImage::from_pixel(32, 32, image::Rgba([c, c, c, 255]));
            let t = texture_tools::encode(&img, "w_ar_x", &Default::default()).unwrap().0;
            gta_formats::ytd_write::Dictionary { textures: vec![t], ..Default::default() }.write().unwrap()
        };
        for n in ["w_ar_x.ytd", "w_ar_x+hi.ytd", "w_ar_y.ytd"] {
            std::fs::write(d.join(n), ytd(10)).unwrap();
        }
        image::RgbaImage::from_pixel(32, 32, image::Rgba([240, 240, 240, 255])).save(d.join("n.png")).unwrap();
        let archive = d.join("t.rpf").display().to_string();
        e.rpf_create(&archive).unwrap();
        let files = ["w_ar_x.ytd", "w_ar_x+hi.ytd", "w_ar_y.ytd"].map(|n| d.join(n).display().to_string()).to_vec();
        wait(&e, e.start_rpf_action(&archive, RpfAction::Add { folder: "a/b.rpf".into(), files }).unwrap());
        let work = e.rpf_open_texture(&archive, "a/b.rpf/w_ar_x.ytd").unwrap();
        e.studio_open(Some(&work)).unwrap();
        e.studio_replace(0, &d.join("n.png").display().to_string(), &Default::default()).unwrap();
        e.studio_save(None).unwrap();
        let mut r = Rpf::open(Path::new(&archive), None).unwrap();
        for (n, bright) in [("w_ar_x.ytd", true), ("w_ar_x+hi.ytd", true), ("w_ar_y.ytd", false)] {
            let dict = gta_formats::ytd_write::Dictionary::read(&r.read(&format!("a/b.rpf/{n}")).unwrap()).unwrap();
            let c = texture_tools::decode(&dict.textures[0], 0).unwrap().get_pixel(5, 5).0[0];
            assert_eq!(c > 200, bright, "{n}");
        }
        assert_eq!(e.rpf_history().len(), 2);
    }
}
