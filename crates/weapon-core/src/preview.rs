//! Shared local preview pipeline for the WebView, thumbnails and MCP.

use crate::error::{CoreError, Result};
use crate::{fsutil, Engine};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use gta_formats::{
    rsc7,
    ytd_write::{Dictionary, TextureData},
};
use image::{imageops::FilterType, RgbaImage};
use gta_formats::naming::Role;
use rage_formats::ydd::{self, Drawable, DrawableEntry, LodLevel};
use rage_render::render::{render_drawable, Facing, RenderOptions, TextureSet, View};
use serde::Serialize;
use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

mod guard;
pub mod gallery;

const MAX_RESOURCE: u64 = 128 * 1024 * 1024;
const MAX_VERTICES: usize = 500_000;
const MAX_INDICES: usize = 1_500_000;
const MAX_PIXELS: u64 = 4096 * 4096;
const MAX_MAPS: usize = 24;
/// `textureSamplerDiffPal`: 128 colours wide, one row per weapon tint.
const TINT_SAMPLER: u32 = 2_878_898_974;
pub const SHADER_LIMIT: &str = "Isoliertes Modell in Ruhepose. GTA-Shader, Waffen-Tints und Spiegelungen werden angenähert oder ausgelassen.";

fn invalid(e: impl std::fmt::Display) -> CoreError {
    CoreError::Invalid(e.to_string())
}

fn resource_bytes(path: &Path, version: u32) -> Result<Vec<u8>> {
    let bytes = fsutil::read_limited(path, MAX_RESOURCE).map_err(|e| CoreError::io(path, e))?;
    validate_resource(bytes,version)
}
fn validate_resource(bytes:Vec<u8>,version:u32)->Result<Vec<u8>>{
    let header = rsc7::Rsc7Header::parse(&bytes).map_err(invalid)?;
    if header.version != version {
        return Err(invalid(format!(
            "RSC7-Version {} wird hier nicht unterstützt (erwartet: {version}).",
            header.version
        )));
    }
    if bytes.len() as u64 > MAX_RESOURCE
        || header.system_size() + header.graphics_size() > MAX_RESOURCE
    {
        return Err(invalid(
            "RSC7-Ressource überschreitet das Vorschau-Limit von 128 MiB.",
        ));
    }
    Ok(bytes)
}

pub(crate) fn read_dictionary(path: &Path) -> Result<Dictionary> {
    Dictionary::read_preview(&resource_bytes(path, rsc7::VERSION_YTD)?).map_err(invalid)
}

pub fn texture_metadata(path: &Path) -> Result<Vec<crate::catalog::InnerTexture>> {
    let dictionary =
        gta_formats::ytd::parse(&resource_bytes(path, rsc7::VERSION_YTD)?).map_err(invalid)?;
    Ok(dictionary
        .textures
        .into_iter()
        .map(|t| crate::catalog::InnerTexture {
            name: t.name,
            width: i64::from(t.width),
            height: i64::from(t.height),
            format: t.format.name(),
            compressed: t.format.is_block_compressed(),
            levels: i64::from(t.levels),
            data_size: t.data_size.map(|size| size as i64),
        })
        .collect())
}

pub(crate) fn decode(texture: &TextureData, mip: u8, edge: Option<u32>) -> Result<RgbaImage> {
    let width = u32::from(texture.width)
        .checked_shr(u32::from(mip))
        .unwrap_or(0)
        .max(1);
    let height = u32::from(texture.height)
        .checked_shr(u32::from(mip))
        .unwrap_or(0)
        .max(1);
    if mip >= texture.levels || mip >= 16 || u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(invalid(
            "Mip-Stufe ungültig oder Textur zu groß für die Vorschau.",
        ));
    }
    let image = texture_tools::decode(texture, mip).map_err(invalid)?;
    if let Some(edge) = edge
        .map(|v| v.clamp(16, 2048))
        .filter(|&v| width.max(height) > v)
    {
        let scale = f64::from(edge) / f64::from(width.max(height));
        return Ok(image::imageops::resize(
            &image,
            (f64::from(width) * scale).round().max(1.) as u32,
            (f64::from(height) * scale).round().max(1.) as u32,
            FilterType::Triangle,
        ));
    }
    Ok(image)
}

fn decode_fit(texture: &TextureData, edge: u32) -> Result<RgbaImage> {
    let largest = u32::from(texture.width.max(texture.height));
    let mip = (largest / edge).max(1).ilog2() as u8;
    decode(
        texture,
        mip.min(texture.levels.saturating_sub(1)).min(15),
        Some(edge),
    )
}

pub fn data_url(png: &[u8]) -> String {
    format!("data:image/png;base64,{}", STANDARD.encode(png))
}

type Stamp = (PathBuf, u64, SystemTime);
struct ParsedModel {
    entries: Vec<DrawableEntry>,
    palettes: guard::Palettes,
    bones: Vec<guard::Bone>,
}
impl std::ops::Deref for ParsedModel {
    type Target = [DrawableEntry];
    fn deref(&self) -> &Self::Target { &self.entries }
}
type CachedModel = (Stamp, u64, Arc<ParsedModel>);
#[derive(Default)]
pub(crate) struct ModelCache(Mutex<VecDeque<CachedModel>>);

fn stamp(path: &Path) -> Result<Stamp> {
    let m = path.metadata().map_err(|e| CoreError::io(path, e))?;
    Ok((
        path.to_owned(),
        m.len(),
        m.modified().map_err(|e| CoreError::io(path, e))?,
    ))
}

pub(crate) fn indexed_model(bytes: Vec<u8>) -> Result<Vec<DrawableEntry>> {
    Ok(parse_rigged(validate_resource(bytes, rsc7::VERSION_YDR)?)?.entries)
}
fn parse_rigged(bytes: Vec<u8>) -> Result<ParsedModel> {
    let (palettes, bones) = guard::check(&bytes)?;
    let entries = std::panic::catch_unwind(|| ydd::parse_drawables(&bytes, ydd::DrawableKind::Ydr))
        .map_err(|_| invalid("Beschädigte oder unbekannte YDR-Struktur."))?
        .map_err(invalid)?;
    if entries.iter().all(|e| e.drawable.lods.is_empty()) {
        return Err(invalid("Das YDR enthält kein Modell."));
    }
    Ok(ParsedModel { entries, palettes, bones })
}

impl ModelCache {
    fn load(&self, path: &Path) -> Result<Arc<ParsedModel>> {
        let key = stamp(path)?;
        let mut entries = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(index) = entries.iter().position(|(id, _, _)| id == &key) {
            let entry = entries.remove(index).unwrap();
            let model = entry.2.clone();
            entries.push_front(entry);
            return Ok(model);
        }
        let model = Arc::new(parse_rigged(resource_bytes(path, rsc7::VERSION_YDR)?)?);
        let weight = model
            .iter()
            .map(|entry| {
                let d = &entry.drawable;
                let textures = d
                    .shader_group
                    .iter()
                    .flat_map(|g| &g.textures)
                    .map(|t| t.pixel_data.len() as u64)
                    .sum::<u64>();
                let buffers = d
                    .lods
                    .iter()
                    .flat_map(|l| &l.models)
                    .flat_map(|m| &m.geometries)
                    .map(|g| {
                        let vb = g.vertex_buffer.as_ref().map_or(0, |v| v.data.len() as u64);
                        let ib = g
                            .index_buffer
                            .as_ref()
                            .map_or(0, |i| i.indices.len() as u64 * 4);
                        vb + ib + 792
                    })
                    .sum::<u64>();
                4096 + textures + buffers
            })
            .sum::<u64>();
        entries.retain(|(old, _, _)| old.0 != key.0);
        const BUDGET: u64 = 64 * 1024 * 1024;
        if weight <= BUDGET {
            while entries.len() >= 8 || entries.iter().map(|x| x.1).sum::<u64>() + weight > BUDGET {
                entries.pop_back();
            }
            entries.push_front((key, weight, model.clone()));
        }
        Ok(model)
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MaterialInfo {
    id: usize,
    shader_hash: u32,
    render_bucket: u8,
    diffuse: Option<String>,
    normal: Option<String>,
    specular: Option<String>,
    tint: Option<String>,
    texture_references: BTreeMap<u32, String>,
}

fn materials(d: &Drawable) -> Vec<MaterialInfo> {
    d.shader_group
        .iter()
        .flat_map(|g| &g.shaders)
        .enumerate()
        .map(|(id, shader)| {
            let texture_references = shader
                .parameters
                .iter()
                .filter_map(|p| match &p.value {
                    ydd::ShaderParameterValue::Texture { name, .. } => {
                        Some((p.name_hash, name.clone()))
                    }
                    _ => None,
                })
                .collect();
            MaterialInfo {
                id,
                shader_hash: shader.file_name_hash,
                render_bucket: shader.render_bucket,
                diffuse: d.diffuse_texture_name(id as u16).map(str::to_owned),
                normal: d
                    .texture_parameter(id as u16, ydd::BUMP_SAMPLER)
                    .map(str::to_owned),
                specular: d
                    .texture_parameter(id as u16, ydd::SPEC_SAMPLER)
                    .map(str::to_owned),
                tint: d.texture_parameter(id as u16, TINT_SAMPLER).map(str::to_owned),
                texture_references,
            }
        })
        .collect()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DrawableInfo {
    name: String,
    hash: u32,
    lods: Vec<&'static str>,
    lod_details: Vec<LodInfo>,
    materials: Vec<MaterialInfo>,
    has_skin_weights: bool,
    embedded_textures: usize,
    bones: Vec<guard::Bone>,
}

#[derive(Serialize)]
pub struct LodInfo {
    lod: &'static str,
    models: usize,
    meshes: usize,
    vertices: usize,
    triangles: usize,
    shaders: Vec<u16>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Mesh {
    // Per vertex: 4 palette-resolved u8 joint indices, 4 normalized u8 weights.
    #[serde(skip_serializing_if="Option::is_none")]
    skin: Option<String>,
    // Interleaved float32 little-endian: position, normal, UV0 and tangent.
    vertices: String,
    // Triangle list, uint32 little-endian.
    indices: String,
    shader: u16,
    has_uv: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Geometry {
    lod: &'static str,
    meshes: Vec<Mesh>,
    warnings: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MaterialMaps {
    external_diffuse: Option<String>,
    name: String,
    diffuse: Option<String>,
    normal: Option<String>,
    specular: Option<String>,
    /// Weapon tint palette; the diffuse alpha selects the column.
    tint: Option<String>,
    render_bucket: u8,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelTextures {
    materials: Vec<MaterialMaps>,
    images: BTreeMap<String, String>,
    warnings: Vec<String>,
}

fn choose<'a>(
    entries: &'a [DrawableEntry],
    drawable: usize,
    level: Option<&str>,
) -> Result<(&'a Drawable, LodLevel)> {
    let d = &entries
        .get(drawable)
        .ok_or_else(|| invalid("Unbekanntes Drawable."))?
        .drawable;
    let lod = match level {
        Some(s) => d.lod(s.parse::<LodLevel>().map_err(invalid)?),
        None => d.best_lod(),
    }
    .ok_or_else(|| invalid("Das Drawable enthält diese LOD-Stufe nicht."))?;
    Ok((d, lod.level))
}

enum Source<'a> {
    External(&'a TextureData),
    Embedded(&'a rage_formats::ytd::YtdTexture),
}

/// Dictionaries are ordered: the selected one first, then where the game would look.
fn resolve<'a>(name: &str, dictionaries: &'a [Dictionary], d: &'a Drawable) -> Option<(usize, Source<'a>)> {
    dictionaries
        .iter()
        .enumerate()
        .find_map(|(i, x)| Some((i, Source::External(x.textures.iter().find(|t| t.name.eq_ignore_ascii_case(name))?))))
        .or_else(|| {
            let group = d.shader_group.as_ref()?;
            let t = group.textures.iter().find(|t| t.name.eq_ignore_ascii_case(name))?;
            Some((usize::MAX, Source::Embedded(t)))
        })
}

/// Read dictionaries until every referenced texture is found. Only the first
/// one was chosen by the user, so only that one may fail the preview.
fn load_dictionaries(d: &Drawable, paths: impl Iterator<Item = PathBuf>) -> Result<Vec<Dictionary>> {
    let materials = materials(d);
    let wanted: Vec<&str> = materials
        .iter()
        .flat_map(|m| [&m.diffuse, &m.normal, &m.specular, &m.tint])
        .filter_map(|n| n.as_deref())
        .filter(|n| !n.is_empty())
        .collect();
    let mut out: Vec<Dictionary> = Vec::new();
    for (i, path) in paths.enumerate() {
        if i > 0 && wanted.iter().all(|n| resolve(n, &out, d).is_some()) {
            break;
        }
        match read_dictionary(&path) {
            Ok(x) => out.push(x),
            Err(e) if i == 0 => return Err(e),
            Err(_) => {}
        }
    }
    Ok(out)
}

/// The weapon shader stores a palette index in the alpha channel (offset 32)
/// and multiplies the colour with that palette entry. Row 0 is the default tint.
/// shortcut: values above the palette use its last colour; the game's own
/// addressing there is unverified.
pub(crate) fn apply_tint(image: &mut RgbaImage, palette: &RgbaImage) {
    let row: Vec<[u8; 4]> = (0..128).map(|x| palette.get_pixel(x * palette.width() / 128, 0).0).collect();
    for p in image.pixels_mut() {
        let tint = row[usize::from(p[3].saturating_sub(32).min(127))];
        for c in 0..3 {
            p[c] = (u16::from(p[c]) * u16::from(tint[c]) / 255) as u8;
        }
    }
}

fn material_images(
    d: &Drawable,
    dictionaries: &[Dictionary],
    edge: u32,
) -> (Vec<MaterialMaps>, BTreeMap<String, RgbaImage>, Vec<String>) {
    let mut images = BTreeMap::new();
    let mut warnings = Vec::new();
    let mut fetch = |name: Option<&str>| -> Option<String> {
        let name = name.filter(|s| !s.is_empty())?;
        let key = name.to_ascii_lowercase();
        if images.contains_key(&key) {
            return Some(key);
        }
        if images.len() >= MAX_MAPS {
            return None;
        }
        let result = match resolve(name, dictionaries, d) {
            Some((_, Source::External(t))) => decode_fit(t, edge),
            Some((_, Source::Embedded(t))) if u64::from(t.width) * u64::from(t.height) <= MAX_PIXELS => {
                let t = TextureData::new(
                    &t.name,
                    t.width,
                    t.height,
                    gta_formats::texture_format::TextureFormat::from_raw(t.format as u32),
                    t.levels,
                    t.pixel_data.clone(),
                    0,
                );
                decode_fit(&t, edge)
            }
            _ => Err(invalid("Textur fehlt oder überschreitet das Vorschau-Limit.")),
        };
        match result {
            Ok(image) => {
                images.insert(key.clone(), image);
                Some(key)
            }
            Err(_) => {
                let warning = format!("Textur nicht verfügbar: {name}");
                if !warnings.contains(&warning) && warnings.len() < 24 {
                    warnings.push(warning);
                }
                None
            }
        }
    };
    let maps = materials(d)
        .into_iter()
        .map(|m| MaterialMaps {
            external_diffuse: m.diffuse.as_deref().and_then(|n| match resolve(n, dictionaries, d) {
                Some((0, Source::External(t))) => Some(t.name.clone()),
                _ => None,
            }),
            name: format!("{:08X}", m.shader_hash),
            diffuse: fetch(m.diffuse.as_deref()),
            normal: fetch(m.normal.as_deref()),
            specular: fetch(m.specular.as_deref()),
            tint: fetch(m.tint.as_deref()),
            render_bucket: m.render_bucket,
        })
        .collect();
    (maps, images, warnings)
}

fn skin_stream(buffer: &ydd::VertexBuffer, vertices: &[ydd::UnifiedVertex], palette: &[u16]) -> Option<String> {
    // Legacy ped declarations may store blend indices as Colour. The unified
    // vertex reader only populates them for UByte4. These bytes are indices.
    let indices = buffer.declaration.as_ref()?.components.iter()
        .find(|c| c.semantic == ydd::VertexSemantic::BlendIndices)?;
    if !matches!(indices.component_type, ydd::VertexComponentType::Colour | ydd::VertexComponentType::UByte4) {
        return None;
    }
    let stride = usize::from(buffer.vertex_stride);
    let offset = usize::from(indices.offset);
    if offset + 4 > stride { return None; }
    let mut bytes=Vec::with_capacity(vertices.len()*8);
    for (number, v) in vertices.iter().enumerate() {
        let start = number.checked_mul(stride)?.checked_add(offset)?;
        let joint_ids = buffer.data.get(start..start+4)?;
        let w=v.blend_weights;
        let weights=[w.x,w.y,w.z,w.w];
        let sum: f32=weights.iter().sum();
        if !(0.98..=1.02).contains(&sum) || weights.iter().any(|&x| x<0.0) { return None; }
        for (&idx,weight) in joint_ids.iter().zip(weights) {
            let joint = if weight>0.0 { *palette.get(idx as usize)? } else {0};
            if joint>=128 { return None; }
            bytes.push(joint as u8);
        }
        bytes.extend(weights.map(|x|(255.0*x/sum).round() as u8));
    }
    Some(STANDARD.encode(bytes))
}

fn weighted_geometry(d:&Drawable,level:LodLevel,palettes:Option<&guard::Palettes>)->Result<Geometry>{
    let ordinal = match level {
        LodLevel::High=>0, LodLevel::Medium=>1, LodLevel::Low=>2, LodLevel::VeryLow=>3,
    };
    let mut meshes = Vec::new();
    let mut warnings = Vec::new();
    let mut vertex_count = 0;
    let mut index_count = 0;
    for (number,g) in d
        .lod(level)
        .into_iter()
        .flat_map(|l| &l.models)
        .flat_map(|m| &m.geometries)
        .enumerate()
    {
        let (Some(v), Some(i)) = (&g.vertex_buffer, &g.index_buffer) else {
            if warnings.is_empty() {
                warnings.push("Einige Meshes enthalten nicht lesbare Buffer.".into());
            }
            continue;
        };
        vertex_count += v.vertex_count as usize;
        index_count += i.indices.len();
        if vertex_count > MAX_VERTICES || index_count > MAX_INDICES {
            return Err(invalid(
                "LOD überschreitet das Geometrielimit der Vorschau.",
            ));
        }
        let vertices = v.to_unified_vertices().map_err(invalid)?;
        if vertices.is_empty()
            || i.indices.len() < 3
            || i.indices.len() % 3 != 0
            || i.indices.iter().any(|&x| x as usize >= vertices.len())
        {
            return Err(invalid("Ungültiger Vertex- oder Indexbuffer im YDR."));
        }
        let has_uv = v.declaration.as_ref().is_some_and(|d| {
            d.components
                .iter()
                .any(|c| c.semantic == ydd::VertexSemantic::TexCoord0)
        });
        let skin = palettes.and_then(|table|table[ordinal].get(number))
            .and_then(|ids|skin_stream(v,&vertices,ids));
        let mut vb = Vec::with_capacity(vertices.len() * 48);
        for x in vertices {
            let p = x.position;
            let n = x.normal;
            let uv = x.texcoord0;
            let t = x.tangent;
            for x in [p.x, p.y, p.z, n.x, n.y, n.z, uv.x, uv.y, t.x, t.y, t.z, t.w] {
                if !x.is_finite() {
                    return Err(invalid("Ungültiger Vertexwert im YDR."));
                }
                vb.extend(x.to_le_bytes());
            }
        }
        let ib: Vec<_> = i.indices.iter().flat_map(|x| x.to_le_bytes()).collect();
        meshes.push(Mesh {
            skin,
            vertices: STANDARD.encode(vb),
            indices: STANDARD.encode(ib),
            shader: g.shader_id,
            has_uv,
        });
    }
    if meshes.is_empty() {
        return Err(invalid(
            "Diese LOD-Stufe enthält keine unterstützten Dreiecksmeshes.",
        ));
    }
    Ok(Geometry {
        lod: level.as_str(),
        meshes,
        warnings,
    })
}

impl Engine {
    /// Model file, plus the dictionaries to look for its textures in.
    /// A negative id is the game's original model of the item `-id`.
    fn preview_files(&self, model_id: i64, variant_id: Option<i64>) -> Result<(PathBuf, Vec<PathBuf>)> {
        let project = self.current()?;
        let conn = project.conn()?;
        let (item, model) = if model_id < 0 {
            let item = crate::catalog::get_item(&conn, -model_id)?.item;
            let path = self
                .original_model(&item.name)
                .ok_or_else(|| invalid("Das Spiel enthält kein Modell zu diesem Skin, oder die Spielarchive sind gesperrt."))?;
            (Some(item.id), path)
        } else {
            let model = crate::catalog::get_file(&conn, model_id)?;
            if model.ext != "ydr" {
                return Err(invalid("Modellvorschau erfordert eine YDR-Datei."));
            }
            (model.item_id, PathBuf::from(model.abs_path))
        };
        let mut paths = Vec::new();
        if let Some(id) = variant_id {
            let f = crate::catalog::get_file(&conn, id)?;
            if f.ext != "ytd" || f.item_id.is_none() || f.item_id != item {
                return Err(invalid("Die YTD gehört zu einer anderen Waffe."));
            }
            paths.push(PathBuf::from(f.abs_path));
        }
        let Some(item) = item else { return Ok((model, paths)) };
        // the item's own textures (sharpest first), then those of the same weapon
        let mut st = conn.prepare(
            "SELECT f.abs_path FROM files f JOIN items i ON i.id=f.item_id JOIN items me ON me.id=?1
             WHERE f.role='texture' AND i.source_id=me.source_id AND i.weapon=me.weapon
             ORDER BY i.id=me.id DESC, i.name=me.weapon DESC, f.hi DESC, f.file_name LIMIT 64",
        )?;
        let own = st.query_map([item], |r| r.get::<_, String>(0))?.collect::<std::result::Result<Vec<_>, _>>()?;
        paths.extend(own.into_iter().map(PathBuf::from).filter(|p| !paths.contains(p)).collect::<Vec<_>>());
        // last resort: what the game ships
        if self.game_keys().is_some() {
            if let Ok(index) = self.game_files() {
                let me = crate::catalog::get_item(&conn, item)?.item;
                let names = [&me.name, &me.weapon].map(|n| index.of_model(n, Role::Texture));
                paths.extend(names.into_iter().flatten().filter_map(|n| self.game_file(&n).ok().flatten()));
            }
        }
        Ok((model, paths))
    }

    /// The game's own model of an item, if the archives are unlocked and it has one.
    pub fn original_model(&self, name: &str) -> Option<PathBuf> {
        self.game_keys()?;
        let index = self.game_files().ok()?;
        let file = index.of_model(name, Role::Drawable).into_iter().next()?;
        self.game_file(&file).ok()?
    }

    pub fn model_info(&self, model_id: i64) -> Result<Vec<DrawableInfo>> {
        let (path, _) = self.preview_files(model_id, None)?;
        let model = self.preview_models.load(&path)?;
        Ok(model
            .iter()
            .map(|entry| {
                let d = &entry.drawable;
                DrawableInfo {
                    name: entry.name.clone(),
                    hash: entry.hash,
                    lods: d.lods.iter().map(|lod| lod.level.as_str()).collect(),
                    lod_details: d
                        .lods
                        .iter()
                        .map(|lod| {
                            let geometries = || lod.models.iter().flat_map(|m| &m.geometries);
                            LodInfo {
                                lod: lod.level.as_str(),
                                models: lod.models.len(),
                                meshes: geometries().count(),
                                vertices: geometries().map(|g| usize::from(g.vertices_count)).sum(),
                                triangles: geometries()
                                    .map(|g| (g.indices_count / 3) as usize)
                                    .sum(),
                                shaders: geometries().map(|g| g.shader_id).collect(),
                            }
                        })
                        .collect(),
                    materials: materials(d),
                    embedded_textures: d.embedded_texture_count(),
                    has_skin_weights: d
                        .lods
                        .iter()
                        .flat_map(|l| &l.models)
                        .any(|m| m.is_skinned()),
                    bones: model.bones.clone(),
                }
            })
            .collect())
    }

    pub fn model_geometry(
        &self,
        model_id: i64,
        drawable: usize,
        lod: Option<&str>,
    ) -> Result<Geometry> {
        let (path, _) = self.preview_files(model_id, None)?;
        let entries = self.preview_models.load(&path)?;
        let (d, level) = choose(&entries, drawable, lod)?;
        weighted_geometry(d, level, Some(&entries.palettes))
    }

    pub fn model_textures(
        &self,
        model_id: i64,
        drawable: usize,
        variant: Option<i64>,
        edge: u32,
    ) -> Result<ModelTextures> {
        let (path, dictionaries) = self.preview_files(model_id, variant)?;
        let entries = self.preview_models.load(&path)?;
        let (d, _) = choose(&entries, drawable, None)?;
        let dictionaries = load_dictionaries(d, dictionaries.into_iter())?;
        let (materials, decoded, warnings) = material_images(d, &dictionaries, edge.clamp(1, 4096));
        let images = decoded
            .into_iter()
            .map(|(name, image)| {
                Ok((
                    name,
                    data_url(&texture_tools::png_bytes(&image).map_err(invalid)?),
                ))
            })
            .collect::<Result<_>>()?;
        Ok(ModelTextures {
            materials,
            images,
            warnings,
        })
    }

    pub fn render_model(
        &self,
        model_id: i64,
        drawable: usize,
        lod: Option<&str>,
        variant: Option<i64>,
        view: &str,
        edge: u32,
    ) -> Result<RenderedModel> {
        let _render = RENDER_GATE.lock().unwrap_or_else(|e| e.into_inner());
        let (path, dictionaries) = self.preview_files(model_id, variant)?;
        let entries = self.preview_models.load(&path)?;
        let (d, lod) = choose(&entries, drawable, lod)?;
        render(d, lod, dictionaries, view, edge)
    }
}

pub struct RenderedModel {
    pub png: Vec<u8>,
    pub warnings: Vec<String>,
    pub lod: &'static str,
    pub triangles: usize,
    pub untextured_meshes: usize,
}

fn render(
    d: &Drawable,
    lod: LodLevel,
    dictionaries: Vec<PathBuf>,
    view: &str,
    edge: u32,
) -> Result<RenderedModel> {
    let lod_data = d.lod(lod).ok_or_else(|| invalid("LOD nicht vorhanden."))?;
    let meshes = || lod_data.models.iter().flat_map(|m| &m.geometries);
    if meshes()
        .map(|g| {
            g.vertex_buffer
                .as_ref()
                .map_or(0, |v| v.vertex_count as usize)
        })
        .sum::<usize>()
        > MAX_VERTICES
        || meshes()
            .map(|g| g.index_buffer.as_ref().map_or(0, |v| v.indices.len()))
            .sum::<usize>()
            > MAX_INDICES
    {
        return Err(invalid(
            "LOD überschreitet das Geometrielimit der Vorschau.",
        ));
    }
    let dictionaries = load_dictionaries(d, dictionaries.into_iter())?;
    let (maps, mut images, warnings) = material_images(d, &dictionaries, edge.clamp(128, 1024));
    let tinted: BTreeMap<_, _> = maps.into_iter().filter_map(|m| Some((m.diffuse?, m.tint?))).collect();
    for (diffuse, tint) in tinted {
        if let (Some(palette), Some(image)) = (images.get(&tint).cloned(), images.get_mut(&diffuse)) {
            apply_tint(image, &palette);
            image.pixels_mut().for_each(|p| p[3] = 255);
        }
    }
    let raw: Vec<_> = images
        .into_iter()
        .map(|(name, img)| rage_formats::ytd::YtdTexture {
            name_hash: rage_formats::rage_joaat(&name),
            name,
            width: img.width() as u16,
            height: img.height() as u16,
            depth: 1,
            levels: 1,
            stride: (img.width() * 4) as u16,
            format: rage_formats::ytd::TextureFormat::A8B8G8R8,
            pixel_data: img.into_raw(),
        })
        .collect();
    let mut textures = TextureSet::new();
    textures.push_layer(&raw);
    let edge = edge.clamp(64, 1024);
    let (image, report) = render_drawable(
        d,
        &textures,
        &RenderOptions {
            width: edge,
            height: edge,
            view: view.parse::<View>().map_err(invalid)?,
            lod,
            facing: Facing::NegativeY,
            background: [0; 4],
            vertex_colors: false,
            ..Default::default()
        },
    )
    .map_err(invalid)?;
    if !image.pixels().any(|pixel| pixel[3] != 0) {
        return Err(invalid(format!(
            "Kein sichtbares Mesh im Rendering ({report:?})."
        )));
    }
    Ok(RenderedModel {
        png: texture_tools::png_bytes(&image).map_err(invalid)?,
        warnings,
        lod: lod.as_str(),
        triangles: report.triangles,
        untextured_meshes: report.untextured_geometries,
    })
}

static RENDER_GATE: Mutex<()> = Mutex::new(());

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Thumbnail {
    pub png: Vec<u8>,
    pub kind: &'static str,
}

impl Engine {
    pub fn invalidate_thumbnails(&self) -> Result<()> {
        let _render = RENDER_GATE.lock().unwrap_or_else(|e| e.into_inner());
        let path = self.paths().data_dir.join("preview/thumbs.sqlite");
        if path.is_file() {
            let db = rusqlite::Connection::open(path)?;
            db.execute("DELETE FROM thumbs", [])?;
        }
        Ok(())
    }

    pub fn thumbnail(
        &self,
        item_id: i64,
        variant_id: Option<i64>,
        mode: &str,
        regenerate: bool,
        cache_mib: u32,
    ) -> Result<Thumbnail> {
        if !matches!(mode, "auto" | "texture" | "model") {
            return Err(invalid(
                "Thumbnail-Modus muss auto, texture oder model sein.",
            ));
        }
        let project = self.current()?;
        let conn = project.conn()?;
        if variant_id.is_none() && mode == "auto" {
            if let Some(thumb) = gallery::custom(&conn, item_id)? {
                return Ok(thumb);
            }
        }
        let (model, variant) = crate::catalog::thumbnail_files(&conn, item_id, variant_id)?;
        let texture_path = variant.as_ref().map(|v| Path::new(&v.abs_path));
        let original = match &model {
            Some(_) => None,
            None => self.original_model(&crate::catalog::get_item(&conn, item_id)?.item.name),
        };
        let model_path = model.as_ref().map(|m| Path::new(&m.abs_path)).or(original.as_deref());
        let key = format!(
            "1:{mode}:{:?}:{:?}",
            model_path.and_then(|p| stamp(p).ok()),
            texture_path.and_then(|p| stamp(p).ok())
        );
        let hash = blake3::hash(key.as_bytes()).to_hex().to_string();
        let cache_dir = self.paths().data_dir.join("preview");
        let db_path = cache_dir.join("thumbs.sqlite");
        let limit = i64::from(cache_mib.min(512)) * 1024 * 1024;
        let open = || -> Result<rusqlite::Connection> {
            std::fs::create_dir_all(&cache_dir).map_err(|e| CoreError::io(&cache_dir, e))?;
            let db = rusqlite::Connection::open(&db_path)?;
            db.execute_batch("PRAGMA auto_vacuum=FULL; PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA wal_autocheckpoint=256; CREATE TABLE IF NOT EXISTS thumbs (key TEXT PRIMARY KEY, kind TEXT, png BLOB, used INTEGER); CREATE INDEX IF NOT EXISTS thumbs_used ON thumbs(used);")?;
            Ok(db)
        };
        let trim = |db: &rusqlite::Connection| -> Result<()> {
            if limit == 0 {
                db.execute("DELETE FROM thumbs", [])?;
                return Ok(());
            }
            let pages = db.query_row("PRAGMA page_count", [], |r| r.get::<_, i64>(0))?;
            let page_size = db.query_row("PRAGMA page_size", [], |r| r.get::<_, i64>(0))?;
            if pages * page_size <= limit {
                return Ok(());
            }
            db.execute(
                "DELETE FROM thumbs WHERE key IN (SELECT key FROM (SELECT key, SUM(length(png) + 128) OVER (ORDER BY used DESC, key) AS total FROM thumbs) WHERE total > ?1)",
                [limit * 9 / 10],
            )?;
            Ok(())
        };
        let _render = RENDER_GATE.lock().unwrap_or_else(|e| e.into_inner());
        let mut connection=self.thumbnail_db.lock().unwrap_or_else(|e|e.into_inner());
        if connection.is_none(){*connection=open().ok()}
        if !regenerate {
            if let Some(db) = connection.as_ref() {
                let found = if limit > 0 {
                    db.query_row("UPDATE thumbs SET used = unixepoch('subsec') * 1000 WHERE key = ?1 RETURNING kind, png", [&hash], |r| {
                        let kind: String = r.get(0)?;
                        Ok(Thumbnail { kind: if kind == "model" { "model" } else { "texture" }, png: r.get(1)? })
                    }).ok()
                } else {
                    None
                };
                let _ = trim(db);
                if let Some(hit) = found {
                    return Ok(hit);
                }
            }
        }
        let try_model = || -> Result<Thumbnail> {
            let path = model_path.ok_or_else(|| invalid("Kein Modell für diese Waffe."))?;
            let id = model.as_ref().map_or(-item_id, |m| m.id);
            let entries = self.preview_models.load(path)?;
            let (drawable, lod) = choose(&entries, 0, None)?;
            let png = render(drawable, lod, self.preview_files(id, variant.as_ref().map(|v| v.id))?.1, "front", 160)?.png;
            Ok(Thumbnail { kind: "model", png })
        };
        let try_texture = || -> Result<Thumbnail> {
            let path =
                texture_path.ok_or_else(|| invalid("Kein YTD für diese Waffe."))?;
            let dictionary = read_dictionary(path)?;
            let texture = dictionary
                .textures
                .first()
                .ok_or_else(|| invalid("Das YTD enthält keine Texturen."))?;
            Ok(Thumbnail {
                kind: "texture",
                png: texture_tools::png_bytes(&decode_fit(texture, 160)?).map_err(invalid)?,
            })
        };
        let thumbnail = match mode {
            "texture" => try_texture(),
            "model" => try_model(),
            _ => try_model().or_else(|_| try_texture()),
        }?;
        if let Some(db) = connection.as_ref() {
            if limit > 0 {
                let _ = db.execute(
                    "INSERT OR REPLACE INTO thumbs VALUES (?1, ?2, ?3, unixepoch('subsec') * 1000)",
                    rusqlite::params![hash, thumbnail.kind, thumbnail.png],
                );
            }
            let _ = trim(db);
        }
        Ok(thumbnail)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gta_formats::texture_format::TextureFormat;

    fn raw(name: &str, width: u16, height: u16, levels: u8, data: Vec<u8>) -> TextureData {
        TextureData::new(
            name,
            width,
            height,
            TextureFormat::A8R8G8B8,
            levels,
            data,
            0,
        )
    }

    #[test]
    fn texture_channel_and_mip_are_exported_at_original_size() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("mips.ytd");
        let levels = [10, 40, 100, 177].repeat(5);
        let mut d = Dictionary::default();
        d.textures.push(raw("color", 2, 2, 2, levels));
        std::fs::write(&path, d.write().unwrap()).unwrap();
        let p = crate::inspect::texture_view(&path, 0, 1, "alpha", None).unwrap();
        let img = image::load_from_memory(&p.png).unwrap().to_rgba8();
        assert_eq!(img.dimensions(), (1, 1));
        assert_eq!(img.get_pixel(0, 0).0, [177, 177, 177, 255]);
        assert!(crate::inspect::texture_view(&path, 0, 3, "rgba", None).is_err());
    }

    fn triangle(stride: usize, has_uv: bool) -> (Vec<u8>, Vec<u8>) {
        let (mut system, mut graphics) = ydd::tests::minimal_ydr_sections(false);
        let triangle = [-1.0f32, 0., -1., 1., 0., -1., 0., 0., 1.];
        let uv = [0.0f32, 1., 1., 1., 0.5, 0.];
        for i in 0..3 {
            for j in 0..3 {
                let base = i * stride + j * 4;
                graphics[base..base + 4].copy_from_slice(&triangle[i * 3 + j].to_le_bytes());
            }
            if has_uv {
                for j in 0..2 {
                    let base = i * stride + 12 + j * 4;
                    graphics[base..base + 4].copy_from_slice(&uv[i * 2 + j].to_le_bytes());
                }
            }
        }
        let stride = stride as u16;
        for offset in [0x488, 0x370, 0x764] {
            system[offset..offset + 2].copy_from_slice(&stride.to_le_bytes());
        }
        if has_uv {
            system[0x760] = 0x41;
            system[0x767] = 2;
        }
        (system, graphics)
    }

    fn write_model(path: &Path, stride: usize, uv: bool, change: impl Fn(&mut Vec<u8>, &mut Vec<u8>)) {
        let (mut system, mut graphics) = triangle(stride, uv);
        change(&mut system, &mut graphics);
        std::fs::write(path, rsc7::Resource::build_single_page(165, &system, &graphics).unwrap()).unwrap();
    }
    fn load(path: &Path) -> Result<Arc<ParsedModel>> {
        ModelCache::default().load(path)
    }

    #[test]
    fn model_reads_position_and_uv_layouts_and_renders_png() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("mesh.ydr");
        for (stride, uv) in [(12, false), (20, true)] {
            write_model(&path, stride, uv, |_, _| {});
            let entries = load(&path).unwrap();
            let (drawable, lod) = choose(&entries, 0, None).unwrap();
            let mesh = &weighted_geometry(drawable, lod, None).unwrap().meshes[0];
            assert_eq!(mesh.has_uv, uv);
            assert_eq!(STANDARD.decode(&mesh.indices).unwrap().len(), 3 * 4);
            let image = render(drawable, lod, vec![], "front", 64).unwrap();
            assert!(image.png.starts_with(b"\x89PNG"));
            assert!(choose(&entries, 0, Some("low")).is_err());
        }
    }

    #[test]
    fn invalid_models_return_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("bad.ydr");
        for bytes in [
            vec![0; 8],
            rsc7::Resource::build_single_page(166, &[0; 512], &[]).unwrap(),
            rsc7::Resource::build_single_page(165, &[0; 512], &[]).unwrap(),
        ] {
            std::fs::write(&path, bytes).unwrap();
            assert!(load(&path).is_err());
        }
        write_model(&path, 12, false, |_, g| g[0x104] = 50);
        assert!(weighted_geometry(&load(&path).unwrap()[0].drawable, LodLevel::High, None).is_err());
        write_model(&path, 12, false, |s, _| s[0x240 + 0x10..0x240 + 0x12].copy_from_slice(&513u16.to_le_bytes()));
        assert!(load(&path).is_err());
    }

    #[test]
    fn thumbnail_cache_invalidates_when_a_texture_is_replaced() {
        let temp = tempfile::tempdir().unwrap();
        let pack = temp.path().join("pack");
        std::fs::create_dir_all(pack.join("stream")).unwrap();
        std::fs::write(
            pack.join("fxmanifest.lua"),
            "fx_version 'cerulean'\ngame 'gta5'",
        )
        .unwrap();
        let path = pack.join("stream/w_ar_test.ytd");
        let mut dictionary = Dictionary::default();
        dictionary
            .textures
            .push(raw("diffuse", 1, 1, 1, vec![0, 0, 20, 255]));
        std::fs::write(&path, dictionary.write().unwrap()).unwrap();
        let engine = Engine::new(crate::settings::AppPaths::at(temp.path().join("data")));
        engine
            .create_project(temp.path().to_str(), "Project")
            .unwrap();
        crate::import::import_paths(
            &engine.current().unwrap(),
            &[pack],
            1,
            &crate::jobs::JobCtx::detached(),
        )
        .unwrap();
        let item = engine.list_items(&Default::default(), 0, 1).unwrap().rows[0].id;
        let thumb = || {
            engine
                .thumbnail(item, None, "texture", false, 32)
                .unwrap()
                .png
        };
        let old = thumb();
        assert_eq!(old, thumb());
        dictionary.textures[0] = raw("diffuse", 2, 1, 1, [0, 190, 0, 255].repeat(2));
        fsutil::write_atomic(&path, &dictionary.write().unwrap()).unwrap();
        assert_ne!(thumb(), old);
        engine.invalidate_thumbnails().unwrap();
        let db = rusqlite::Connection::open(engine.paths().data_dir.join("preview/thumbs.sqlite"))
            .unwrap();
        assert_eq!(
            db.query_row("SELECT COUNT(*) FROM thumbs", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            0
        );
    }

    #[test]
    fn the_selected_dictionary_wins_and_others_fill_the_gaps() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("mesh.ydr");
        write_model(&path, 20, true, |_, _| {});
        let mut model = parse_rigged(resource_bytes(&path, rsc7::VERSION_YDR).unwrap()).unwrap();
        let drawable = &mut model.entries[0].drawable;
        let material = &mut drawable.shader_group.as_mut().unwrap().shaders[0];
        material.parameters[0].name_hash = ydd::DIFFUSE_SAMPLER;
        material.parameters[0].value =
            ydd::ShaderParameterValue::Texture { name: "W_AR_Test".into(), name_hash: 0 };
        let dict = |file: &str, name: &str, red: u8| {
            let mut d = Dictionary::default();
            d.textures.push(raw(name, 1, 1, 1, vec![0, 0, red, 255]));
            let p = tmp.path().join(file);
            std::fs::write(&p, d.write().unwrap()).unwrap();
            p
        };
        let (skin, original, other) =
            (dict("a", "w_ar_test", 200), dict("b", "w_ar_test", 10), dict("c", "something", 5));
        let red = |paths: Vec<PathBuf>| {
            let d = load_dictionaries(drawable, paths.into_iter()).unwrap();
            let (maps, images, warnings) = material_images(drawable, &d, 32);
            let color = maps[0].diffuse.as_ref().map(|k| images[k].get_pixel(0, 0).0[0]);
            (color, maps[0].external_diffuse.is_some(), warnings.len(), d.len())
        };
        assert_eq!(red(vec![skin.clone(), original.clone()]), (Some(200), true, 0, 1));
        assert_eq!(red(vec![other.clone(), original]), (Some(10), false, 0, 2));
        assert_eq!(red(vec![other]), (None, false, 1, 1));
        assert!(load_dictionaries(drawable, [tmp.path().join("missing"), skin].into_iter()).is_err());
    }

    #[test]
    fn tint_palette_colours_by_alpha() {
        let mut palette = RgbaImage::from_pixel(128, 32, image::Rgba([255, 0, 0, 255]));
        palette.put_pixel(3, 0, image::Rgba([128, 255, 0, 255]));
        let mut img = RgbaImage::from_fn(3, 1, |x, _| image::Rgba([200, 200, 200, [35, 0, 255][x as usize]]));
        apply_tint(&mut img, &palette);
        assert_eq!(img.get_pixel(0, 0).0, [100, 200, 0, 35]);
        assert_eq!(img.get_pixel(1, 0).0, [200, 0, 0, 0]);
        assert_eq!(img.get_pixel(2, 0).0, [200, 0, 0, 255]);
    }
}
