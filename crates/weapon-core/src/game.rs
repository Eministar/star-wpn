//! Weapon files of the user's own GTA V installation (read only).
//!
//! The same file exists several times: base game, title updates and DLCs. The
//! index keeps the one the game really uses, so that previews and copies match.

use crate::error::{CoreError, Result};
use crate::fsutil;
use crate::rpf::Rpf;
use crate::{settings, Engine};
use gta_formats::naming::{self, Role};
use rage_rpf::GtaKeys;
use rayon::prelude::*;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone)]
pub struct GameFile {
    /// Archive relative to the game folder, `/` separated.
    pub archive: String,
    /// Path inside the archive.
    pub inner: String,
    pub size: u64,
    order: i64,
}

pub struct GameFiles {
    pub root: PathBuf,
    files: HashMap<String, GameFile>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GameWeapon {
    pub weapon: String,
    pub category: String,
    /// Models of the weapon itself, its magazines and other parts.
    pub models: Vec<String>,
    pub bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GameStatus {
    pub gta_dir: Option<String>,
    pub unlocked: bool,
    /// Found `CodeWalker.Core.dll`, only searched while the archives are locked.
    pub codewalker: Option<String>,
    /// OpenIV.asi or an equivalent loader makes the game read the `mods` folder.
    pub mods_loader: bool,
    pub fivem_mods_dir: Option<String>,
}

/// State kept by the engine.
#[derive(Default)]
pub(crate) struct Game {
    keys: Mutex<Option<Arc<GtaKeys>>>,
    index: Mutex<Option<Arc<GameFiles>>>,
}

fn archives(root: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = ('a'..='z').map(|c| root.join(format!("x64{c}.rpf"))).collect();
    v.push(root.join("update/update.rpf"));
    v.push(root.join("update/update2.rpf"));
    if let Ok(dir) = std::fs::read_dir(root.join("update/x64/dlcpacks")) {
        v.extend(dir.flatten().map(|d| d.path().join("dlc.rpf")));
    }
    v.retain(|p| p.is_file());
    v
}

fn dlc_order(r: &mut Rpf) -> i64 {
    let text = r.read("setup2.xml").unwrap_or_default();
    String::from_utf8_lossy(&text)
        .split_once("<order")
        .and_then(|(_, t)| t.split('"').nth(1)?.trim().parse().ok())
        .unwrap_or(0)
}

impl GameFiles {
    pub fn scan(root: &Path, keys: Option<Arc<GtaKeys>>) -> Result<Self> {
        let list = archives(root);
        if list.is_empty() {
            return Err(CoreError::NotFound(format!("Spielarchive in {}", root.display())));
        }
        type Found = (Option<(String, i64)>, Vec<(String, GameFile)>);
        let found: Vec<Found> = list
            .par_iter()
            .filter_map(|p| {
                let archive = p.strip_prefix(root).ok()?.to_string_lossy().replace('\\', "/");
                let mut out = Vec::new();
                let mut r = match Rpf::open(p, keys.clone()) {
                    Ok(r) => r,
                    Err(e) => {
                        tracing::warn!(%archive, %e, "game archive skipped");
                        return None;
                    }
                };
                let dlc = archive
                    .strip_prefix("update/x64/dlcpacks/")
                    .and_then(|a| a.split('/').next())
                    .map(|n| (n.to_lowercase(), dlc_order(&mut r)));
                let order = match &dlc {
                    Some((_, o)) => o * 2,
                    None if archive.starts_with("update/") => -500,
                    None => -1000,
                };
                let walked = r.walk(&mut |e| {
                    let name = e.name.to_ascii_lowercase();
                    if name.starts_with("w_") && naming::parse_file_name(&name).is_some() {
                        out.push((name, GameFile { archive: archive.clone(), inner: e.path, size: e.size, order }));
                    }
                });
                if let Err(e) = walked {
                    tracing::warn!(%archive, %e, "game archive incomplete");
                }
                Some((dlc, out))
            })
            .collect();
        let orders: HashMap<String, i64> = found.iter().filter_map(|(d, _)| d.clone()).collect();
        let mut files: HashMap<String, GameFile> = HashMap::new();
        for (name, mut f) in found.into_iter().flat_map(|(_, f)| f) {
            // update.rpf/dlc_patch/<dlc>/ replaces files of exactly that DLC
            if let Some(dlc) = f.inner.to_lowercase().strip_prefix("dlc_patch/").and_then(|p| p.split('/').next()) {
                match orders.get(dlc) {
                    Some(o) => f.order = o * 2 + 1,
                    None => continue,
                }
            }
            if files.get(&name).is_none_or(|old| (f.order, &f.archive) > (old.order, &old.archive)) {
                files.insert(name, f);
            }
        }
        Ok(Self { root: root.to_path_buf(), files })
    }

    pub fn get(&self, file_name: &str) -> Option<&GameFile> {
        self.files.get(&file_name.to_ascii_lowercase())
    }

    /// File names of one model that exist in the game, close-up version first.
    pub fn of_model(&self, model: &str, role: Role) -> Vec<String> {
        let names = match role {
            Role::Drawable => [format!("{model}_hi.ydr"), format!("{model}.ydr")],
            Role::Texture => [format!("{model}+hi.ytd"), format!("{model}.ytd")],
        };
        names.into_iter().filter(|n| self.files.contains_key(n)).collect()
    }

    pub fn weapons(&self) -> Vec<GameWeapon> {
        let mut map: BTreeMap<(String, String), (std::collections::BTreeSet<String>, u64)> = BTreeMap::new();
        for (name, f) in &self.files {
            let Some(n) = naming::parse_file_name(name) else { continue };
            let e = map.entry((n.category, n.weapon)).or_default();
            e.0.insert(n.model);
            e.1 += f.size;
        }
        map.into_iter()
            .map(|((category, weapon), (models, bytes))| GameWeapon { weapon, category, models: models.into_iter().collect(), bytes })
            .collect()
    }
}

/// Look for CodeWalker where people unpack downloads. Bounded, never the whole disk.
fn find_codewalker() -> Option<PathBuf> {
    [dirs::download_dir(), dirs::desktop_dir(), dirs::document_dir()]
        .into_iter()
        .flatten()
        .find_map(|d| {
            walkdir::WalkDir::new(d)
                .max_depth(5)
                .into_iter()
                .filter_entry(|e| {
                    let n = e.file_name().to_string_lossy();
                    !(n == "node_modules" || n == "target" || n.starts_with('.'))
                })
                .take(60_000)
                .flatten()
                .find(|e| e.file_name().eq_ignore_ascii_case("CodeWalker.Core.dll"))
                .map(|e| e.into_path())
        })
}

impl Engine {
    fn key_dir(&self) -> PathBuf {
        self.paths().data_dir.join("gta-keys")
    }

    pub fn gta_dir(&self) -> Option<PathBuf> {
        settings::gta_installation(self.settings().gta_dir.as_deref())
    }

    pub fn game_status(&self) -> GameStatus {
        let gta = self.gta_dir();
        let unlocked = self.game_keys().is_some();
        let fivem = dirs::data_local_dir().map(|d| d.join("FiveM/FiveM.app")).filter(|d| d.is_dir());
        GameStatus {
            mods_loader: gta.as_ref().is_some_and(|g| g.join("OpenIV.asi").is_file() || g.join("OpenRPF.asi").is_file()),
            codewalker: if unlocked { None } else { find_codewalker().map(|p| p.display().to_string()) },
            gta_dir: gta.map(|p| p.display().to_string()),
            unlocked,
            fivem_mods_dir: fivem.map(|d| d.join("mods").display().to_string()),
        }
    }

    pub fn game_keys(&self) -> Option<Arc<GtaKeys>> {
        let mut k = self.game.keys.lock().unwrap_or_else(|e| e.into_inner());
        if k.is_none() {
            *k = crate::gamekeys::load(&self.key_dir()).ok().map(Arc::new);
        }
        k.clone()
    }

    /// Read the archive keys once; see [`crate::gamekeys`].
    pub fn unlock_game(&self, codewalker_dll: &Path) -> Result<()> {
        let gta = self.gta_dir().ok_or_else(|| CoreError::NotFound("GTA V (Legacy)".into()))?;
        let keys = crate::gamekeys::create(&gta.join("GTA5.exe"), codewalker_dll, &self.key_dir())?;
        // prove that the keys fit before anything relies on them
        Rpf::open(&gta.join("update/update.rpf"), Some(Arc::new(keys)))?;
        *self.game.keys.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *self.game.index.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
    }

    /// Index of the game's weapon files; built on first use (about a second).
    pub fn game_files(&self) -> Result<Arc<GameFiles>> {
        let root = self.gta_dir().ok_or_else(|| CoreError::NotFound("GTA V (Legacy)".into()))?;
        let keys = self.game_keys().ok_or_else(|| {
            CoreError::Invalid("Die Spielarchive sind noch gesperrt. Bitte unter Einstellungen → GTA V freischalten.".into())
        })?;
        let mut index = self.game.index.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = index.as_ref().filter(|i| i.root == root) {
            return Ok(i.clone());
        }
        let i = Arc::new(GameFiles::scan(&root, Some(keys))?);
        *index = Some(i.clone());
        Ok(i)
    }

    /// Original file from the game in the local cache, `None` if the game has none.
    pub fn game_file(&self, name: &str) -> Result<Option<PathBuf>> {
        let index = self.game_files()?;
        let Some(f) = index.get(name) else { return Ok(None) };
        let archive = index.root.join(&f.archive);
        let m = archive.metadata().map_err(|e| CoreError::io(&archive, e))?;
        let id = blake3::hash(format!("{}|{}|{}|{:?}", f.archive, f.inner, m.len(), m.modified().ok()).as_bytes());
        let path = self.paths().data_dir.join("game-cache").join(&id.to_hex()[..16]).join(name.to_ascii_lowercase());
        if !path.is_file() {
            let data = Rpf::open(&archive, self.game_keys())?.read(&f.inner)?;
            fsutil::write_atomic(&path, &data)?;
        }
        Ok(Some(path))
    }

    /// Copy originals into the project folder and import them, as a starting
    /// point for a skin. Files that are already there are kept.
    pub fn start_game_copy(&self, models: Vec<String>) -> Result<u64> {
        if models.is_empty() || models.len() > 200 {
            return Err(CoreError::Invalid("1–200 Modelle auswählen".into()));
        }
        let index = self.game_files()?;
        let p = self.current()?;
        let mut names = Vec::new();
        for m in &models {
            let m = m.to_ascii_lowercase();
            let of: Vec<String> =
                [Role::Drawable, Role::Texture].into_iter().flat_map(|r| index.of_model(&m, r)).collect();
            if of.is_empty() {
                return Err(CoreError::NotFound(format!("{m} im Spiel")));
            }
            names.extend(of);
        }
        let mut todo = Vec::new();
        let mut folders = std::collections::BTreeSet::new();
        for name in names {
            let weapon = naming::parse_file_name(&name).map(|n| n.weapon).unwrap_or_default();
            let folder = p.root.join("game").join(&weapon);
            let target = folder.join("stream").join(&name);
            folders.insert(folder);
            if let (false, Some(src)) = (target.exists(), self.game_file(&name)?) {
                todo.push((src, target));
            }
        }
        let copied = todo.len();
        for (src, target) in todo {
            let data = std::fs::read(&src).map_err(|e| CoreError::io(&src, e))?;
            fsutil::write_atomic(&target, &data)?;
        }
        tracing::info!(copied, "game originals copied");
        self.start_import(folders.into_iter().map(|f| f.display().to_string()).collect())
    }

    /// Refuse to change anything in the game folder except the `mods` folder.
    pub fn check_writable_archive(&self, path: &Path) -> Result<()> {
        let inside = |root: &Path| crate::txn::key(&path.display().to_string()).starts_with(&(crate::txn::key(&root.display().to_string()) + "\\"));
        if !path.is_absolute() || path.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
            return Err(CoreError::Invalid("Vollständigen Pfad angeben".into()));
        }
        match self.gta_dir() {
            Some(g) if inside(&g) && !inside(&g.join("mods")) => Err(CoreError::Invalid(
                "Originalarchive des Spiels werden nie verändert. Bitte die Kopie im mods-Ordner bearbeiten.".into(),
            )),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::JobCtx;
    use crate::rpf::{Source, Tree};

    fn write(root: &Path, archive: &str, files: &[(&str, &str)]) {
        let p = root.join(archive);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        let mut t = Tree::default();
        for (n, c) in files {
            t.put(n, Source::Bytes(Arc::new(c.as_bytes().to_vec()))).unwrap();
        }
        crate::rpf::write(&t, &p, None, &JobCtx::detached()).unwrap();
    }

    #[test]
    fn the_version_the_game_uses_wins() {
        let tmp = tempfile::tempdir().unwrap();
        let g = tmp.path();
        let w = "x64/models/weapons.rpf";
        let order = |n: i32| format!("<SSetupData><order value=\"{n}\" /></SSetupData>");
        write(g, "x64e.rpf", &[("models/weapons.rpf/w_ar_a.ytd", "base"), ("models/weapons.rpf/w_ar_b.ytd", "base")]);
        write(g, "update/x64/dlcpacks/late/dlc.rpf", &[("setup2.xml", &order(9)), (&format!("{w}/w_ar_a.ytd"), "late")]);
        write(g, "update/x64/dlcpacks/early/dlc.rpf", &[("setup2.xml", &order(3)), (&format!("{w}/w_ar_a.ytd"), "early"), (&format!("{w}/w_ar_a+hi.ytd"), "early")]);
        write(g, "update/update.rpf", &[
            ("dlc_patch/early/x64/w.rpf/w_ar_a.ytd", "patched"),
            ("dlc_patch/early/x64/w.rpf/w_ar_a+hi.ytd", "patched"),
            ("dlc_patch/gone/x64/w.rpf/w_ar_b.ytd", "gone"),
        ]);
        let f = GameFiles::scan(g, None).unwrap();
        assert!(f.get("W_AR_A.ytd").unwrap().archive.contains("late"));
        assert!(f.get("w_ar_a+hi.ytd").unwrap().inner.starts_with("dlc_patch/early"));
        assert_eq!(f.get("w_ar_b.ytd").unwrap().archive, "x64e.rpf");
        assert_eq!(f.of_model("w_ar_a", Role::Texture), ["w_ar_a+hi.ytd", "w_ar_a.ytd"]);
        assert_eq!(f.weapons().len(), 2);
    }
}
