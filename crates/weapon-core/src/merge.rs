//! Merger: combine any number of packs (folders, single files, ZIP/RAR/7z,
//! RPF) into a FiveM resource, an RPF or the installed game.
//!
//! `scan` unpacks and compares, `plan` shows what will be written, `run` does
//! it. The sources are only read.

use crate::error::{CoreError, Result};
use crate::game::GameFiles;
use crate::jobs::JobCtx;
use crate::rpf::{self, Edit, Rpf};
use crate::{expand, fsutil, rpfedit, txn};
use gta_formats::{fxmanifest, naming};
use rage_rpf::GtaKeys;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Streamed files a weapon pack may contain.
const STREAM: &[&str] = &["ydr", "ytd", "yft", "ydd", "ycd", "ytyp"];

/// `data_file` type by file name, used when a pack has no manifest of its own.
const DATA: &[(&str, &str)] = &[
    ("weaponcomponents", "WEAPONCOMPONENTSINFO_FILE"),
    ("weaponarchetypes", "WEAPON_METADATA_FILE"),
    ("weaponanimations", "WEAPON_ANIMATIONS_FILE"),
    ("pedpersonality", "PED_PERSONALITY_FILE"),
    ("contentunlocks", "CONTENT_UNLOCKING_META_FILE"),
    ("loadouts", "LOADOUTS_FILE"),
    ("explosion", "EXPLOSION_INFO_FILE"),
    ("weapon", "WEAPONINFO_FILE"),
];

fn bad(e: impl std::fmt::Display) -> CoreError {
    CoreError::Invalid(e.to_string())
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Candidate {
    /// Index into [`Scan::sources`].
    pub source: usize,
    pub path: String,
    pub size: u64,
    pub hash: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MergeFile {
    /// Lower-case file name; for data files the path below `data/`.
    pub key: String,
    /// model | texture | other | data
    pub kind: &'static str,
    /// `data_file` type of a data file.
    pub data_type: Option<String>,
    pub model: Option<String>,
    pub weapon: Option<String>,
    pub category: Option<String>,
    pub candidates: Vec<Candidate>,
    /// Several sources bring different versions.
    pub conflict: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MergeSource {
    pub name: String,
    pub path: String,
    pub files: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Scan {
    pub id: String,
    pub sources: Vec<MergeSource>,
    pub files: Vec<MergeFile>,
    pub warnings: Vec<String>,
}

fn ext(p: &Path) -> String {
    p.extension().unwrap_or_default().to_string_lossy().to_ascii_lowercase()
}
fn file_name(p: &Path) -> String {
    p.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// `data_file` types declared by the manifests in `files`, by absolute path.
fn declared(files: &[PathBuf]) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for m in files {
        let legacy = match file_name(m).to_ascii_lowercase().as_str() {
            "fxmanifest.lua" => false,
            "__resource.lua" => true,
            _ => continue,
        };
        let (Ok(text), Some(root)) = (std::fs::read(m), m.parent()) else { continue };
        for d in fxmanifest::parse(&String::from_utf8_lossy(&text), legacy).data_files {
            let whole = txn::key(&root.join(&d.path).display().to_string());
            // the usual wildcards: `data/**/weapons.meta`, `*.meta`
            match whole.rsplit_once('*') {
                None => {
                    out.insert(whole, d.kind);
                }
                Some((_, tail)) => {
                    let head = whole.split('*').next().unwrap_or("").to_string();
                    for f in files {
                        let k = txn::key(&f.display().to_string());
                        if k.starts_with(&head) && k.ends_with(tail) {
                            out.entry(k).or_insert_with(|| d.kind.clone());
                        }
                    }
                }
            }
        }
    }
    out
}

pub fn scan(inputs: &[PathBuf], staging: &Path, keys: Option<Arc<GtaKeys>>, ctx: &JobCtx) -> Result<Scan> {
    if inputs.is_empty() || inputs.len() > 200 {
        return Err(bad("1–200 Quellen auswählen"));
    }
    let mut warnings = Vec::new();
    let mut sources: Vec<MergeSource> = Vec::new();
    // (source, path, key, kind, data type)
    let mut found: Vec<(usize, PathBuf, String, &'static str, Option<String>)> = Vec::new();
    for (i, input) in inputs.iter().enumerate() {
        ctx.check()?;
        ctx.progress("unpack", i as u64, inputs.len() as u64);
        let e = expand::expand(std::slice::from_ref(input), &staging.join(i.to_string()), keys.clone())?;
        warnings.extend(e.warnings);
        let mut name = fsutil::sanitize_file_name(&input.file_stem().unwrap_or_default().to_string_lossy());
        while sources.iter().any(|s| s.name.eq_ignore_ascii_case(&name)) {
            name.push('_');
        }
        let before = found.len();
        for root in e.sources.iter().map(PathBuf::from) {
            let files = if root.is_file() { vec![root.clone()] } else { expand::walk_files(&root) };
            let types = declared(&files);
            for f in &files {
                let lower = file_name(f).to_ascii_lowercase();
                let kind = ext(f);
                if STREAM.contains(&kind.as_str()) {
                    let k = match kind.as_str() {
                        "ydr" => "model",
                        "ytd" => "texture",
                        _ => "other",
                    };
                    found.push((i, f.clone(), lower, k, None));
                } else if kind == "meta" {
                    let known = types.get(&txn::key(&f.display().to_string())).cloned().or_else(|| {
                        DATA.iter().find(|(n, _)| lower.contains(n)).map(|(_, t)| t.to_string())
                    });
                    match known {
                        Some(t) => {
                            let rel = f.strip_prefix(&root).map(|r| r.to_string_lossy().replace('\\', "/")).unwrap_or(lower);
                            let rel = if rel.is_empty() { file_name(f) } else { rel };
                            found.push((i, f.clone(), format!("{name}/{rel}"), "data", Some(t)));
                        }
                        None => warnings.push(format!("{name}: {lower} hat keinen bekannten Typ und wird nicht übernommen.")),
                    }
                } else if kind == "lua" && lower != "fxmanifest.lua" && lower != "__resource.lua" {
                    warnings.push(format!("{name}: Skript {lower} wird aus Sicherheitsgründen nicht übernommen."));
                }
            }
        }
        if found.len() == before {
            warnings.push(format!("{name}: keine Waffendateien gefunden."));
        }
        sources.push(MergeSource { name, path: input.display().to_string(), files: found.len() - before });
    }
    if found.is_empty() {
        return Err(bad(warnings.first().cloned().unwrap_or_else(|| "Keine Waffendateien gefunden".into())));
    }
    let total = found.len() as u64;
    let hashed: Vec<Candidate> = found
        .par_iter()
        .map(|(source, path, ..)| {
            ctx.check()?;
            let hash = txn::hash_file(path).map_err(|e| CoreError::io(path, e))?;
            let size = path.metadata().map_err(|e| CoreError::io(path, e))?.len();
            Ok(Candidate { source: *source, path: path.display().to_string(), size, hash })
        })
        .collect::<Result<_>>()?;
    ctx.progress("compare", total, total);
    let mut files: BTreeMap<String, MergeFile> = BTreeMap::new();
    for ((_, _, key, kind, data_type), c) in found.into_iter().zip(hashed) {
        let f = files.entry(key.to_ascii_lowercase()).or_insert_with(|| {
            let n = naming::parse_file_name(&key);
            MergeFile {
                key,
                kind,
                data_type,
                model: n.as_ref().map(|n| n.model.clone()),
                weapon: n.as_ref().map(|n| n.weapon.clone()),
                category: n.map(|n| n.category),
                candidates: Vec::new(),
                conflict: false,
            }
        });
        // identical copies are one candidate, the later source wins
        f.candidates.retain(|o| o.hash != c.hash);
        f.candidates.push(c);
        f.conflict = f.candidates.len() > 1;
    }
    Ok(Scan { id: uuid::Uuid::new_v4().simple().to_string(), sources, files: files.into_values().collect(), warnings })
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Output {
    /// FiveM resource `folder/name`; an existing one is extended.
    Resource { folder: String, name: String },
    /// Client mod for FiveM's own `mods` folder.
    FivemMod { path: String },
    /// Any other RPF; an existing one is extended.
    Rpf { path: String },
    /// Single player: replaces the files the game uses, in the `mods` folder.
    Game,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    pub scan_id: String,
    /// Chosen source per file key for conflicts; default: the last source.
    #[serde(default)]
    pub picks: BTreeMap<String, usize>,
    /// File keys to leave out.
    #[serde(default)]
    pub skip: BTreeSet<String>,
    /// Also deliver the close-up texture file if only the normal one was made.
    #[serde(default = "yes")]
    pub fill_hi: bool,
    pub output: Output,
}
fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanEntry {
    pub key: String,
    pub source: String,
    /// File or `archive.rpf/inner/path` that is written.
    pub target: String,
    /// new | replace | same
    pub action: &'static str,
    pub size: u64,
    #[serde(skip)]
    from: PathBuf,
    /// Archive to change and path inside, only for RPF outputs.
    #[serde(skip)]
    archive: Option<(PathBuf, String)>,
    #[serde(skip)]
    data_type: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    pub target: String,
    pub entries: Vec<PlanEntry>,
    pub warnings: Vec<String>,
    pub bytes: u64,
}

/// What the plan may ask about the installed game; `None` while it is locked.
pub struct Context {
    pub game: Option<Arc<GameFiles>>,
    pub keys: Option<Arc<GtaKeys>>,
}

fn chosen<'a>(scan: &'a Scan, req: &Request) -> Result<Vec<(&'a MergeFile, &'a Candidate)>> {
    scan.files
        .iter()
        .filter(|f| !req.skip.contains(&f.key))
        .map(|f| {
            let c = match req.picks.get(&f.key) {
                Some(i) => f
                    .candidates
                    .iter()
                    .find(|c| c.source == *i)
                    .ok_or_else(|| bad(format!("{}: diese Quelle enthält die Datei nicht.", f.key)))?,
                None => f.candidates.last().ok_or_else(|| bad("Keine Quelle"))?,
            };
            Ok((f, c))
        })
        .collect()
}

pub fn plan(scan: &Scan, req: &Request, cx: &Context) -> Result<Plan> {
    let mut entries: Vec<PlanEntry> = Vec::new();
    let mut warnings = Vec::new();
    for (f, c) in chosen(scan, req)? {
        entries.push(PlanEntry {
            key: f.key.clone(),
            source: scan.sources[c.source].name.clone(),
            target: String::new(),
            action: "new",
            size: c.size,
            from: PathBuf::from(&c.path),
            archive: None,
            data_type: f.data_type.clone(),
        });
    }
    // The game switches to `+hi` up close, so a skin without it seems to vanish.
    let have: BTreeSet<String> = entries.iter().map(|e| e.key.to_ascii_lowercase()).collect();
    for i in 0..entries.len() {
        let e = entries[i].clone();
        let Some(base) = e.key.to_ascii_lowercase().strip_suffix(".ytd").map(str::to_string) else { continue };
        let hi = format!("{base}+hi.ytd");
        let in_game = cx.game.as_ref().is_some_and(|g| g.get(&hi).is_some());
        if base.ends_with("+hi") || have.contains(&hi) || !in_game || req.skip.contains(&hi) {
            continue;
        }
        if req.fill_hi {
            warnings.push(format!("{hi} fehlt in den Quellen und wird aus {} erzeugt.", e.key));
            entries.push(PlanEntry { key: hi, ..e });
        } else {
            warnings.push(format!("{hi} fehlt: Aus der Nähe zeigt das Spiel weiter die Originaltextur."));
        }
    }
    let target = match &req.output {
        Output::Resource { folder, name } => plan_resource(folder, name, &mut entries)?,
        Output::FivemMod { path } => plan_rpf(path, true, &mut entries, &mut warnings, cx)?,
        Output::Rpf { path } => plan_rpf(path, false, &mut entries, &mut warnings, cx)?,
        Output::Game => plan_game(&mut entries, &mut warnings, cx)?,
    };
    if entries.is_empty() {
        return Err(bad("Es bleibt keine Datei übrig, die geschrieben werden könnte."));
    }
    entries.sort_by(|a, b| a.key.cmp(&b.key));
    let bytes = entries.iter().filter(|e| e.action != "same").map(|e| e.size).sum();
    Ok(Plan { target, entries, warnings, bytes })
}

fn resource_root(folder: &str, name: &str) -> Result<PathBuf> {
    let folder = PathBuf::from(folder);
    let ok = !name.is_empty() && name.len() <= 64 && name.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'));
    if !ok {
        return Err(bad("Der Ressourcenname darf nur Buchstaben, Ziffern, - und _ enthalten."));
    }
    if !folder.is_absolute() {
        return Err(bad("Zielordner auswählen"));
    }
    Ok(folder.join(name))
}

fn plan_resource(folder: &str, name: &str, entries: &mut [PlanEntry]) -> Result<String> {
    let root = resource_root(folder, name)?;
    let mut present: HashMap<String, PathBuf> = HashMap::new();
    if root.is_dir() {
        for f in expand::walk_files(&root) {
            if STREAM.contains(&ext(&f).as_str()) {
                present.insert(file_name(&f).to_ascii_lowercase(), f);
            }
        }
    }
    for e in entries {
        let to = match (&e.data_type, present.get(&e.key.to_ascii_lowercase())) {
            (Some(_), _) => root.join("data").join(&e.key),
            (None, Some(old)) => old.clone(),
            (None, None) => root.join("stream").join(&e.key),
        };
        e.action = compare(&e.from, &to);
        e.target = to.display().to_string();
    }
    Ok(root.display().to_string())
}

fn compare(from: &Path, to: &Path) -> &'static str {
    if !to.exists() {
        return "new";
    }
    match (txn::hash_file(from), txn::hash_file(to)) {
        (Ok(a), Ok(b)) if a == b => "same",
        _ => "replace",
    }
}

const MOD_ARCHIVES: [&str; 2] = ["update\\update.rpf", "x64\\models\\cdimages\\weapons.rpf"];

fn plan_rpf(path: &str, fivem: bool, entries: &mut Vec<PlanEntry>, warnings: &mut Vec<String>, cx: &Context) -> Result<String> {
    let archive = PathBuf::from(path);
    if !archive.is_absolute() || !rpf::is_rpf(&file_name(&archive)) {
        return Err(bad("Zieldatei mit der Endung .rpf angeben"));
    }
    let data = entries.iter().filter(|e| e.data_type.is_some()).count();
    if data > 0 {
        entries.retain(|e| e.data_type.is_none());
        warnings.push(format!(
            "{data} Datendateien (.meta) funktionieren nur in einer FiveM-Ressource und werden hier ausgelassen."
        ));
    }
    let mut present: HashMap<String, String> = HashMap::new();
    let mut old = if archive.is_file() { Some(Rpf::open(&archive, cx.keys.clone())?) } else { None };
    if let Some(r) = &mut old {
        if fivem && r.kind_of("assembly.xml")?.is_none() {
            return Err(bad(format!("{} ist kein FiveM-Mod-Paket (assembly.xml fehlt).", archive.display())));
        }
        r.walk(&mut |e| {
            present.insert(e.name.to_ascii_lowercase(), e.path);
        })?;
    }
    // new files go where the archive keeps its other weapon files
    let mut folders: BTreeMap<&str, usize> = BTreeMap::new();
    for p in present.values().filter(|p| STREAM.contains(&ext(Path::new(p)).as_str())) {
        *folders.entry(p.rsplit_once('/').map_or("", |(f, _)| f)).or_default() += 1;
    }
    let folder = if fivem { "content" } else { folders.iter().max_by_key(|(_, n)| **n).map_or("", |(f, _)| f) }.to_string();
    for e in entries.iter_mut() {
        let inner = match present.get(&e.key.to_ascii_lowercase()) {
            Some(p) => {
                let (r, new) = (old.as_mut().ok_or_else(|| bad("Archiv fehlt"))?, std::fs::read(&e.from).map_err(|x| CoreError::io(&e.from, x))?);
                e.action = if r.read(p)?.get(8..) == new.get(8..) { "same" } else { "replace" };
                p.clone()
            }
            None if folder.is_empty() => e.key.clone(),
            None => format!("{folder}/{}", e.key),
        };
        e.target = format!("{}/{inner}", file_name(&archive));
        e.archive = Some((archive.clone(), inner));
    }
    Ok(archive.display().to_string())
}

fn plan_game(entries: &mut Vec<PlanEntry>, warnings: &mut Vec<String>, cx: &Context) -> Result<String> {
    let game = cx.game.as_ref().ok_or_else(|| {
        bad("Für den Singleplayer müssen die Spielarchive unter Einstellungen → GTA V freigeschaltet sein.")
    })?;
    let mods = game.root.join("mods");
    entries.retain_mut(|e| {
        let sibling = naming::parse_file_name(&e.key).and_then(|n| {
            let mut names = game.of_model(&n.model, n.role);
            names.extend(game.of_model(&n.model, naming::Role::Drawable));
            names.into_iter().find_map(|n| game.get(&n))
        });
        let Some(f) = game.get(&e.key).or(sibling).filter(|_| e.data_type.is_none()) else {
            warnings.push(format!("{}: gibt es im Spiel nicht und wird ausgelassen (Addon-Waffen brauchen eine FiveM-Ressource).", e.key));
            return false;
        };
        let folder = f.inner.rsplit_once('/').map_or("", |(d, _)| d);
        let inner = if folder.is_empty() { e.key.clone() } else { format!("{folder}/{}", e.key) };
        e.action = if game.get(&e.key).is_some() { "replace" } else { "new" };
        e.target = format!("mods/{}/{inner}", f.archive);
        e.archive = Some((mods.join(&f.archive), inner));
        true
    });
    Ok(mods.display().to_string())
}

fn xml(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// Package description FiveM needs in the root of a client mod.
fn assembly(name: &str, id: &str, files: &BTreeSet<String>) -> String {
    let adds: String = files
        .iter()
        .map(|f| format!("        <add source=\"{0}\">{0}</add>\r\n", xml(f)))
        .collect();
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\r\n<package version=\"2.2\" id=\"{{{id}}}\" target=\"Five\">\r\n  <metadata>\r\n    <name>{}</name>\r\n    <version><major>1</major><minor>0</minor></version>\r\n    <author><displayName>STAR Weapon Manager</displayName></author>\r\n    <description><![CDATA[Weapon skins]]></description>\r\n  </metadata>\r\n  <content>\r\n    <archive path=\"{}\" createIfNotExist=\"False\" type=\"RPF7\">\r\n      <archive path=\"{}\" createIfNotExist=\"True\" type=\"RPF7\">\r\n{adds}      </archive>\r\n    </archive>\r\n  </content>\r\n</package>\r\n",
        xml(name), MOD_ARCHIVES[0], MOD_ARCHIVES[1],
    )
}

fn manifest_line(path: &str, kind: &str) -> String {
    format!("data_file '{kind}' '{path}'\n")
}

/// Write the planned files. Existing files are backed up for undo.
pub fn run(plan: &Plan, req: &Request, cx: &Context, dirs: &crate::settings::AppPaths, ctx: &JobCtx) -> Result<Value> {
    let todo: Vec<&PlanEntry> = plan.entries.iter().filter(|e| e.action != "same").collect();
    let summary = |undo: Value| json!({ "target": plan.target, "written": todo.len(), "unchanged": plan.entries.len() - todo.len(), "undo": undo });
    if todo.is_empty() {
        return Ok(summary(Value::Null));
    }
    if let Output::Resource { folder, name } = &req.output {
        let root = resource_root(folder, name)?;
        let mut change = txn::Change::default();
        for e in &todo {
            let to = Path::new(&e.target);
            if e.action == "replace" {
                let data = std::fs::read(&e.from).map_err(|x| CoreError::io(&e.from, x))?;
                change.modify(to, data)?;
            } else {
                change.copy(&e.from, to)?;
            }
        }
        let lines: Vec<(String, &str)> = plan
            .entries
            .iter()
            .filter_map(|e| Some((format!("data/{}", e.key), e.data_type.as_deref()?)))
            .collect();
        let file = root.join("fxmanifest.lua");
        if file.is_file() {
            let old = std::fs::read(&file).map_err(|e| CoreError::io(&file, e))?;
            let known: BTreeSet<String> = fxmanifest::parse(&String::from_utf8_lossy(&old), false)
                .data_files
                .into_iter()
                .map(|d| d.path.to_ascii_lowercase())
                .collect();
            let add: String = lines
                .iter()
                .filter(|(p, _)| !known.contains(&p.to_ascii_lowercase()))
                .map(|(p, k)| format!("file '{p}'\n{}", manifest_line(p, k)))
                .collect();
            if !add.is_empty() {
                change.modify(&file, [&old[..], b"\n", add.as_bytes()].concat())?;
            }
        } else if !root.join("__resource.lua").is_file() {
            let mut text = String::from("fx_version 'cerulean'\ngame 'gta5'\n\ndescription 'Weapon skins'\nversion '1.0.0'\n");
            if !lines.is_empty() {
                let list: String = lines.iter().map(|(p, _)| format!("    '{p}',\n")).collect();
                text += &format!("\nfiles {{\n{list}}}\n\n");
                text.extend(lines.iter().map(|(p, k)| manifest_line(p, k)));
            }
            change.create(&file, text.into_bytes());
        }
        let r = txn::execute(&change, &format!("Merger: {name}"), "merge", std::slice::from_ref(&plan.target), Value::Null, &dirs.data_dir.join("changes"), ctx)?;
        return Ok(summary(json!({ "change": r.backup_dir })));
    }

    let mut by_archive: BTreeMap<&PathBuf, Vec<Edit>> = BTreeMap::new();
    for e in &todo {
        let (archive, inner) = e.archive.as_ref().ok_or_else(|| bad("Archiv fehlt"))?;
        by_archive.entry(archive).or_default().push(Edit::Put { path: inner.clone(), source: e.from.clone() });
    }
    let backups = dirs.data_dir.join("rpf-backups");
    let temp = tempfile::tempdir().map_err(|e| CoreError::io(Path::new("temp"), e))?;
    if let Output::FivemMod { path } = &req.output {
        let archive = PathBuf::from(path);
        let mut names: BTreeSet<String> = plan.entries.iter().map(|e| e.key.clone()).collect();
        let mut id = uuid::Uuid::new_v4().to_string().to_uppercase();
        if archive.is_file() {
            let mut r = Rpf::open(&archive, cx.keys.clone())?;
            if !String::from_utf8_lossy(&r.read("assembly.xml")?).contains("STAR Weapon Manager") {
                return Err(bad("Dieses Mod-Paket stammt aus einem anderen Programm. Bitte als Quelle hinzufügen und in eine neue Datei schreiben."));
            }
            names.extend(r.files_below("content")?.iter().filter_map(|p| p.strip_prefix("content/").map(str::to_string)));
            id = String::from_utf8_lossy(&r.read("assembly.xml")?).split(['{', '}']).nth(1).unwrap_or(&id).to_string();
        }
        let file = temp.path().join("assembly.xml");
        let title = archive.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        std::fs::write(&file, assembly(&title, &id, &names)).map_err(|e| CoreError::io(&file, e))?;
        by_archive.entry(todo.first().and_then(|e| e.archive.as_ref()).map(|a| &a.0).ok_or_else(|| bad("Archiv fehlt"))?)
            .or_default()
            .push(Edit::Put { path: "assembly.xml".into(), source: file });
    }
    let mut undo: Vec<String> = Vec::new();
    for (archive, edits) in by_archive {
        let base = cx.game.as_ref().and_then(|g| Some(g.root.join(archive.strip_prefix(g.root.join("mods")).ok()?)));
        let done = rpfedit::apply(archive, base.as_deref(), &edits, "Merger", cx.keys.clone(), &backups, ctx);
        match done {
            Ok(h) => undo.push(h.id),
            Err(e) => {
                // all archives or none
                for id in undo.iter().rev() {
                    if let Err(u) = rpfedit::undo(id, cx.keys.clone(), &backups, &JobCtx::detached()) {
                        tracing::error!(%u, id, "rollback failed");
                        return Err(bad(format!("{e} – Zurücknehmen von {id} fehlgeschlagen: {u}")));
                    }
                }
                return Err(e);
            }
        }
    }
    Ok(summary(json!({ "rpf": undo })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::AppPaths;

    struct Env {
        tmp: tempfile::TempDir,
        dirs: AppPaths,
    }
    impl Env {
        fn new() -> Self {
            let tmp = tempfile::tempdir().unwrap();
            let dirs = AppPaths::at(tmp.path().join("data"));
            Self { tmp, dirs }
        }
        fn p(&self, s: &str) -> PathBuf {
            self.tmp.path().join(s)
        }
        fn file(&self, s: &str, c: &str) {
            let p = self.p(s);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, c).unwrap();
        }
        fn scan(&self, inputs: &[&str]) -> Scan {
            let v: Vec<PathBuf> = inputs.iter().map(|s| self.p(s)).collect();
            let stage = self.p(&format!("stage{}", uuid::Uuid::new_v4().simple()));
            scan(&v, &stage, None, &JobCtx::detached()).unwrap()
        }
        fn run(&self, s: &Scan, output: Output, change: impl Fn(&mut Request)) -> (Plan, Value) {
            let mut req = Request { scan_id: s.id.clone(), picks: BTreeMap::new(), skip: BTreeSet::new(), fill_hi: true, output };
            change(&mut req);
            let cx = Context { game: None, keys: None };
            let p = plan(s, &req, &cx).unwrap();
            let v = run(&p, &req, &cx, &self.dirs, &JobCtx::detached()).unwrap();
            (p, v)
        }
    }

    fn two_packs() -> Env {
        let e = Env::new();
        e.file("gold/stream/w_ar_a.ytd", "gold a texture");
        e.file("gold/stream/w_ar_a.ydr", "same model");
        e.file("gold/client.lua", "print('x')");
        e.file("red/stream/sub/W_AR_A.ytd", "red a texture");
        e.file("red/stream/w_ar_a.ydr", "same model");
        e.file("red/data/custom.meta", "<x/>");
        e.file("red/data/weapons.meta", "<w/>");
        e.file("red/fxmanifest.lua", "game 'gta5'\ndata_file 'WEAPONINFO_FILE_PATCH' 'data/custom.meta'\n");
        e
    }

    #[test]
    fn resource_resolves_conflicts_and_can_be_extended_and_undone() {
        let e = two_packs();
        let s = e.scan(&["gold", "red"]);
        assert_eq!(s.files.iter().filter(|f| f.conflict).map(|f| f.key.as_str()).collect::<Vec<_>>(), ["w_ar_a.ytd"]);
        assert!(s.warnings.iter().any(|w| w.contains("client.lua")));
        let out = || Output::Resource { folder: e.tmp.path().display().to_string(), name: "skins".into() };
        e.run(&s, out(), |_| {});
        let read = |p: &str| std::fs::read_to_string(e.p(p)).unwrap();
        assert_eq!(read("skins/stream/w_ar_a.ytd"), "red a texture", "last source wins");
        assert!(!e.p("skins/client.lua").exists());
        let m = fxmanifest::parse(&read("skins/fxmanifest.lua"), false);
        let kinds: Vec<_> = m.data_files.iter().map(|d| (d.kind.as_str(), d.path.as_str())).collect();
        assert_eq!(kinds, [("WEAPONINFO_FILE_PATCH", "data/red/data/custom.meta"), ("WEAPONINFO_FILE", "data/red/data/weapons.meta")]);
        assert!(kinds.iter().all(|(_, p)| e.p("skins").join(p).is_file()));

        // extend the existing resource with the other choice
        let (p, v) = e.run(&s, out(), |r| {
            r.picks.insert("w_ar_a.ytd".into(), 0);
        });
        assert_eq!(p.entries.iter().filter(|x| x.action != "same").count(), 1);
        assert_eq!(read("skins/stream/w_ar_a.ytd"), "gold a texture");
        txn::undo(Path::new(v["undo"]["change"].as_str().unwrap())).unwrap();
        assert_eq!(read("skins/stream/w_ar_a.ytd"), "red a texture");
        // a repeated run has nothing to do
        assert_eq!(e.run(&s, out(), |_| {}).1["written"], 0);
    }

    #[test]
    fn rpfs_can_be_merged_into_new_and_existing_ones() {
        let e = two_packs();
        let path = e.p("a.rpf").display().to_string();
        e.run(&e.scan(&["gold"]), Output::Rpf { path: path.clone() }, |_| {});
        e.file("more/w_pi_b.ytd", "pistol");
        // an RPF is a source like any other
        let s = e.scan(&["a.rpf", "more", "red"]);
        let mods = e.p("mods/pack.rpf").display().to_string();
        let (p, _) = e.run(&s, Output::FivemMod { path: mods.clone() }, |_| {});
        assert!(p.warnings.iter().any(|w| w.contains(".meta")));
        let mut r = Rpf::open(Path::new(&mods), None).unwrap();
        assert_eq!(r.read("content/w_ar_a.ytd").unwrap(), b"red a texture");
        let xml = String::from_utf8(r.read("assembly.xml").unwrap()).unwrap();
        let id = xml.split(['{', '}']).nth(1).unwrap().to_string();
        assert_eq!(xml.matches("<add source=").count(), 3);
        assert_eq!(xml.matches("<archive path=").count(), 2, "FiveM only streams from two nested archives");
        drop(r);
        // extending keeps the package identity and lists old and new files
        e.file("extra/w_sg_c.ytd", "shotgun");
        e.run(&e.scan(&["extra"]), Output::FivemMod { path: mods.clone() }, |_| {});
        let mut r = Rpf::open(Path::new(&mods), None).unwrap();
        let xml = String::from_utf8(r.read("assembly.xml").unwrap()).unwrap();
        assert_eq!((xml.matches("<add source=").count(), xml.contains(&id)), (4, true));
        // appending to a plain archive replaces in place
        e.run(&s, Output::Rpf { path: path.clone() }, |r| { r.skip.insert("w_pi_b.ytd".into()); });
        let mut r = Rpf::open(Path::new(&path), None).unwrap();
        assert_eq!(r.read("w_ar_a.ytd").unwrap(), b"red a texture");
        assert!(r.kind_of("w_pi_b.ytd").unwrap().is_none());
    }

    #[test]
    fn single_player_only_touches_the_mods_folder() {
        let e = Env::new();
        let game = e.p("gta");
        let write = |archive: &str, files: &[(&str, &str)]| {
            let mut t = rpf::Tree::default();
            for (n, c) in files {
                t.put(n, rpf::Source::Bytes(Arc::new(c.as_bytes().to_vec()))).unwrap();
            }
            std::fs::create_dir_all(game.join(archive).parent().unwrap()).unwrap();
            rpf::write(&t, &game.join(archive), None, &JobCtx::detached()).unwrap();
        };
        write("x64e.rpf", &[("models/weapons.rpf/w_ar_a.ytd", "original"), ("models/weapons.rpf/w_ar_a+hi.ytd", "original hi"), ("other.txt", "keep")]);
        let original = std::fs::read(game.join("x64e.rpf")).unwrap();
        e.file("skin/w_ar_a.ytd", "a new skin");
        e.file("skin/w_ar_addon.ytd", "unknown");
        let cx = Context { game: Some(Arc::new(GameFiles::scan(&game, None).unwrap())), keys: None };
        let s = e.scan(&["skin"]);
        let req = Request { scan_id: String::new(), picks: BTreeMap::new(), skip: BTreeSet::new(), fill_hi: true, output: Output::Game };
        let p = plan(&s, &req, &cx).unwrap();
        assert_eq!(p.entries.len(), 2, "skin plus generated +hi, without the addon: {:?}", p.warnings);
        let v = run(&p, &req, &cx, &e.dirs, &JobCtx::detached()).unwrap();
        let mods = game.join("mods/x64e.rpf");
        let mut r = Rpf::open(&mods, None).unwrap();
        for n in ["w_ar_a.ytd", "w_ar_a+hi.ytd"] {
            assert_eq!(r.read(&format!("models/weapons.rpf/{n}")).unwrap(), b"a new skin");
        }
        assert_eq!(r.read("other.txt").unwrap(), b"keep");
        drop(r);
        assert_eq!(std::fs::read(game.join("x64e.rpf")).unwrap(), original);
        rpfedit::undo(v["undo"]["rpf"][0].as_str().unwrap(), None, &e.dirs.data_dir.join("rpf-backups"), &JobCtx::detached()).unwrap();
        assert!(!mods.exists());
    }
}
