//! Texture Studio: edit one texture dictionary (`.ytd`) in memory and save it
//! safely, plus batch conversion of images into `.ytd` files.
//!
//! Safety rules:
//! * nothing is written until [`Studio::save`]; overwriting a file always
//!   copies the previous version into the backup folder first
//! * the written file is read back and compared before the call returns
//! * conversions never overwrite existing files

pub mod layers;

use crate::error::{CoreError, Result};
use crate::fsutil;
use crate::jobs::JobCtx;
use gta_formats::texture_format::TextureFormat;

use gta_formats::ytd_write::{Dictionary, TextureData};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use texture_tools::{EncodeOptions, EncodeReport};

/// Largest `.ytd` the studio opens.
pub const MAX_YTD_BYTES: u64 = 512 * 1024 * 1024;
const UNDO_STEPS: usize = 10;

fn tex_err(e: texture_tools::TexError) -> CoreError {
    CoreError::Invalid(e.to_string())
}
fn ytd_err(e: gta_formats::ytd::YtdError) -> CoreError {
    CoreError::Invalid(e.to_string())
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StudioTexture {
    pub content_hash: String,
    pub index: usize,
    pub name: String,
    pub width: u16,
    pub height: u16,
    pub format: TextureFormat,
    pub format_name: String,
    pub levels: u8,
    pub bytes: u64,
    pub usage: u8,
    /// Hints such as "no mip maps", "uncompressed".
    pub hints: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StudioInfo {
    pub path: Option<String>,
    pub textures: Vec<StudioTexture>,
    pub total_bytes: u64,
    pub dirty: bool,
    pub can_undo: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveResult {
    pub path: String,
    pub bytes: u64,
    pub backup: Option<String>,
    /// The other distance version (`x.ytd` / `x+hi.ytd`) that was updated too.
    pub synced: Option<String>,
}

/// Hints for one texture (shown in the UI and used by the optimizer).
pub fn hints(t: &TextureData) -> Vec<String> {
    let mut h = Vec::new();
    if !t.width.is_power_of_two() || !t.height.is_power_of_two() {
        h.push("Kantenlänge keine Zweierpotenz".into());
    }
    if t.levels == 1 && t.width.max(t.height) > 64 && !t.name.to_ascii_lowercase().ends_with("_dpal") {
        h.push("keine Mipmaps".into());
    }
    if !t.format.is_block_compressed() && t.width.max(t.height) >= 256 {
        h.push(format!(
            "unkomprimiert ({:.1} MB)",
            t.data.len() as f64 / 1_048_576.0
        ));
    }
    if t.width.max(t.height) > 4096 {
        h.push("größer als 4096 px".into());
    }
    h
}

fn describe(i: usize, t: &TextureData) -> StudioTexture {
    StudioTexture {
        content_hash: blake3::hash(&t.data).to_hex().to_string(),
        index: i,
        name: t.name.clone(),
        width: t.width,
        height: t.height,
        format: t.format,
        format_name: t.format.name(),
        levels: t.levels,
        bytes: t.data.len() as u64,
        usage: t.usage(),
        hints: hints(t),
    }
}

/// ASCII texture name from a file name: `w_ar_carbinerifle.png` -> `w_ar_carbinerifle`.
pub fn texture_name_from_path(p: &Path) -> String {
    let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("texture");
    let s: String = stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let s = s.trim_matches('_');
    if s.is_empty() {
        "texture".into()
    } else {
        s.chars().take(64).collect()
    }
}

/// An open texture dictionary.
#[derive(Default)]
pub struct Studio {
    path: Option<PathBuf>,
    dict: Dictionary,
    dirty: bool,
    opened_hash: Option<blake3::Hash>,
    /// Tint palettes of the other distance version, when this file has none:
    /// the game keeps them in `x.ytd` only.
    palettes: Vec<TextureData>,
    undo: Vec<(Dictionary, Vec<TextureData>)>,
    /// Pixels per texture name as last read from or written to disk.
    on_disk: HashMap<String, blake3::Hash>,
}

fn is_palette(t: &TextureData) -> bool {
    t.name.to_ascii_lowercase().ends_with("_dpal")
}

fn contents<'a>(textures: impl Iterator<Item = &'a TextureData>) -> HashMap<String, blake3::Hash> {
    textures.map(|t| (t.name.to_ascii_lowercase(), blake3::hash(&t.data))).collect()
}

/// `x.ytd` ↔ `x+hi.ytd` next to it.
fn sibling(path: &Path) -> Option<PathBuf> {
    let stem = path.file_stem()?.to_str()?;
    let other = match stem.len().checked_sub(3).and_then(|i| stem.split_at_checked(i)) {
        Some((base, hi)) if hi.eq_ignore_ascii_case("+hi") => format!("{base}.ytd"),
        _ => format!("{stem}+hi.ytd"),
    };
    Some(path.with_file_name(other)).filter(|p| p.is_file())
}

fn back_up(target: &Path, backup_root: &Path) -> Result<String> {
    let dir = backup_root.join(format!(
        "{}_{}",
        chrono::Local::now().format("%Y%m%d_%H%M%S"),
        &uuid::Uuid::new_v4().simple().to_string()[..8]
    ));
    std::fs::create_dir_all(&dir).map_err(|e| CoreError::io(&dir, e))?;
    let b = dir.join(target.file_name().unwrap_or_default());
    std::fs::copy(target, &b).map_err(|e| CoreError::io(&b, e))?;
    std::fs::write(dir.join("original_path.txt"), target.display().to_string())
        .map_err(|e| CoreError::io(&dir, e))?;
    Ok(b.display().to_string())
}

/// Encode `img` with the format, name and header fields of `old`.
fn encode_like(old: &TextureData, img: &image::RgbaImage) -> Result<TextureData> {
    let opts = EncodeOptions {
        format: Some(old.format),
        mipmaps: old.levels > 1,
        power_of_two: false,
        max_edge: Some(old.width.max(old.height).into()),
        usage: old.usage(),
        ..Default::default()
    };
    let (mut t, _) = texture_tools::encode(img, &old.name, &opts).map_err(tex_err)?;
    t.name_bytes = old.name_bytes.clone();
    t.raw = old.raw;
    Ok(t)
}

impl Studio {
    pub fn new_empty() -> Self {
        Self::default()
    }

    pub fn open(path: &Path) -> Result<Self> {
        let bytes =
            fsutil::read_limited(path, MAX_YTD_BYTES).map_err(|e| CoreError::io(path, e))?;
        let dict = Dictionary::read(&bytes).map_err(ytd_err)?;
        let mut palettes = Vec::new();
        if !dict.textures.iter().any(is_palette) {
            // Only a help for the colours: an unreadable neighbour must not block this file.
            if let Some(other) = sibling(path).and_then(|p| fsutil::read_limited(&p, MAX_YTD_BYTES).ok()).and_then(|b| Dictionary::read(&b).ok()) {
                palettes = other.textures.into_iter().filter(is_palette).collect();
            }
        }
        Ok(Self {
            path: Some(path.to_path_buf()),
            on_disk: contents(dict.textures.iter().chain(&palettes)),
            dict,
            palettes,
            dirty: false,
            opened_hash: Some(blake3::hash(&bytes)),
            undo: Vec::new(),
        })
    }

    pub fn info(&self) -> StudioInfo {
        StudioInfo {
            path: self.path.as_ref().map(|p| p.display().to_string()),
            textures: self
                .dict
                .textures
                .iter()
                .enumerate()
                .map(|(i, t)| describe(i, t))
                .collect(),
            total_bytes: self.dict.textures.iter().map(|t| t.data.len() as u64).sum(),
            dirty: self.dirty,
            can_undo: !self.undo.is_empty(),
        }
    }

    pub fn dictionary(&self) -> &Dictionary {
        &self.dict
    }

    fn texture(&self, index: usize) -> Result<&TextureData> {
        self.dict
            .textures
            .get(index)
            .ok_or_else(|| CoreError::NotFound(format!("Textur {index}")))
    }

    /// Record the current state for undo, then mark dirty.
    fn checkpoint(&mut self) {
        self.undo.push((self.dict.clone(), self.palettes.clone()));
        if self.undo.len() > UNDO_STEPS {
            self.undo.remove(0);
        }
        self.dirty = true;
    }

    pub fn undo(&mut self) -> bool {
        match self.undo.pop() {
            Some((dict, palettes)) => {
                self.dict = dict;
                self.palettes = palettes;
                self.dirty = true;
                true
            }
            None => false,
        }
    }

    /// Weapon textures keep the column of the tint palette in their alpha
    /// channel (32..=159). It is not transparency, so people see and edit an
    /// opaque picture and [`Self::keep_tint_index`] puts it back.
    fn has_tint_index(&self, t: &TextureData) -> bool {
        self.dict.textures.iter().chain(&self.palettes).any(is_palette)
            && texture_tools::preview(t, 128).is_ok_and(|img| {
                let inside = img.pixels().filter(|p| (32..160).contains(&p[3])).count();
                inside * 10 >= img.pixels().len() * 9
            })
    }

    fn keep_tint_index(&self, old: &TextureData, img: &mut image::RgbaImage) -> Result<bool> {
        if texture_tools::has_alpha(img) || !self.has_tint_index(old) {
            return Ok(false);
        }
        let index = texture_tools::decode(old, 0).map_err(tex_err)?;
        let (w, h) = img.dimensions();
        let index = image::imageops::resize(&index, w, h, image::imageops::FilterType::Nearest);
        for (new, old) in img.pixels_mut().zip(index.pixels()) {
            new[3] = old[3];
        }
        Ok(true)
    }

    fn visible(&self, t: &TextureData, max_edge: u32) -> Result<image::RgbaImage> {
        let mut img = texture_tools::preview(t, max_edge).map_err(tex_err)?;
        if let Some(palette) = self.palette(t)? {
            crate::preview::apply_tint(&mut img, &palette);
            img.pixels_mut().for_each(|p| p[3] = 255);
        }
        Ok(img)
    }

    /// Tint palette that colours `t`, if there is one.
    fn palette(&self, t: &TextureData) -> Result<Option<image::RgbaImage>> {
        if !self.has_tint_index(t) {
            return Ok(None);
        }
        let own = format!("{}_dpal", t.name);
        let mut palettes = self.dict.textures.iter().chain(&self.palettes).filter(|p| is_palette(p));
        let first = palettes.clone().next();
        palettes.find(|p| p.name.eq_ignore_ascii_case(&own)).or(first)
            .map(|p| texture_tools::decode(p, 0).map_err(tex_err)).transpose()
    }

    /// Pictures are shown with the default tint applied, so a new one already has
    /// its final colours. Bake that tint into the other textures and clear the palettes.
    fn fix_colours(&mut self, painted: usize) -> Result<()> {
        let mut out = Vec::new();
        for (i, t) in self.dict.textures.iter().enumerate() {
            if i == painted {
                continue;
            }
            let Some(palette) = self.palette(t)? else { continue };
            let mut img = texture_tools::decode(t, 0).map_err(tex_err)?;
            crate::preview::apply_tint(&mut img, &palette);
            out.push((i, encode_like(t, &img)?));
        }
        self.clear_palettes()?;
        for (i, t) in out {
            self.dict.textures[i] = t;
        }
        Ok(())
    }

    fn clear_palettes(&mut self) -> Result<usize> {
        let mut n = 0;
        for t in self.dict.textures.iter_mut().chain(&mut self.palettes).filter(|t| is_palette(t)) {
            let white = image::RgbaImage::from_pixel(t.width.into(), t.height.into(), image::Rgba([255; 4]));
            *t = encode_like(t, &white)?;
            n += 1;
        }
        Ok(n)
    }

    /// PNG preview of a texture, scaled to `max_edge`.
    pub fn preview_png(&self, index: usize, max_edge: u32) -> Result<Vec<u8>> {
        let img = self.visible(self.texture(index)?, max_edge.clamp(16, 4096))?;
        texture_tools::png_bytes(&img).map_err(tex_err)
    }

    fn unique_name(&self, base: &str, except: Option<usize>) -> String {
        let taken = |n: &str| {
            self.dict.textures.iter().enumerate().any(|(i, t)| {
                Some(i) != except
                    && gta_formats::joaat_bytes(n.as_bytes()) == gta_formats::joaat_bytes(&t.name_bytes)
            })
        };
        if !taken(base) {
            return base.to_string();
        }
        (2..)
            .map(|n| format!("{base}_{n}"))
            .find(|c| !taken(c))
            .unwrap()
    }

    /// Add images as new textures.
    pub fn add_images(
        &mut self,
        files: &[PathBuf],
        opts: &EncodeOptions,
    ) -> Result<Vec<EncodeReport>> {
        if self.dict.textures.len() + files.len() > gta_formats::ytd_write::MAX_TEXTURES {
            return Err(CoreError::Invalid("zu viele Texturen in einer YTD".into()));
        }
        // encode everything first: a failing file changes nothing
        let mut out = Vec::new();
        for f in files {
            let (t, r) =
                texture_tools::import_file(f, &texture_name_from_path(f), opts).map_err(tex_err)?;
            out.push((t, r));
        }
        self.checkpoint();
        let mut reports = Vec::new();
        for (mut t, r) in out {
            let name = self.unique_name(&t.name, None);
            t.set_name(&name).map_err(CoreError::Invalid)?;
            self.dict.textures.push(t);
            reports.push(r);
        }
        Ok(reports)
    }

    /// Replace the pixels of a texture with an image; name and header fields stay.
    pub fn replace(
        &mut self,
        index: usize,
        file: &Path,
        opts: &EncodeOptions,
    ) -> Result<EncodeReport> {
        let old = self.texture(index)?.clone();
        let opts = EncodeOptions {
            usage: old.usage(),
            ..opts.clone()
        };
        let mut tinted = false;
        let is_dds = file.extension().is_some_and(|e| e.eq_ignore_ascii_case("dds"));
        let (mut t, r) = if is_dds {
            texture_tools::import_file(file, &old.name, &opts)
        } else {
            let mut img = texture_tools::load_rgba(file).map_err(tex_err)?;
            tinted = self.keep_tint_index(&old, &mut img)?;
            texture_tools::encode(&img, &old.name, &opts)
        }
        .map_err(tex_err)?;
        t.name = old.name.clone();
        t.name_bytes = old.name_bytes.clone();
        t.raw = old.raw;
        self.checkpoint();
        if tinted {
            self.fix_colours(index)?;
        }
        self.dict.textures[index] = t;
        Ok(r)
    }

    pub fn composite(&mut self, index:usize, name:&str, original:&str, png:&[u8], opts:&EncodeOptions)->Result<EncodeReport>{
        let old=self.texture(index)?;
        if old.name!=name || blake3::hash(&old.data).to_hex().as_str()!=original {
            return Err(CoreError::Invalid("Textur wurde zwischenzeitlich verändert".into()));
        }
        let dimensions=(u32::from(old.width),u32::from(old.height));
        if png.len()>96*1024*1024 || dimensions.0.max(dimensions.1)>4096 ||
            image::ImageReader::with_format(std::io::Cursor::new(png),image::ImageFormat::Png).into_dimensions().ok()!=Some(dimensions){
            return Err(CoreError::Invalid("Ungültige PNG-Größe".into()));
        }
        let mut img=image::load_from_memory_with_format(png,image::ImageFormat::Png).map_err(|e|CoreError::Invalid(e.to_string()))?.into_rgba8();
        let tinted=self.keep_tint_index(old,&mut img)?;
        let options=EncodeOptions{usage:old.usage(),..opts.clone()};
        let (mut t,report)=texture_tools::encode(&img,name,&options).map_err(tex_err)?;
        t.name_bytes=old.name_bytes.clone();
        t.raw=old.raw;
        self.checkpoint();
        if tinted { self.fix_colours(index)?; }
        self.dict.textures[index]=t;
        Ok(report)
    }

    /// Re-compress textures (decode the largest level, encode with `opts`).
    pub fn recompress(
        &mut self,
        indices: &[usize],
        opts: &EncodeOptions,
    ) -> Result<Vec<(usize, EncodeReport)>> {
        let mut out = Vec::new();
        for &i in indices {
            let old = self.texture(i)?;
            let img = texture_tools::decode(old, 0).map_err(tex_err)?;
            let opts = EncodeOptions {
                usage: old.usage(),
                ..opts.clone()
            };
            let (mut t, r) = texture_tools::encode(&img, &old.name, &opts).map_err(tex_err)?;
            t.name = old.name.clone();
            t.name_bytes = old.name_bytes.clone();
            t.raw = old.raw;
            out.push((i, t, r));
        }
        self.checkpoint();
        Ok(out
            .into_iter()
            .map(|(i, t, r)| {
                self.dict.textures[i] = t;
                (i, r)
            })
            .collect())
    }

    pub fn rename(&mut self, index: usize, name: &str) -> Result<()> {
        self.texture(index)?;
        let name = name.trim();
        if self.unique_name(name, Some(index)) != name {
            return Err(CoreError::AlreadyExists(format!("Textur „{name}“")));
        }
        let mut t = self.dict.textures[index].clone();
        t.set_name(name).map_err(CoreError::Invalid)?;
        self.checkpoint();
        self.dict.textures[index] = t;
        Ok(())
    }

    pub fn remove(&mut self, index: usize) -> Result<()> {
        self.texture(index)?;
        self.checkpoint();
        self.dict.textures.remove(index);
        Ok(())
    }

    /// Make every weapon tint palette white. The game multiplies skins with it,
    /// so this shows a skin in exactly its own colours, whatever its alpha.
    pub fn neutral_tint(&mut self) -> Result<usize> {
        if !self.dict.textures.iter().chain(&self.palettes).any(is_palette) {
            return Err(CoreError::NotFound("Farbpalette (…_dpal) in dieser YTD".into()));
        }
        self.checkpoint();
        self.clear_palettes()
    }

    /// Take over the texture of a prepared `.ytd` (same name, else the first).
    pub fn replace_from_ytd(&mut self, index: usize, file: &Path) -> Result<()> {
        let old = self.texture(index)?.clone();
        let bytes = fsutil::read_limited(file, MAX_YTD_BYTES).map_err(|e| CoreError::io(file, e))?;
        let source = Dictionary::read(&bytes).map_err(ytd_err)?.textures;
        let new = source
            .iter()
            .find(|t| t.name.eq_ignore_ascii_case(&old.name))
            .or(source.first())
            .ok_or_else(|| CoreError::Invalid("Die YTD enthält keine Textur".into()))?;
        let mut t = new.clone();
        t.name = old.name;
        t.name_bytes = old.name_bytes;
        t.raw = old.raw;
        self.checkpoint();
        self.dict.textures[index] = t;
        Ok(())
    }

    /// The edits as one undoable change of the opened file and its close-up version.
    pub fn change(&self) -> Result<crate::txn::Change> {
        let path = self.path.as_deref().ok_or_else(|| CoreError::Invalid("kein Speicherort".into()))?;
        let mut change = crate::txn::Change::default();
        change.modify(path, self.dict.write_verified().map_err(ytd_err)?)?;
        if let Some((other, data)) = self.sibling_update(path)? {
            change.modify(&other, data)?;
        }
        Ok(change)
    }

    /// Export one texture as `.png` or `.dds` (by extension). Never overwrites.
    pub fn export(&self, index: usize, path: &Path, overwrite: bool) -> Result<()> {
        let t = self.texture(index)?;
        if path.exists() && !overwrite {
            return Err(CoreError::AlreadyExists(path.display().to_string()));
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let data = match ext.as_str() {
            "png" => texture_tools::png_bytes(&self.visible(t, u32::from(t.width.max(t.height)))?).map_err(tex_err)?,
            "dds" => texture_tools::to_dds(t).map_err(tex_err)?,
            "ytd" => {
                let d = Dictionary {
                    textures: vec![t.clone()],
                    ..Default::default()
                };
                d.write_verified().map_err(ytd_err)?
            }
            _ => return Err(CoreError::Invalid("Export als .png, .dds oder .ytd".into())),
        };
        fsutil::write_atomic(path, &data)
    }

    /// Save to `path` (default: the opened file). An existing file is copied
    /// into `backup_root` first. The result is read back and verified.
    pub fn save(&mut self, path: Option<&Path>, backup_root: &Path) -> Result<SaveResult> {
        let target = path
            .map(Path::to_path_buf)
            .or_else(|| self.path.clone())
            .ok_or_else(|| CoreError::Invalid("kein Speicherort".into()))?;
        if self.dict.textures.is_empty() {
            return Err(CoreError::Invalid(
                "Eine YTD ohne Texturen wird nicht gespeichert".into(),
            ));
        }
        let bytes = self.dict.write_verified().map_err(ytd_err)?;
        if self.path.as_ref() == Some(&target) {
            let current = fsutil::read_limited(&target, MAX_YTD_BYTES)
                .map_err(|e| CoreError::io(&target, e))?;
            if self.opened_hash != Some(blake3::hash(&current)) {
                return Err(CoreError::Invalid("YTD wurde extern geändert. Bitte neu öffnen oder unter anderem Namen speichern.".into()));
            }
        }
        // Prepared before anything is written, so that a failure changes nothing.
        let other = if self.path.as_ref() == Some(&target) { self.sibling_update(&target)? } else { None };
        let backup = if target.exists() {
            Some(back_up(&target, backup_root)?)
        } else {
            None
        };
        fsutil::write_atomic(&target, &bytes)?;
        let written = std::fs::read(&target).map_err(|e| CoreError::io(&target, e))?;
        if written != bytes {
            return Err(CoreError::Invalid(format!(
                "{}: geschriebene Datei weicht ab",
                target.display()
            )));
        }
        let synced = match other {
            Some((path, data)) => {
                back_up(&path, backup_root)?;
                fsutil::write_atomic(&path, &data)?;
                Some(path.display().to_string())
            }
            None => None,
        };
        self.on_disk = contents(self.dict.textures.iter().chain(&self.palettes));
        self.opened_hash = Some(blake3::hash(&bytes));
        self.path = Some(target.clone());
        self.dirty = false;
        Ok(SaveResult {
            path: target.display().to_string(),
            bytes: bytes.len() as u64,
            backup,
            synced,
        })
    }

    /// The game swaps between `x.ytd` and `x+hi.ytd` by distance, both with the
    /// same texture names. Carry changed textures over in the other file's size.
    fn sibling_update(&self, target: &Path) -> Result<Option<(PathBuf, Vec<u8>)>> {
        let Some(path) = sibling(target) else { return Ok(None) };
        let changed: Vec<&TextureData> = self
            .dict
            .textures
            .iter()
            .chain(&self.palettes)
            .filter(|t| self.on_disk.get(&t.name.to_ascii_lowercase()).is_some_and(|h| *h != blake3::hash(&t.data)))
            .collect();
        if changed.is_empty() {
            return Ok(None);
        }
        let bytes = fsutil::read_limited(&path, MAX_YTD_BYTES).map_err(|e| CoreError::io(&path, e))?;
        let mut dict = Dictionary::read(&bytes).map_err(ytd_err)?;
        let mut touched = false;
        if changed.iter().any(|t| is_palette(t)) {
            // Textures that only the other file has would lose their colour with the palette.
            let other = Self { dict: dict.clone(), ..Default::default() };
            for t in dict.textures.iter_mut().filter(|t| !self.dict.textures.iter().any(|x| x.name.eq_ignore_ascii_case(&t.name))) {
                if let Some(palette) = other.palette(t)? {
                    let mut img = texture_tools::decode(t, 0).map_err(tex_err)?;
                    crate::preview::apply_tint(&mut img, &palette);
                    *t = encode_like(t, &img)?;
                }
            }
        }
        for new in changed {
            let Some(old) = dict.textures.iter_mut().find(|t| t.name.eq_ignore_ascii_case(&new.name)) else { continue };
            let (w, h) = (u32::from(old.width), u32::from(old.height));
            let mut img = texture_tools::decode(new, 0).map_err(tex_err)?;
            if img.dimensions() != (w, h) {
                img = image::imageops::resize(&img, w, h, image::imageops::FilterType::Lanczos3);
            }
            *old = encode_like(old, &img)?;
            touched = true;
        }
        Ok(if touched { Some((path, dict.write_verified().map_err(ytd_err)?)) } else { None })
    }
}

// ------------------------------------------------------------------ batch conversion

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConvertedFile {
    pub source: String,
    pub output: Option<String>,
    pub report: Option<EncodeReport>,
    pub error: Option<String>,
}

/// Convert images into one `.ytd` each (`<stem>.ytd`, texture name = stem).
/// Existing files are never overwritten: such entries get an error.
pub fn convert_images(
    files: &[PathBuf],
    out_dir: &Path,
    opts: &EncodeOptions,
    ctx: &JobCtx,
) -> Result<Vec<ConvertedFile>> {
    std::fs::create_dir_all(out_dir).map_err(|e| CoreError::io(out_dir, e))?;
    let mut out = Vec::new();
    let total = files.len() as u64;
    for (i, f) in files.iter().enumerate() {
        ctx.check()?;
        ctx.progress("convert", i as u64, total);
        let name = texture_name_from_path(f);
        let dest = out_dir.join(format!("{name}.ytd"));
        let mut entry = ConvertedFile {
            source: f.display().to_string(),
            output: None,
            report: None,
            error: None,
        };
        if dest.exists() {
            entry.error = Some(format!(
                "{} existiert bereits – nicht überschrieben",
                dest.display()
            ));
            out.push(entry);
            continue;
        }
        let res = texture_tools::import_file(f, &name, opts)
            .map_err(tex_err)
            .and_then(|(t, r)| {
                let d = Dictionary {
                    textures: vec![t],
                    ..Default::default()
                };
                let bytes = d.write_verified().map_err(ytd_err)?;
                if dest.exists() {
                    return Err(CoreError::AlreadyExists(dest.display().to_string()));
                }
                fsutil::write_atomic(&dest, &bytes)?;
                Ok(r)
            });
        match res {
            Ok(r) => {
                entry.output = Some(dest.display().to_string());
                entry.report = Some(r);
            }
            Err(e) => entry.error = Some(e.to_string()),
        }
        out.push(entry);
    }
    ctx.progress("done", total, total);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(dir: &Path, name: &str, w: u32, h: u32) -> PathBuf {
        let p = dir.join(name);
        image::RgbaImage::from_fn(w, h, |x, y| image::Rgba([x as u8, y as u8, 90, 255]))
            .save(&p)
            .unwrap();
        p
    }

    #[test]
    fn layer_composite_preserves_identity_and_refuses_stale_edits() {
        let tmp=tempfile::tempdir().unwrap();
        let file=png(tmp.path(),"patch.png",64,64);
        let mut s=Studio::new_empty();
        let opts=EncodeOptions::default();
        s.add_images(std::slice::from_ref(&file),&opts).unwrap();
        let old=s.dictionary().textures[0].clone();
        let hash=s.info().textures[0].content_hash.clone();
        let img=image::RgbaImage::from_pixel(64,64,image::Rgba([255,0,0,255]));
        let bytes=texture_tools::png_bytes(&img).unwrap();
        s.composite(0,&old.name,&hash,&bytes,&opts).unwrap();
        assert_eq!(s.dictionary().textures[0].name_bytes,old.name_bytes);
        assert!(s.composite(0,&old.name,&hash,&bytes,&opts).is_err());
        assert!(s.undo());
        assert_eq!(s.dictionary().textures[0],old);
    }

    #[test]
    fn studio_edit_save_and_backup() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        let (a, b) = (png(d, "red shirt.png", 128, 128), png(d, "b.png", 64, 32));
        let mut s = Studio::new_empty();
        let r = s
            .add_images(&[a.clone(), b.clone()], &EncodeOptions::default())
            .unwrap();
        assert_eq!(r.len(), 2);
        assert_eq!(s.info().textures[0].name, "red_shirt");
        // same image again gets a unique name
        s.add_images(std::slice::from_ref(&a), &EncodeOptions::default())
            .unwrap();
        assert_eq!(s.info().textures[2].name, "red_shirt_2");
        assert!(s.rename(2, "b").is_err(), "duplicate name");
        s.rename(2, "logo").unwrap();
        s.remove(1).unwrap();
        assert!(s.undo());
        assert_eq!(s.info().textures.len(), 3);
        s.remove(1).unwrap();
        let ytd = d.join("out.ytd");
        let r = s.save(Some(&ytd), &d.join("bk")).unwrap();
        assert!(r.backup.is_none());
        let reopened = Studio::open(&ytd).unwrap();
        let names: Vec<String> = reopened
            .info()
            .textures
            .iter()
            .map(|t| t.name.clone())
            .collect();
        assert_eq!(names.len(), 2);
        assert!(names.contains(&"logo".to_string()) && names.contains(&"red_shirt".to_string()));
        // overwrite keeps a backup of the previous version
        let before = std::fs::read(&ytd).unwrap();
        let mut s2 = reopened;
        s2.replace(
            0,
            &b,
            &EncodeOptions {
                profile: texture_tools::Profile::Quality,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(s2.info().textures[0].format, TextureFormat::Bc7);
        let r2 = s2.save(None, &d.join("bk")).unwrap();
        assert_eq!(std::fs::read(r2.backup.unwrap()).unwrap(), before);
        assert!(
            s.save(None, &d.join("bk")).is_err(),
            "stale editor must not overwrite s2"
        );
        // export never overwrites by default
        s2.export(0, &d.join("t.png"), false).unwrap();
        assert!(s2.export(0, &d.join("t.png"), false).is_err());
        s2.export(0, &d.join("t.dds"), false).unwrap();
        // a failing import changes nothing
        let n = s2.info().textures.len();
        std::fs::write(d.join("bad.png"), b"x").unwrap();
        assert!(s2
            .add_images(&[a, d.join("bad.png")], &EncodeOptions::default())
            .is_err());
        assert_eq!(s2.info().textures.len(), n);
    }

    #[test]
    fn batch_convert_never_overwrites() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        let a = png(d, "w_ar_carbinerifle.png", 256, 256);
        let out = d.join("out");
        let r = convert_images(
            std::slice::from_ref(&a),
            &out,
            &EncodeOptions::default(),
            &JobCtx::detached(),
        )
        .unwrap();
        assert!(r[0].error.is_none(), "{:?}", r[0].error);
        let t =
            gta_formats::ytd::parse(&std::fs::read(out.join("w_ar_carbinerifle.ytd")).unwrap())
                .unwrap();
        assert_eq!(t.textures[0].name, "w_ar_carbinerifle");
        let r = convert_images(&[a], &out, &EncodeOptions::default(), &JobCtx::detached()).unwrap();
        assert!(r[0]
            .error
            .as_deref()
            .unwrap()
            .contains("nicht überschrieben"));
    }

    #[test]
    fn opaque_pictures_keep_the_tint_index() {
        let tmp = tempfile::tempdir().unwrap();
        let solid = |c: [u8; 4]| image::RgbaImage::from_pixel(64, 64, image::Rgba(c));
        let mut s = Studio::new_empty();
        for (name, colour) in [("w_ar_x", [200, 0, 0, 40]), ("w_ar_x_dpal", [90, 90, 90, 255]), ("decal", [9, 9, 9, 0]), ("w_ar_x_b", [200, 0, 0, 40])] {
            s.dict.textures.push(texture_tools::encode(&solid(colour), name, &Default::default()).unwrap().0);
        }
        let shown = image::load_from_memory(&s.preview_png(0, 64).unwrap()).unwrap().into_rgba8();
        assert_eq!(shown.get_pixel(5, 5)[3], 255);
        assert!((60..=80).contains(&shown.get_pixel(5, 5)[0]), "shown as in the game");
        let png = tmp.path().join("skin.png");
        solid([0, 0, 200, 255]).save(&png).unwrap();
        let hash = s.info().textures[0].content_hash.clone();
        s.composite(0, "w_ar_x", &hash, &std::fs::read(&png).unwrap(), &Default::default()).unwrap();
        s.replace(0, &png, &Default::default()).unwrap();
        s.replace(2, &png, &Default::default()).unwrap();
        let alpha = |i: usize| texture_tools::decode(&s.dict.textures[i], 0).unwrap().get_pixel(5, 5)[3];
        assert!((38..=42).contains(&alpha(0)));
        let pixel = |i: usize| image::load_from_memory(&s.preview_png(i, 64).unwrap()).unwrap().into_rgba8().get_pixel(5, 5).0;
        assert!(pixel(0)[2] >= 190, "the picture keeps its colours");
        assert!((60..=80).contains(&pixel(3)[0]), "other textures look the same as before");
        assert_eq!(alpha(2), 255, "real transparency can be replaced");
        s.neutral_tint().unwrap();
    }

    #[test]
    fn saving_updates_the_close_up_dictionary_too() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        let solid = |edge: u32, c: [u8; 4]| image::RgbaImage::from_pixel(edge, edge, image::Rgba(c));
        let make = |file: &str, edge: u32| {
            let mut dict = Dictionary::default();
            for name in ["w_ar_x", "w_ar_x_n"] {
                dict.textures.push(texture_tools::encode(&solid(edge, [200, 0, 0, 255]), name, &Default::default()).unwrap().0);
            }
            std::fs::write(d.join(file), dict.write().unwrap()).unwrap();
        };
        make("w_ar_x.ytd", 32);
        make("w_ar_x+hi.ytd", 64);
        let png = d.join("skin.png");
        solid(32, [0, 0, 200, 255]).save(&png).unwrap();
        for (edited, other, edge) in [("w_ar_x.ytd", "w_ar_x+hi.ytd", 64), ("w_ar_x+hi.ytd", "w_ar_x.ytd", 32)] {
            make("w_ar_x.ytd", 32);
            make("w_ar_x+hi.ytd", 64);
            let before = Dictionary::read(&std::fs::read(d.join(other)).unwrap()).unwrap();
            let mut s = Studio::open(&d.join(edited)).unwrap();
            s.replace(0, &png, &Default::default()).unwrap();
            let r = s.save(None, &d.join("bk")).unwrap();
            assert!(r.synced.unwrap().ends_with(other));
            let after = Dictionary::read(&std::fs::read(d.join(other)).unwrap()).unwrap();
            assert_eq!(u32::from(after.textures[0].width), edge);
            assert_eq!((after.textures[0].format, after.textures[0].levels), (before.textures[0].format, before.textures[0].levels));
            assert!(texture_tools::decode(&after.textures[0], 0).unwrap().get_pixel(9, 9).0[2] > 180);
            assert_eq!(after.textures[1].data, before.textures[1].data, "untouched texture stays");
            // nothing changed since: the other file is left alone
            assert!(s.save(None, &d.join("bk")).unwrap().synced.is_none());
        }
    }

    #[test]
    fn close_up_uses_the_palette_of_the_normal_file() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        let make = |file: &str, parts: &[(&str, u32, [u8; 4])]| {
            let mut dict = Dictionary::default();
            for (name, edge, c) in parts {
                let img = image::RgbaImage::from_pixel(*edge, *edge, image::Rgba(*c));
                dict.textures.push(texture_tools::encode(&img, name, &Default::default()).unwrap().0);
            }
            std::fs::write(d.join(file), dict.write().unwrap()).unwrap();
        };
        make("w_ar_x.ytd", &[("w_ar_x", 32, [200, 200, 200, 40]), ("w_ar_x_dpal", 64, [60, 60, 60, 255]), ("w_ar_x_b", 32, [200, 200, 200, 40])]);
        make("w_ar_x+hi.ytd", &[("w_ar_x", 64, [200, 200, 200, 40])]);
        let red = |s: &Studio, name: &str| image::load_from_memory(&s.preview_png(s.dict.find(name).unwrap(), 64).unwrap()).unwrap().into_rgba8().get_pixel(9, 9).0[0];
        let mut s = Studio::open(&d.join("w_ar_x+hi.ytd")).unwrap();
        assert!(red(&s, "w_ar_x") < 60, "shown as in the game");
        let png = d.join("skin.png");
        image::RgbaImage::from_pixel(64, 64, image::Rgba([240, 240, 240, 255])).save(&png).unwrap();
        s.replace(0, &png, &Default::default()).unwrap();
        assert!(s.undo());
        assert!(red(&s, "w_ar_x") < 60, "undo brings the palette back");
        s.replace(0, &png, &Default::default()).unwrap();
        s.save(None, &d.join("bk")).unwrap();
        for (file, i, bright) in [("w_ar_x+hi.ytd", "w_ar_x", true), ("w_ar_x.ytd", "w_ar_x", true), ("w_ar_x.ytd", "w_ar_x_dpal", true), ("w_ar_x.ytd", "w_ar_x_b", false)] {
            let v = red(&Studio::open(&d.join(file)).unwrap(), i);
            assert_eq!(v > 220, bright, "{file} {i}: {v}");
            assert!(bright || v < 60);
        }
    }
}
