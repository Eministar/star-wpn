//! Opt-in run through the real thing: originals from an installed GTA V, a new
//! texture, a merged FiveM resource and RPF. Needs the folder with the archive
//! keys (`gta-keys` in the app's data folder):
//!
//! ```text
//! STAR_GTA_KEYS=... cargo test -p weapon-core --test preview_samples -- --ignored --nocapture
//! ```
//! `STAR_OUT` keeps the rendered pictures. The game folder is only read.

use serde_json::Value;
use std::path::Path;
use std::sync::Arc;
use weapon_core::jobs::JobStatus;
use weapon_core::merge::{Output, Request};
use weapon_core::rpf::Rpf;
use weapon_core::{catalog::ItemFilter, settings::AppPaths, Engine};

fn wait(e: &Engine, id: u64) -> Value {
    let j = e.jobs.wait(id).unwrap();
    assert_eq!(j.status, JobStatus::Completed, "{:?}", j.error);
    j.result.unwrap()
}

#[test]
#[ignore = "requires an installed game"]
fn real_weapon_from_game_to_mod() {
    let keys = std::env::var("STAR_GTA_KEYS").expect("STAR_GTA_KEYS");
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    std::fs::create_dir_all(data.join("gta-keys")).unwrap();
    for f in std::fs::read_dir(keys).unwrap().flatten() {
        std::fs::copy(f.path(), data.join("gta-keys").join(f.file_name())).unwrap();
    }
    let e = Arc::new(Engine::new(AppPaths::at(data)));
    e.create_project(tmp.path().to_str(), "real").unwrap();
    let t = std::time::Instant::now();
    let weapons = e.game_files().unwrap().weapons();
    println!("{} weapons indexed in {:.2?}", weapons.len(), t.elapsed());
    let picks = ["w_ar_carbinerifle", "w_ar_carbinerifle_mag1", "w_pi_pistol", "w_me_knife_01", "w_sr_sniperrifle"];
    wait(&e, e.start_game_copy(picks.map(String::from).to_vec()).unwrap());

    let save = |name: &str, png: &[u8]| {
        if let Ok(out) = std::env::var("STAR_OUT") {
            std::fs::create_dir_all(&out).unwrap();
            std::fs::write(Path::new(&out).join(format!("{name}.png")), png).unwrap();
        }
    };
    let items = e.list_items(&ItemFilter::default(), 0, 100).unwrap().rows;
    assert_eq!(items.len(), picks.len());
    for i in &items {
        let d = e.get_item(i.id).unwrap();
        let model = d.drawables[0].id;
        let info = serde_json::to_value(e.model_info(model).unwrap()).unwrap();
        let maps = serde_json::to_value(e.model_textures(model, 0, None, 512).unwrap()).unwrap();
        println!("{}: bones={} warnings={}", i.name, info[0]["bones"].as_array().unwrap().len(), maps["warnings"]);
        assert!(maps["materials"].as_array().unwrap().iter().any(|m| m["diffuse"].is_string()), "{}", i.name);
        e.model_geometry(model, 0, None).unwrap();
        let r = e.render_model(model, 0, None, None, "front", 512).unwrap();
        save(&i.name, &r.png);
        assert_eq!(e.thumbnail(i.id, None, "auto", false, 32).unwrap().kind, "model");
    }

    // paint the carbine blue and merge it
    let carbine = items.iter().find(|i| i.name == "w_ar_carbinerifle").unwrap();
    let d = e.get_item(carbine.id).unwrap();
    let base = d.variations.iter().find(|v| !v.file.hi).unwrap();
    let before = e.render_model(d.drawables[0].id, 0, None, None, "front", 512).unwrap().png;
    let info = e.studio_open(Some(&base.file.abs_path)).unwrap();
    let index = info.textures.iter().position(|t| t.name.eq_ignore_ascii_case("w_ar_carbinerifle")).unwrap();
    let blue = tmp.path().join("blue.png");
    image::RgbaImage::from_pixel(1024, 1024, image::Rgba([20, 60, 220, 255])).save(&blue).unwrap();
    e.studio_replace(index, blue.to_str().unwrap(), &Default::default()).unwrap();
    assert_eq!(e.studio_neutral_tint().unwrap(), 1);
    assert!(e.studio_save(None).unwrap().synced.unwrap().ends_with("+hi.ytd"));
    let after = e.render_model(d.drawables[0].id, 0, None, None, "front", 512).unwrap().png;
    assert_ne!(before, after);
    save("carbine_blue", &after);

    let folder = Path::new(&base.file.abs_path).parent().unwrap().display().to_string();
    let scan = wait(&e, e.start_merge_scan(vec![folder]).unwrap());
    let request = |output| Request {
        scan_id: scan["id"].as_str().unwrap().into(),
        picks: Default::default(),
        skip: Default::default(),
        fill_hi: true,
        output,
    };
    let rpf = tmp.path().join("skin.rpf");
    let out = tmp.path().join("server");
    std::fs::create_dir_all(&out).unwrap();
    for o in [
        Output::Resource { folder: out.display().to_string(), name: "skin".into() },
        Output::FivemMod { path: rpf.display().to_string() },
    ] {
        println!("{}", wait(&e, e.start_merge(request(o)).unwrap()));
    }
    let built = std::fs::read(out.join("skin/stream/w_ar_carbinerifle+hi.ytd")).unwrap();
    let packed = Rpf::open(&rpf, None).unwrap().read("content/w_ar_carbinerifle+hi.ytd").unwrap();
    assert_eq!(built[8..], packed[8..]);
    // single player: only the plan, nothing is written to the game folder
    let plan = e.plan_merge(&request(Output::Game)).unwrap();
    println!("single player target: {}", plan.entries[0].target);
    assert!(plan.entries.iter().all(|x| x.target.starts_with("mods/")));
}
