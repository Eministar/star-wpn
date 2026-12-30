//! Reproducible import benchmark with a synthetic weapon pack.
//!
//! ```text
//! cargo run --release -p weapon-core --example bench_import -- <drawables> <textures-per-drawable> [workers]
//! cargo run --release -p weapon-core --example bench_import -- 10000 10
//! cargo run --release -p weapon-core --example bench_import -- 10000 10 8 --preview
//! ```
//!
//! Generates `<drawables>` .ydr files and `<drawables * textures>` .ytd files
//! (small synthetic resources), imports them into a fresh project, validates,
//! re-imports (incremental) and runs paged queries. Prints timings.
//! Synthetic files are small, so this measures indexing overhead (walk, hash,
//! parse, SQLite), not raw disk throughput for 100 GB of real assets.

use weapon_core::catalog::{self, ItemFilter};
use weapon_core::import;
use weapon_core::jobs::JobCtx;
use weapon_core::project::Project;
use weapon_core::{settings::AppPaths, Engine};
use weapon_core::validate::{self, ValidationOptions};
use gta_formats::rsc7::Resource;
use gta_formats::ytd::synthetic::{build, Spec};
use gta_formats::TextureFormat;
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let drawables: usize = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(2000);
    let textures: usize = args
        .get(2)
        .and_then(|s| s.parse().ok())
        .unwrap_or(5)
        .clamp(1, 26);
    let workers: usize = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(0);
    let preview = args.iter().any(|arg| arg == "--preview");
    let workers = if workers == 0 {
        weapon_core::settings::Settings::default().effective_workers()
    } else {
        workers
    };

    let tmp = tempfile::tempdir().expect("tempdir");
    let stream = tmp.path().join("pack").join("stream");
    std::fs::create_dir_all(&stream).unwrap();
    std::fs::write(
        tmp.path().join("pack").join("fxmanifest.lua"),
        "fx_version 'cerulean'\ngame 'gta5'\n",
    )
    .unwrap();

    let t = Instant::now();
    let ydr = if preview {
        let (system, mut graphics) = rage_formats::ydd::tests::minimal_ydr_sections(false);
        for (i, value) in [-1.0f32, 0., -1., 1., 0., -1., 0., 0., 1.].iter().enumerate() {
            graphics[i * 4..i * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
        Resource::build_single_page(165, &system, &graphics).unwrap()
    } else {
        Resource::build_single_page(165, &[0u8; 512], &[0u8; 512]).unwrap()
    };
    let ytd = build(&[Spec {
        name: "t",
        width: 512,
        height: 512,
        format: TextureFormat::Dxt5,
        levels: 10,
    }]);
    for i in 0..drawables {
        let class = ["ar", "pi", "sg", "sr"][i % 4];
        std::fs::write(stream.join(format!("w_{class}_bench{i:05}.ydr")), &ydr).unwrap();
        for l in 0..textures {
            // every further texture file belongs to a component
            let part = if l == 0 { String::new() } else { format!("_mag{l}") };
            std::fs::write(stream.join(format!("w_{class}_bench{i:05}{part}.ytd")), &ytd).unwrap();
        }
    }
    let files = drawables * (1 + textures);
    println!("generated {files} files in {:.2?}", t.elapsed());

    let proj = Project::create(tmp.path(), "bench").unwrap();
    let ctx = JobCtx::detached();

    let t = Instant::now();
    let r = import::import_paths(&proj, &[tmp.path().join("pack")], workers, &ctx).unwrap();
    let el = t.elapsed();
    println!(
        "initial import ({workers} workers): {:.2?}  ({:.0} files/s, {} items)",
        el,
        files as f64 / el.as_secs_f64(),
        r.items
    );

    let t = Instant::now();
    let s = validate::run(
        &mut proj.conn().unwrap(),
        &ValidationOptions::default(),
        &ctx,
    )
    .unwrap();
    println!("validation: {:.2?} ({} issues)", t.elapsed(), s.total);

    let t = Instant::now();
    let r = import::import_paths(&proj, &[tmp.path().join("pack")], workers, &ctx).unwrap();
    println!(
        "incremental re-import (no changes): {:.2?} ({} unchanged)",
        t.elapsed(),
        r.files_unchanged
    );

    let conn = proj.conn().unwrap();
    let t = Instant::now();
    let p = catalog::list_items(
        &conn,
        &ItemFilter::default(),
        (drawables as i64 / 2).max(0),
        100,
    )
    .unwrap();
    println!(
        "paged item query (offset {}, 100 rows of {}): {:.2?}",
        drawables / 2,
        p.total,
        t.elapsed()
    );
    let t = Instant::now();
    let p = catalog::list_items(
        &conn,
        &ItemFilter {
            search: Some("w_pi_bench01".into()),
            ..Default::default()
        },
        0,
        100,
    )
    .unwrap();
    println!("search query ({} hits): {:.2?}", p.total, t.elapsed());
    println!(
        "database size: {} MB",
        std::fs::metadata(proj.db_path()).unwrap().len() / 1_048_576
    );

    if preview {
        let engine = std::sync::Arc::new(Engine::new(AppPaths::at(tmp.path().join("preview-data"))));
        engine.open_project(proj.root.to_str().unwrap()).unwrap();
        let project_id = engine.current().unwrap().manifest().id.clone();
        let source: i64 = conn.query_row("SELECT id FROM sources ORDER BY id LIMIT 1", [], |row| row.get(0)).unwrap();
        let start = Instant::now();
        let job = engine.start_streaming(&project_id, source, None).unwrap();
        let report = engine.jobs.wait(job).unwrap();
        let summary = report.result.expect("Streaming analysis failed");
        println!("streaming: {} items, {} incomplete in {:.2?}", summary["items"],summary["incomplete"],start.elapsed());
        let page = engine.list_items(&ItemFilter::default(), drawables as i64 / 2, 40).unwrap();
        for mode in ["model", "texture"] {
            let start = Instant::now();
            for item in &page.rows {
                let thumb = engine.thumbnail(item.id, None, mode, true, 32).unwrap();
                assert_eq!(thumb.kind, mode);
            }
            println!("{mode}: {} cold thumbnails in {:.2?}", page.rows.len(), start.elapsed());
            let start = Instant::now();
            for item in &page.rows {
                engine.thumbnail(item.id, None, mode, false, 32).unwrap();
            }
            println!("{mode}: {} cached thumbnails in {:.2?}", page.rows.len(), start.elapsed());
        }
    }
}
