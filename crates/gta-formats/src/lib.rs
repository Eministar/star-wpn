//! Low-level GTA V (RAGE, gen8 / "legacy") file format support for weapons.
//!
//! Every parser in this crate works on untrusted input: all reads are bounds
//! checked, element counts are capped, and decompression output is limited to
//! the size declared in the resource header. Nothing here panics on bad data.
//!
//! * [`naming`]  – weapon model, part and texture file names
//! * [`rsc7`]    – RSC7 resource container header, page flags, decompression
//! * [`ytd`]     – texture dictionary reading (texture list, formats, mip levels)
//! * [`ytd_write`] – texture dictionary reading with pixel data and writing
//! * [`fxmanifest`] – tolerant reader for `fxmanifest.lua` / `__resource.lua`

pub mod fxmanifest;
pub mod naming;
pub mod rsc7;
pub mod texture_format;
pub mod ytd;
pub mod ytd_write;

pub use texture_format::TextureFormat;

/// Jenkins one-at-a-time hash over raw bytes, as used for RAGE names.
pub fn joaat_bytes(s: &[u8]) -> u32 {
    let mut h: u32 = 0;
    for b in s {
        h = h.wrapping_add(u32::from(b.to_ascii_lowercase()));
        h = h.wrapping_add(h << 10);
        h ^= h >> 6;
    }
    h = h.wrapping_add(h << 3);
    h ^= h >> 11;
    h.wrapping_add(h << 15)
}
