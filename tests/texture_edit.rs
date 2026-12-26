use ds2_modkit::pack::{dds, manifest, obpk, texbake, texture_edit, upak};
use flate2::write::ZlibEncoder;
use flate2::Compression;
use image::{DynamicImage, ImageFormat, Rgb, RgbImage, Rgba, RgbaImage};
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "ds2_texture_edit_{name}_{}_{}",
        std::process::id(),
        NEXT_DIR.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn dds_size(w: usize, h: usize, mips: usize, block: usize) -> usize {
    let (mut w, mut h, mut total) = (w, h, 0);
    for _ in 0..mips {
        total += w.div_ceil(4) * h.div_ceil(4) * block;
        w = (w / 2).max(1);
        h = (h / 2).max(1);
    }
    total
}

fn dds_fixture(fourcc: &[u8; 4], w: usize, h: usize, mips: usize) -> Vec<u8> {
    let block = if fourcc == b"DXT1" { 8 } else { 16 };
    let mut d = vec![0u8; 128 + dds_size(w, h, mips, block)];
    d[0..4].copy_from_slice(b"DDS ");
    d[4..8].copy_from_slice(&124u32.to_le_bytes());
    d[12..16].copy_from_slice(&(h as u32).to_le_bytes());
    d[16..20].copy_from_slice(&(w as u32).to_le_bytes());
    d[28..32].copy_from_slice(&(mips as u32).to_le_bytes());
    d[80..84].copy_from_slice(&0x4u32.to_le_bytes());
    d[84..88].copy_from_slice(fourcc);
    d
}

fn encode_rgb(img: &RgbImage, format: ImageFormat) -> Vec<u8> {
    let mut cur = Cursor::new(Vec::new());
    DynamicImage::ImageRgb8(img.clone())
        .write_to(&mut cur, format)
        .unwrap();
    cur.into_inner()
}

fn encode_rgba(img: &RgbaImage, format: ImageFormat) -> Vec<u8> {
    let mut cur = Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(img.clone())
        .write_to(&mut cur, format)
        .unwrap();
    cur.into_inner()
}

fn gradient_png(w: u32, h: u32) -> Vec<u8> {
    let img = RgbaImage::from_fn(w, h, |x, _| {
        let v = if x == 0 { 0 } else { 255 };
        Rgba([v, v, v, 255])
    });
    encode_rgba(&img, ImageFormat::Png)
}

fn solid_png(w: u32, h: u32, rgba: [u8; 4]) -> Vec<u8> {
    encode_rgba(&RgbaImage::from_pixel(w, h, Rgba(rgba)), ImageFormat::Png)
}

fn approx(actual: [u8; 4], expected: [u8; 3], tolerance: i32) {
    for channel in 0..3 {
        assert!(
            (actual[channel] as i32 - expected[channel] as i32).abs() <= tolerance,
            "pixel {actual:?} not within {tolerance} of {expected:?}"
        );
    }
}

fn build_manifest(files: &[(&str, u64)]) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&13u32.to_le_bytes());
    b.extend_from_slice(&[0u8; 40]);
    b.extend_from_slice(&1u32.to_le_bytes());
    b.extend_from_slice(&[0u8; 4]);
    b.extend_from_slice(&[0u8; 8]);
    b.extend_from_slice(&0u32.to_le_bytes());
    b.extend_from_slice(&1u32.to_le_bytes());
    b.push(0);
    b.extend_from_slice(&4u16.to_le_bytes());
    b.extend_from_slice(b"test");
    b.extend_from_slice(&(files.len() as u32).to_le_bytes());
    for (name, offset) in files {
        b.push(name.len() as u8);
        b.extend_from_slice(name.as_bytes());
        b.extend_from_slice(&0u64.to_le_bytes());
        b.extend_from_slice(&0u16.to_le_bytes());
        b.extend_from_slice(&0u16.to_le_bytes());
        b.push(0);
        b.push(0);
        b.push(0);
        b.extend_from_slice(&0u16.to_le_bytes());
        b.extend_from_slice(&offset.to_le_bytes());
    }
    b
}

fn header64() -> Vec<u8> {
    let mut h = vec![0u8; 64];
    h[0..4].copy_from_slice(b"OBPK");
    h[25..29].copy_from_slice(&64u32.to_le_bytes());
    h
}

/// Single zlib chunk: the form written by `obpk::compress`.
fn plain_obpk(payload: &[u8]) -> Vec<u8> {
    let mut header = header64();
    header.extend_from_slice(&[0u8; 4]);
    obpk::compress(&header, payload).unwrap()
}

/// Multiple `[u32 uncompressed][zlib]` records, stored uncompressed so an
/// exact-size repack has room to replace a chunk with compressed bytes.
fn chunked_obpk(payload: &[u8], chunk_size: usize, level: u32) -> Vec<u8> {
    let mut out = header64();
    for slice in payload.chunks(chunk_size) {
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::new(level));
        encoder.write_all(slice).unwrap();
        out.extend_from_slice(&(slice.len() as u32).to_le_bytes());
        out.extend_from_slice(&encoder.finish().unwrap());
    }
    out
}

struct Game {
    dir: PathBuf,
    manifest: Vec<u8>,
    upak: Vec<u8>,
}

fn setup_game(dir: &Path, before: &[u8], asset: &str, obpk: &[u8], after: &[u8]) -> Game {
    let names = [
        ("before", before.to_vec()),
        (asset, obpk.to_vec()),
        ("after", after.to_vec()),
    ];
    let mut pak = Vec::new();
    let mut files = Vec::new();
    for (name, bytes) in &names {
        files.push((*name, pak.len() as u64));
        pak.extend_from_slice(bytes);
    }
    let manifest = build_manifest(&files);
    std::fs::write(dir.join("manifest.bin"), &manifest).unwrap();
    std::fs::write(dir.join("test.upak"), &pak).unwrap();
    Game {
        dir: dir.to_path_buf(),
        manifest,
        upak: pak,
    }
}

fn game_files(game: &Game) -> (Vec<u8>, Vec<u8>) {
    (
        std::fs::read(game.dir.join("manifest.bin")).unwrap(),
        std::fs::read(game.dir.join("test.upak")).unwrap(),
    )
}

#[test]
fn inspect_and_inject_only_target_slot_changes() {
    let dxt1 = dds_fixture(b"DXT1", 8, 8, 2);
    let dxt5 = dds_fixture(b"DXT5", 4, 4, 1);
    let dxt3 = dds_fixture(b"DXT3", 4, 4, 1);
    let raw = raw_dds(
        4,
        4,
        32,
        0x41,
        [0x00FF0000, 0x0000FF00, 0x000000FF, 0xFF000000],
        &[0u8; 64],
    );
    let mut payload = b"prefix".to_vec();
    payload.extend_from_slice(&dxt1);
    payload.extend_from_slice(b"gap-not-dds");
    let second_offset = payload.len();
    payload.extend_from_slice(&dxt5);
    let third_offset = payload.len();
    payload.extend_from_slice(&dxt3);
    let fourth_offset = payload.len();
    payload.extend_from_slice(&raw);
    payload.extend_from_slice(b"tail");

    let slots = texture_edit::inspect_payload(&payload);
    assert_eq!(slots.len(), 4);
    assert_eq!((slots[0].offset, slots[0].len), (6, dxt1.len()));
    assert_eq!(
        (slots[0].width, slots[0].height, slots[0].format.as_str()),
        (8, 8, "DXT1")
    );
    assert!(slots[0].can_replace && slots[0].reason.is_none());
    assert_eq!((slots[1].offset, slots[1].len), (second_offset, dxt5.len()));
    assert!(slots[1].can_replace);
    assert!(!slots[2].can_replace);
    assert!(slots[2].reason.as_deref().unwrap().contains("DXT3"));
    assert_eq!(slots[2].offset, third_offset);
    assert_eq!(slots[3].offset, fourth_offset);
    assert!(!slots[3].can_replace);
    assert!(slots[3].reason.as_deref().unwrap().contains("uncompressed"));

    let png = solid_png(3, 2, [240, 30, 20, 255]);
    let baked = texture_edit::bake_image_bytes(&dxt1, &png, Some("png")).unwrap();
    assert_eq!(baked.len(), dxt1.len());
    let out = texture_edit::inject_baked(&payload, 0, &baked).unwrap();
    assert_eq!(out.len(), payload.len());
    assert_eq!(&out[..6], &payload[..6]);
    assert_eq!(&out[second_offset..], &payload[second_offset..]);
    assert_ne!(&out[6..6 + dxt1.len()], &payload[6..6 + dxt1.len()]);
    let (w, h, px) = dds::decode(&out[6..6 + dxt1.len()]).unwrap();
    assert_eq!((w, h), (8, 8));
    for p in px {
        approx(p, [240, 30, 20], 12);
        assert_eq!(p[3], 255);
    }

    assert!(texture_edit::inject_baked(&payload, 99, &baked).is_err());
    assert!(texture_edit::inject_baked(&payload, 0, &baked[..baked.len() - 1]).is_err());
    assert!(texture_edit::inject_baked(&payload, 0, &dxt1).is_err());
    assert!(texture_edit::inject_baked(&payload, 2, &dxt3)
        .unwrap_err()
        .to_string()
        .contains("DXT3"));
    assert!(texture_edit::bake_image_bytes(&dxt3, &png, Some("png"))
        .unwrap_err()
        .to_string()
        .contains("DXT3"));
    assert!(texture_edit::bake_image_bytes(&dxt1, b"not an image", Some("png")).is_err());
    assert!(texbake::bake(&vec![255; 8 * 8 * 4], &dxt1[..64], None).is_err());
}

#[test]
fn png_resize_and_common_encoders_bake_into_dxt1() {
    let stock = dds_fixture(b"DXT1", 8, 4, 1);
    let png = gradient_png(2, 1);
    let baked = texture_edit::bake_image_bytes(&stock, &png, Some("png")).unwrap();
    assert_eq!(baked.len(), stock.len());
    let (w, h, px) = dds::decode(&baked).unwrap();
    assert_eq!((w, h), (8, 4));
    for row in 0..h {
        let left = px[row * w];
        let right = px[row * w + w - 1];
        assert!(left[0] < 100, "left pixel should stay dark: {left:?}");
        assert!(right[0] > 155, "right pixel should stay bright: {right:?}");
        assert!(px[row * w..(row + 1) * w].iter().all(|p| p[3] == 255));
    }

    let rgb = RgbImage::from_pixel(5, 3, Rgb([30, 160, 220]));
    for (format, hint) in [
        (ImageFormat::Png, "png"),
        (ImageFormat::Jpeg, "jpg"),
        (ImageFormat::Tga, "tga"),
        (ImageFormat::Bmp, "bmp"),
    ] {
        let bytes = encode_rgb(&rgb, format);
        let baked = texture_edit::bake_image_bytes(&stock, &bytes, Some(hint)).unwrap();
        let (_, _, px) = dds::decode(&baked).unwrap();
        approx(px[0], [30, 160, 220], 24);
    }
    assert!(texture_edit::bake_image_bytes(&stock, b"garbage", None).is_err());
}

#[test]
fn dxt5_bake_preserves_bc3_alpha_palette() {
    let stock = dds_fixture(b"DXT5", 4, 4, 1);
    // Values chosen exactly from the BC3 a0=255, a1=0 interpolation table.
    let table = [255u8, 218, 182, 145, 109, 72, 36, 0];
    let img = RgbaImage::from_fn(4, 4, |x, y| {
        Rgba([20, 100, 220, table[(y as usize * 4 + x as usize) / 2]])
    });
    let png = encode_rgba(&img, ImageFormat::Png);
    let baked = texture_edit::bake_image_bytes(&stock, &png, Some("png")).unwrap();
    let (w, h, px) = dds::decode(&baked).unwrap();
    assert_eq!((w, h), (4, 4));
    for y in 0..4 {
        for x in 0..4 {
            let p = px[y * 4 + x];
            assert_eq!(p[3], table[(y * 4 + x) / 2], "alpha at {x},{y}");
            approx(p, [20, 100, 220], 20);
        }
    }
    let preview = dds::preview(&baked, dds::PREVIEW_MAX_SIDE).unwrap();
    assert_eq!(preview.format, "DXT5");
    assert!(preview.has_alpha());
    let alpha = preview.alpha.as_ref().unwrap();
    assert_eq!(alpha[0], 255);
    assert_eq!(alpha[1], 255);
    assert_eq!(alpha[2], 218);
    assert_eq!(alpha[4], 182);
    let color = preview.rgba(dds::PreviewMode::Color).unwrap();
    assert_eq!(color[3], 255);
    assert_eq!(color[11], 218);
    let opaque = preview.rgba(dds::PreviewMode::Opaque).unwrap();
    assert!(opaque.chunks(4).all(|p| p[3] == 255));
    let alpha_view = preview.rgba(dds::PreviewMode::Alpha).unwrap();
    assert_eq!(&alpha_view[8..12], &[218, 218, 218, 255]);
}

#[test]
fn dds_source_resizes_and_bakes_into_dxt5() {
    let source_stock = dds_fixture(b"DXT1", 4, 4, 1);
    let rgba = [30u8, 210, 70, 255].repeat(16);
    let source_dds = texbake::bake(&rgba, &source_stock, None).unwrap();
    let target_stock = dds_fixture(b"DXT5", 8, 8, 2);
    let baked = texture_edit::bake_image_bytes(&target_stock, &source_dds, Some("dds")).unwrap();
    assert_eq!(baked.len(), target_stock.len());
    let (w, h, px) = dds::decode(&baked).unwrap();
    assert_eq!((w, h), (8, 8));
    for p in px {
        approx(p, [30, 210, 70], 12);
        assert_eq!(p[3], 255);
    }

    let raw_source = raw_dds(
        1,
        1,
        32,
        0x41,
        [0x00FF0000, 0x0000FF00, 0x000000FF, 0xFF000000],
        &[20, 30, 240, 255],
    );
    let target_stock = dds_fixture(b"DXT5", 4, 4, 1);
    let baked = texture_edit::bake_image_bytes(&target_stock, &raw_source, Some("dds")).unwrap();
    let preview = dds::preview(&baked, 512).unwrap();
    let (w, h) = (preview.width, preview.height);
    let px = preview.rgba(dds::PreviewMode::Color).unwrap();
    assert_eq!((w, h), (4, 4));
    approx([px[0], px[1], px[2], px[3]], [240, 30, 20], 24);
    assert_eq!(px[3], 255);
    assert!(texture_edit::bake_image_bytes(&target_stock, b"DDS ", Some("dds")).is_err());
}

#[test]
fn apply_png_unchunked_asset_verifies_and_backs_up() {
    let dir = scratch("apply_plain");
    let dxt1 = dds_fixture(b"DXT1", 8, 4, 1);
    let other = dds_fixture(b"DXT5", 4, 4, 1);
    let mut payload = b"head".to_vec();
    payload.extend_from_slice(&dxt1);
    payload.extend_from_slice(b"gap");
    payload.extend_from_slice(&other);
    payload.extend_from_slice(b"end");
    let stock_obpk = plain_obpk(&payload);
    let game = setup_game(&dir, &[0xAA; 33], "baked", &stock_obpk, &[0xCC; 47]);
    let input = dir.join("input image with spaces.png");
    std::fs::write(&input, gradient_png(2, 1)).unwrap();

    let outcome = texture_edit::apply_texture_image(&dir, "baked", 0, &input).unwrap();
    assert_eq!(outcome.payload.len(), payload.len());
    assert_eq!(outcome.slots.len(), 2);
    assert_eq!(&outcome.payload[..4], b"head");
    assert_eq!(
        &outcome.payload[4 + dxt1.len()..],
        &payload[4 + dxt1.len()..]
    );
    assert_ne!(
        &outcome.payload[4..4 + dxt1.len()],
        &payload[4..4 + dxt1.len()]
    );
    assert!(outcome.report.backup_pak.is_file());
    assert_eq!(
        std::fs::read(&outcome.report.backup_pak).unwrap(),
        game.upak
    );
    if let Some(path) = &outcome.report.backup_manifest {
        assert!(path.is_file());
        assert_eq!(std::fs::read(path).unwrap(), game.manifest);
    }

    let (manifest_bytes, pak) = game_files(&game);
    let m = manifest::parse(&manifest_bytes).unwrap();
    assert_eq!(
        upak::carve(&dir, &m, m.find("before").unwrap()).unwrap(),
        vec![0xAA; 33]
    );
    assert_eq!(
        upak::carve(&dir, &m, m.find("after").unwrap()).unwrap(),
        vec![0xCC; 47]
    );
    let carved = upak::carve(&dir, &m, m.find("baked").unwrap()).unwrap();
    assert_eq!(carved.len(), outcome.report.new_asset_bytes as usize);
    assert_eq!(obpk::unchunk(&carved).unwrap(), outcome.payload);
    let (w, h, px) = texture_edit::preview_rgba(&outcome.payload, &outcome.slots[0]).unwrap();
    assert_eq!((w, h), (8, 4));
    assert!(px.chunks(4).take(4).all(|p| p[0] < 100));
    assert!(px.chunks(4).skip(7).step_by(8).all(|p| p[0] > 155));
    assert_ne!(pak, game.upak);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn dxt1_rejects_transparent_png_before_archive_write() {
    let dir = scratch("dxt1_alpha_guard");
    let stock_dds = dds_fixture(b"DXT1", 8, 4, 1);
    let mut payload = b"head".to_vec();
    payload.extend_from_slice(&stock_dds);
    payload.extend_from_slice(b"tail");
    let stock_obpk = plain_obpk(&payload);
    let game = setup_game(&dir, b"before", "baked", &stock_obpk, b"after");
    let transparent = RgbaImage::from_pixel(3, 2, Rgba([240, 30, 20, 128]));
    let png = encode_rgba(&transparent, ImageFormat::Png);
    let input = dir.join("transparent.png");
    std::fs::write(&input, &png).unwrap();
    let before = game_files(&game);

    let direct = texture_edit::bake_image_bytes(&stock_dds, &png, Some("png")).unwrap_err();
    let message = direct.to_string().to_lowercase();
    assert!(message.contains("dxt1"), "{message}");
    assert!(message.contains("alpha"), "{message}");
    assert!(message.contains("dxt5"), "{message}");

    let error = texture_edit::apply_texture_image(&dir, "baked", 0, &input).unwrap_err();
    let message = error.to_string().to_lowercase();
    assert!(
        message.contains("dxt1") && message.contains("alpha"),
        "{message}"
    );
    assert_eq!(
        game_files(&game),
        before,
        "failed import must not modify game files"
    );
    assert!(!dir.join("test.upak.bak").exists());
    assert!(!dir.join("manifest.bin.bak").exists());
    assert!(!dir.join("test.upak.new").exists());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn apply_dds_chunked_exact_and_rejects_before_write() {
    let dir = scratch("apply_chunked");
    let target = dds_fixture(b"DXT5", 8, 8, 1);
    let mut payload = vec![0x11; 53];
    payload.extend_from_slice(&target);
    payload.extend_from_slice(&[0x22; 41]);
    let stock_obpk = chunked_obpk(&payload, 64, 0);
    assert!(obpk::scan_chunks(&stock_obpk).unwrap().len() > 1);
    let game = setup_game(&dir, b"before", "baked", &stock_obpk, b"after");
    let source_stock = dds_fixture(b"DXT1", 4, 4, 1);
    let source_png = solid_png(4, 4, [30, 210, 70, 255]);
    let source = texture_edit::bake_image_bytes(&source_stock, &source_png, Some("png")).unwrap();
    let input = dir.join("replacement.dds");
    std::fs::write(&input, source).unwrap();

    let before = game_files(&game);
    let bad = texture_edit::bake_image_bytes(&target, b"broken image", Some("png"));
    assert!(bad.is_err());
    assert_eq!(game_files(&game), before);
    assert!(!dir.join("test.upak.bak").exists());

    let err = texture_edit::apply_texture_image(&dir, "baked", 8, &input).unwrap_err();
    assert!(err.to_string().contains("out of range"));
    assert_eq!(game_files(&game), before);
    let err = texture_edit::apply_texture_image(&dir, "missing", 0, &input).unwrap_err();
    assert!(err.to_string().contains("not found"));
    assert_eq!(game_files(&game), before);

    let malformed = dir.join("malformed.png");
    std::fs::write(&malformed, b"not a png").unwrap();
    let err = texture_edit::apply_texture_image(&dir, "baked", 0, &malformed).unwrap_err();
    assert!(err.to_string().contains("image") || err.to_string().contains("decode"));
    assert_eq!(game_files(&game), before);
    assert!(!dir.join("test.upak.bak").exists());

    let outcome = texture_edit::apply_texture_image(&dir, "baked", 0, &input).unwrap();
    assert_eq!(outcome.payload.len(), payload.len());
    assert!(outcome.report.backup_pak.is_file());
    let (manifest_bytes, _) = game_files(&game);
    let m = manifest::parse(&manifest_bytes).unwrap();
    let carved = upak::carve(&dir, &m, m.find("baked").unwrap()).unwrap();
    assert!(obpk::scan_chunks(&carved).unwrap().len() > 1);
    assert_eq!(obpk::unchunk(&carved).unwrap(), outcome.payload);
    let (w, h, px) = texture_edit::preview_rgba(&outcome.payload, &outcome.slots[0]).unwrap();
    assert_eq!((w, h), (8, 8));
    for p in px.chunks(4) {
        approx([p[0], p[1], p[2], p[3]], [30, 210, 70], 12);
        assert_eq!(p[3], 255);
    }
    assert!(outcome.report.backup_pak.is_file());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn same_size_upak_replace_creates_backup_and_mixed_deltas_rebuild() {
    let dir = scratch("upak_backup");
    let a = vec![0xAAu8; 10];
    let b = vec![0xBBu8; 20];
    let c = vec![0xCCu8; 30];
    let mut pak = Vec::new();
    pak.extend_from_slice(&a);
    pak.extend_from_slice(&b);
    pak.extend_from_slice(&c);
    let manifest_bytes = build_manifest(&[("a", 0), ("b", 10), ("c", 30)]);
    std::fs::write(dir.join("manifest.bin"), &manifest_bytes).unwrap();
    std::fs::write(dir.join("test.upak"), &pak).unwrap();
    let m = manifest::parse(&manifest_bytes).unwrap();
    let mut mb = manifest_bytes.clone();
    let new_b = vec![0x22u8; 20];
    let report = upak::replace_asset(&dir, &m, &mut mb, m.find("b").unwrap(), &new_b).unwrap();
    assert!(report.in_place);
    assert!(report.backup_pak.is_file());
    assert_eq!(std::fs::read(&report.backup_pak).unwrap(), pak);
    assert_eq!(
        std::fs::read(dir.join("manifest.bin")).unwrap(),
        manifest_bytes
    );

    // Equal total delta but different individual lengths must rebuild, not
    // overwrite the neighbouring asset in place.
    let dir2 = scratch("upak_mixed_delta");
    std::fs::write(dir2.join("manifest.bin"), &manifest_bytes).unwrap();
    std::fs::write(dir2.join("test.upak"), &pak).unwrap();
    let m = manifest::parse(&manifest_bytes).unwrap();
    let mut mb = manifest_bytes.clone();
    let new_a = vec![0x11u8; 15];
    let new_c = vec![0x33u8; 25];
    let idx_a = m.find_index("a").unwrap();
    let idx_c = m.find_index("c").unwrap();
    let results = upak::replace_assets(
        &dir2,
        &m,
        &mut mb,
        &[(idx_a, new_a.clone()), (idx_c, new_c.clone())],
    )
    .unwrap();
    assert!(!results[0].in_place);
    assert!(results[0].backup_pak.is_file());
    let mb2 = std::fs::read(dir2.join("manifest.bin")).unwrap();
    let m2 = manifest::parse(&mb2).unwrap();
    assert_eq!(
        upak::carve(&dir2, &m2, m2.find("a").unwrap()).unwrap(),
        new_a
    );
    assert_eq!(upak::carve(&dir2, &m2, m2.find("b").unwrap()).unwrap(), b);
    assert_eq!(
        upak::carve(&dir2, &m2, m2.find("c").unwrap()).unwrap(),
        new_c
    );
    let _ = std::fs::remove_dir_all(dir);
    let _ = std::fs::remove_dir_all(dir2);
}

#[test]
fn preview_bc1_punch_through_requires_alphapixels_flag() {
    let mut block = dds_fixture(b"DXT1", 4, 4, 1);
    // c0 <= c1 selects the 3-colour table; every index is 3.
    block[128..132].copy_from_slice(&[0, 0, 0xFF, 0xFF]);
    block[132..136].copy_from_slice(&[0xFF; 4]);
    let opaque = dds::preview(&block, 512).unwrap();
    assert_eq!(opaque.format, "DXT1");
    assert!(!opaque.has_alpha(), "opaque DXT1 must not invent alpha");
    assert_eq!(&opaque.rgb[..3], &[0, 0, 0]);
    assert_eq!(opaque.rgba(dds::PreviewMode::Color).unwrap()[3], 255);
    assert!(opaque.rgba(dds::PreviewMode::Alpha).is_err());
    let (_, _, old) = dds::decode(&block).unwrap();
    assert!(old.iter().all(|p| p[3] == 255));

    block[80..84].copy_from_slice(&5u32.to_le_bytes()); // FOURCC | ALPHAPIXELS
    let punch = dds::preview(&block, 512).unwrap();
    assert!(punch.has_alpha());
    assert!(punch.alpha.as_ref().unwrap().iter().all(|&a| a == 0));
    assert_eq!(punch.rgba(dds::PreviewMode::Color).unwrap()[3], 0);
    assert_eq!(punch.rgba(dds::PreviewMode::Opaque).unwrap()[3], 255);
    assert_eq!(
        &punch.rgba(dds::PreviewMode::Alpha).unwrap()[..4],
        &[0, 0, 0, 255]
    );
    let (_, _, old) = dds::decode(&block).unwrap();
    assert!(old.iter().all(|p| p[3] == 0));

    block[132..136].fill(0);
    assert!(
        !dds::preview(&block, 512).unwrap().has_alpha(),
        "unused alpha must stay opaque"
    );
}

#[test]
fn preview_dxt2_dxt3_dxt4_and_bc4_bc5() {
    let mut dxt3 = dds_fixture(b"DXT3", 4, 4, 1);
    dxt3[128] = 0x0F; // explicit alpha nibbles: first pixel 15, second 0
    dxt3[136..138].copy_from_slice(&0xFFFFu16.to_le_bytes()); // white c0
    dxt3[138..140].copy_from_slice(&0u16.to_le_bytes()); // black c1
    let preview = dds::preview(&dxt3, 512).unwrap();
    assert_eq!(preview.format, "DXT3");
    assert_eq!(&preview.alpha.as_ref().unwrap()[..4], &[255, 0, 0, 0]);
    assert_eq!(&preview.rgb[..3], &[255, 255, 255]);
    assert_eq!(preview.rgba(dds::PreviewMode::Color).unwrap()[7], 0);
    assert_eq!(preview.rgba(dds::PreviewMode::Opaque).unwrap()[7], 255);

    let mut dxt2 = dxt3.clone();
    dxt2[84..88].copy_from_slice(b"DXT2");
    assert_eq!(dds::preview(&dxt2, 512).unwrap().format, "DXT2");
    let dxt5 = dds_fixture(b"DXT5", 4, 4, 1);
    let mut dxt4 = dxt5.clone();
    dxt4[84..88].copy_from_slice(b"DXT4");
    let preview = dds::preview(&dxt4, 512).unwrap();
    assert_eq!(preview.format, "DXT4");
    assert!(preview.has_alpha());

    let mut bc4 = dds_fixture(b"ATI1", 4, 4, 1);
    bc4[128] = 255;
    bc4[129] = 0;
    bc4[130] = 2; // pixel 0 uses the a2 interpolation => 218
    let preview = dds::preview(&bc4, 512).unwrap();
    assert_eq!(preview.format, "ATI1 (BC4)");
    assert_eq!(&preview.rgb[..6], &[218, 218, 218, 255, 255, 255]);
    assert!(!preview.has_alpha());
    bc4[84..88].copy_from_slice(b"BC4U");
    assert_eq!(dds::preview(&bc4, 512).unwrap().format, "BC4");

    let mut bc5 = dds_fixture(b"ATI2", 4, 4, 1);
    bc5[128] = 255;
    bc5[129] = 0;
    bc5[130] = 2; // red pixel 0 => 218
    bc5[136] = 255;
    bc5[137] = 0;
    bc5[138] = 3 << 3; // green pixel 1 uses index 3 => 182
    let preview = dds::preview(&bc5, 512).unwrap();
    assert_eq!(preview.format, "ATI2 (BC5)");
    assert_eq!(&preview.rgb[..3], &[218, 255, 255]);
    assert_eq!(&preview.rgb[3..6], &[255, 182, 255]);
    assert!(!preview.has_alpha());
    bc5[84..88].copy_from_slice(b"BC5U");
    assert_eq!(dds::preview(&bc5, 512).unwrap().format, "BC5");
}

fn raw_dds(
    width: usize,
    height: usize,
    bits: usize,
    flags: u32,
    masks: [u32; 4],
    pixels: &[u8],
) -> Vec<u8> {
    let mut d = vec![0u8; 128];
    d[0..4].copy_from_slice(b"DDS ");
    d[4..8].copy_from_slice(&124u32.to_le_bytes());
    d[12..16].copy_from_slice(&(height as u32).to_le_bytes());
    d[16..20].copy_from_slice(&(width as u32).to_le_bytes());
    d[28..32].copy_from_slice(&1u32.to_le_bytes());
    d[80..84].copy_from_slice(&flags.to_le_bytes());
    d[88..92].copy_from_slice(&(bits as u32).to_le_bytes());
    for (i, mask) in masks.iter().enumerate() {
        d[92 + i * 4..96 + i * 4].copy_from_slice(&mask.to_le_bytes());
    }
    let pixel_bytes = bits / 8;
    let row_bytes = width * pixel_bytes;
    let row_pitch = row_bytes.div_ceil(4) * 4;
    assert_eq!(pixels.len(), row_bytes * height);
    for row in 0..height {
        let start = row * row_bytes;
        d.extend_from_slice(&pixels[start..start + row_bytes]);
        d.resize(d.len() + row_pitch - row_bytes, 0);
    }
    d
}

#[test]
fn preview_uncompressed_8_16_24_32_bit_mask_layouts() {
    let bgra = raw_dds(
        1,
        1,
        32,
        0x41,
        [0x00FF0000, 0x0000FF00, 0x000000FF, 0xFF000000],
        &[10, 20, 30, 40],
    );
    let preview = dds::preview(&bgra, 512).unwrap();
    assert_eq!(preview.format, "RGB 32-bit");
    assert_eq!(preview.rgb, vec![30, 20, 10]);
    assert_eq!(preview.alpha.as_deref(), Some(&[40u8][..]));
    assert_eq!(
        preview.rgba(dds::PreviewMode::Color).unwrap(),
        vec![30, 20, 10, 40]
    );
    assert_eq!(
        preview.rgba(dds::PreviewMode::Opaque).unwrap(),
        vec![30, 20, 10, 255]
    );
    assert_eq!(
        preview.rgba(dds::PreviewMode::Alpha).unwrap(),
        vec![40, 40, 40, 255]
    );

    let rgb565 = raw_dds(1, 1, 16, 0x40, [0xF800, 0x07E0, 0x001F, 0], &[0x00, 0xF8]);
    let preview = dds::preview(&rgb565, 512).unwrap();
    assert_eq!(preview.format, "RGB 16-bit");
    assert_eq!(preview.rgb, vec![255, 0, 0]);
    assert!(!preview.has_alpha());

    let rgb888 = raw_dds(
        1,
        1,
        24,
        0x40,
        [0x0000FF, 0x00FF00, 0xFF0000, 0],
        &[10, 20, 30],
    );
    assert_eq!(dds::preview(&rgb888, 512).unwrap().rgb, vec![10, 20, 30]);

    let lum = raw_dds(4, 1, 8, 0x20000, [0xFF, 0, 0, 0], &[0, 85, 170, 255]);
    let preview = dds::preview(&lum, 512).unwrap();
    assert_eq!(preview.format, "Luminance 8-bit");
    assert_eq!(
        preview.rgb,
        vec![0, 0, 0, 85, 85, 85, 170, 170, 170, 255, 255, 255]
    );
    assert!(!preview.has_alpha());

    // DDPF_ALPHA without RGB/luminance is an alpha-only mask: show its data as
    // opaque greyscale, not as an empty transparent rectangle.
    let alpha_only = raw_dds(4, 1, 8, 0x2, [0, 0, 0, 0xFF], &[0, 85, 170, 255]);
    let preview = dds::preview(&alpha_only, 512).unwrap();
    assert_eq!(preview.format, "Luminance 8-bit");
    assert_eq!(
        preview.rgb,
        vec![0, 0, 0, 85, 85, 85, 170, 170, 170, 255, 255, 255]
    );
    assert!(!preview.has_alpha());
    let bad = raw_dds(1, 1, 12, 0, [0; 4], &[0]);
    assert!(dds::preview(&bad, 512).is_err());
}

#[test]
fn preview_uncompressed_skips_four_byte_row_padding() {
    let pixels = [
        10, 20, 30, 40, 50, 60, 70, 80, 90, // row 0, padded from 9 to 12 bytes
        110, 120, 130, 140, 150, 160, 170, 180, 190, // row 1
    ];
    let rgb24 = raw_dds(3, 2, 24, 0x40, [0x0000FF, 0x00FF00, 0xFF0000, 0], &pixels);
    assert_eq!(rgb24.len(), 128 + 2 * 12);
    let preview = dds::preview(&rgb24, 512).unwrap();
    assert_eq!((preview.width, preview.height), (3, 2));
    assert_eq!(
        preview.rgb,
        vec![10, 20, 30, 40, 50, 60, 70, 80, 90, 110, 120, 130, 140, 150, 160, 170, 180, 190]
    );

    // Odd-width 8-bit luminance: one pad byte per row.
    let lum8 = raw_dds(3, 2, 8, 0x20000, [0xFF, 0, 0, 0], &[1, 2, 3, 4, 5, 6]);
    assert_eq!(lum8.len(), 128 + 2 * 4);
    let preview = dds::preview(&lum8, 512).unwrap();
    assert_eq!(
        preview.rgb,
        vec![1, 1, 1, 2, 2, 2, 3, 3, 3, 4, 4, 4, 5, 5, 5, 6, 6, 6]
    );
}

#[test]
fn preview_mip_selection_subsampling_and_rejections() {
    let stock = dds_fixture(b"DXT1", 8, 8, 3);
    let mut rgba = Vec::new();
    for y in 0..8 {
        for x in 0..8 {
            rgba.extend_from_slice(&[(x * 32) as u8, (y * 32) as u8, 128, 255]);
        }
    }
    let baked = texbake::bake(&rgba, &stock, None).unwrap();
    let full = dds::preview(&baked, 512).unwrap();
    assert_eq!(
        (full.width, full.height, full.level, full.step),
        (8, 8, 0, 1)
    );
    let mip1 = dds::preview(&baked, 4).unwrap();
    assert_eq!(
        (mip1.width, mip1.height, mip1.level, mip1.step),
        (4, 4, 1, 1)
    );
    assert!(mip1.is_reduced());
    let trunc = dds::preview(&baked[..128 + 32], 4).unwrap();
    assert_eq!(
        (trunc.width, trunc.height, trunc.level, trunc.step),
        (4, 4, 0, 2)
    );

    let mut dx10 = dds_fixture(b"DXT1", 4, 4, 1);
    dx10[84..88].copy_from_slice(b"DX10");
    assert!(dds::preview(&dx10, 512)
        .unwrap_err()
        .to_string()
        .contains("DX10"));
    let mut bc7 = dds_fixture(b"DXT1", 4, 4, 1);
    bc7[84..88].copy_from_slice(b"BC7 ");
    assert!(dds::preview(&bc7, 512)
        .unwrap_err()
        .to_string()
        .contains("unsupported"));
    let mut bad_header = dds_fixture(b"DXT1", 4, 4, 1);
    bad_header[4..8].fill(0);
    assert!(dds::preview(&bad_header, 512).is_err());
    assert!(dds::preview(&bc7, 0).is_err());
}

#[test]
fn real_media_read_only_smoke_is_optional() {
    let media = std::env::var_os("DS2_MEDIA")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("game")
                .join("media")
        });
    let manifest_path = media.join("manifest.bin");
    if !manifest_path.is_file() {
        eprintln!(
            "skipping real-media smoke: {} not found",
            manifest_path.display()
        );
        return;
    }
    let data = std::fs::read(&manifest_path).unwrap();
    let m = manifest::parse(&data).unwrap();
    let Some(entry) = m.find("characters/death") else {
        eprintln!("skipping real-media smoke: characters/death not in manifest");
        return;
    };
    let carved = upak::carve(&media, &m, entry).unwrap();
    let payload = obpk::unchunk(&carved).unwrap();
    let slots = texture_edit::inspect_payload(&payload);
    assert!(!slots.is_empty(), "real asset exposed no DDS slots");
    assert!(slots.iter().any(|s| s.can_replace));
    let mut previewed = 0usize;
    for slot in &slots {
        if let Ok(bytes) = slot.dds(&payload) {
            if let Ok(image) = dds::preview(bytes, dds::PREVIEW_MAX_SIDE) {
                assert!(image.width > 0 && image.height > 0);
                assert!(image.width <= dds::PREVIEW_MAX_SIDE + 1);
                assert!(image.height <= dds::PREVIEW_MAX_SIDE + 1);
                previewed += 1;
            }
        }
    }
    assert!(previewed > 0, "no real DDS slot previewed");
}
