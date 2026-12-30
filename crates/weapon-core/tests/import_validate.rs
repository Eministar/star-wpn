//! Integration tests: import a synthetic resource tree, check grouping and validation.

use weapon_core::catalog::{self, ItemFilter, TextureFilter, TextureSort};
use weapon_core::import;
use weapon_core::jobs::JobCtx;
use weapon_core::project::Project;
use weapon_core::validate::{self, ValidationOptions};
use gta_formats::rsc7::Resource;
use gta_formats::ytd::synthetic::{build, Spec};
use gta_formats::TextureFormat;
use std::fs;
use std::path::Path;

fn ydr() -> Vec<u8> {
    Resource::build_single_page(165, &[0u8; 256], &[0u8; 64]).unwrap()
}

fn named_ytd(name: &'static str, w: u16, h: u16, fmt: TextureFormat, levels: u8) -> Vec<u8> {
    build(&[Spec {
        name,
        width: w,
        height: h,
        format: fmt,
        levels,
    }])
}

fn ytd(w: u16, h: u16, fmt: TextureFormat, levels: u8) -> Vec<u8> {
    named_ytd("tex", w, h, fmt, levels)
}

fn write(p: &Path, data: &[u8]) {
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, data).unwrap();
}

fn codes(conn: &rusqlite::Connection) -> Vec<String> {
    let mut st = conn
        .prepare("SELECT code FROM issues ORDER BY code")
        .unwrap();
    st.query_map([], |r| r.get(0))
        .unwrap()
        .map(|r| r.unwrap())
        .collect()
}

#[test]
fn import_group_validate_reimport() {
    let tmp = tempfile::tempdir().unwrap();
    let packs = tmp.path().join("packs");
    let a = packs.join("[weapons]").join("pack_a");
    let b = packs.join("pack_b");
    write(
        &a.join("fxmanifest.lua"),
        b"fx_version 'cerulean'\ngame 'gta5'\ndata_file 'WEAPONINFO_FILE' 'data/weapons.meta'\n",
    );
    let s = a.join("stream");
    // complete weapon with both distance versions
    for n in ["w_ar_full.ydr", "w_ar_full_hi.ydr"] {
        write(&s.join(n), &ydr());
    }
    for n in ["w_ar_full.ytd", "W_AR_Full+hi.ytd"] {
        write(&s.join(n), &ytd(1024, 1024, TextureFormat::Dxt5, 11));
    }
    // its magazine: model without textures
    write(&s.join("w_ar_full_mag1.ydr"), &ydr());
    // a magazine skin with its tint palette
    write(&s.join("w_ar_full_mag2.ytd"), &named_ytd("w_ar_full_mag2_dpal", 256, 32, TextureFormat::A8R8G8B8, 1));
    // skin without model; oversized, no mips
    write(&s.join("w_pi_skin.ytd"), &ytd(4096, 4096, TextureFormat::Dxt1, 1));
    // only the close-up version, uncompressed
    write(&s.join("w_sr_far+hi.ytd"), &ytd(512, 512, TextureFormat::A8R8G8B8, 10));
    write(&s.join("w_ar_bad.ydr"), b"garbage that is not a resource");
    let mut truncated = ydr();
    truncated.truncate(24);
    write(&s.join("w_ar_cut.ydr"), &truncated);
    // the same name twice in one resource
    write(&s.join("old").join("w_pi_skin.ytd"), &ytd(512, 512, TextureFormat::Dxt1, 10));
    // pack_b: loose folder streaming the same file name as pack_a -> conflict
    write(&b.join("stream").join("w_ar_full.ytd"), &ytd(1000, 1000, TextureFormat::Dxt5, 1));

    let proj = Project::create(&tmp.path().join("projects"), "Test").unwrap();
    let ctx = JobCtx::detached();
    let r = import::import_paths(&proj, std::slice::from_ref(&packs), 4, &ctx).unwrap();
    assert_eq!(
        r.sources, 2,
        "pack_a (manifest) and pack_b (loose folder with stream/): {r:?}"
    );
    assert_eq!(r.files_seen, 12);
    assert_eq!(r.damaged_files, 2);

    let conn = proj.conn().unwrap();
    let items = catalog::list_items(&conn, &ItemFilter::default(), 0, 100).unwrap();
    // pack_a: full, mag1, mag2, skin, far, bad, cut ; pack_b: full
    assert_eq!(items.total, 8, "{:#?}", items.rows);
    let full = items.rows.iter().find(|i| i.name == "w_ar_full" && i.has_model).unwrap();
    assert_eq!((full.texture_count, full.category.as_str(), full.kind.as_str()), (2, "ar", "weapon"));
    let mag = items.rows.iter().find(|i| i.name == "w_ar_full_mag1").unwrap();
    assert_eq!((mag.weapon.as_str(), mag.kind.as_str()), ("w_ar_full", "component"));

    for (search, hits) in [("full_mag", 2), ("weapon:w_ar_full", 4), ("type:pi", 1), ("kind:component", 2)] {
        let f = ItemFilter { search: Some(search.into()), ..Default::default() };
        assert_eq!(catalog::list_items(&conn, &f, 0, 10).unwrap().total, hits, "{search}");
    }

    let summary = validate::run(
        &mut proj.conn().unwrap(),
        &ValidationOptions::default(),
        &ctx,
    )
    .unwrap();
    assert!(summary.total > 0);
    let c = codes(&conn);
    for expected in [
        "DAMAGED_FILE",
        "UNREADABLE_RESOURCE",
        "MISSING_TEXTURES",
        "MISSING_BASE_YTD",
        "MISSING_HI_YTD",
        "DUPLICATE_NAME",
        "RESOURCE_CONFLICT",
        "OVERSIZED_TEXTURE",
        "UNCOMPRESSED_TEXTURE",
        "MISSING_MIPMAPS",
        "NPOT_TEXTURE",
        "MISSING_DEPENDENCY",
        "NO_MANIFEST",
    ] {
        assert!(
            c.iter().any(|x| x == expected),
            "missing {expected} in {c:?}"
        );
    }

    // Tint palettes and magazines without a close-up version are normal.
    let mut st = conn.prepare("SELECT code, message FROM issues").unwrap();
    let issues: Vec<(String, String)> = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(Result::unwrap).collect();
    assert!(!issues.iter().any(|(_, m)| m.contains("_dpal")), "{issues:?}");
    assert!(!issues.iter().any(|(c, m)| c == "MISSING_HI_YTD" && m.contains("mag2")), "{issues:?}");

    let detail = catalog::get_item(&conn, full.id).unwrap();
    assert_eq!(detail.drawables.len(), 2);
    assert_eq!(detail.variations.len(), 2);
    assert!(detail.variations[0].file.hi, "sharpest first");
    assert_eq!(detail.variations[0].textures[0].width, 1024);
    let skin = items.rows.iter().find(|i| i.name == "w_pi_skin").unwrap();
    let issues = catalog::get_item(&conn, skin.id).unwrap().issues;
    assert!(issues.iter().any(|i| i.code == "DUPLICATE_NAME"));

    let tex = catalog::list_textures(
        &conn,
        &TextureFilter {
            problem: Some("oversized".into()),
            ..Default::default()
        },
        0,
        10,
    )
    .unwrap();
    assert_eq!(tex.total, 1);

    for (sort, measure) in [
        (
            TextureSort::ResolutionDesc,
            (|t: &catalog::TextureRow| t.width.max(t.height)) as fn(&catalog::TextureRow) -> i64,
        ),
        (TextureSort::MemoryDesc, |t| t.data_size.unwrap_or(-1)),
        (TextureSort::FileSizeDesc, |t| t.file_size),
    ] {
        let filter = TextureFilter {
            sort,
            ..Default::default()
        };
        let head = catalog::list_textures(&conn, &filter, 0, 2).unwrap();
        let tail = catalog::list_textures(&conn, &filter, 2, 20).unwrap();
        let rows: Vec<_> = head.rows.into_iter().chain(tail.rows).collect();
        assert_eq!(rows.len(), head.total as usize);
        assert!(rows
            .windows(2)
            .all(|pair| measure(&pair[0]) >= measure(&pair[1])));
        let ids: std::collections::HashSet<_> = rows.iter().map(|t| t.texture_id).collect();
        assert_eq!(
            ids.len(),
            rows.len(),
            "no duplicate rows across page boundaries"
        );
    }

    let groups=catalog::resource_groups(&conn,full.source_id).unwrap();
    assert!(!groups.is_empty());
    for g in groups {
        let group=catalog::list_items(&conn,&ItemFilter{source_id:Some(full.source_id),category:Some(g.category),weapon:Some(g.weapon),order:Some("textures".into()),..Default::default()},0,10).unwrap();
        assert_eq!(group.total,g.items);
    }
    // Labels survive re-grouping
    catalog::set_item_label(&conn, full.id, Some("Police vest")).unwrap();

    use weapon_core::organization;
    let mut annotation=organization::get(&conn,full.id).unwrap();
    annotation.tags=vec!["Police".into(),"police".into(),"FIB".into()];
    annotation.favorite=true;
    let written=organization::save(&conn,vec![(full.id,annotation.clone())]).unwrap();
    assert_eq!(written[0].tags.len(),2);
    let mut update=written[0].clone();
    update.favorite=false;
    assert!(organization::save(&conn,vec![(full.id,update),(full.id,annotation)]).is_err());
    // Incremental re-import: nothing changed
    let r2 = import::import_paths(&proj, std::slice::from_ref(&packs), 4, &ctx).unwrap();
    assert_eq!(r2.files_unchanged, 12);
    assert_eq!(r2.files_processed, 0);
    let labelled = catalog::list_items(
        &conn,
        &ItemFilter {
            search: Some("Police".into()),
            ..Default::default()
        },
        0,
        10,
    )
    .unwrap();
    assert_eq!(labelled.total, 1);
    let tagged=catalog::list_items(&conn,&ItemFilter{ search:Some("favorite:true tag:FIB tag:police edited:7d".into()),..Default::default()},0,10).unwrap();
    assert_eq!(tagged.total,1);
    assert_eq!(tagged.rows[0].id,labelled.rows[0].id);

    // Remove a file → removed from index
    fs::remove_file(s.join("w_ar_cut.ydr")).unwrap();
    let r3 = import::import_paths(&proj, std::slice::from_ref(&packs), 2, &ctx).unwrap();
    assert_eq!(r3.files_removed, 1);

    // Original files were never modified
    assert_eq!(
        fs::read(s.join("w_ar_bad.ydr")).unwrap(),
        b"garbage that is not a resource"
    );
}

#[test]
fn single_file_import_and_cancel() {
    let tmp = tempfile::tempdir().unwrap();
    let f = tmp
        .path()
        .join("in")
        .join("w_me_bat.ytd");
    write(&f, &ytd(256, 256, TextureFormat::Dxt1, 9));
    let proj = Project::create(&tmp.path().join("p"), "Single").unwrap();
    let r = import::import_paths(&proj, &[f], 1, &JobCtx::detached()).unwrap();
    assert_eq!(r.files_processed, 1);
    let conn = proj.conn().unwrap();
    let items = catalog::list_items(
        &conn,
        &ItemFilter {
            category: Some("me".into()),
            ..Default::default()
        },
        0,
        10,
    )
    .unwrap();
    assert_eq!(items.total, 1);
    assert_eq!(items.rows[0].name, "w_me_bat");
}

#[test]
fn export_complete_resources_without_overwrite_or_stale_assets() {
    use weapon_core::archive::export;
    use std::io::Read;
    let tmp=tempfile::tempdir().unwrap();
    let pack=tmp.path().join("test_pack");
    let manifest=pack.join("fxmanifest.lua");
    write(&manifest,b"fx_version 'cerulean'");
    let rel="stream/w_ar_demo.ydr";
    let model=pack.join(rel);
    let bytes=ydr();
    write(&model,&bytes);
    let project=Project::create(tmp.path(),"project").unwrap();
    import::import_paths(&project,std::slice::from_ref(&pack),1,&JobCtx::detached()).unwrap();
    let ids=[catalog::list_sources(&project.conn().unwrap()).unwrap()[0].id];
    let out=tmp.path().join("pack.zip");
    assert_eq!(export(&project,&ids,&out).unwrap(),2);
    assert!(export(&project,&ids,&out).is_err());
    let mut zip=zip::ZipArchive::new(fs::File::open(&out).unwrap()).unwrap();
    let mut actual=vec![];
    zip.by_name(&format!("test_pack/{rel}")).unwrap().read_to_end(&mut actual).unwrap();
    assert_eq!(actual,bytes);
    let next=tmp.path().join("next.zip");
    write(&model,b"changed");
    assert!(export(&project,&ids,&next).is_err());
    assert!(!next.exists());
    write(&model,&bytes);
    write(&manifest,b"changed");
    assert!(export(&project,&ids,&next).is_err());
    write(&manifest,b"fx_version 'cerulean'");
    write(&pack.join("private.txt"),b"ignore");
    assert!(export(&project,&ids,&next).is_err());
    assert!(!next.exists());
}

/// Importing a pack and a folder inside it (in either order) must not list items twice.
#[test]
fn overlapping_folders_do_not_duplicate_items() {
    let tmp = tempfile::tempdir().unwrap();
    let pack = tmp.path().join("pack");
    let stream = pack.join("stream");
    write(&stream.join("w_ar_x.ydr"), &ydr());
    write(
        &stream.join("w_ar_x.ytd"),
        &ytd(512, 512, TextureFormat::Dxt5, 10),
    );
    let ctx = JobCtx::detached();
    for (name, first, second) in [
        ("inner-first", &stream, &pack),
        ("outer-first", &pack, &stream),
    ] {
        let proj = Project::create(&tmp.path().join("projects"), name).unwrap();
        import::import_paths(&proj, std::slice::from_ref(first), 2, &ctx).unwrap();
        let conn = proj.conn().unwrap();
        conn.execute("UPDATE items SET label = 'Weste'", [])
            .unwrap();
        let r = import::import_paths(&proj, std::slice::from_ref(second), 2, &ctx).unwrap();
        assert_eq!(r.items, 1, "{name}");
        let items = catalog::list_items(&conn, &ItemFilter::default(), 0, 10).unwrap();
        assert_eq!(items.rows[0].label.as_deref(), Some("Weste"), "{name}");
        assert_eq!(items.rows[0].texture_count, 1, "{name}");
        let sources: i64 = conn
            .query_row("SELECT COUNT(*) FROM sources", [], |r| r.get(0))
            .unwrap();
        assert_eq!(sources, 1, "{name}");
    }
}
