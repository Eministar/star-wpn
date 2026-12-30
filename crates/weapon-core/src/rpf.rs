//! RPF7 archives: list, read and rebuild, also archives inside archives.
//!
//! Reading only ever loads the directory and the requested file, so the
//! multi-gigabyte game archives are fine. Writing always builds a complete new
//! open (unencrypted) archive next to the old one and replaces it atomically.

use crate::error::{CoreError, Result};
use crate::jobs::JobCtx;
use rage_rpf::{
    crypto::{decrypt_aes, decrypt_ng},
    GtaKeys,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const MAGIC: u32 = 0x5250_4637;
const OPEN: u32 = 0x4E45_504F;
const AES: u32 = 0x0FFF_FFF9;
const NG: u32 = 0x0FEF_FFFF;
const BLOCK: u64 = 512;
const DIR_MARK: u32 = 0x7FFF_FF00;
const RSC7: [u8; 4] = *b"RSC7";
const BIG: u64 = 0xFF_FFFF;
const MAX_FILE: u64 = 1 << 30;
const MAX_NESTING: usize = 8;

fn bad(e: impl std::fmt::Display) -> CoreError {
    CoreError::Invalid(e.to_string())
}

#[derive(Debug, Clone)]
pub enum Kind {
    Dir { first: usize, count: usize },
    /// `stored` bytes on disk; compressed when smaller than `size`.
    Binary { offset: u64, stored: u64, size: u64, packed: bool, encrypted: bool },
    Resource { offset: u64, stored: u64, sys: u32, gfx: u32, encrypted: bool },
}

#[derive(Debug, Clone)]
pub struct Node {
    pub name: String,
    pub kind: Kind,
}

/// Directory of one archive; offsets are absolute in the outermost file.
#[derive(Debug, Clone)]
struct Toc {
    encryption: u32,
    nodes: Vec<Node>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RpfEntry {
    pub name: String,
    /// Path inside the outermost archive, `/` separated.
    pub path: String,
    /// folder | archive | file
    pub kind: &'static str,
    pub size: u64,
    pub resource_version: Option<u32>,
}

pub struct Rpf {
    pub path: PathBuf,
    file: File,
    keys: Option<Arc<GtaKeys>>,
    tocs: BTreeMap<u64, Toc>,
}

fn le(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

pub fn is_rpf(name: &str) -> bool {
    name.len() > 4 && name.to_ascii_lowercase().ends_with(".rpf")
}

/// Normalised inner path. Rejects anything that could leave a target folder.
pub fn clean(path: &str) -> Result<String> {
    let parts: Vec<&str> = path.split(['/', '\\']).filter(|p| !p.is_empty()).collect();
    for p in &parts {
        if *p == "." || *p == ".." || p.chars().any(|c| c.is_control() || r#":*?"<>|"#.contains(c)) || !p.is_ascii() {
            return Err(bad(format!("Ungültiger Name im Archiv: {p}")));
        }
    }
    Ok(parts.join("/"))
}

impl Rpf {
    pub fn open(path: &Path, keys: Option<Arc<GtaKeys>>) -> Result<Self> {
        let file = File::open(path).map_err(|e| CoreError::io(path, e))?;
        let size = file.metadata().map_err(|e| CoreError::io(path, e))?.len();
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let mut r = Self { path: path.to_path_buf(), file, keys, tocs: BTreeMap::new() };
        r.load(0, size, &name)?;
        Ok(r)
    }

    fn bytes(&mut self, at: u64, len: u64) -> Result<Vec<u8>> {
        if len > MAX_FILE {
            return Err(bad("Datei im Archiv ist größer als 1 GiB."));
        }
        let mut b = vec![0; len as usize];
        self.file
            .seek(SeekFrom::Start(at))
            .and_then(|_| self.file.read_exact(&mut b))
            .map_err(|e| CoreError::io(&self.path, e))?;
        Ok(b)
    }

    fn decrypt(&self, encryption: u32, data: &[u8], name: &str, len: u64) -> Result<Vec<u8>> {
        let keys = || {
            self.keys.as_deref().ok_or_else(|| {
                bad(format!("{name} ist verschlüsselt. Bitte unter Einstellungen → GTA V die Spielarchive freischalten."))
            })
        };
        Ok(match encryption {
            0 | OPEN => data.to_vec(),
            AES => decrypt_aes(data, &keys()?.aes_key),
            NG => decrypt_ng(data, keys()?, name, len as u32),
            other => return Err(bad(format!("{name}: unbekannte Verschlüsselung {other:#x}"))),
        })
    }

    fn load(&mut self, start: u64, size: u64, name: &str) -> Result<()> {
        if self.tocs.contains_key(&start) {
            return Ok(());
        }
        let broken = || bad(format!("{name} ist kein gültiges RPF7-Archiv."));
        if size < 16 {
            return Err(broken());
        }
        let h = self.bytes(start, 16)?;
        let (count, names_field, encryption) = (le(&h, 4) as usize, le(&h, 8), le(&h, 12));
        let names_len = (names_field & 0x0FFF_FFFF) as usize;
        let shift = (names_field >> 28) & 7;
        if le(&h, 0) != MAGIC || count == 0 || count > 1_000_000 || 16 + (count * 16 + names_len) as u64 > size {
            return Err(broken());
        }
        let raw = self.bytes(start + 16, (count * 16 + names_len) as u64)?;
        let table = self.decrypt(encryption, &raw[..count * 16], name, size)?;
        let names = self.decrypt(encryption, &raw[count * 16..], name, size)?;
        let mut nodes = Vec::with_capacity(count);
        for e in table.chunks_exact(16) {
            let (a, b) = (le(e, 0), le(e, 4));
            let text = |at: usize| -> Result<String> {
                let s = names.get(at..).ok_or_else(broken)?;
                let end = s.iter().position(|c| *c == 0).ok_or_else(broken)?;
                Ok(String::from_utf8_lossy(&s[..end]).into_owned())
            };
            if b == DIR_MARK {
                let (first, n) = (le(e, 8) as usize, le(e, 12) as usize);
                // children always follow their folder, which also rules out loops
                if first.saturating_add(n) > count || (n > 0 && first <= nodes.len()) {
                    return Err(broken());
                }
                nodes.push(Node { name: text(a as usize)?, kind: Kind::Dir { first, count: n } });
                continue;
            }
            let name = text(((a & 0xFFFF) as usize) << shift)?;
            let mut stored = u64::from(a >> 16) | u64::from(b & 0xFF) << 16;
            let resource = b & 0x8000_0000 != 0;
            let offset = start + u64::from((b >> 8) & 0x7F_FFFF) * BLOCK;
            let kind = if resource {
                if stored == BIG {
                    let r = self.bytes(offset, 16)?;
                    stored = u64::from(r[7]) | u64::from(r[14]) << 8 | u64::from(r[5]) << 16 | u64::from(r[2]) << 24;
                }
                Kind::Resource { offset, stored, sys: le(e, 8), gfx: le(e, 12), encrypted: name.to_ascii_lowercase().ends_with(".ysc") }
            } else {
                let size = u64::from(le(e, 8));
                let packed = stored != 0;
                Kind::Binary { offset, stored: if packed { stored } else { size }, size, packed, encrypted: le(e, 12) == 1 }
            };
            if let Kind::Binary { stored, .. } | Kind::Resource { stored, .. } = kind {
                if offset - start + stored > size {
                    return Err(bad(format!("{name}: Daten liegen außerhalb des Archivs.")));
                }
            }
            nodes.push(Node { name, kind });
        }
        if !matches!(nodes[0].kind, Kind::Dir { .. }) {
            return Err(broken());
        }
        self.tocs.insert(start, Toc { encryption, nodes });
        Ok(())
    }

    /// Archive (by start offset) and node of an inner path. A path ending in a
    /// nested archive yields the archive file itself.
    fn find(&mut self, path: &str) -> Result<(u64, usize)> {
        let path = clean(path)?;
        let (mut toc, mut node) = (0u64, 0usize);
        for (depth, part) in path.split('/').filter(|p| !p.is_empty()).enumerate() {
            if depth > 64 {
                return Err(bad("Pfad zu tief"));
            }
            (toc, node) = self.enter(toc, node)?;
            let t = &self.tocs[&toc];
            let Kind::Dir { first, count } = t.nodes[node].kind else {
                return Err(CoreError::NotFound(path));
            };
            node = (first..first + count)
                .find(|i| t.nodes[*i].name.eq_ignore_ascii_case(part))
                .ok_or_else(|| CoreError::NotFound(path.clone()))?;
        }
        Ok((toc, node))
    }

    /// Step into a nested archive; folders and other files stay as they are.
    fn enter(&mut self, toc: u64, node: usize) -> Result<(u64, usize)> {
        let n = self.tocs[&toc].nodes[node].clone();
        match n.kind {
            Kind::Binary { offset, size, packed, encrypted, .. } if is_rpf(&n.name) => {
                if packed || encrypted {
                    return Err(bad(format!("{}: komprimiertes Unterarchiv wird nicht unterstützt.", n.name)));
                }
                self.load(offset, size, &n.name)?;
                Ok((offset, 0))
            }
            _ => Ok((toc, node)),
        }
    }

    pub fn list(&mut self, folder: &str) -> Result<Vec<RpfEntry>> {
        let folder = clean(folder)?;
        let (toc, node) = self.find(&folder)?;
        let (toc, node) = self.enter(toc, node)?;
        let t = &self.tocs[&toc];
        let Kind::Dir { first, count } = t.nodes[node].kind else {
            return Err(bad(format!("{folder} ist kein Ordner.")));
        };
        let mut out: Vec<RpfEntry> = t.nodes[first..first + count].iter().map(|n| entry(n, &folder)).collect();
        out.sort_by_cached_key(|e| (e.kind == "file", e.name.to_ascii_lowercase()));
        Ok(out)
    }

    /// Visit every file, including those in nested archives.
    pub fn walk(&mut self, f: &mut dyn FnMut(RpfEntry)) -> Result<()> {
        self.walk_in(0, 0, "", 0, f)
    }

    fn walk_in(&mut self, toc: u64, node: usize, at: &str, nesting: usize, f: &mut dyn FnMut(RpfEntry)) -> Result<()> {
        let Kind::Dir { first, count } = self.tocs[&toc].nodes[node].kind else { return Ok(()) };
        for i in first..first + count {
            let n = self.tocs[&toc].nodes[i].clone();
            let e = entry(&n, at);
            match e.kind {
                "folder" => self.walk_in(toc, i, &e.path, nesting, f)?,
                "archive" if nesting < MAX_NESTING => {
                    // one broken nested archive must not hide the others
                    match self.enter(toc, i) {
                        Ok((t, r)) => self.walk_in(t, r, &e.path, nesting + 1, f)?,
                        Err(err) => tracing::warn!(path = %e.path, %err, "nested archive skipped"),
                    }
                }
                _ => f(e),
            }
        }
        Ok(())
    }

    /// File content as it would be on disk (resources with their RSC7 header).
    pub fn read(&mut self, path: &str) -> Result<Vec<u8>> {
        let (toc, node) = self.find(path)?;
        self.read_node(toc, node)
    }

    fn read_node(&mut self, toc: u64, node: usize) -> Result<Vec<u8>> {
        let encryption = self.tocs[&toc].encryption;
        let n = self.tocs[&toc].nodes[node].clone();
        match n.kind {
            Kind::Dir { .. } => Err(bad(format!("{} ist ein Ordner.", n.name))),
            Kind::Binary { offset, stored, size, packed, encrypted } => {
                let mut b = self.bytes(offset, stored)?;
                if encrypted {
                    b = self.decrypt(encryption, &b, &n.name, size)?;
                }
                if packed {
                    let mut out = Vec::with_capacity(size.min(MAX_FILE) as usize);
                    flate2::read::DeflateDecoder::new(&b[..])
                        .take(size.min(MAX_FILE))
                        .read_to_end(&mut out)
                        .map_err(|e| bad(format!("{}: {e}", n.name)))?;
                    if out.len() as u64 != size {
                        return Err(bad(format!("{}: Daten unvollständig.", n.name)));
                    }
                    b = out;
                }
                Ok(b)
            }
            Kind::Resource { offset, stored, sys, gfx, encrypted } => {
                let mut b = self.bytes(offset, stored)?;
                if b.len() < 16 {
                    return Err(bad(format!("{}: Ressource unvollständig.", n.name)));
                }
                if encrypted && encryption != OPEN && encryption != 0 {
                    let body = self.decrypt(encryption, &b[16..], &n.name, stored)?;
                    b.truncate(16);
                    b.extend(body);
                }
                b[..4].copy_from_slice(&RSC7);
                b[4..8].copy_from_slice(&(((sys >> 28) << 4) | (gfx >> 28)).to_le_bytes());
                b[8..12].copy_from_slice(&sys.to_le_bytes());
                b[12..16].copy_from_slice(&gfx.to_le_bytes());
                Ok(b)
            }
        }
    }

    /// folder | archive | file, `None` if there is nothing at `path`.
    pub fn kind_of(&mut self, path: &str) -> Result<Option<&'static str>> {
        match self.find(path) {
            Ok((toc, node)) => Ok(Some(entry(&self.tocs[&toc].nodes[node], "").kind)),
            Err(CoreError::NotFound(_)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Topmost part of `path` that does not exist yet.
    pub fn first_missing(&mut self, path: &str) -> Result<String> {
        let path = clean(path)?;
        for (i, _) in path.match_indices('/') {
            if self.kind_of(&path[..i])?.is_none() {
                return Ok(path[..i].to_string());
            }
        }
        Ok(path)
    }

    /// Files below a folder of one archive; nested archives count as files.
    pub fn files_below(&mut self, folder: &str) -> Result<Vec<String>> {
        let mut out = Vec::new();
        for e in self.list(folder)? {
            match e.kind {
                "folder" => out.extend(self.files_below(&e.path)?),
                _ => out.push(e.path),
            }
        }
        Ok(out)
    }

    pub fn encrypted(&self) -> bool {
        !matches!(self.tocs[&0].encryption, 0 | OPEN)
    }
}

fn entry(n: &Node, folder: &str) -> RpfEntry {
    let (kind, size, version) = match &n.kind {
        Kind::Dir { .. } => ("folder", 0, None),
        Kind::Binary { size, .. } => (if is_rpf(&n.name) { "archive" } else { "file" }, *size, None),
        Kind::Resource { stored, sys, gfx, .. } => ("file", *stored, Some(((sys >> 28) << 4) | (gfx >> 28))),
    };
    RpfEntry {
        path: if folder.is_empty() { n.name.clone() } else { format!("{folder}/{}", n.name) },
        name: n.name.clone(),
        kind,
        size,
        resource_version: version,
    }
}

// ---- writing ---------------------------------------------------------------

/// Where the content of a file in a new archive comes from.
#[derive(Debug, Clone)]
pub enum Source {
    Bytes(Arc<Vec<u8>>),
    Disk(PathBuf),
    /// Unchanged content of the archive being edited (toc start, node).
    Kept(u64, usize),
}

#[derive(Debug, Clone)]
enum Item {
    Folder(Tree),
    /// Nested archive that has to be rebuilt.
    Archive(Tree),
    File(Source),
}

/// Folder content by lower-case name; the original spelling is kept beside it.
#[derive(Debug, Clone, Default)]
pub struct Tree(BTreeMap<String, (String, Item)>);

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum Edit {
    /// Add or replace a file. Missing folders and archives are created.
    Put { path: String, source: PathBuf },
    Delete { path: String },
    Rename { path: String, name: String },
    NewFolder { path: String },
}

impl Tree {
    fn has(&self, name: &str) -> bool {
        self.0.contains_key(&name.to_ascii_lowercase())
    }

    /// Add or replace a file; folders and `.rpf` parts on the way are created.
    pub fn put(&mut self, path: &str, source: Source) -> Result<()> {
        let path = clean(path)?;
        let (folder, name) = path.rsplit_once('/').unwrap_or(("", &path));
        if name.is_empty() {
            return Err(bad("Dateiname fehlt"));
        }
        let t = self.folder(folder, None)?;
        if matches!(t.0.get(&name.to_ascii_lowercase()), Some((_, Item::Folder(_)))) {
            return Err(bad(format!("{path} ist ein Ordner.")));
        }
        t.0.insert(name.to_ascii_lowercase(), (name.to_string(), Item::File(source)));
        Ok(())
    }

    /// Folder at `path`, created if missing. Kept nested archives are expanded
    /// with `from` so that they can be changed.
    fn folder(&mut self, path: &str, mut from: Option<&mut Rpf>) -> Result<&mut Tree> {
        let mut t = self;
        for part in path.split('/').filter(|p| !p.is_empty()) {
            let slot = t.0.entry(part.to_ascii_lowercase()).or_insert_with(|| {
                let tree = Tree::default();
                (part.to_string(), if is_rpf(part) { Item::Archive(tree) } else { Item::Folder(tree) })
            });
            if let Item::File(Source::Kept(toc, node)) = slot.1 {
                if !is_rpf(part) {
                    return Err(bad(format!("{part} ist eine Datei.")));
                }
                let rpf = from.as_deref_mut().ok_or_else(|| bad("Archiv fehlt"))?;
                let (inner, root) = rpf.enter(toc, node)?;
                slot.1 = Item::Archive(rpf.tree(inner, root)?);
            }
            t = match &mut slot.1 {
                Item::Folder(t) | Item::Archive(t) => t,
                Item::File(_) => return Err(bad(format!("{part} ist eine Datei."))),
            };
        }
        Ok(t)
    }
}

impl Rpf {
    fn tree(&self, toc: u64, node: usize) -> Result<Tree> {
        let t = &self.tocs[&toc];
        let mut out = Tree::default();
        if let Kind::Dir { first, count } = t.nodes[node].kind {
            for i in first..first + count {
                let n = &t.nodes[i];
                let item = match n.kind {
                    Kind::Dir { .. } => Item::Folder(self.tree(toc, i)?),
                    _ => Item::File(Source::Kept(toc, i)),
                };
                out.0.insert(n.name.to_ascii_lowercase(), (n.name.clone(), item));
            }
        }
        Ok(out)
    }

    /// Whole content with the edits applied, ready for [`write`].
    pub fn edited(&mut self, edits: &[Edit]) -> Result<Tree> {
        let mut root = self.tree(0, 0)?;
        for e in edits {
            let (path, name) = match e {
                Edit::Put { path, .. } | Edit::Delete { path } | Edit::Rename { path, .. } | Edit::NewFolder { path } => {
                    let p = clean(path)?;
                    let (a, b) = p.rsplit_once('/').unwrap_or(("", &p));
                    (a.to_string(), b.to_string())
                }
            };
            if name.is_empty() {
                return Err(bad("Pfad im Archiv fehlt"));
            }
            let key = name.to_ascii_lowercase();
            let t = root.folder(&path, Some(self))?;
            match e {
                Edit::Put { source, .. } => {
                    if matches!(t.0.get(&key), Some((_, Item::Folder(_)))) {
                        return Err(bad(format!("{name} ist ein Ordner.")));
                    }
                    t.0.insert(key, (name, Item::File(Source::Disk(source.clone()))));
                }
                Edit::Delete { .. } => {
                    t.0.remove(&key).ok_or(CoreError::NotFound(name))?;
                }
                Edit::Rename { name: new, .. } => {
                    let new = clean(new)?;
                    if new.is_empty() || new.contains('/') {
                        return Err(bad("Ungültiger neuer Name"));
                    }
                    if !new.eq_ignore_ascii_case(&name) && t.has(&new) {
                        return Err(bad(format!("{new} gibt es bereits.")));
                    }
                    let (_, mut item) = t.0.remove(&key).ok_or(CoreError::NotFound(name))?;
                    // An encrypted nested archive is keyed by its name: rebuild it.
                    if let Item::File(Source::Kept(toc, node)) = item {
                        if is_rpf(&new) && matches!(self.tocs[&toc].nodes[node].kind, Kind::Binary { .. }) {
                            let (inner, r) = self.enter(toc, node)?;
                            item = Item::Archive(self.tree(inner, r)?);
                        }
                    }
                    t.0.insert(new.to_ascii_lowercase(), (new, item));
                }
                Edit::NewFolder { .. } => {
                    if t.has(&name) {
                        return Err(bad(format!("{name} gibt es bereits.")));
                    }
                    let tree = Tree::default();
                    t.0.insert(key, (name.clone(), if is_rpf(&name) { Item::Archive(tree) } else { Item::Folder(tree) }));
                }
            }
        }
        Ok(root)
    }
}

/// Content of a new archive that only consists of `edits`.
pub fn new_tree(edits: &[Edit]) -> Result<Tree> {
    let mut t = Tree::default();
    for e in edits {
        match e {
            Edit::Put { path, source } => t.put(path, Source::Disk(source.clone()))?,
            Edit::NewFolder { path } => {
                t.folder(&clean(path)?, None)?;
            }
            Edit::Delete { path } | Edit::Rename { path, .. } => return Err(CoreError::NotFound(path.clone())),
        }
    }
    Ok(t)
}

struct Out<'a> {
    w: BufWriter<File>,
    path: &'a Path,
    at: u64,
    from: Option<&'a mut Rpf>,
    ctx: &'a JobCtx,
    files: u64,
    total: u64,
}

impl Out<'_> {
    fn put(&mut self, b: &[u8]) -> Result<()> {
        self.w.write_all(b).map_err(|e| CoreError::io(self.path, e))?;
        self.at += b.len() as u64;
        Ok(())
    }
    fn pad(&mut self) -> Result<()> {
        let n = (BLOCK - self.at % BLOCK) % BLOCK;
        self.put(&[0; BLOCK as usize][..n as usize])
    }
}

fn count(t: &Tree) -> (usize, u64) {
    t.0.values().fold((t.0.len(), 0), |(n, f), (_, i)| match i {
        Item::Folder(t) => {
            let (a, b) = count(t);
            (n + a, f + b)
        }
        Item::Archive(t) => (n, f + 1 + count(t).1),
        Item::File(_) => (n, f + 1),
    })
}

/// Write an open RPF7 archive. `from` supplies [`Source::Kept`] content.
pub fn write(tree: &Tree, path: &Path, from: Option<&mut Rpf>, ctx: &JobCtx) -> Result<u64> {
    let file = File::create(path).map_err(|e| CoreError::io(path, e))?;
    let mut out = Out { w: BufWriter::with_capacity(1 << 20, file), path, at: 0, from, ctx, files: 0, total: count(tree).1 };
    let size = write_archive(tree, &mut out)?;
    let file = out.w.into_inner().map_err(|e| CoreError::io(path, e.into_error()))?;
    file.sync_all().map_err(|e| CoreError::io(path, e))?;
    Ok(size)
}

fn write_archive(tree: &Tree, out: &mut Out) -> Result<u64> {
    let start = out.at;
    // breadth first: the children of a folder are stored next to each other,
    // sorted by name (the game searches them with a binary search)
    let mut flat: Vec<(&str, Option<&Item>)> = vec![("", None)];
    let mut dirs: Vec<(usize, &Tree)> = vec![(0, tree)];
    let mut table: Vec<[u32; 4]> = vec![[0, DIR_MARK, 0, 0]];
    let mut next = 0;
    while next < dirs.len() {
        let (at, t) = dirs[next];
        next += 1;
        (table[at][2], table[at][3]) = (flat.len() as u32, t.0.len() as u32);
        for (name, item) in t.0.values() {
            if let Item::Folder(sub) = item {
                dirs.push((flat.len(), sub));
            }
            flat.push((name, Some(item)));
            table.push([0; 4]);
        }
    }
    let mut names = Vec::new();
    let mut known: BTreeMap<&str, u32> = BTreeMap::new();
    for (i, (name, item)) in flat.iter().enumerate() {
        let at = *known.entry(name).or_insert_with(|| {
            let at = names.len() as u32;
            names.extend(name.bytes());
            names.push(0);
            at
        });
        if at > 0xFFFF && !matches!(item, None | Some(Item::Folder(_))) {
            return Err(bad("Zu viele Dateien für ein einzelnes RPF (Namenstabelle über 64 KB). Bitte auf mehrere Archive aufteilen."));
        }
        table[i][0] = at;
    }
    names.resize(names.len().next_multiple_of(16), 0);
    let header = 16 + table.len() as u64 * 16 + names.len() as u64;
    // placeholder, filled in when all sizes are known
    out.put(&vec![0; header.next_multiple_of(BLOCK) as usize])?;
    for (i, (name, item)) in flat.iter().enumerate() {
        let source = match item {
            None => continue,
            Some(Item::Folder(_)) => {
                table[i][1] = DIR_MARK;
                continue;
            }
            Some(item) => *item,
        };
        out.ctx.check()?;
        let block = (out.at - start) / BLOCK;
        if block > 0x7F_FFFF {
            return Err(bad("Ein RPF darf höchstens 4 GB groß sein. Bitte auf mehrere Archive aufteilen."));
        }
        let mut stored = 0u64; // 0 = not compressed
        let (mut resource, mut words) = (false, [0u32; 2]);
        match source {
            Item::Folder(_) => unreachable!(),
            Item::Archive(sub) => words[0] = write_archive(sub, out)? as u32,
            Item::File(s) => {
                let nested = is_rpf(name);
                if let (true, Source::Disk(p)) = (nested, s) {
                    words[0] = copy_archive(p, out)?;
                } else if let (true, Source::Kept(toc, node)) = (nested, s) {
                    words[0] = copy_kept(*toc, *node, out)?;
                } else {
                    let data = match s {
                        Source::Bytes(b) => b.as_ref().clone(),
                        Source::Disk(p) => crate::fsutil::read_limited(p, MAX_FILE).map_err(|e| CoreError::io(p, e))?,
                        Source::Kept(toc, node) => {
                            out.from.as_deref_mut().ok_or_else(|| bad("Archiv fehlt"))?.read_node(*toc, *node)?
                        }
                    };
                    if data.len() >= 16 && data[..4] == RSC7 {
                        resource = true;
                        words = [le(&data, 8), le(&data, 12)];
                        let len = data.len() as u64;
                        stored = len.min(BIG);
                        let mut head: [u8; 16] = data[..16].try_into().unwrap();
                        if len >= BIG {
                            // real size of big resources is spread over the header
                            (head[7], head[14], head[5], head[2]) =
                                (len as u8, (len >> 8) as u8, (len >> 16) as u8, (len >> 24) as u8);
                        }
                        out.put(&head)?;
                        out.put(&data[16..])?;
                    } else {
                        words[0] = u32::try_from(data.len()).map_err(bad)?;
                        let mut z = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
                        let packed = z.write_all(&data).and_then(|_| z.finish()).map_err(bad)?;
                        if packed.len() < data.len() && (packed.len() as u64) < BIG {
                            stored = packed.len() as u64;
                            out.put(&packed)?;
                        } else {
                            out.put(&data)?;
                        }
                    }
                }
            }
        }
        out.pad()?;
        table[i][0] |= ((stored & 0xFFFF) as u32) << 16;
        table[i][1] = (stored >> 16) as u32 | (block as u32) << 8 | u32::from(resource) << 31;
        (table[i][2], table[i][3]) = (words[0], words[1]);
        out.files += 1;
        out.ctx.progress("write", out.files, out.total);
    }
    out.pad()?;
    let end = out.at;
    let io = |e| CoreError::io(out.path, e);
    out.w.seek(SeekFrom::Start(start)).map_err(io)?;
    let mut head = Vec::with_capacity(header as usize);
    for w in [MAGIC, table.len() as u32, names.len() as u32, OPEN].iter().chain(table.iter().flatten()) {
        head.extend(w.to_le_bytes());
    }
    head.extend(&names);
    out.w.write_all(&head).map_err(io)?;
    out.w.seek(SeekFrom::Start(end)).map_err(io)?;
    u32::try_from(end - start).map_err(|_| bad("Ein RPF darf höchstens 4 GB groß sein."))?;
    Ok(end - start)
}

fn copy_stream(mut r: impl Read, len: u64, from: &Path, out: &mut Out) -> Result<u32> {
    let size = u32::try_from(len).map_err(|_| bad("Ein RPF darf höchstens 4 GB groß sein."))?;
    let n = std::io::copy(&mut r, &mut out.w).map_err(|e| CoreError::io(from, e))?;
    out.at += n;
    if n != len {
        return Err(bad(format!("{} hat sich während des Lesens verändert.", from.display())));
    }
    Ok(size)
}

fn copy_archive(p: &Path, out: &mut Out) -> Result<u32> {
    // reject broken input before it ends up in a pack
    let mut f = File::open(p).map_err(|e| CoreError::io(p, e))?;
    let mut h = [0; 16];
    f.read_exact(&mut h).map_err(|e| CoreError::io(p, e))?;
    if le(&h, 0) != MAGIC {
        return Err(bad(format!("{} ist kein gültiges RPF7-Archiv.", p.display())));
    }
    if !matches!(le(&h, 12), 0 | OPEN) {
        return Err(bad(format!("{} ist verschlüsselt und kann nicht eingefügt werden.", p.display())));
    }
    f.rewind().map_err(|e| CoreError::io(p, e))?;
    let len = f.metadata().map_err(|e| CoreError::io(p, e))?.len();
    copy_stream(f.take(len), len, p, out)
}

fn copy_kept(toc: u64, node: usize, out: &mut Out) -> Result<u32> {
    let rpf = out.from.as_deref_mut().ok_or_else(|| bad("Archiv fehlt"))?;
    let Kind::Binary { offset, size, packed: false, encrypted: false, .. } = rpf.tocs[&toc].nodes[node].kind else {
        return Err(bad("Komprimiertes Unterarchiv wird nicht unterstützt."));
    };
    let path = rpf.path.clone();
    let mut f = File::open(&path).map_err(|e| CoreError::io(&path, e))?;
    f.seek(SeekFrom::Start(offset)).map_err(|e| CoreError::io(&path, e))?;
    copy_stream(f.take(size), size, &path, out)
}

/// Read a finished archive completely, so that a broken one is never delivered.
pub fn verify(path: &Path) -> Result<usize> {
    let mut r = Rpf::open(path, None)?;
    let mut files = Vec::new();
    r.walk(&mut |e| files.push(e.path))?;
    for f in &files {
        r.read(f)?;
    }
    Ok(files.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rsc(len: usize) -> Vec<u8> {
        let mut b = b"RSC7".to_vec();
        for w in [13u32, 0x0002_0000, 0xD000_0000] {
            b.extend(w.to_le_bytes());
        }
        b.extend((0..len).map(|i| (i * 31 % 251) as u8));
        b
    }

    #[test]
    fn round_trip_with_nested_archives_and_big_resources() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("t.rpf");
        let big = rsc(17 << 20); // needs the size words in the resource header
        let files: Vec<(&str, Vec<u8>)> = vec![
            ("setup2.xml", b"<a/>".repeat(500)),
            ("x64/models/cdimages/weapons.rpf/w_ar_a.ytd", rsc(3000)),
            ("x64/models/cdimages/weapons.rpf/w_ar_a+hi.ytd", big),
            ("x64/models/cdimages/weapons.rpf/inner.rpf/z.txt", b"z".to_vec()),
            ("Common/Data/Empty.meta", vec![]),
        ];
        let mut t = Tree::default();
        for (n, b) in &files {
            t.put(n, Source::Bytes(Arc::new(b.clone()))).unwrap();
        }
        assert_eq!(write(&t, &p, None, &JobCtx::detached()).unwrap(), p.metadata().unwrap().len());
        assert_eq!(verify(&p).unwrap(), files.len());
        let mut r = Rpf::open(&p, None).unwrap();
        for (n, b) in &files {
            assert!(r.read(n).unwrap() == *b, "{n}");
        }
        assert_eq!(r.list("x64/models/cdimages").unwrap()[0].kind, "archive");
        // the independent reader of the rage-rpf crate agrees
        let data = std::fs::read(&p).unwrap();
        let other = rage_rpf::RpfArchive::parse(&data, "t.rpf", None).unwrap();
        let e = other.entries.iter().find(|e| e.name == "setup2.xml").unwrap();
        assert_eq!(other.extract_entry(&data, e, None).unwrap(), files[0].1);
        // rebuilding keeps untouched nested archives byte for byte readable
        let new = tmp.path().join("new.txt");
        std::fs::write(&new, b"new").unwrap();
        let tree = r.edited(&[Edit::Put { path: "x64/models/cdimages/weapons.rpf/new.txt".into(), source: new }]).unwrap();
        let q = tmp.path().join("q.rpf");
        write(&tree, &q, Some(&mut r), &JobCtx::detached()).unwrap();
        let mut r = Rpf::open(&q, None).unwrap();
        for (n, b) in &files {
            assert!(r.read(n).unwrap() == *b, "{n}");
        }
        assert_eq!(r.read("x64/models/cdimages/weapons.rpf/new.txt").unwrap(), b"new");
    }

    #[test]
    fn broken_archives_and_paths_are_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("t.rpf");
        let mut t = Tree::default();
        t.put("a.txt", Source::Bytes(Arc::new(vec![1; 2000]))).unwrap();
        write(&t, &p, None, &JobCtx::detached()).unwrap();
        let good = std::fs::read(&p).unwrap();
        for (at, v) in [(0, 0u8), (4, 0xFF), (7, 0x7F), (16 + 8, 0), (16 + 12, 0xFF), (32 + 6, 0x7F)] {
            let mut b = good.clone();
            b[at] = v;
            std::fs::write(&p, b).unwrap();
            assert!(Rpf::open(&p, None).and_then(|mut r| r.read("a.txt")).is_err(), "byte {at}");
        }
        for n in ["../a", "a/../b", "c:x", "a\u{7}"] {
            assert!(clean(n).is_err(), "{n}");
        }
    }
}
