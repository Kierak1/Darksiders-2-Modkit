//! Inspect and replace pixels in existing DDS slots, then rebuild the
//! containing OBPK asset. Material/resource-directory edits are out of scope.

use crate::pack::{dds, manifest, obp_table, obpk, texbake, upak};
use crate::{Error, Result};
use std::fmt;
use std::path::{Path, PathBuf};

/// Metadata for one DDS blob found in a decompressed OBPK payload.
#[derive(Debug, Clone)]
pub struct TextureSlot {
    pub index: usize,
    pub offset: usize,
    pub len: usize,
    pub width: usize,
    pub height: usize,
    pub format: String,
    pub can_replace: bool,
    /// Why baking into this slot is refused; `None` means DXT1/DXT5 is bakeable.
    pub reason: Option<String>,
}

impl TextureSlot {
    pub fn dds<'a>(&self, payload: &'a [u8]) -> Result<&'a [u8]> {
        let end = self
            .offset
            .checked_add(self.len)
            .ok_or("texture slot range overflow")?;
        let bytes = payload
            .get(self.offset..end)
            .ok_or_else(|| format!("texture slot {} is outside the payload", self.index))?;
        if bytes.len() < 4 || &bytes[..4] != b"DDS " {
            return Err(format!("texture slot {} is stale; rescan the asset", self.index).into());
        }
        Ok(bytes)
    }
}

fn u32_le(bytes: &[u8], at: usize) -> Option<u32> {
    bytes
        .get(at..at + 4)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
}

fn fourcc_label(bytes: &[u8]) -> String {
    let label = String::from_utf8_lossy(bytes);
    let label = label.trim_end_matches('\0');
    if !label.is_empty() && label.chars().all(|c| c.is_ascii_graphic() || c == ' ') {
        label.to_string()
    } else {
        "?".into()
    }
}

fn format_name(dds: &[u8]) -> String {
    let flags = u32_le(dds, 80).unwrap_or(0);
    let fourcc = dds.get(84..88).unwrap_or(&[]);
    if flags & 0x4 != 0 {
        if fourcc == b"DX10" {
            return u32_le(dds, 128)
                .map(|dxgi| format!("DX10(dxgi {dxgi})"))
                .unwrap_or_else(|| "DX10".into());
        }
        return fourcc_label(fourcc);
    }
    let bpp = dds.get(88).copied().unwrap_or(0);
    if bpp > 0 {
        format!("uncompressed {bpp}-bit")
    } else {
        "uncompressed".into()
    }
}

/// List DDS blobs without copying pixel data. Offsets/lengths are byte ranges
/// inside the decompressed payload; `can_replace` is decided by `texbake`.
pub fn inspect_payload(payload: &[u8]) -> Vec<TextureSlot> {
    let offsets = dds::find_textures(payload);
    offsets
        .iter()
        .enumerate()
        .filter_map(|(index, &offset)| {
            if payload.len().saturating_sub(offset) < 128 {
                return None;
            }
            let next = offsets.get(index + 1).copied().unwrap_or(payload.len());
            let calc = dds::dds_size_at(payload, offset) as usize;
            let size_ok = calc >= 128 && calc <= next.saturating_sub(offset);
            let len = if size_ok { calc } else { next - offset };
            let bytes = payload.get(offset..offset + len)?;
            let width = u32_le(bytes, 16).unwrap_or(0) as usize;
            let height = u32_le(bytes, 12).unwrap_or(0) as usize;
            let mut reason = if size_ok {
                None
            } else {
                Some("invalid or truncated DDS size".to_string())
            };
            if reason.is_none() {
                if let Err(e) = texbake::target_format(bytes) {
                    reason = Some(e.to_string());
                }
            }
            Some(TextureSlot {
                index,
                offset,
                len,
                width,
                height,
                format: format_name(bytes),
                can_replace: reason.is_none(),
                reason,
            })
        })
        .collect()
}

/// Decode a slot to RGBA8 for previewing. Only DXT1/DXT3/DXT5 are supported.
pub fn preview_rgba(payload: &[u8], slot: &TextureSlot) -> Result<(usize, usize, Vec<u8>)> {
    let (w, h, pixels) = dds::decode(slot.dds(payload)?)?;
    let mut rgba = Vec::with_capacity(pixels.len() * 4);
    for px in pixels {
        rgba.extend_from_slice(&px);
    }
    Ok((w, h, rgba))
}

/// Write one stock DDS blob to `path` (currently loaded payload bytes).
pub fn export_dds(payload: &[u8], slot: &TextureSlot, path: &Path) -> Result<usize> {
    let bytes = slot.dds(payload)?;
    std::fs::write(path, bytes)?;
    Ok(bytes.len())
}

fn hinted_format(hint: Option<&str>) -> Option<image::ImageFormat> {
    match hint?.trim_start_matches('.').to_ascii_lowercase().as_str() {
        "png" => Some(image::ImageFormat::Png),
        "jpg" | "jpeg" => Some(image::ImageFormat::Jpeg),
        "tga" => Some(image::ImageFormat::Tga),
        "bmp" => Some(image::ImageFormat::Bmp),
        _ => None,
    }
}

fn image_format_supported(format: image::ImageFormat) -> bool {
    matches!(
        format,
        image::ImageFormat::Png
            | image::ImageFormat::Jpeg
            | image::ImageFormat::Tga
            | image::ImageFormat::Bmp
    )
}

fn resize_and_bake(
    stock: &[u8],
    raw: Vec<u8>,
    sw: usize,
    sh: usize,
    tw: usize,
    th: usize,
) -> Result<Vec<u8>> {
    let src = image::RgbaImage::from_raw(sw as u32, sh as u32, raw)
        .ok_or("decoded image dimensions do not match its pixels")?;
    let resized = if (sw, sh) == (tw, th) {
        src
    } else {
        image::imageops::resize(
            &src,
            tw as u32,
            th as u32,
            image::imageops::FilterType::Lanczos3,
        )
    };
    texbake::bake(resized.as_raw(), stock, None)
}

fn decode_image(input: &[u8], hint: Option<&str>) -> Result<(usize, usize, Vec<u8>)> {
    let format = match image::guess_format(input) {
        Ok(format) if image_format_supported(format) => format,
        Ok(format) => {
            return Err(format!(
                "unsupported image format {format:?} (expected PNG/JPEG/TGA/BMP or DDS)"
            )
            .into())
        }
        Err(_) => hinted_format(hint)
            .ok_or("unrecognized image (expected PNG/JPEG/TGA/BMP or a DDS file)")?,
    };
    let img = image::load_from_memory_with_format(input, format)
        .map_err(|e| Error::Msg(format!("decode image: {e}")))?;
    let rgba = img.to_rgba8();
    Ok((
        rgba.width() as usize,
        rgba.height() as usize,
        rgba.into_raw(),
    ))
}

/// Decode an in-memory user image and bake it into `stock`'s dimensions/format.
/// DDS input is converted at full size (mip 0, no preview subsampling) through
/// the preview decoder; other formats use PNG/JPEG/TGA/BMP decoding. The
/// optional hint is used for TGA (no magic). Only the target is DXT1/DXT5.
pub fn bake_image_bytes(stock: &[u8], input: &[u8], hint: Option<&str>) -> Result<Vec<u8>> {
    texbake::target_format(stock)?;
    let (tw, th) = texbake::target_dimensions(stock)?;
    if input.starts_with(b"DDS ") {
        // A full-detail preview conversion: no mip/subsampling is allowed to
        // leak into the baked texture. Preview-only target formats stay
        // rejected by texbake; only the input conversion is broader.
        let source = dds::preview(input, usize::MAX)?;
        let rgba = source.rgba(dds::PreviewMode::Color)?;
        return resize_and_bake(stock, rgba, source.width, source.height, tw, th);
    }
    let (sw, sh, rgba) = decode_image(input, hint)?;
    resize_and_bake(stock, rgba, sw, sh, tw, th)
}

/// Read a user image from disk and bake it into the stock target DDS.
pub fn bake_image(stock: &[u8], path: &Path) -> Result<Vec<u8>> {
    texbake::target_format(stock)?;
    let input = std::fs::read(path)?;
    let hint = path.extension().and_then(|e| e.to_str());
    bake_image_bytes(stock, &input, hint)
}

fn same_slot_shape(stock: &[u8], baked: &[u8]) -> Result<()> {
    let stock_format = texbake::target_format(stock)?;
    let baked_format = texbake::target_format(baked)
        .map_err(|e| format!("replacement is not a bakeable DDS: {e}"))?;
    if stock_format != baked_format {
        return Err(format!(
            "replacement format {baked_format} does not match target {stock_format}"
        )
        .into());
    }
    if texbake::target_dimensions(stock)? != texbake::target_dimensions(baked)? {
        return Err("replacement dimensions do not match the target texture".into());
    }
    Ok(())
}

/// Replace one DDS slot with already-baked bytes. The payload length is
/// invariant and only the target DDS byte range changes.
pub fn inject_baked(payload: &[u8], index: usize, baked: &[u8]) -> Result<Vec<u8>> {
    let slots = inspect_payload(payload);
    let slot = slots
        .get(index)
        .ok_or_else(|| format!("texture slot {index} out of range ({} found)", slots.len()))?;
    if !slot.can_replace {
        return Err(format!(
            "slot {index} cannot be baked: {}",
            slot.reason.as_deref().unwrap_or("unsupported target")
        )
        .into());
    }
    inject_baked_in_place(payload.to_vec(), slot, baked)
}

fn inject_baked_in_place(mut out: Vec<u8>, slot: &TextureSlot, baked: &[u8]) -> Result<Vec<u8>> {
    let stock = slot.dds(&out)?;
    if baked.len() != stock.len() {
        return Err(format!(
            "replacement DDS length {} does not match stock slot length {}",
            baked.len(),
            stock.len()
        )
        .into());
    }
    same_slot_shape(stock, baked)?;
    if baked == stock {
        return Err("replacement is identical to the current DDS; nothing written".into());
    }
    out[slot.offset..slot.offset + slot.len].copy_from_slice(baked);
    Ok(out)
}

fn decode_obpk_payload(stock: &[u8]) -> Result<(bool, Vec<u8>)> {
    // A plain OBPK starts with the same [u32 usize][zlib] shape as one chunk,
    // and arbitrary zlib bytes can make scan_chunks fail. Only a clean walk
    // with multiple chunks needs chunk-aware repacking; everything else uses
    // the plain decoder/repacker.
    if let Ok(chunks) = obpk::scan_chunks(stock) {
        if chunks.len() > 1 {
            return Ok((true, obpk::unchunk(stock)?));
        }
    }
    let (_, payload) =
        obpk::decompress(stock).map_err(|e| format!("OBPK payload decode failed: {e}"))?;
    Ok((false, payload))
}

fn validated_slot<'a>(
    slots: &'a [TextureSlot],
    payload: &[u8],
    slot_index: usize,
    baked: &[u8],
) -> Result<&'a TextureSlot> {
    let slot = slots.get(slot_index).ok_or_else(|| {
        format!(
            "texture slot {slot_index} out of range ({} found)",
            slots.len()
        )
    })?;
    if !slot.can_replace {
        return Err(format!(
            "slot {slot_index} cannot be replaced: {}",
            slot.reason.as_deref().unwrap_or("unsupported target")
        )
        .into());
    }
    let stock = slot.dds(payload)?;
    let stock_format = texbake::target_format(stock)?;
    let baked_format = texbake::target_format(baked)
        .map_err(|e| format!("replacement is not a bakeable DDS: {e}"))?;
    if stock_format != baked_format {
        return Err(format!(
            "replacement format {baked_format} does not match target {stock_format}"
        )
        .into());
    }
    let (width, height) = texbake::target_dimensions(baked)?;
    if !width.is_power_of_two() || !height.is_power_of_two() {
        return Err("replacement dimensions must be powers of two".into());
    }
    if dds::dds_size_at(baked, 0) as usize != baked.len() {
        return Err("replacement DDS length does not match its header/mip layout".into());
    }
    Ok(slot)
}

fn u16_at(data: &[u8], at: usize) -> Option<u16> {
    data.get(at..at + 2)
        .map(|b| u16::from_le_bytes(b.try_into().unwrap()))
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    data.get(at..at + 4)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
}

fn mip_count(width: usize, height: usize) -> usize {
    (usize::BITS - width.max(height).leading_zeros()) as usize
}

/// The OBPK metadata blob ends with one 15-byte resource record per texture:
/// `[u16 id][u16 64KB pages][u32 7][u8 flags][u8 mips][u8 kind][u16 w][u16 h]`.
/// The engine sizes and decodes textures from this record, so a resized DDS
/// must carry the new width, height, mip count and page count here too. The
/// record array is located by matching the stock DDS dimensions in slot order
/// and is refused if its stock fields do not agree with the stock DDS header.
fn patch_texture_descriptors(
    carved: &[u8],
    slots: &[TextureSlot],
    replacements: &[(usize, &[u8])],
) -> Result<Vec<u8>> {
    let table = obp_table::parse(carved)?;
    let member_count = table.members.len();
    let names_end = u32_at(carved, 17).ok_or("OBP: truncated header")? as usize;
    let metadata_size = u32_at(carved, 21).ok_or("OBP: truncated header")? as usize;
    let values_start = names_end
        .checked_add(metadata_size)
        .and_then(|end| end.checked_sub(4 * member_count))
        .filter(|&end| end >= names_end && end <= carved.len())
        .ok_or("OBP: texture records lie outside the metadata block")?;
    let textures = slots.len();
    let span = 15 * textures;
    let start = (span > 0 && values_start - names_end >= span)
        .then(|| {
            (names_end..=values_start - span).rev().find(|&s| {
                (0..textures).all(|i| {
                    u16_at(carved, s + 15 * i + 11) == Some(slots[i].width as u16)
                        && u16_at(carved, s + 15 * i + 13) == Some(slots[i].height as u16)
                })
            })
        })
        .flatten()
        .ok_or("OBP: no texture resource records match the stock DDS dimensions")?;
    let mut patched = carved.to_vec();
    for &(slot_index, baked) in replacements {
        let slot = &slots[slot_index];
        let (width, height) = texbake::target_dimensions(baked)?;
        if (width, height) == (slot.width, slot.height) {
            continue;
        }
        let record = start + 15 * slot_index;
        let stock_mips = mip_count(slot.width, slot.height);
        let stock_pages = ((slot.len - 128) / 65536) as u16;
        let same_shape = u32_at(carved, record + 4) == Some(7)
            && u16_at(carved, record + 2) == Some(stock_pages)
            && carved.get(record + 9).copied() == Some(stock_mips as u8)
            && carved.get(record + 10).copied() == Some(1);
        if !same_shape {
            return Err(format!(
                "texture resource record for slot {slot_index} has an unexpected shape; refusing to resize"
            )
            .into());
        }
        let pages = ((baked.len() - 128) / 65536) as u16;
        let mips = mip_count(width, height) as u8;
        patched[record + 2..record + 4].copy_from_slice(&pages.to_le_bytes());
        patched[record + 9] = mips;
        patched[record + 11..record + 13].copy_from_slice(&(width as u16).to_le_bytes());
        patched[record + 13..record + 15].copy_from_slice(&(height as u16).to_le_bytes());
    }
    Ok(patched)
}

/// Replace one or more DDS slots in a decoded OBPK with already-encoded DDS
/// images of the same format at any power-of-two size up to 8192. Every
/// enclosing OBPK member is resized, the archive is rebuilt, and each affected
/// member is decoded back and compared with the expected payload bytes.
pub fn rebuild_obpk_with_textures(
    carved: &[u8],
    payload: &[u8],
    replacements: &[(usize, &[u8])],
) -> Result<Vec<u8>> {
    if replacements.is_empty() {
        return Err("no texture replacements given".into());
    }
    let slots = inspect_payload(payload);
    let table = obp_table::parse(carved)?;
    let mut seen = std::collections::HashSet::new();
    let mut planned = Vec::with_capacity(replacements.len());
    for &(slot_index, baked) in replacements {
        if !seen.insert(slot_index) {
            return Err(format!("texture slot {slot_index} is listed twice").into());
        }
        let slot = validated_slot(&slots, payload, slot_index, baked)?;
        planned.push((slot, baked));
    }

    // Splice from the highest offset down so the earlier offsets stay valid.
    planned.sort_by_key(|(slot, _)| std::cmp::Reverse(slot.offset));
    let mut new_payload = payload.to_vec();
    let mut deltas: std::collections::BTreeMap<usize, isize> = std::collections::BTreeMap::new();
    for (slot, baked) in &planned {
        let slot_start = slot.offset as u64;
        let slot_end = slot_start + slot.len as u64;
        let member_index = table
            .members
            .iter()
            .position(|m| slot_start >= m.offset && slot_end <= m.offset + m.size)
            .ok_or("texture slot is not inside any OBPK member")?;
        let delta = isize::try_from(baked.len())
            .ok()
            .and_then(|n| n.checked_sub(slot.len as isize))
            .ok_or("texture replacement size out of range")?;
        let entry = deltas.entry(member_index).or_insert(0);
        *entry = entry
            .checked_add(delta)
            .ok_or("OBP: member size overflow")?;
        new_payload.splice(slot.offset..slot.offset + slot.len, baked.iter().copied());
    }
    let new_sizes: Vec<usize> = table
        .members
        .iter()
        .enumerate()
        .map(|(index, member)| {
            let size = member.size as isize + deltas.get(&index).copied().unwrap_or(0);
            usize::try_from(size).map_err(|_| "OBP: member size overflow".into())
        })
        .collect::<Result<Vec<_>>>()?;
    let overrides: Vec<(usize, usize)> = deltas.keys().map(|&i| (i, new_sizes[i])).collect();
    let patched = patch_texture_descriptors(carved, &slots, replacements)?;
    let rebuilt = obpk::repack_resized(&patched, &new_payload, &overrides)?;

    let back = obp_table::parse(&rebuilt)?;
    let mut new_offset = 0usize;
    let mut offsets = Vec::with_capacity(back.members.len());
    for member in &back.members {
        offsets.push(new_offset);
        new_offset = new_offset
            .checked_add(member.size as usize)
            .ok_or("rebuilt OBPK payload size overflow")?;
    }
    if new_offset != new_payload.len() {
        return Err("rebuilt OBPK payload length does not match the replacement".into());
    }
    for &member_index in deltas.keys() {
        let member = back
            .members
            .get(member_index)
            .ok_or("rebuilt OBPK is missing a resized member")?;
        if member.size != new_sizes[member_index] as u64 {
            return Err("rebuilt OBPK member size does not match the replacement".into());
        }
        let start = offsets[member_index];
        let expected = new_payload
            .get(start..start + member.size as usize)
            .ok_or("rebuilt member range is out of range")?;
        let actual = obp_table::extract_member(&rebuilt, &back, member_index)?;
        if actual != expected {
            return Err("rebuilt OBPK does not decode back to the replacement textures".into());
        }
    }
    Ok(rebuilt)
}

/// Single-slot form of [`rebuild_obpk_with_textures`].
pub fn rebuild_obpk_with_texture(
    carved: &[u8],
    payload: &[u8],
    slot_index: usize,
    baked: &[u8],
) -> Result<Vec<u8>> {
    rebuild_obpk_with_textures(carved, payload, &[(slot_index, baked)])
}

/// Carve one manifest asset, replace one or more slots with DDS images of any
/// size and return the rebuilt OBPK bytes (nothing is written to the game).
pub fn rebuild_asset_with_textures(
    media_dir: &Path,
    asset: &str,
    replacements: &[(usize, &[u8])],
) -> Result<Vec<u8>> {
    let manifest_bytes = std::fs::read(media_dir.join("manifest.bin"))?;
    let m = manifest::parse(&manifest_bytes)?;
    let entry = m
        .find(asset)
        .ok_or_else(|| format!("asset not found in manifest: {asset}"))?;
    let carved = upak::carve(media_dir, &m, entry)?;
    let (_, payload) = decode_obpk_payload(&carved)?;
    rebuild_obpk_with_textures(&carved, &payload, replacements)
}

/// Single-slot form of [`rebuild_asset_with_textures`].
pub fn rebuild_asset_with_texture(
    media_dir: &Path,
    asset: &str,
    slot_index: usize,
    baked: &[u8],
) -> Result<Vec<u8>> {
    rebuild_asset_with_textures(media_dir, asset, &[(slot_index, baked)])
}

/// Carve one manifest asset and decode its OBPK payload for read-only inspection.
pub fn read_asset_payload(media_dir: &Path, asset: &str) -> Result<Vec<u8>> {
    let manifest_bytes = std::fs::read(media_dir.join("manifest.bin"))?;
    let m = manifest::parse(&manifest_bytes)?;
    let entry = m
        .find(asset)
        .ok_or_else(|| format!("asset not found in manifest: {asset}"))?;
    let carved = upak::carve(media_dir, &m, entry)?;
    Ok(decode_obpk_payload(&carved)?.1)
}

/// Details of a completed texture replacement and outer upak write.
#[derive(Debug)]
pub struct TextureApplyReport {
    pub asset: String,
    pub slot: usize,
    pub format: String,
    pub payload_bytes: usize,
    pub rebuilt_obpk_bytes: usize,
    pub package: String,
    pub old_asset_bytes: u64,
    pub new_asset_bytes: u64,
    pub shifted_entries: usize,
    pub backup_pak: PathBuf,
    pub backup_manifest: Option<PathBuf>,
    pub in_place: bool,
}

/// Successful apply result; payload/slots stay same-length and are ready for
/// an immediate preview refresh without rescanning the outer archive.
pub struct AppliedTexture {
    pub report: TextureApplyReport,
    pub payload: Vec<u8>,
    pub slots: Vec<TextureSlot>,
}

impl fmt::Debug for AppliedTexture {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppliedTexture")
            .field("report", &self.report)
            .field("payload_bytes", &self.payload.len())
            .field("slots", &self.slots.len())
            .finish()
    }
}

/// Bake a user image into an existing DDS slot, rebuild the OBPK, verify it by
/// decoding back, then write the asset through the resize-safe upak pipeline.
pub fn apply_texture_image_with_progress(
    media_dir: &Path,
    asset: &str,
    slot_index: usize,
    image_path: &Path,
    progress: &mut dyn FnMut(&str, u64, u64),
) -> Result<AppliedTexture> {
    let manifest_bytes = std::fs::read(media_dir.join("manifest.bin"))?;
    let m = manifest::parse(&manifest_bytes)?;
    let entry_index = m
        .find_index(asset)
        .ok_or_else(|| format!("asset not found in manifest: {asset}"))?;
    if m.files[entry_index].pkg_idx == 0xFF {
        return Err("cannot write to a reference-only asset".into());
    }
    let carved = upak::carve(media_dir, &m, &m.files[entry_index])?;
    let (chunked, payload) = decode_obpk_payload(&carved)?;
    let slots = inspect_payload(&payload);
    let slot = slots.get(slot_index).ok_or_else(|| {
        format!(
            "texture slot {slot_index} out of range for {asset} ({} found)",
            slots.len()
        )
    })?;
    if !slot.can_replace {
        return Err(format!(
            "slot {slot_index} cannot be baked: {}",
            slot.reason.as_deref().unwrap_or("unsupported target")
        )
        .into());
    }
    let stock_dds = slot.dds(&payload)?;
    let baked = bake_image(stock_dds, image_path)?;
    let original_payload_len = payload.len();
    let new_payload = inject_baked_in_place(payload, slot, &baked)?;
    if new_payload.len() != original_payload_len {
        return Err("texture payload length changed; refusing to write".into());
    }

    // shortcut: chunked edits hold the full decompressed OBPK in memory;
    // stream per-chunk edits if multi-gigabyte texture packs become routine.
    let rebuilt = if chunked {
        let report = obpk::repack_chunks(&carved, &new_payload, true).map_err(|e| {
            format!("chunked OBPK exact repack failed for {asset}; nothing written: {e}")
        })?;
        if report.payload_bytes != new_payload.len() {
            return Err(format!(
                "chunked OBPK payload mismatch ({} consumed, {} expected); nothing written",
                report.payload_bytes,
                new_payload.len()
            )
            .into());
        }
        report.data
    } else {
        let header = obpk::header(&carved)?;
        obpk::compress(&header, &new_payload)?
    };
    if chunked {
        let (_, verified_bytes) = obpk::verify_chunks(&rebuilt, &new_payload)
            .map_err(|e| format!("rebuilt OBPK verification failed; nothing written: {e}"))?;
        if verified_bytes as usize != new_payload.len() {
            return Err(
                "rebuilt chunked OBPK has a different payload length; nothing written".into(),
            );
        }
    } else {
        let (_, decoded) = obpk::decompress(&rebuilt)
            .map_err(|e| format!("rebuilt OBPK verification failed; nothing written: {e}"))?;
        if decoded != new_payload {
            return Err(
                "rebuilt OBPK decoded back to different pixels/payload; nothing written".into(),
            );
        }
    }

    let rebuilt_len = rebuilt.len();
    let mut manifest_mut = manifest_bytes;
    let results = upak::replace_assets_with_progress(
        media_dir,
        &m,
        &mut manifest_mut,
        &[(entry_index, rebuilt)],
        progress,
    )?;
    let written = results
        .into_iter()
        .next()
        .ok_or("no upak package was rewritten")?;
    let (_, old_asset_bytes, new_asset_bytes) = written
        .replaced
        .first()
        .ok_or("upak reported no replaced asset")?;
    let (old_asset_bytes, new_asset_bytes) = (*old_asset_bytes, *new_asset_bytes);
    let report = TextureApplyReport {
        asset: asset.to_string(),
        slot: slot_index,
        format: slot.format.clone(),
        payload_bytes: new_payload.len(),
        rebuilt_obpk_bytes: rebuilt_len,
        package: written.package,
        old_asset_bytes,
        new_asset_bytes,
        shifted_entries: written.shifted_entries,
        backup_pak: written.backup_pak,
        backup_manifest: written.backup_manifest,
        in_place: written.in_place,
    };
    Ok(AppliedTexture {
        report,
        payload: new_payload,
        slots,
    })
}

/// Apply without a progress callback.
pub fn apply_texture_image(
    media_dir: &Path,
    asset: &str,
    slot_index: usize,
    image_path: &Path,
) -> Result<AppliedTexture> {
    apply_texture_image_with_progress(media_dir, asset, slot_index, image_path, &mut |_, _, _| {})
}
