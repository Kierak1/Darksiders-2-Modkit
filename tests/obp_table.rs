use ds2_modkit::pack::obp_table::{self, Member, Table, Variant};
use ds2_modkit::pack::{dds, manifest, texbake, texture_edit, upak};
use std::path::{Path, PathBuf};

const PAYLOAD_OFFSET: usize = 512;

fn zlib(data: &[u8]) -> Vec<u8> {
    use flate2::write::ZlibEncoder;
    use flate2::Compression;
    use std::io::Write;

    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::new(6));
    encoder.write_all(data).unwrap();
    encoder.finish().unwrap()
}

fn pattern(len: usize, seed: u8) -> Vec<u8> {
    (0..len)
        .map(|index| ((index * 31 + index / 251 + seed as usize) % 256) as u8)
        .collect()
}

fn dds_descriptor(data: &[u8]) -> Option<[u8; 15]> {
    if data.len() < 128 || &data[..4] != b"DDS " {
        return None;
    }
    let w = u32::from_le_bytes(data[16..20].try_into().ok()?) as usize;
    let h = u32::from_le_bytes(data[12..16].try_into().ok()?) as usize;
    let mips = u32::from_le_bytes(data[28..32].try_into().ok()?);
    let flags = u32::from_le_bytes(data[80..84].try_into().ok()?);
    if flags & 0x4 == 0 {
        return None;
    }
    let flag = match &data[84..88] {
        b"DXT1" => 0x0f,
        b"DXT5" => 0x11,
        _ => return None,
    };
    let pages = ((data.len() - 128) / 65536) as u16;
    let mut r = [0u8; 15];
    r[0..2].copy_from_slice(&22000u16.to_le_bytes());
    r[2..4].copy_from_slice(&pages.to_le_bytes());
    r[4..8].copy_from_slice(&7u32.to_le_bytes());
    r[8] = flag;
    r[9] = mips as u8;
    r[10] = 1;
    r[11..13].copy_from_slice(&(w as u16).to_le_bytes());
    r[13..15].copy_from_slice(&(h as u16).to_le_bytes());
    Some(r)
}

/// Mirrors the upstream synthetic Deathinitive OBPK fixture: groups only
/// consecutive type ids, optional name table, either payload variant.
fn make_obp(members: &[(u32, &[u8], Vec<u8>)], named: bool, variant: u8) -> Vec<u8> {
    let mut table_values: Vec<u32> = Vec::new();
    let mut payload: Vec<u8> = Vec::new();
    if variant == 1 {
        let mut cursor = PAYLOAD_OFFSET;
        for (_, _, data) in members {
            let chunk: Vec<u8> = (data.len() as u32)
                .to_le_bytes()
                .into_iter()
                .chain(zlib(data))
                .collect();
            table_values.push(cursor as u32);
            cursor += chunk.len();
            payload.extend_from_slice(&chunk);
        }
    } else {
        let raw: Vec<u8> = members
            .iter()
            .flat_map(|(_, _, data)| data.clone())
            .collect();
        table_values.extend(members.iter().map(|(_, _, data)| data.len() as u32));
        payload.extend_from_slice(&(raw.len() as u32).to_le_bytes());
        payload.extend_from_slice(&zlib(&raw));
    }

    let mut groups: Vec<(u32, usize)> = Vec::new();
    for (type_id, _, _) in members {
        match groups.last_mut() {
            Some((last_type, count)) if last_type == type_id => *count += 1,
            _ => groups.push((*type_id, 1)),
        }
    }

    let table_offset = 30usize;
    let mut table: Vec<u8> = Vec::new();
    table.extend_from_slice(&(groups.len() as u32).to_le_bytes());
    table.extend_from_slice(&(members.len() as u32).to_le_bytes());
    table.extend_from_slice(&0u32.to_le_bytes());
    table.extend_from_slice(&0u32.to_le_bytes());
    table.extend_from_slice(&[0u8; 16]);
    for (type_id, count) in &groups {
        table.extend_from_slice(&type_id.to_le_bytes());
        table.extend_from_slice(&(*count as u32).to_le_bytes());
        table.extend_from_slice(&0u32.to_le_bytes());
        table.extend_from_slice(&0u32.to_le_bytes());
        table.extend(std::iter::repeat_n(0u8, *count));
    }
    if named {
        table.extend_from_slice(&0u32.to_le_bytes());
        table.push(0);
        for (_, name, _) in members {
            table.extend_from_slice(&0u32.to_le_bytes());
            table.extend_from_slice(&0u32.to_le_bytes());
            table.extend_from_slice(&(name.len() as u32).to_le_bytes());
            table.extend_from_slice(name);
        }
    }
    let names_end = table_offset + table.len();
    // One 15-byte texture resource record per DDS member, in slot order (the
    // shape the engine reads width/height/mips/pages from).
    for (type_id, _, data) in members {
        if *type_id == 6 {
            if let Some(record) = dds_descriptor(data) {
                table.extend_from_slice(&record);
            }
        }
    }
    for _ in members {
        table.extend_from_slice(&[0u8; 8]);
    }
    for value in &table_values {
        table.extend_from_slice(&value.to_le_bytes());
    }
    let metadata_size = table_offset + table.len() - names_end;

    let mut data: Vec<u8> = Vec::new();
    data.extend_from_slice(b"OBPK\0");
    for value in [
        9u32,
        table_offset as u32,
        (names_end - table_offset) as u32,
        names_end as u32,
        metadata_size as u32,
        PAYLOAD_OFFSET as u32,
    ] {
        data.extend_from_slice(&value.to_le_bytes());
    }
    data.push(variant);
    data.extend_from_slice(&table);
    assert!(data.len() <= PAYLOAD_OFFSET);
    data.resize(PAYLOAD_OFFSET, 0);
    data.extend_from_slice(&payload);
    data
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ds2_obp_table_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn parses_single_stream_table_and_extracts_requested_slices() {
    let first = pattern(100_000, 1);
    let second = pattern(150_000, 2);
    let third = pattern(4_096, 3);
    let members = vec![
        (6u32, b"texture".as_slice(), first.clone()),
        (6, b"texture2".as_slice(), second.clone()),
        (2, b"model".as_slice(), third.clone()),
        (7, b"font".as_slice(), Vec::new()),
        (0, b"bod".as_slice(), b"BOD\xfd\x04".to_vec()),
    ];
    let data = make_obp(&members, true, 0);
    let table = obp_table::parse(&data).unwrap();

    assert_eq!(table.variant, Variant::SingleStream);
    assert_eq!(table.members.len(), 5);
    assert_eq!(table.stream_offset, (PAYLOAD_OFFSET + 4) as u64);
    assert_eq!(
        table.compressed_size,
        (data.len() - PAYLOAD_OFFSET - 4) as u64
    );
    assert_eq!(
        table.unpacked_size,
        (first.len() + second.len() + third.len() + 5) as u64
    );
    let names: Vec<&str> = table.members.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names, ["texture", "texture2", "model", "font", "bod"]);
    let types: Vec<u32> = table.members.iter().map(|m| m.type_id).collect();
    assert_eq!(types, [6, 6, 2, 7, 0]);
    assert!(table.members.iter().all(|m| m.chunk_offset.is_none()));

    let mut offset = 0u64;
    let empty: Vec<u8> = Vec::new();
    let bod = b"BOD\xfd\x04".to_vec();
    let expected: [&[u8]; 5] = [&first, &second, &third, &empty, &bod];
    for (member, expected) in table.members.iter().zip(expected) {
        assert_eq!(member.offset, offset);
        assert_eq!(member.size, expected.len() as u64);
        offset += member.size;
    }

    for (index, expected) in expected.iter().enumerate() {
        assert_eq!(
            obp_table::extract_member(&data, &table, index)
                .unwrap()
                .as_slice(),
            *expected
        );
    }

    // Unsorted, duplicated requests come back deduplicated and ascending.
    let got = obp_table::extract_members(&data, &table, &[4, 0, 2, 3, 0]).unwrap();
    let indices: Vec<usize> = got.iter().map(|(index, _)| *index).collect();
    assert_eq!(indices, [0, 2, 3, 4]);
    assert_eq!(got[0].1, first);
    assert_eq!(got[1].1, third);
    assert!(got[2].1.is_empty());
    assert_eq!(got[3].1.as_slice(), b"BOD\xfd\x04");

    // Only a matching table can be used with the bytes.
    let other = make_obp(&members[..2], true, 0);
    let other_table = obp_table::parse(&other).unwrap();
    assert!(obp_table::extract_member(&data, &other_table, 0).is_err());
    assert!(obp_table::extract_members(&data, &table, &[])
        .unwrap()
        .is_empty());
    assert!(obp_table::extract_member(&data, &table, 5).is_err());
    assert!(obp_table::extract_members(&data, &table, &[0, 99]).is_err());
}

#[test]
fn synthesizes_names_when_the_map_style_name_table_is_absent() {
    let dds = pattern(2_048, 4);
    let model = b"MODEL".repeat(100);
    let members = vec![
        (6u32, b"texture".as_slice(), dds.clone()),
        (2, b"model".as_slice(), model.clone()),
    ];
    let data = make_obp(&members, false, 0);
    let table = obp_table::parse(&data).unwrap();

    assert_eq!(table.variant, Variant::SingleStream);
    assert_eq!(table.members[0].name, "archivo_00000");
    assert_eq!(table.members[1].name, "archivo_00001");
    assert_eq!(table.members[0].type_id, 6);
    assert_eq!(table.members[1].type_id, 2);
    assert_eq!(table.members[0].size, dds.len() as u64);
    assert_eq!(table.members[1].size, model.len() as u64);
    assert_eq!(
        obp_table::member_file_name(&table.members[0]),
        "archivo_00000.dds"
    );
    assert_eq!(
        obp_table::member_file_name(&table.members[1]),
        "archivo_00001.2"
    );
    assert_eq!(obp_table::extract_member(&data, &table, 0).unwrap(), dds);
    assert_eq!(obp_table::extract_member(&data, &table, 1).unwrap(), model);
}

#[test]
fn parses_chunk_per_member_and_extracts_by_chunk_offset() {
    let first = pattern(1_024, 5);
    let second = pattern(180_000, 6);
    let third = pattern(70_000, 7);
    let last = b"SMF\0payload".to_vec();
    let members = vec![
        (1u32, b"mesh".as_slice(), first.clone()),
        (11, b"body".as_slice(), second.clone()),
        (2, b"model".as_slice(), third.clone()),
        (11, b"body2".as_slice(), last.clone()),
    ];
    let data = make_obp(&members, true, 1);
    let table = obp_table::parse(&data).unwrap();

    assert_eq!(table.variant, Variant::ChunkPerMember);
    assert_eq!(table.members.len(), 4);
    assert_eq!(table.stream_offset, PAYLOAD_OFFSET as u64);
    assert_eq!(table.compressed_size, (data.len() - PAYLOAD_OFFSET) as u64);
    assert_eq!(
        table.unpacked_size,
        (first.len() + second.len() + third.len() + last.len()) as u64
    );
    assert_eq!(table.members[0].chunk_offset, Some(PAYLOAD_OFFSET as u64));
    for pair in table.members.windows(2) {
        assert!(
            pair[0].chunk_offset.unwrap() < pair[1].chunk_offset.unwrap(),
            "chunk offsets must increase in table order"
        );
    }
    let mut offset = 0u64;
    for (member, expected) in table.members.iter().zip([&first, &second, &third, &last]) {
        assert_eq!(member.offset, offset);
        assert_eq!(member.size, expected.len() as u64);
        offset += member.size;
    }
    let sizes: Vec<u64> = table.members.iter().map(|m| m.size).collect();
    assert_eq!(sizes, [1_024, 180_000, 70_000, last.len() as u64]);
    let names: Vec<&str> = table.members.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names, ["mesh", "body", "model", "body2"]);

    let expected = [&first, &second, &third, &last];
    for (index, expected) in expected.iter().enumerate() {
        assert_eq!(
            &obp_table::extract_member(&data, &table, index).unwrap(),
            *expected
        );
    }
    let got = obp_table::extract_members(&data, &table, &[3, 1, 0, 1]).unwrap();
    let indices: Vec<usize> = got.iter().map(|(index, _)| *index).collect();
    assert_eq!(indices, [0, 1, 3]);
    assert_eq!(got[0].1, first);
    assert_eq!(got[1].1, second);
    assert_eq!(got[2].1, last);
    assert!(obp_table::extract_member(&data, &table, 4).is_err());
}

#[test]
fn extension_table_and_append_only_when_missing() {
    let cases = [
        (0u32, ".bod"),
        (1, ".o3d"),
        (2, ".2"),
        (3, ".3"),
        (4, ".4"),
        (5, ".bmat"),
        (6, ".dds"),
        (7, ".tfnt"),
        (8, ".anm"),
        (9, ".bnk"),
        (11, ".smf"),
        (12, ".gfx"),
        (15, ".sam"),
        (20, ".loc"),
        (10, ".bin"),
        (13, ".bin"),
        (19, ".bin"),
        (u32::MAX, ".bin"),
    ];
    for (type_id, expected) in cases {
        assert_eq!(obp_table::extension(type_id), expected, "type {type_id}");
    }
    let named = |name: &str, type_id: u32| Member {
        name: name.to_string(),
        type_id,
        offset: 0,
        size: 0,
        chunk_offset: None,
    };
    assert_eq!(
        obp_table::member_file_name(&named("texture.dds", 6)),
        "texture.dds"
    );
    assert_eq!(
        obp_table::member_file_name(&named("texture.DDS", 6)),
        "texture.DDS"
    );
    assert_eq!(
        obp_table::member_file_name(&named("texture", 6)),
        "texture.dds"
    );
    assert_eq!(obp_table::member_file_name(&named("model.2", 2)), "model.2");
    assert_eq!(obp_table::member_file_name(&named("model", 2)), "model.2");
    assert_eq!(
        obp_table::member_file_name(&named("menu.gfx", 12)),
        "menu.gfx"
    );
    assert_eq!(obp_table::member_file_name(&named("menu", 12)), "menu.gfx");
    assert_eq!(
        obp_table::member_file_name(&named("weird", 19)),
        "weird.bin"
    );
    assert_eq!(
        obp_table::member_file_name(&named("weird.bin", 19)),
        "weird.bin"
    );
    assert_eq!(
        obp_table::member_file_name(&named("texture.dds.bin", 6)),
        "texture.dds.bin.dds"
    );
}

#[test]
fn safe_paths_reject_traversal_and_scrub_windows_names() {
    for bad in [
        "",
        "/",
        ".",
        "..",
        "../x",
        "..\\x",
        "a/../../b",
        "a/..",
        "a/b/..",
        "C:",
    ] {
        assert!(
            obp_table::safe_relative_path(bad).is_err(),
            "{bad:?} must be rejected"
        );
    }

    let safe = |name: &str| obp_table::safe_relative_path(name).unwrap();
    assert_eq!(
        safe("media/CON/file?.dds"),
        PathBuf::from("media/_CON/file_.dds")
    );
    assert_eq!(
        safe("C:\\Windows\\System32\\x.dll"),
        PathBuf::from("Windows/System32/x.dll")
    );
    assert_eq!(safe("/etc/passwd"), PathBuf::from("etc/passwd"));
    assert_eq!(safe("\\\\?\\C:\\foo\\bar"), PathBuf::from("foo/bar"));
    assert_eq!(
        safe("\\\\server\\share\\x"),
        PathBuf::from("server/share/x")
    );
    assert_eq!(safe("bad<name>|?*.txt"), PathBuf::from("bad_name____.txt"));
    assert_eq!(safe("file.txt...   "), PathBuf::from("file.txt"));
    assert_eq!(safe("dir /file"), PathBuf::from("dir/file"));
    assert_eq!(safe("dir/ . /file"), PathBuf::from("dir/sin_nombre/file"));
    assert_eq!(safe("......"), PathBuf::from("sin_nombre"));
    assert_eq!(safe("CON"), PathBuf::from("_CON"));
    assert_eq!(safe("con.txt"), PathBuf::from("_con.txt"));
    assert_eq!(safe("COM1.bin"), PathBuf::from("_COM1.bin"));
    assert_eq!(safe("LPT9"), PathBuf::from("_LPT9"));
    assert_eq!(safe("COM0"), PathBuf::from("COM0"));
    assert_eq!(safe("NUL "), PathBuf::from("_NUL"));
    assert_eq!(safe("aux.tar.gz"), PathBuf::from("_aux.tar.gz"));
    assert_eq!(safe("a/b:c/d"), PathBuf::from("a/b_c/d"));
    assert_eq!(safe("a//b/./c"), PathBuf::from("a/b/c"));
    assert_eq!(safe("a/.. /b"), PathBuf::from("a/sin_nombre/b"));

    // Sanitizing must never let a crafted component climb out of the root.
    for name in [".../../x", " . ./x", "a/.. /..", "\\..\\x", "C:../x"] {
        let result = obp_table::safe_relative_path(name);
        if let Ok(path) = result {
            assert!(
                path.components()
                    .all(|c| matches!(c, std::path::Component::Normal(_))),
                "{name:?} produced {path:?}"
            );
        }
    }
}

#[test]
fn collision_destinations_never_overwrite() {
    let root = scratch_dir("collision");
    let member = |name: &str, type_id: u32| Member {
        name: name.to_string(),
        type_id,
        offset: 0,
        size: 0,
        chunk_offset: None,
    };

    let first_member = member("file", 0);
    let first = obp_table::export_destination(&root, &first_member).unwrap();
    assert_eq!(first, root.join("file.bod"));
    std::fs::write(&first, b"old").unwrap();

    let second = obp_table::export_destination(&root, &first_member).unwrap();
    assert_eq!(second, root.join("file (2).bod"));
    std::fs::write(&second, b"older").unwrap();

    let third = obp_table::export_destination(&root, &first_member).unwrap();
    assert_eq!(third, root.join("file (3).bod"));
    std::fs::write(&third, b"oldest").unwrap();

    // Dangling entries and directories occupy the name too.
    std::fs::create_dir(root.join("dir.dds")).unwrap();
    assert_eq!(
        obp_table::export_destination(&root, &member("dir", 6)).unwrap(),
        root.join("dir (2).dds")
    );

    // The suffix goes before the last extension, in a subdirectory.
    std::fs::create_dir_all(root.join("sub")).unwrap();
    std::fs::write(root.join("sub/tex.dds"), b"x").unwrap();
    assert_eq!(
        obp_table::export_destination(&root, &member("sub/tex", 6)).unwrap(),
        root.join("sub/tex (2).dds")
    );
    assert_eq!(
        obp_table::export_destination(&root, &member("upper.DDS", 6)).unwrap(),
        root.join("upper.DDS")
    );

    // A path that already has the extension keeps its case in the new candidate.
    std::fs::write(root.join("upper.DDS"), b"x").unwrap();
    assert_eq!(
        obp_table::export_destination(&root, &member("upper.DDS", 6)).unwrap(),
        root.join("upper (2).DDS")
    );

    // Raw geometry outside the root is refused by the collision helper too.
    for relative in [
        Path::new("../x"),
        Path::new("a/../../x"),
        Path::new(""),
        Path::new("."),
    ] {
        assert!(
            obp_table::unique_destination(&root, relative).is_err(),
            "{relative:?}"
        );
    }
    assert!(obp_table::unique_destination(&root, Path::new("/absolute")).is_err());
    assert!(obp_table::unique_destination(&root, Path::new("a/../b")).is_err());
    assert_eq!(
        obp_table::unique_destination(&root, Path::new("fresh/name.dds")).unwrap(),
        root.join("fresh/name.dds")
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn malformed_headers_counts_and_tables_are_rejected() {
    let dds = pattern(512, 8);
    let model = pattern(1_024, 9);
    let members = vec![
        (6u32, b"texture".as_slice(), dds.clone()),
        (6, b"texture2".as_slice(), dds.clone()),
        (2, b"model".as_slice(), model.clone()),
    ];
    let base = make_obp(&members, true, 0);
    let table = obp_table::parse(&base).unwrap();
    assert_eq!(table.members.len(), 3);

    let mutate = |at: usize, value: u32| {
        let mut data = base.clone();
        data[at..at + 4].copy_from_slice(&value.to_le_bytes());
        data
    };
    let parse_err = |data: &[u8]| {
        assert!(
            obp_table::parse(data).is_err(),
            "malformed archive was accepted"
        );
    };

    let mut data = base.clone();
    data[0] = b'X';
    parse_err(&data);
    let mut data = base.clone();
    data.truncate(4);
    parse_err(&data);

    parse_err(&mutate(5 + 4, 31)); // table_offset must be < names_end
    parse_err(&mutate(5 + 8, 0)); // table_size = 0 does not match the anchors
    parse_err(&mutate(5 + 12, PAYLOAD_OFFSET as u32 + 1)); // names_end past metadata
    parse_err(&mutate(5 + 16, 0)); // metadata block too small
    parse_err(&mutate(5 + 20, base.len() as u32)); // payload_offset must be < size
    parse_err(&mutate(5 + 20, PAYLOAD_OFFSET as u32 + 1)); // first payload anchor moved

    let mut data = base.clone();
    data[29] = 2;
    parse_err(&data);

    // Table header: group_count, file_count, hash_table_size, skipped flags.
    parse_err(&mutate(30, 100_001)); // group count cap
    parse_err(&mutate(30 + 4, 10_000_001)); // file count cap
    parse_err(&mutate(30 + 4, 0)); // no files
    parse_err(&mutate(30 + 8, 1 << 30)); // hash table skip beyond the data

    // Groups start after the 16-byte header, hash-size skip and 16 more bytes.
    parse_err(&mutate(30 + 32 + 4, 0)); // group covers too few members
    parse_err(&mutate(30 + 32 + 4, 4)); // group covers more than file_count

    // Name record length overruns the name region.
    let name_at = base
        .windows(7)
        .position(|window| window == b"texture")
        .unwrap();
    parse_err(&mutate(name_at - 4, 10_000));

    // Single-stream anchors and declared sum.
    let declared_at = PAYLOAD_OFFSET;
    parse_err(&mutate(declared_at, 12_345));
    parse_err(&mutate(declared_at, 0));

    // Chunked variant anchors.
    let chunked_members: Vec<(u32, &[u8], Vec<u8>)> = members
        .iter()
        .map(|(type_id, name, data)| (*type_id, *name, data.clone()))
        .collect();
    let chunked = make_obp(&chunked_members, true, 1);
    obp_table::parse(&chunked).unwrap();
    let count = chunked_members.len();
    let names_end = u32::from_le_bytes(chunked[17..21].try_into().unwrap()) as usize;
    let metadata_size = u32::from_le_bytes(chunked[21..25].try_into().unwrap()) as usize;
    let values_at = names_end + metadata_size - 4 * count;
    let value = |at: usize| u32::from_le_bytes(chunked[at..at + 4].try_into().unwrap());
    let mutate_chunked = |at: usize, value: u32| {
        let mut data = chunked.clone();
        data[at..at + 4].copy_from_slice(&value.to_le_bytes());
        data
    };
    parse_err(&mutate_chunked(values_at, PAYLOAD_OFFSET as u32 + 1)); // first chunk != payload
    parse_err(&mutate_chunked(values_at + 4, value(values_at))); // not strictly increasing
    parse_err(&mutate_chunked(values_at + 8, chunked.len() as u32 - 4)); // last chunk has no room
    parse_err(&mutate_chunked(value(values_at) as usize, 0)); // chunk declares an empty member
                                                              // A chunk whose declared size disagrees with its zlib output only fails on extraction.
    let wrong_size = mutate_chunked(value(values_at) as usize, 1);
    let wrong_size_table = obp_table::parse(&wrong_size).unwrap();
    assert_eq!(wrong_size_table.members[0].size, 1);
    assert!(obp_table::extract_member(&wrong_size, &wrong_size_table, 0).is_err());

    let mut data = chunked.clone();
    data[29] = 9;
    parse_err(&data);
}

#[test]
fn truncated_inputs_error_without_panicking() {
    let dds = pattern(512, 10);
    let model = pattern(16_384, 11);
    let members = vec![
        (6u32, b"texture".as_slice(), dds.clone()),
        (2, b"model".as_slice(), model.clone()),
        (11, b"body".as_slice(), pattern(2_000, 12)),
    ];
    for variant in [0u8, 1] {
        let data = make_obp(&members, true, variant);
        let table = obp_table::parse(&data).unwrap();
        assert_eq!(table.variant == Variant::ChunkPerMember, variant == 1);

        for len in 0..=PAYLOAD_OFFSET {
            assert!(
                obp_table::parse(&data[..len]).is_err(),
                "variant {variant}: prefix of {len} bytes must not parse"
            );
        }
        // Every possible prefix must return, never index out of bounds or panic.
        for len in 0..=data.len() {
            let _ = obp_table::parse(&data[..len]);
        }

        // Cutting the last four bytes removes the zlib trailer of the last member.
        let cut = data.len() - 4;
        let truncated = &data[..cut];
        let parsed = obp_table::parse(truncated);
        if let Ok(table) = parsed {
            let last = table.members.len() - 1;
            assert!(
                obp_table::extract_member(truncated, &table, last).is_err(),
                "variant {variant}: truncated zlib stream must not extract"
            );
        }
        // The full table cannot be paired with the truncated bytes either.
        let last = table.members.len() - 1;
        assert!(obp_table::extract_member(truncated, &table, last).is_err());
    }
}

fn real_manifest() -> Option<(PathBuf, manifest::Manifest)> {
    let media = PathBuf::from(std::env::var_os("DS2_MEDIA")?);
    let bytes = match std::fs::read(media.join("manifest.bin")) {
        Ok(bytes) => bytes,
        Err(error) => {
            eprintln!("skipping real-media test: cannot read manifest: {error}");
            return None;
        }
    };
    match manifest::parse(&bytes) {
        Ok(manifest) => Some((media, manifest)),
        Err(error) => {
            eprintln!("skipping real-media test: cannot parse manifest: {error}");
            None
        }
    }
}

fn carve_asset(media: &Path, manifest: &manifest::Manifest, asset: &str) -> Option<Vec<u8>> {
    let Some(entry) = manifest.find(asset) else {
        eprintln!("skipping real-media test: {asset} not in manifest");
        return None;
    };
    Some(upak::carve(media, manifest, entry).unwrap())
}

#[test]
fn real_death_is_single_stream_and_extracts_known_members() {
    let Some((media, manifest)) = real_manifest() else {
        return;
    };
    let Some(data) = carve_asset(&media, &manifest, "characters/death") else {
        return;
    };
    let table = obp_table::parse(&data).unwrap();
    assert_eq!(table.variant, Variant::SingleStream);
    assert_eq!(table.members.len(), 1286);
    assert_eq!(table.stream_offset, 79_876);
    assert_eq!(table.compressed_size, 28_612_604);
    assert_eq!(table.unpacked_size, 46_576_755);
    assert_eq!(table.members[0].name, "ReaperGhost_SummonIn_PS");
    assert_eq!(table.members[0].type_id, 0);
    assert_eq!(table.members[0].size, 6_148);
    assert_eq!(table.members[0].offset, 0);
    assert!(table
        .members
        .iter()
        .all(|member| member.chunk_offset.is_none()));
    let last = table.members.last().unwrap();
    assert_eq!(last.name, "death");
    assert_eq!(last.type_id, 20);
    assert_eq!(last.size, 5_809_762);
    assert_eq!(last.offset + last.size, table.unpacked_size);

    let got = obp_table::extract_members(&data, &table, &[1, 0]).unwrap();
    assert_eq!(got.len(), 2);
    assert_eq!(got[0].0, 0);
    assert_eq!(got[0].1.len(), 6_148);
    assert!(got[0].1.starts_with(b"BOD"));
    assert_eq!(got[1].0, 1);
    assert_eq!(got[1].1.len(), 9_927);
    assert!(got[1].1.starts_with(b"BOD"));

    let tail = obp_table::extract_member(&data, &table, table.members.len() - 1).unwrap();
    assert_eq!(tail.len(), 5_809_762);
    assert!(tail.starts_with(b"LOC"));
    assert_eq!(
        tail,
        obp_table::extract_members(&data, &table, &[0, 1285]).unwrap()[1].1
    );
}

#[test]
fn real_armor_is_chunk_per_member_and_extracts_by_chunk() {
    let Some((media, manifest)) = real_manifest() else {
        return;
    };
    let Some(data) = carve_asset(&media, &manifest, "items/armor") else {
        return;
    };
    let table = obp_table::parse(&data).unwrap();
    assert_eq!(table.variant, Variant::ChunkPerMember);
    assert_eq!(table.members.len(), 1453);
    assert_eq!(table.stream_offset, 104_448);
    assert_eq!(table.compressed_size, 787_863_552);
    assert_eq!(table.unpacked_size, 1_411_506_312);
    assert_eq!(table.members[0].name, "wandererd03_boots");
    assert_eq!(table.members[0].type_id, 1);
    assert_eq!(table.members[0].size, 361);
    assert_eq!(table.members[0].chunk_offset, Some(104_448));
    assert_eq!(table.members[1].chunk_offset, Some(104_745));
    let last_index = table.members.len() - 1;
    let last = &table.members[last_index];
    assert_eq!(last.name, "wandererc03_body");
    assert_eq!(last.type_id, 11);
    assert_eq!(last.size, 537_792);
    assert_eq!(last.chunk_offset, Some(787_685_624));
    assert_eq!(last.offset + last.size, table.unpacked_size);

    let first = obp_table::extract_member(&data, &table, 0).unwrap();
    assert_eq!(first.len(), 361);
    assert!(first.starts_with(b"BOD"));
    let tail = obp_table::extract_member(&data, &table, last_index).unwrap();
    assert_eq!(tail.len(), 537_792);
    assert!(tail.starts_with(b"SMF"));

    let both = obp_table::extract_members(&data, &table, &[last_index, 0]).unwrap();
    assert_eq!(both.len(), 2);
    assert_eq!(both[0].0, 0);
    assert_eq!(both[0].1, first);
    assert_eq!(both[1].0, last_index);
    assert_eq!(both[1].1, tail);
}

#[test]
fn real_map_room_without_names_gets_synthetic_names() {
    let Some((media, manifest)) = real_manifest() else {
        return;
    };
    let Some(data) = carve_asset(&media, &manifest, "environments/dlc1_world_cave_rm02") else {
        return;
    };
    let table = obp_table::parse(&data).unwrap();
    assert_eq!(table.variant, Variant::SingleStream);
    assert_eq!(table.members.len(), 19);
    assert_eq!(table.stream_offset, 2_052);
    assert_eq!(table.compressed_size, 997_372);
    assert_eq!(table.unpacked_size, 2_715_138);
    for (index, member) in table.members.iter().enumerate() {
        assert_eq!(member.name, format!("archivo_{index:05}"));
        assert!(member.chunk_offset.is_none());
    }
    assert_eq!(table.members[0].type_id, 1);
    assert_eq!(table.members[0].size, 538);
    let last = table.members.last().unwrap();
    assert_eq!(last.name, "archivo_00018");
    assert_eq!(last.type_id, 19);
    assert_eq!(last.size, 876);
    assert_eq!(last.offset, 2_714_262);
    assert_eq!(last.offset + last.size, table.unpacked_size);

    let first = obp_table::extract_member(&data, &table, 0).unwrap();
    assert_eq!(first.len(), 538);
    assert!(first.starts_with(b"BOD"));
    let tail = obp_table::extract_member(&data, &table, 18).unwrap();
    assert_eq!(tail.len(), 876);
    assert_eq!(
        obp_table::member_file_name(&table.members[18]),
        "archivo_00018.bin"
    );
    assert_eq!(
        obp_table::safe_relative_path(&obp_table::member_file_name(&table.members[18])).unwrap(),
        PathBuf::from("archivo_00018.bin")
    );
}

#[test]
fn repack_resized_roundtrips_grown_members_in_both_variants() {
    use ds2_modkit::pack::obpk;

    for variant in [0u8, 1] {
        let first = pattern(4096, 1);
        let second = pattern(9000, 2);
        let third = b"BOD\xfd\x04".to_vec();
        let members = vec![
            (6u32, b"texture".as_slice(), first.clone()),
            (6, b"texture2".as_slice(), second.clone()),
            (0, b"bod".as_slice(), third.clone()),
        ];
        let stock = make_obp(&members, true, variant);
        let table = obp_table::parse(&stock).unwrap();

        let mut grown = first.clone();
        grown.extend(std::iter::repeat_n(0xABu8, 12_345));
        let payload: Vec<u8> = grown.iter().chain(&second).chain(&third).copied().collect();
        let rebuilt = obpk::repack_resized(&stock, &payload, &[(0, grown.len())]).unwrap();

        let reparsed = obp_table::parse(&rebuilt).unwrap();
        assert_eq!(reparsed.variant, table.variant);
        assert_eq!(reparsed.members.len(), 3);
        assert_eq!(reparsed.members[0].size, grown.len() as u64);
        assert_eq!(reparsed.members[0].name, "texture");
        assert_eq!(reparsed.members[1].size, second.len() as u64);
        assert_eq!(reparsed.members[2].size, third.len() as u64);
        assert_eq!(reparsed.unpacked_size, payload.len() as u64);
        for (index, expected) in [&grown, &second, &third].into_iter().enumerate() {
            let got = obp_table::extract_member(&rebuilt, &reparsed, index).unwrap();
            assert_eq!(&got, expected, "variant {variant} member {index}");
        }

        // Unchanged members keep their exact compressed bytes in chunked packs.
        if variant == 1 {
            let old_chunks = obpk::scan_chunks(&stock).unwrap();
            let new_chunks = obpk::scan_chunks(&rebuilt).unwrap();
            assert_eq!(old_chunks.len(), 3);
            assert_eq!(new_chunks.len(), 3);
            for index in [1usize, 2] {
                let old = old_chunks[index];
                let new = new_chunks[index];
                assert_eq!(
                    &stock[old.pos + 4..old.pos + 4 + old.csize],
                    &rebuilt[new.pos + 4..new.pos + 4 + new.csize]
                );
            }
        }
    }
}

#[test]
fn repack_resized_rejects_a_payload_that_does_not_match_the_member_table() {
    use ds2_modkit::pack::obpk;

    let members = vec![(6u32, b"texture".as_slice(), pattern(1000, 1))];
    let stock = make_obp(&members, true, 0);
    let payload = pattern(1000, 1);
    assert!(obpk::repack_resized(&stock, &payload[..999], &[]).is_err());
    assert!(obpk::repack_resized(&stock, &payload, &[(0, 999)]).is_err());
    assert!(obpk::repack_resized(&stock, &payload, &[(1, 1000)]).is_err());
}

fn dds_stock(fourcc: &[u8; 4], width: usize, height: usize) -> Vec<u8> {
    let block = if fourcc == b"DXT1" { 8 } else { 16 };
    let mips = usize::BITS - width.max(height).leading_zeros();
    let (mut w, mut h, mut total) = (width, height, 0usize);
    for _ in 0..mips {
        total += w.div_ceil(4) * h.div_ceil(4) * block;
        w = (w / 2).max(1);
        h = (h / 2).max(1);
    }
    let mut dds = vec![0u8; 128 + total];
    dds[0..4].copy_from_slice(b"DDS ");
    dds[12..16].copy_from_slice(&(height as u32).to_le_bytes());
    dds[16..20].copy_from_slice(&(width as u32).to_le_bytes());
    dds[28..32].copy_from_slice(&(mips as u32).to_le_bytes());
    dds[80..84].copy_from_slice(&0x4u32.to_le_bytes());
    dds[84..88].copy_from_slice(fourcc);
    dds
}

#[test]
fn rebuild_obpk_with_texture_grows_a_slot_in_both_variants() {
    for variant in [0u8, 1] {
        let stock_dds = dds_stock(b"DXT1", 4, 4);
        let baked_stock =
            texbake::bake(&[30u8, 100, 200, 255].repeat(16), &stock_dds, None).unwrap();
        let other = pattern(777, 5);
        let members = vec![
            (0u32, b"bod".as_slice(), other.clone()),
            (6, b"texture".as_slice(), baked_stock.clone()),
            (0, b"bod2".as_slice(), b"tail".to_vec()),
        ];
        let stock = make_obp(&members, true, variant);
        let payload: Vec<u8> = other
            .iter()
            .chain(&baked_stock)
            .chain(b"tail")
            .copied()
            .collect();
        let bigger =
            texbake::bake_resized(&[10u8, 200, 40, 255].repeat(64), &stock_dds, 8, 8).unwrap();

        let rebuilt =
            texture_edit::rebuild_obpk_with_texture(&stock, &payload, 0, &bigger).unwrap();
        let table = obp_table::parse(&rebuilt).unwrap();
        assert_eq!(table.variant, obp_table::parse(&stock).unwrap().variant);
        assert_eq!(table.members.len(), 3);
        assert_eq!(table.members[1].size, bigger.len() as u64);
        assert_eq!(table.members[0].size, other.len() as u64);
        assert_eq!(table.members[2].size, 4);
        assert_eq!(
            obp_table::extract_member(&rebuilt, &table, 1).unwrap(),
            bigger
        );
        assert_eq!(
            obp_table::extract_member(&rebuilt, &table, 0).unwrap(),
            other
        );
        assert_eq!(
            obp_table::extract_member(&rebuilt, &table, 2).unwrap(),
            b"tail"
        );
        let (w, h, px) = dds::decode(&bigger).unwrap();
        assert_eq!((w, h), (8, 8));
        assert!(px.iter().all(|p| p[1] > 150));
        // The engine sizes textures from the 15-byte resource record; it must
        // carry the replacement's dimensions, mip count and 64KB page count.
        let mut record = [0u8; 15];
        record[0..2].copy_from_slice(&22000u16.to_le_bytes());
        record[2..4].copy_from_slice(&(((bigger.len() - 128) / 65536) as u16).to_le_bytes());
        record[4..8].copy_from_slice(&7u32.to_le_bytes());
        record[8] = 0x0f;
        record[9] = 4;
        record[10] = 1;
        record[11..13].copy_from_slice(&8u16.to_le_bytes());
        record[13..15].copy_from_slice(&8u16.to_le_bytes());
        assert!(
            rebuilt.windows(15).any(|w| w == record.as_slice()),
            "rebuilt archive has no 8x8 texture resource record"
        );

        // DXT5 into a DXT1 slot, or a DDS with a bad length, is refused.
        let dxt5_stock = dds_stock(b"DXT5", 8, 8);
        let wrong = texbake::bake_resized(&[0u8; 8 * 8 * 4], &dxt5_stock, 8, 8).unwrap();
        assert!(texture_edit::rebuild_obpk_with_texture(&stock, &payload, 0, &wrong).is_err());
        assert!(texture_edit::rebuild_obpk_with_texture(&stock, &payload, 1, &bigger).is_err());
        assert!(texture_edit::rebuild_obpk_with_texture(
            &stock,
            &payload,
            0,
            &bigger[..bigger.len() - 1]
        )
        .is_err());
    }
}

#[test]
fn rebuild_obpk_with_textures_replaces_multiple_slots_at_once() {
    for variant in [0u8, 1] {
        let stock_a = dds_stock(b"DXT1", 4, 4);
        let stock_b = dds_stock(b"DXT5", 8, 8);
        let baked_a = texbake::bake(&[30u8, 100, 200, 255].repeat(16), &stock_a, None).unwrap();
        let baked_b = texbake::bake(&[200u8, 30, 40, 128].repeat(64), &stock_b, None).unwrap();
        let other = pattern(500, 9);
        let members = vec![
            (6u32, b"ta".as_slice(), baked_a.clone()),
            (0, b"bod".as_slice(), other.clone()),
            (6, b"tb".as_slice(), baked_b.clone()),
        ];
        let stock = make_obp(&members, true, variant);
        let payload: Vec<u8> = baked_a
            .iter()
            .chain(&other)
            .chain(&baked_b)
            .copied()
            .collect();
        let big_a =
            texbake::bake_resized(&[10u8, 200, 40, 255].repeat(64), &stock_a, 8, 8).unwrap();
        let big_b =
            texbake::bake_resized(&[10u8, 20, 240, 255].repeat(256), &stock_b, 16, 16).unwrap();

        let rebuilt =
            texture_edit::rebuild_obpk_with_textures(&stock, &payload, &[(0, &big_a), (1, &big_b)])
                .unwrap();
        let table = obp_table::parse(&rebuilt).unwrap();
        assert_eq!(table.members[0].size, big_a.len() as u64);
        assert_eq!(table.members[1].size, other.len() as u64);
        assert_eq!(table.members[2].size, big_b.len() as u64);
        assert_eq!(
            obp_table::extract_member(&rebuilt, &table, 0).unwrap(),
            big_a
        );
        assert_eq!(
            obp_table::extract_member(&rebuilt, &table, 1).unwrap(),
            other
        );
        assert_eq!(
            obp_table::extract_member(&rebuilt, &table, 2).unwrap(),
            big_b
        );

        // A slot listed twice is refused before any archive bytes are made.
        assert!(texture_edit::rebuild_obpk_with_textures(
            &stock,
            &payload,
            &[(0, &big_a), (0, &big_a)]
        )
        .is_err());
        // An empty replacement list is refused too.
        assert!(texture_edit::rebuild_obpk_with_textures(&stock, &payload, &[]).is_err());
    }
}

#[test]
fn rebuild_refuses_to_resize_without_texture_resource_records() {
    let stock_dds = dds_stock(b"DXT1", 4, 4);
    let baked = texbake::bake(&[1u8, 2, 3, 255].repeat(16), &stock_dds, None).unwrap();
    // A DDS blob inside a non-texture member gets no 15-byte resource record.
    let stock = make_obp(&[(0u32, b"bod".as_slice(), baked.clone())], true, 0);
    let bigger = texbake::bake_resized(&[9u8, 8, 7, 255].repeat(64), &stock_dds, 8, 8).unwrap();
    let err = texture_edit::rebuild_obpk_with_texture(&stock, &baked, 0, &bigger).unwrap_err();
    assert!(
        err.to_string().contains("texture resource records"),
        "{err}"
    );
}

#[test]
fn table_type_is_send_and_debug() {
    fn assert_send<T: Send>() {}
    assert_send::<Table>();
    assert_send::<Variant>();
    assert_send::<Member>();
    let table = Table {
        members: Vec::new(),
        stream_offset: 0,
        compressed_size: 0,
        unpacked_size: 0,
        variant: Variant::SingleStream,
    };
    assert!(format!("{table:?}").contains("SingleStream"));
}
