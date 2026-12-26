//! Deathinitive OBPK member table parser, member extraction and safe export names.
//!
//! Adapted from Darkstractor by BOTProT800, MIT, upstream commit
//! 8012fe032ec5cf07823a4f2e63849b916f7d245d
//! (`formats/deathinitive_obp.py`, plus the resource helpers in `service.py`).

use crate::Result;
use flate2::{Decompress, FlushDecompress, Status};
use std::path::{Component, Path, PathBuf};

const MAX_GROUPS: usize = 100_000;
const MAX_FILES: usize = 10_000_000;
const INFLATE_CHUNK: usize = 64 * 1024;

/// The two payload layouts found in Deathinitive OBPK members.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Variant {
    /// One zlib stream holding every member back to back.
    SingleStream,
    /// One `[u32 usize][zlib]` chunk per member; the table holds chunk offsets.
    ChunkPerMember,
}

impl Variant {
    pub fn label(self) -> &'static str {
        match self {
            Variant::SingleStream => "single stream",
            Variant::ChunkPerMember => "chunk per member",
        }
    }
}

/// One entry of the member table. Offsets are relative to the carved OBPK bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    pub name: String,
    pub type_id: u32,
    /// Offset in the unpacked payload (the sum of the sizes of earlier members).
    pub offset: u64,
    pub size: u64,
    /// Absolute offset of this member's chunk in the carved bytes (chunked variant only).
    pub chunk_offset: Option<u64>,
}

/// Parsed Deathinitive OBPK directory. The payload itself stays compressed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Table {
    pub members: Vec<Member>,
    /// Offset of the zlib stream (single stream) or of the first chunk (chunk per member).
    pub stream_offset: u64,
    /// Compressed bytes from `stream_offset` to the end of the carved bytes.
    pub compressed_size: u64,
    pub unpacked_size: u64,
    pub variant: Variant,
}

fn read_u32(data: &[u8], at: usize) -> Result<u32> {
    let end = at.checked_add(4).ok_or("OBP: offset overflow")?;
    let bytes = data.get(at..end).ok_or("OBP: truncated field")?;
    let bytes: [u8; 4] = bytes.try_into().map_err(|_| "OBP: truncated field")?;
    Ok(u32::from_le_bytes(bytes))
}

fn read_u32_at(data: &[u8], pos: &mut usize) -> Result<u32> {
    let value = read_u32(data, *pos)?;
    *pos = pos.checked_add(4).ok_or("OBP: offset overflow")?;
    Ok(value)
}

fn normalize_label(raw: &str) -> String {
    let replaced = raw.replace('\\', "/");
    let parts: Vec<&str> = replaced
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect();
    if parts.is_empty() {
        "sin_nombre".to_string()
    } else {
        parts.join("/")
    }
}

/// Parse the member table without decompressing the payload.
///
/// The header anchors (end of the table, end of the name region, metadata size
/// and payload offset) drive the parse, as upstream does: name records have
/// variable length and map packages may omit them entirely.
pub fn parse(data: &[u8]) -> Result<Table> {
    let size = data.len();
    if data.get(..5) != Some(b"OBPK\0".as_slice()) {
        return Err("OBP: bad magic".into());
    }
    let mut header = [0u32; 6];
    for (index, value) in header.iter_mut().enumerate() {
        *value = read_u32(data, 5 + index * 4)?;
    }
    let variant_id = *data.get(29).ok_or("OBP: truncated variant")?;
    let table_offset = header[1] as usize;
    let table_size = header[2] as usize;
    let names_end = header[3] as usize;
    let metadata_size = header[4] as usize;
    let payload_offset = header[5] as usize;
    let metadata_end = names_end
        .checked_add(metadata_size)
        .ok_or("OBP: header offsets out of range")?;
    if !(0 < table_offset
        && table_offset < names_end
        && names_end <= metadata_end
        && metadata_end <= payload_offset
        && payload_offset < size)
    {
        return Err("OBP: header offsets out of range".into());
    }
    if names_end - table_offset != table_size {
        return Err("OBP: table size does not match its anchors".into());
    }

    let mut pos = table_offset;
    let group_count = read_u32_at(data, &mut pos)? as usize;
    let file_count = read_u32_at(data, &mut pos)? as usize;
    let hash_table_size = read_u32_at(data, &mut pos)? as usize;
    read_u32_at(data, &mut pos)?;
    if group_count > MAX_GROUPS || file_count > MAX_FILES {
        return Err("OBP: group or file count out of range".into());
    }
    if file_count == 0 {
        return Err("OBP: archive has no files".into());
    }
    if metadata_size < 4 * file_count {
        return Err("OBP: metadata block is too small for the size table".into());
    }
    pos = pos
        .checked_add(hash_table_size)
        .ok_or("OBP: hash table offset overflow")?;
    if pos > size {
        return Err("OBP: hash table out of range".into());
    }
    for _ in 0..4 {
        read_u32_at(data, &mut pos)?;
    }

    let mut type_ids = Vec::new();
    for _ in 0..group_count {
        let type_id = read_u32_at(data, &mut pos)?;
        let member_count = read_u32_at(data, &mut pos)? as usize;
        read_u32_at(data, &mut pos)?;
        read_u32_at(data, &mut pos)?;
        let end = pos
            .checked_add(member_count)
            .filter(|end| member_count <= file_count && *end <= names_end)
            .ok_or("OBP: group overruns the name table")?;
        pos = end;
        type_ids.extend(std::iter::repeat_n(type_id, member_count));
    }
    if type_ids.len() != file_count {
        return Err(format!(
            "OBP: groups list {} members, header says {file_count}",
            type_ids.len()
        )
        .into());
    }

    // Map packages usually store hashes only: the name region ends right where
    // the metadata begins. Missing names get a synthetic typed name.
    let mut names: Vec<String> = Vec::new();
    if pos.checked_add(5).is_some_and(|end| end <= names_end) {
        read_u32_at(data, &mut pos)?;
        data.get(pos).ok_or("OBP: truncated name table")?;
        pos += 1;
        while pos < names_end && names.len() < file_count {
            read_u32_at(data, &mut pos)?;
            read_u32_at(data, &mut pos)?;
            let length = read_u32_at(data, &mut pos)? as usize;
            let end = pos
                .checked_add(length)
                .filter(|end| *end <= names_end)
                .ok_or("OBP: name overruns the name table")?;
            names.push(String::from_utf8_lossy(&data[pos..end]).into_owned());
            pos = end;
        }
    }
    while names.len() < file_count {
        names.push(format!("archivo_{:05}", names.len()));
    }
    let labels: Vec<String> = names.iter().map(|name| normalize_label(name)).collect();

    let table_start = metadata_end
        .checked_sub(4 * file_count)
        .ok_or("OBP: metadata block is too small for the size table")?;
    let mut values = Vec::with_capacity(file_count);
    let mut cursor = table_start;
    for _ in 0..file_count {
        values.push(read_u32(data, cursor)?);
        cursor += 4;
    }

    match variant_id {
        0 => single_stream_table(data, labels, type_ids, values, payload_offset),
        1 => chunked_table(data, labels, type_ids, values, payload_offset),
        other => Err(format!("OBP: unsupported variant {other}").into()),
    }
}

fn single_stream_table(
    data: &[u8],
    names: Vec<String>,
    type_ids: Vec<u32>,
    sizes: Vec<u32>,
    payload_offset: usize,
) -> Result<Table> {
    let declared = read_u32(data, payload_offset)? as u64;
    let stream_offset = payload_offset
        .checked_add(4)
        .ok_or("OBP: payload offset overflow")?;
    let compressed_size = data
        .len()
        .checked_sub(stream_offset)
        .ok_or("OBP: payload starts past the end of the data")? as u64;
    if declared == 0 || compressed_size == 0 {
        return Err("OBP: empty payload".into());
    }
    let mut members = Vec::with_capacity(names.len());
    let mut offset = 0u64;
    for ((name, type_id), size) in names.into_iter().zip(type_ids).zip(sizes) {
        let size = size as u64;
        members.push(Member {
            name,
            type_id,
            offset,
            size,
            chunk_offset: None,
        });
        offset = offset
            .checked_add(size)
            .ok_or("OBP: unpacked size overflow")?;
    }
    if declared != offset {
        return Err(
            format!("OBP: members total {offset} bytes, payload declares {declared}").into(),
        );
    }
    Ok(Table {
        members,
        stream_offset: stream_offset as u64,
        compressed_size,
        unpacked_size: offset,
        variant: Variant::SingleStream,
    })
}

fn chunked_table(
    data: &[u8],
    names: Vec<String>,
    type_ids: Vec<u32>,
    offsets: Vec<u32>,
    payload_offset: usize,
) -> Result<Table> {
    let first = *offsets.first().ok_or("OBP: no chunks")? as usize;
    if first != payload_offset {
        return Err("OBP: first chunk does not start at the payload offset".into());
    }
    for pair in offsets.windows(2) {
        if pair[0] >= pair[1] {
            return Err("OBP: chunk offsets are not strictly increasing".into());
        }
    }
    let last = *offsets.last().ok_or("OBP: no chunks")? as usize;
    if last.checked_add(4).is_none_or(|end| end >= data.len()) {
        return Err("OBP: last chunk is truncated".into());
    }

    let mut members = Vec::with_capacity(names.len());
    let mut unpacked_offset = 0u64;
    for (index, ((name, type_id), chunk_offset)) in
        names.into_iter().zip(type_ids).zip(offsets).enumerate()
    {
        let chunk = chunk_offset as usize;
        let size = read_u32(data, chunk)? as u64;
        if size == 0 {
            return Err(format!("OBP: chunk {index} declares an empty member").into());
        }
        members.push(Member {
            name,
            type_id,
            offset: unpacked_offset,
            size,
            chunk_offset: Some(chunk_offset as u64),
        });
        unpacked_offset = unpacked_offset
            .checked_add(size)
            .ok_or("OBP: unpacked size overflow")?;
    }
    let compressed_size = data
        .len()
        .checked_sub(payload_offset)
        .ok_or("OBP: payload starts past the end of the data")? as u64;
    Ok(Table {
        members,
        stream_offset: payload_offset as u64,
        compressed_size,
        unpacked_size: unpacked_offset,
        variant: Variant::ChunkPerMember,
    })
}

/// Extract the requested member indices from the carved OBPK bytes.
///
/// The table must be the one parsed from `data`; a mismatch is rejected.
/// Indices are deduplicated and returned in ascending order. For the single
/// stream variant the payload is inflated once, up to the last requested
/// member, and only the requested slices are kept.
pub fn extract_members(
    data: &[u8],
    table: &Table,
    indices: &[usize],
) -> Result<Vec<(usize, Vec<u8>)>> {
    let parsed = parse(data)?;
    if &parsed != table {
        return Err("OBP: table does not match the supplied bytes".into());
    }
    let mut wanted: Vec<usize> = indices.to_vec();
    wanted.sort_unstable();
    wanted.dedup();
    for &index in &wanted {
        if index >= table.members.len() {
            return Err(format!(
                "OBP: member index {index} out of range ({} members)",
                table.members.len()
            )
            .into());
        }
    }
    if wanted.is_empty() {
        return Ok(Vec::new());
    }
    match table.variant {
        Variant::SingleStream => extract_single_stream(data, table, &wanted),
        Variant::ChunkPerMember => extract_chunked(data, table, &wanted),
    }
}

/// Extract one member. See [`extract_members`].
pub fn extract_member(data: &[u8], table: &Table, index: usize) -> Result<Vec<u8>> {
    match extract_members(data, table, &[index])?.pop() {
        Some((_, bytes)) => Ok(bytes),
        None => Err("OBP: member was not extracted".into()),
    }
}

fn extract_single_stream(
    data: &[u8],
    table: &Table,
    wanted: &[usize],
) -> Result<Vec<(usize, Vec<u8>)>> {
    let stream_start = usize::try_from(table.stream_offset)
        .map_err(|_| "OBP: stream offset does not fit in memory")?;
    let compressed = usize::try_from(table.compressed_size)
        .map_err(|_| "OBP: compressed size does not fit in memory")?;
    let stream_end = stream_start
        .checked_add(compressed)
        .ok_or("OBP: stream range overflow")?;
    let input = data
        .get(stream_start..stream_end)
        .ok_or("OBP: stream lies outside the carved bytes")?;

    let mut ranges = Vec::with_capacity(wanted.len());
    let mut last_end = 0u64;
    for &index in wanted {
        let member = &table.members[index];
        let end = member
            .offset
            .checked_add(member.size)
            .ok_or("OBP: member range overflow")?;
        if end > table.unpacked_size {
            return Err(format!("OBP: member {index} extends past the payload").into());
        }
        ranges.push((member.offset, end));
        last_end = last_end.max(end);
    }

    let mut outputs: Vec<Vec<u8>> = wanted.iter().map(|_| Vec::new()).collect();
    if last_end == 0 {
        return Ok(wanted.iter().copied().zip(outputs).collect());
    }
    // Only when the last requested byte is the end of the payload can the whole
    // stream be validated. Earlier requests stop as soon as they are complete.
    let check_end = last_end == table.unpacked_size;

    let mut decompressor = Decompress::new(true);
    let mut buffer = vec![0u8; INFLATE_CHUNK];
    let mut consumed = 0usize;
    let mut produced_total = 0u64;
    let mut stream_end_seen = false;
    loop {
        if produced_total >= last_end && (!check_end || stream_end_seen) {
            break;
        }
        if stream_end_seen {
            break;
        }
        let before_in = decompressor.total_in() as usize;
        let before_out = decompressor.total_out();
        let status = decompressor.decompress(
            input.get(consumed..).unwrap_or(&[]),
            &mut buffer,
            FlushDecompress::None,
        )?;
        let produced = (decompressor.total_out() - before_out) as usize;
        if produced > 0 {
            let block_start = produced_total;
            let block = &buffer[..produced];
            for (output, &(start, end)) in outputs.iter_mut().zip(&ranges) {
                let low = block_start.max(start);
                let high = block_start.saturating_add(produced as u64).min(end);
                if high > low {
                    output.extend_from_slice(
                        &block[(low - block_start) as usize..(high - block_start) as usize],
                    );
                }
            }
            produced_total = produced_total
                .checked_add(produced as u64)
                .ok_or("OBP: unpacked size overflow")?;
            if produced_total > table.unpacked_size {
                return Err("OBP: payload is larger than the declared unpacked size".into());
            }
        }
        consumed = decompressor.total_in() as usize;
        if status == Status::StreamEnd {
            stream_end_seen = true;
        } else if produced == 0 && consumed == before_in {
            return Err("OBP: zlib stream ended before the requested members".into());
        }
    }

    for (output, &index) in outputs.iter().zip(wanted) {
        let member = &table.members[index];
        if output.len() as u64 != member.size {
            return Err(format!(
                "OBP: member {} expected {} bytes, got {}",
                member.name,
                member.size,
                output.len()
            )
            .into());
        }
    }
    Ok(wanted.iter().copied().zip(outputs).collect())
}

fn extract_chunked(data: &[u8], table: &Table, wanted: &[usize]) -> Result<Vec<(usize, Vec<u8>)>> {
    let mut results = Vec::with_capacity(wanted.len());
    for &index in wanted {
        let member = &table.members[index];
        let chunk_offset = member
            .chunk_offset
            .ok_or_else(|| format!("OBP: member {} has no chunk offset", member.name))?;
        let chunk = usize::try_from(chunk_offset)
            .map_err(|_| "OBP: chunk offset does not fit in memory")?;
        let declared = read_u32(data, chunk)? as u64;
        if declared != member.size {
            return Err(format!(
                "OBP: member {} chunk declares {declared} bytes, table says {}",
                member.name, member.size
            )
            .into());
        }
        let input_start = chunk.checked_add(4).ok_or("OBP: chunk offset overflow")?;
        let input_end = match table.members.get(index + 1) {
            Some(next) => {
                let next_offset = next
                    .chunk_offset
                    .ok_or("OBP: the following member has no chunk offset")?;
                usize::try_from(next_offset)
                    .map_err(|_| "OBP: chunk offset does not fit in memory")?
            }
            None => data.len(),
        };
        if input_end > data.len() || input_start > input_end {
            return Err(format!("OBP: chunk of member {} is out of range", member.name).into());
        }
        let bytes = inflate_exact(&data[input_start..input_end], member.size)?;
        results.push((index, bytes));
    }
    Ok(results)
}

/// Inflate one chunk, growing the output only with bytes the stream really yields.
fn inflate_exact(input: &[u8], expected: u64) -> Result<Vec<u8>> {
    let mut decompressor = Decompress::new(true);
    let mut output = Vec::new();
    let mut buffer = vec![0u8; INFLATE_CHUNK];
    let mut consumed = 0usize;
    loop {
        let before_in = decompressor.total_in() as usize;
        let before_out = decompressor.total_out();
        let status = decompressor.decompress(
            input.get(consumed..).unwrap_or(&[]),
            &mut buffer,
            FlushDecompress::None,
        )?;
        let produced = (decompressor.total_out() - before_out) as usize;
        if produced > 0 {
            if decompressor.total_out() > expected {
                return Err(
                    format!("OBP: chunk decompresses past its declared {expected} bytes").into(),
                );
            }
            output.extend_from_slice(&buffer[..produced]);
        }
        consumed = decompressor.total_in() as usize;
        if status == Status::StreamEnd {
            if decompressor.total_out() != expected || output.len() as u64 != expected {
                return Err(format!(
                    "OBP: chunk declared {expected} bytes but decompressed to {}",
                    output.len()
                )
                .into());
            }
            return Ok(output);
        }
        if produced == 0 && consumed == before_in {
            return Err(format!(
                "OBP: chunk ended after {} of {expected} bytes",
                output.len()
            )
            .into());
        }
    }
}

/// Export extension (with the dot) for a member type id. Unknown types use `.bin`.
pub fn extension(type_id: u32) -> &'static str {
    match type_id {
        0 => ".bod",
        1 => ".o3d",
        2 => ".2",
        3 => ".3",
        4 => ".4",
        5 => ".bmat",
        6 => ".dds",
        7 => ".tfnt",
        8 => ".anm",
        9 => ".bnk",
        11 => ".smf",
        12 => ".gfx",
        15 => ".sam",
        20 => ".loc",
        _ => ".bin",
    }
}

/// Member name with the type extension appended when it does not already end in it.
pub fn member_file_name(member: &Member) -> String {
    let extension = extension(member.type_id);
    if member.name.to_lowercase().ends_with(extension) {
        member.name.clone()
    } else {
        format!("{}{extension}", member.name)
    }
}

fn reserved_device_name(stem: &str) -> bool {
    matches!(stem, "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && matches!(stem.as_bytes()[3], b'1'..=b'9'))
}

fn sanitize_component(raw: &str) -> String {
    let mut cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = cleaned.trim_end_matches([' ', '.']).to_string();
    cleaned = trimmed;
    if cleaned.is_empty() {
        cleaned.push_str("sin_nombre");
    }
    let stem = cleaned.split('.').next().unwrap_or("").to_ascii_uppercase();
    if reserved_device_name(&stem) {
        cleaned.insert(0, '_');
    }
    cleaned
}

/// Turn a member name into a path relative to the export folder.
///
/// Roots (leading `/` or `\`, drive prefixes, `\\?\` prefixes) are stripped,
/// `..` components are rejected, and every component is scrubbed of characters
/// Windows cannot store, trailing dots/spaces and reserved device names.
pub fn safe_relative_path(name: &str) -> Result<PathBuf> {
    let normalized = name.replace('\\', "/");
    let mut rest = normalized.as_str();
    for prefix in ["//?/", "//./"] {
        if let Some(stripped) = rest.strip_prefix(prefix) {
            rest = stripped;
            break;
        }
    }
    let bytes = rest.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        rest = &rest[2..];
    }

    let mut relative = PathBuf::new();
    for raw in rest.split('/') {
        if raw.is_empty() || raw == "." {
            continue;
        }
        if raw == ".." {
            return Err(format!("unsafe export path {name:?}: parent directory traversal").into());
        }
        relative.push(sanitize_component(raw));
    }
    if relative.as_os_str().is_empty() {
        return Err(format!("unsafe export path {name:?}: empty").into());
    }
    if !relative
        .components()
        .all(|component| matches!(component, Component::Normal(_)))
    {
        return Err(format!("unsafe export path {name:?}").into());
    }
    Ok(relative)
}

fn is_relative_normal(relative: &Path) -> bool {
    let mut any = false;
    for component in relative.components() {
        match component {
            Component::Normal(_) => any = true,
            _ => return false,
        }
    }
    any
}

fn path_taken(path: &Path) -> bool {
    // symlink_metadata also notices dangling symlinks that create_new would refuse.
    std::fs::symlink_metadata(path).is_ok()
}

/// Pick `root / relative`, or `name (2).ext`, `name (3).ext`, ... when taken.
///
/// `relative` must already be a safe relative path. The returned path is not
/// reserved: open it with `create_new(true)` (and retry on `AlreadyExists`) to
/// guarantee no overwrite under a race.
pub fn unique_destination(root: &Path, relative: &Path) -> Result<PathBuf> {
    if relative.is_absolute() || !is_relative_normal(relative) {
        return Err("OBP: export destination must be a safe relative path".into());
    }
    let candidate = root.join(relative);
    if !path_taken(&candidate) {
        return Ok(candidate);
    }
    let parent = relative.parent().unwrap_or_else(|| Path::new(""));
    let file_name = relative
        .file_name()
        .ok_or("OBP: export path has no file name")?
        .to_string_lossy();
    let (stem, suffix) = match file_name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => (stem, format!(".{extension}")),
        _ => (file_name.as_ref(), String::new()),
    };
    for number in 2..=100_000u32 {
        let candidate = root.join(parent).join(format!("{stem} ({number}){suffix}"));
        if !path_taken(&candidate) {
            return Ok(candidate);
        }
    }
    Err("OBP: exhausted collision suffixes for the export name".into())
}

/// Collision-free destination for a member's typed, sanitized export name.
pub fn export_destination(root: &Path, member: &Member) -> Result<PathBuf> {
    let relative = safe_relative_path(&member_file_name(member))?;
    unique_destination(root, &relative)
}
