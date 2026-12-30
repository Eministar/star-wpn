//! File names of GTA V weapon assets.
//!
//! `w_<category>_<weapon>[_<part>][_hi].ydr` holds a model,
//! `<model>.ytd` its texture dictionary and `<model>+hi.ytd` the full
//! resolution mips that the game streams in when the weapon is close.
//! Addon weapons may use any other name; those files are still usable, they
//! only have no known category.

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Drawable,
    Texture,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Drawable => "drawable",
            Role::Texture => "texture",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetName {
    /// Model every file of one item shares, lower case, without `_hi`/`+hi`.
    pub model: String,
    /// Weapon the model belongs to; equals `model` for the weapon itself.
    pub weapon: String,
    /// Two letter category (`ar`, `pi`, …) or `other`.
    pub category: String,
    /// `weapon`, `component` or `other`.
    pub kind: &'static str,
    pub hi: bool,
    pub role: Role,
}

/// Categories the game uses for weapons. `at` (attachments) is a component.
pub const CATEGORIES: &[&str] = &[
    "ar", "sb", "pi", "sg", "mg", "sr", "lr", "ex", "me", "am", "at",
];

/// Name segments that turn a weapon model into one of its parts.
const PARTS: &[&str] = &[
    "mag", "boxmag", "luxe", "pdluxe", "camo", "supp", "sight", "scope", "barrel", "shell", "flsh",
    "afgrip", "rocket", "fmj", "drum",
];

fn is_part(segment: &str) -> bool {
    let base = segment.trim_end_matches(|c: char| c.is_ascii_digit());
    PARTS.contains(&base)
}

/// Split a model name (no extension) into its weapon, category and kind.
pub fn classify(model: &str) -> (String, String, &'static str) {
    let segments: Vec<&str> = model.split('_').collect();
    let known = segments.len() >= 3 && segments[0] == "w" && CATEGORIES.contains(&segments[1]);
    if !known {
        return (model.to_string(), "other".into(), "other");
    }
    let category = segments[1].to_string();
    if category == "at" {
        return (model.to_string(), category, "component");
    }
    // The segment after the category always names the weapon.
    match segments.iter().skip(3).position(|s| is_part(s)) {
        Some(i) => (segments[..3 + i].join("_"), category, "component"),
        None => (model.to_string(), category, "weapon"),
    }
}

/// Parse a `.ydr` or `.ytd` file name. `None` for every other extension.
pub fn parse_file_name(file_name: &str) -> Option<AssetName> {
    let lower = file_name.to_lowercase();
    let (stem, ext) = lower.rsplit_once('.')?;
    let (role, suffix) = match ext {
        "ydr" => (Role::Drawable, "_hi"),
        "ytd" => (Role::Texture, "+hi"),
        _ => return None,
    };
    let (model, hi) = match stem.strip_suffix(suffix) {
        Some(base) => (base, true),
        None => (stem, false),
    };
    if model.is_empty() {
        return None;
    }
    let (weapon, category, kind) = classify(model);
    Some(AssetName {
        model: model.to_string(),
        weapon,
        category,
        kind,
        hi,
        role,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_every_file_of_a_model() {
        for (file, role, hi) in [
            ("w_ar_carbinerifle.ydr", Role::Drawable, false),
            ("W_AR_CarbineRifle_hi.ydr", Role::Drawable, true),
            ("w_ar_carbinerifle.ytd", Role::Texture, false),
            ("w_ar_carbinerifle+hi.ytd", Role::Texture, true),
        ] {
            let n = parse_file_name(file).unwrap();
            assert_eq!(n.model, "w_ar_carbinerifle", "{file}");
            assert_eq!((n.role, n.hi, n.kind), (role, hi, "weapon"), "{file}");
        }
    }

    #[test]
    fn parts_belong_to_their_weapon() {
        for (model, weapon) in [
            ("w_ar_carbinerifle_mag1", "w_ar_carbinerifle"),
            ("w_ar_assaultrifle_smg_mag2", "w_ar_assaultrifle_smg"),
            ("w_ar_assaultriflemk2_mag_ap", "w_ar_assaultriflemk2"),
            ("w_pi_appistol_mag1_luxe", "w_pi_appistol"),
            ("w_ar_bullpupriflemk2_camo_ind1", "w_ar_bullpupriflemk2"),
        ] {
            assert_eq!(classify(model), (weapon.into(), model[2..4].into(), "component"));
        }
        assert_eq!(classify("w_at_ar_supp").2, "component");
        // A weapon that is itself called like a part stays a weapon.
        assert_eq!(classify("w_ex_rocket").2, "weapon");
    }

    #[test]
    fn addon_names_are_accepted() {
        let n = parse_file_name("ak47_gold.ytd").unwrap();
        assert_eq!((n.model.as_str(), n.kind, n.category.as_str()), ("ak47_gold", "other", "other"));
        assert_eq!(parse_file_name("weapons.meta"), None);
        assert_eq!(parse_file_name(".ytd"), None);
        assert_eq!(classify("w_smug_bomb_01").2, "other");
    }
}
