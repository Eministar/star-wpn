//! Archive keys of the user's own GTA V installation.
//!
//! The AES key is read from the installed `GTA5.exe`. Current builds no longer
//! contain the second key set, so it is taken from the `CodeWalker.Core.dll` the
//! user already has. That file is only read as data, nothing in it is run.
//! No key is shipped with the app; the result stays in the app data folder.

use crate::error::{CoreError, Result};
use rage_rpf::{crypto::decrypt_aes, GtaKeys};
use sha1::{Digest, Sha1};
use std::path::Path;

const AES_SHA1: [u8; 20] = [
    0xA0, 0x79, 0x61, 0x28, 0xA7, 0x75, 0x72, 0x0A, 0xC2, 0x04, 0xD9, 0x81, 0x9F, 0x68, 0xC1, 0x72, 0xE3, 0x95, 0x2C,
    0x6D,
];
const NG_KEYS: usize = 101 * 272;
const NG_TABLES: usize = 17 * 16 * 1024;

fn bad(e: impl std::fmt::Display) -> CoreError {
    CoreError::Invalid(e.to_string())
}

/// `System.Random` of .NET Framework, which scrambles the key data.
struct NetRandom {
    a: [i32; 56],
    next: usize,
    nextp: usize,
}

impl NetRandom {
    fn new(seed: i32) -> Self {
        let mut a = [0i32; 56];
        let mut mj = 161_803_398i32.wrapping_sub(if seed == i32::MIN { i32::MAX } else { seed.abs() });
        a[55] = mj;
        let mut mk = 1i32;
        for i in 1..55 {
            let ii = 21 * i % 55;
            a[ii] = mk;
            mk = mj.wrapping_sub(mk);
            if mk < 0 {
                mk = mk.wrapping_add(i32::MAX);
            }
            mj = a[ii];
        }
        for _ in 0..4 {
            for i in 1..56 {
                a[i] = a[i].wrapping_sub(a[1 + (i + 30) % 55]);
                if a[i] < 0 {
                    a[i] = a[i].wrapping_add(i32::MAX);
                }
            }
        }
        Self { a, next: 0, nextp: 21 }
    }

    fn byte(&mut self) -> u8 {
        self.next = if self.next >= 55 { 1 } else { self.next + 1 };
        self.nextp = if self.nextp >= 55 { 1 } else { self.nextp + 1 };
        let mut r = self.a[self.next].wrapping_sub(self.a[self.nextp]);
        if r == i32::MAX {
            r -= 1;
        }
        if r < 0 {
            r = r.wrapping_add(i32::MAX);
        }
        self.a[self.next] = r;
        (r % 256) as u8
    }
}

fn joaat(data: &[u8]) -> u32 {
    let mut h = 0u32;
    for b in data {
        h = h.wrapping_add(u32::from(*b));
        h = h.wrapping_add(h << 10);
        h ^= h >> 6;
    }
    h = h.wrapping_add(h << 3);
    h ^= h >> 11;
    h.wrapping_add(h << 15)
}

fn aes_key(exe: &[u8]) -> Option<[u8; 32]> {
    // the key is stored 8-byte aligned
    use rayon::prelude::*;
    (0..exe.len().saturating_sub(31) / 8)
        .into_par_iter()
        .map(|i| &exe[i * 8..i * 8 + 32])
        .find_any(|c| Sha1::digest(c)[..] == AES_SHA1)
        .map(|c| c.try_into().unwrap())
}

fn unscramble(data: &[u8], aes: &[u8; 32]) -> Option<Vec<u8>> {
    let mut rnd = NetRandom::new(joaat(aes) as i32);
    let mut out = data.to_vec();
    for _ in 0..4 {
        for b in &mut out {
            *b = b.wrapping_sub(rnd.byte());
        }
    }
    let plain = decrypt_aes(&out, aes);
    let mut res = Vec::new();
    let mut inflate = std::io::Read::take(flate2::read::DeflateDecoder::new(&plain[..]), 4 << 20);
    std::io::Read::read_to_end(&mut inflate, &mut res).ok()?;
    (res.len() >= NG_KEYS + NG_TABLES).then_some(res)
}

/// The scrambled data is a byte array resource: type code 0x20, length, bytes.
fn second_key_set(dll: &[u8], aes: &[u8; 32]) -> Option<Vec<u8>> {
    (0..dll.len().saturating_sub(5)).filter(|&i| dll[i] == 0x20).find_map(|i| {
        let len = u32::from_le_bytes(dll[i + 1..i + 5].try_into().unwrap()) as usize;
        if !(100_000..400_000).contains(&len) {
            return None;
        }
        unscramble(dll.get(i + 5..i + 5 + len)?, aes)
    })
}

/// Read the keys once and keep them in `keep`.
pub fn create(exe: &Path, codewalker_dll: &Path, keep: &Path) -> Result<GtaKeys> {
    let read = |p: &Path| crate::fsutil::read_limited(p, 256 << 20).map_err(|e| CoreError::io(p, e));
    let aes = aes_key(&read(exe)?)
        .ok_or_else(|| bad("In dieser GTA5.exe wurde kein Archivschlüssel gefunden (GTA V Legacy erforderlich)."))?;
    let data = second_key_set(&read(codewalker_dll)?, &aes)
        .ok_or_else(|| bad("Diese CodeWalker.Core.dll enthält keine lesbaren Schlüsseldaten. Bitte CodeWalker 30 verwenden."))?;
    std::fs::create_dir_all(keep).map_err(|e| CoreError::io(keep, e))?;
    crate::fsutil::write_atomic(&keep.join("gtav_aes_key.dat"), &aes)?;
    crate::fsutil::write_atomic(&keep.join("gtav_ng_key.dat"), &data[..NG_KEYS])?;
    crate::fsutil::write_atomic(&keep.join("gtav_ng_decrypt_tables.dat"), &data[NG_KEYS..NG_KEYS + NG_TABLES])?;
    load(keep)
}

pub fn load(keep: &Path) -> Result<GtaKeys> {
    GtaKeys::load_from_path(keep).map_err(bad)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_matches_dotnet() {
        // new Random(1).NextBytes(...) on .NET Framework
        let mut r = NetRandom::new(1);
        let first: Vec<u8> = (0..4).map(|_| r.byte()).collect();
        assert_eq!(first, [70, 208, 134, 130]);
    }

    #[test]
    fn data_without_keys_is_rejected() {
        assert!(aes_key(&[0; 4096]).is_none());
        assert!(second_key_set(&[0x20; 4096], &[0; 32]).is_none());
    }
}
