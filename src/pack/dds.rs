use crate::Result;
use std::collections::BTreeMap;
use std::path::Path;

pub fn find_textures(payload: &[u8]) -> Vec<usize> {
    payload
        .windows(4)
        .enumerate()
        .filter(|(_, w)| *w == b"DDS ")
        .map(|(i, _)| i)
        .collect()
}

pub fn dds_size_at(data: &[u8], offset: usize) -> u64 {
    if data.len().saturating_sub(offset) < 128 {
        return 0;
    }
    let u32_at = |at: usize| -> u32 {
        data.get(at..at + 4)
            .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
            .unwrap_or(0)
    };
    if &data[offset..offset + 4] != b"DDS " {
        return 0;
    }
    let height = u32_at(offset + 12);
    let width = u32_at(offset + 16);
    let mipmaps = u32_at(offset + 28);
    let pixel_flags = u32_at(offset + 80);
    let fourcc = data.get(offset + 84..offset + 88).unwrap_or(&[]);

    let mut header_size = 128u64;
    let mut is_dx10 = false;
    if pixel_flags & 0x4 != 0 && fourcc == b"DX10" {
        is_dx10 = true;
        header_size += 20;
    }

    let num_mips = mipmaps.max(1);
    let mut is_compressed = false;
    let mut block_size = 0u64;

    if pixel_flags & 0x4 != 0 {
        is_compressed = true;
        match fourcc {
            b"DXT1" | b"BC1U" | b"ATI1" | b"BC4U" => block_size = 8,
            b"DXT2" | b"DXT3" | b"DXT4" | b"DXT5" | b"BC2U" | b"BC3U" | b"BC5U" | b"ATI2" => {
                block_size = 16
            }
            b"DX10" if is_dx10 && data.len().saturating_sub(offset) >= 148 => {
                let dxgi_format = u32_at(offset + 128);
                match dxgi_format {
                    70..=72 | 79..=81 => block_size = 8,
                    73..=78 | 82..=84 | 97..=99 => block_size = 16,
                    _ => is_compressed = false,
                }
            }
            _ => is_compressed = false,
        }
    }

    let mut total = 0u64;
    let (mut w, mut h) = (width, height);
    if is_compressed && block_size > 0 {
        for _ in 0..num_mips {
            total += w.div_ceil(4).max(1) as u64 * h.div_ceil(4).max(1) as u64 * block_size;
            w = (w / 2).max(1);
            h = (h / 2).max(1);
        }
    } else {
        let bit_count = u32_at(offset + 88);
        let bpp = if bit_count > 0 { bit_count } else { 32 };
        for _ in 0..num_mips {
            let row_pitch = (w * bpp).div_ceil(32) * 4;
            total += row_pitch as u64 * h as u64;
            w = (w / 2).max(1);
            h = (h / 2).max(1);
        }
    }

    header_size + total
}

/// Decode the first mip of a DXT1/DXT3/DXT5 (BC1/BC2/BC3) DDS into RGBA8.
pub fn decode(dds: &[u8]) -> Result<(usize, usize, Vec<[u8; 4]>)> {
    if dds.len() < 128 || &dds[..4] != b"DDS " {
        return Err("not a DDS file".into());
    }
    let u32_at = |at: usize| u32::from_le_bytes(dds[at..at + 4].try_into().unwrap());
    let h = u32_at(12) as usize;
    let w = u32_at(16) as usize;
    if w == 0 || h == 0 || w > 8192 || h > 8192 {
        return Err("bad DDS dimensions".into());
    }
    let (block, alpha_kind) = match &dds[84..88] {
        b"DXT1" => (8usize, 0u8),
        b"DXT3" => (16, 1),
        b"DXT5" => (16, 2),
        other => {
            return Err(format!(
                "unsupported DDS format {:?}",
                String::from_utf8_lossy(other)
            )
            .into())
        }
    };
    let data = dds.get(128..).ok_or("truncated DDS")?;
    let bw = w.div_ceil(4);
    let bh = h.div_ceil(4);
    if data.len() < bw * bh * block {
        return Err("truncated DDS blocks".into());
    }
    let mut out = vec![[0u8; 4]; w * h];
    let expand = |c: u16| -> [u8; 3] {
        [
            (((c >> 11) & 0x1F) as u32 * 255 / 31) as u8,
            (((c >> 5) & 0x3F) as u32 * 255 / 63) as u8,
            ((c & 0x1F) as u32 * 255 / 31) as u8,
        ]
    };
    for by in 0..bh {
        for bx in 0..bw {
            let o = (by * bw + bx) * block;
            let b = &data[o..o + block];
            let mut alphas = [255u8; 16];
            let color_at = match alpha_kind {
                2 => {
                    let a0 = b[0];
                    let a1 = b[1];
                    let mut idx = 0u64;
                    for (k, byte) in b[2..8].iter().enumerate() {
                        idx |= (*byte as u64) << (8 * k);
                    }
                    let mut table = [0u8; 8];
                    table[0] = a0;
                    table[1] = a1;
                    if a0 > a1 {
                        for i in 0..6u16 {
                            table[2 + i as usize] =
                                ((a0 as u16 * (6 - i) + a1 as u16 * (1 + i)) / 7) as u8;
                        }
                    } else {
                        for i in 0..4u16 {
                            table[2 + i as usize] =
                                ((a0 as u16 * (4 - i) + a1 as u16 * (1 + i)) / 5) as u8;
                        }
                        table[6] = 0;
                        table[7] = 255;
                    }
                    for (p, alpha) in alphas.iter_mut().enumerate() {
                        *alpha = table[((idx >> (3 * p)) & 7) as usize];
                    }
                    8
                }
                1 => {
                    for (p, alpha) in alphas.iter_mut().enumerate() {
                        let nib = (b[p / 2] >> (4 * (p % 2))) & 0xF;
                        *alpha = (nib as u16 * 17) as u8;
                    }
                    8
                }
                _ => 0,
            };
            let c = &b[color_at..color_at + 8];
            let c0 = u16::from_le_bytes([c[0], c[1]]);
            let c1 = u16::from_le_bytes([c[2], c[3]]);
            let e0 = expand(c0);
            let e1 = expand(c1);
            let mut table = [[0u8; 3]; 4];
            table[0] = e0;
            table[1] = e1;
            if c0 > c1 || alpha_kind != 0 {
                for i in 0..3 {
                    table[2][i] = ((2 * e0[i] as u16 + e1[i] as u16) / 3) as u8;
                    table[3][i] = ((e0[i] as u16 + 2 * e1[i] as u16) / 3) as u8;
                }
            } else {
                for i in 0..3 {
                    table[2][i] = ((e0[i] as u16 + e1[i] as u16) / 2) as u8;
                }
                table[3] = [0, 0, 0];
            }
            let idx = u32::from_le_bytes(c[4..8].try_into().unwrap());
            // Opaque DXT1 uses the 3-colour interpolation table too; only
            // DDPF_ALPHAPIXELS turns index 3 into a transparent hole.
            let transparent = alpha_kind == 0 && (u32_at(80) & 0x1 != 0) && c0 <= c1;
            for (p, &block_alpha) in alphas.iter().enumerate() {
                let px = bx * 4 + (p & 3);
                let py = by * 4 + (p >> 2);
                if px >= w || py >= h {
                    continue;
                }
                let index = ((idx >> (2 * p)) & 3) as usize;
                let col = table[index];
                let alpha = if transparent && index == 3 {
                    0
                } else {
                    block_alpha
                };
                out[py * w + px] = [col[0], col[1], col[2], alpha];
            }
        }
    }
    Ok((w, h, out))
}

/// Preferred size cap for the Textures-tab preview; callers may request more.
pub const PREVIEW_MAX_SIDE: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PreviewMode {
    #[default]
    Color,
    Opaque,
    Alpha,
}

/// Decoded preview pixels, kept separate from the RGBA8 edit/bake decoder.
#[derive(Debug, Clone)]
pub struct PreviewImage {
    pub width: usize,
    pub height: usize,
    /// Three bytes per pixel, row-major.
    pub rgb: Vec<u8>,
    /// One byte per pixel, or `None` when the texture is opaque.
    pub alpha: Option<Vec<u8>>,
    pub level: usize,
    pub step: usize,
    pub format: String,
}

impl PreviewImage {
    pub fn is_reduced(&self) -> bool {
        self.level > 0 || self.step > 1
    }

    pub fn has_alpha(&self) -> bool {
        self.alpha.is_some()
    }

    /// RGBA8 for display: color honours alpha, opaque ignores it, and alpha
    /// shows the alpha channel as opaque greyscale.
    pub fn rgba(&self, mode: PreviewMode) -> Result<Vec<u8>> {
        let count = self.width * self.height;
        if self.rgb.len() != count * 3 || self.alpha.as_ref().is_some_and(|a| a.len() != count) {
            return Err("DDS preview buffer has inconsistent dimensions".into());
        }
        let mut out = Vec::with_capacity(count * 4);
        match mode {
            PreviewMode::Alpha => {
                let alpha = self
                    .alpha
                    .as_ref()
                    .ok_or("this texture has no alpha channel")?;
                for &a in alpha {
                    out.extend_from_slice(&[a, a, a, 255]);
                }
            }
            PreviewMode::Color | PreviewMode::Opaque => {
                let use_alpha = mode == PreviewMode::Color;
                for i in 0..count {
                    out.extend_from_slice(&self.rgb[i * 3..i * 3 + 3]);
                    out.push(if use_alpha {
                        self.alpha.as_ref().map_or(255, |a| a[i])
                    } else {
                        255
                    });
                }
            }
        }
        Ok(out)
    }
}

// Preview decoding follows Darkstractor darkstractor/formats/dds.py
// (MIT, Copyright 2026 BOTProT800; provenance: THIRD-PARTY-NOTICES.md).
// It is intentionally preview-only; edits still bake only DXT1/DXT5.

const PF_ALPHAPIXELS: u32 = 0x1;
const PF_ALPHA: u32 = 0x2;
const PF_FOURCC: u32 = 0x4;
const PF_RGB: u32 = 0x40;
const PF_LUMINANCE: u32 = 0x20000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PreviewKind {
    Bc1,
    Bc2,
    Bc3,
    Bc4,
    Bc5,
    Raw,
}

#[derive(Debug, Clone)]
struct PreviewHeader {
    width: usize,
    height: usize,
    mipmaps: usize,
    kind: PreviewKind,
    label: String,
    bits: usize,
    masks: [u32; 4],
    has_alpha: bool,
    luminance: bool,
}

fn preview_header(data: &[u8]) -> Result<PreviewHeader> {
    if data.len() < 128 || &data[..4] != b"DDS " {
        return Err("not a DDS file".into());
    }
    let at = |o: usize| -> u32 { u32::from_le_bytes(data[o..o + 4].try_into().unwrap()) };
    if at(4) != 124 {
        return Err("bad DDS header size".into());
    }
    let height = at(12) as usize;
    let width = at(16) as usize;
    let mipmaps = (at(28) as usize).max(1);
    if width == 0 || height == 0 || width > 32768 || height > 32768 {
        return Err(format!("bad DDS dimensions {width}x{height}").into());
    }
    let flags = at(80);
    let fourcc = &data[84..88];
    let bits = at(88) as usize;
    let (red, green, blue, alpha_mask) = (at(92), at(96), at(100), at(104));
    if flags & PF_FOURCC != 0 {
        let (kind, label) = match fourcc {
            b"DXT1" => (PreviewKind::Bc1, "DXT1"),
            b"DXT2" => (PreviewKind::Bc2, "DXT2"),
            b"DXT3" => (PreviewKind::Bc2, "DXT3"),
            b"DXT4" => (PreviewKind::Bc3, "DXT4"),
            b"DXT5" => (PreviewKind::Bc3, "DXT5"),
            b"ATI1" => (PreviewKind::Bc4, "ATI1 (BC4)"),
            b"BC4U" => (PreviewKind::Bc4, "BC4"),
            b"ATI2" => (PreviewKind::Bc5, "ATI2 (BC5)"),
            b"BC5U" => (PreviewKind::Bc5, "BC5"),
            b"DX10" => {
                let dxgi = if data.len() >= 132 { at(128) } else { 0 };
                return Err(format!("DX10 DDS preview is not supported (dxgi {dxgi})").into());
            }
            other => {
                return Err(format!(
                    "unsupported DDS preview format {:?}",
                    String::from_utf8_lossy(other).trim()
                )
                .into())
            }
        };
        return Ok(PreviewHeader {
            width,
            height,
            mipmaps,
            kind,
            label: label.into(),
            bits: 0,
            masks: [0; 4],
            has_alpha: matches!(kind, PreviewKind::Bc2 | PreviewKind::Bc3)
                || flags & PF_ALPHAPIXELS != 0,
            luminance: false,
        });
    }

    if !matches!(bits, 8 | 16 | 24 | 32) {
        return Err(format!("unsupported uncompressed DDS bit depth {bits}").into());
    }
    let mut luminance = flags & PF_LUMINANCE != 0 || flags & PF_RGB == 0;
    let alpha_only = flags & PF_ALPHA != 0 && flags & (PF_RGB | PF_LUMINANCE) == 0;
    let masks = if alpha_only {
        // Alpha-only textures carry a mask, not colour. Preview the mask as
        // opaque greyscale rather than an apparently empty transparent image.
        luminance = true;
        [alpha_mask, alpha_mask, alpha_mask, alpha_mask]
    } else {
        [red, green, blue, alpha_mask]
    };
    Ok(PreviewHeader {
        width,
        height,
        mipmaps,
        kind: PreviewKind::Raw,
        label: if luminance {
            format!("Luminance {bits}-bit")
        } else {
            format!("RGB {bits}-bit")
        },
        bits,
        masks,
        has_alpha: alpha_mask != 0 && flags & (PF_ALPHAPIXELS | PF_ALPHA) != 0 && !alpha_only,
        luminance,
    })
}

fn preview_raw_row_pitch(header: &PreviewHeader, width: usize) -> usize {
    (width * header.bits).div_ceil(32) * 4
}

fn preview_level_bytes(header: &PreviewHeader, width: usize, height: usize) -> usize {
    match header.kind {
        PreviewKind::Raw => preview_raw_row_pitch(header, width) * height,
        kind => {
            let block = match kind {
                PreviewKind::Bc1 | PreviewKind::Bc4 => 8,
                PreviewKind::Bc2 | PreviewKind::Bc3 | PreviewKind::Bc5 => 16,
                PreviewKind::Raw => unreachable!(),
            };
            width.div_ceil(4).max(1) * height.div_ceil(4).max(1) * block
        }
    }
}

/// Pick the smallest mip that still fits the cap (the largest usable one).
/// If the cap is still exceeded, callers subsample that level.
fn preview_select_level(
    header: &PreviewHeader,
    max_side: usize,
    available: usize,
) -> Result<(usize, usize, usize, usize)> {
    let mut offset = 128usize;
    let (mut width, mut height) = (header.width, header.height);
    for level in 0..header.mipmaps.saturating_sub(1) {
        if width.max(height) <= max_side {
            return Ok((offset, level, width, height));
        }
        let next_offset = offset
            .checked_add(preview_level_bytes(header, width, height))
            .ok_or("DDS mip offset overflow")?;
        let (next_width, next_height) = ((width / 2).max(1), (height / 2).max(1));
        let next_needed = next_offset
            .checked_add(preview_level_bytes(header, next_width, next_height))
            .ok_or("DDS mip size overflow")?;
        if next_needed > available {
            return Ok((offset, level, width, height));
        }
        offset = next_offset;
        width = next_width;
        height = next_height;
    }
    Ok((offset, header.mipmaps - 1, width, height))
}

fn rgb565(value: u16) -> [u8; 3] {
    [
        ((value >> 11 & 31) as u32 * 255 / 31) as u8,
        ((value >> 5 & 63) as u32 * 255 / 63) as u8,
        ((value & 31) as u32 * 255 / 31) as u8,
    ]
}

fn bc_colour_palette(c0: u16, c1: u16, four_colours: bool) -> [[u8; 3]; 4] {
    let a = rgb565(c0);
    let b = rgb565(c1);
    let mut palette = [[0u8; 3]; 4];
    palette[0] = a;
    palette[1] = b;
    if four_colours {
        for k in 0..3 {
            palette[2][k] = ((2 * a[k] as u16 + b[k] as u16) / 3) as u8;
            palette[3][k] = ((a[k] as u16 + 2 * b[k] as u16) / 3) as u8;
        }
    } else {
        for k in 0..3 {
            palette[2][k] = ((a[k] as u16 + b[k] as u16) / 2) as u8;
        }
    }
    palette
}

fn bc_alpha_table(a0: u8, a1: u8) -> [u8; 8] {
    let (a0, a1) = (a0 as u16, a1 as u16);
    if a0 > a1 {
        [
            a0 as u8,
            a1 as u8,
            ((6 * a0 + a1) / 7) as u8,
            ((5 * a0 + 2 * a1) / 7) as u8,
            ((4 * a0 + 3 * a1) / 7) as u8,
            ((3 * a0 + 4 * a1) / 7) as u8,
            ((2 * a0 + 5 * a1) / 7) as u8,
            ((a0 + 6 * a1) / 7) as u8,
        ]
    } else {
        [
            a0 as u8,
            a1 as u8,
            ((4 * a0 + a1) / 5) as u8,
            ((3 * a0 + 2 * a1) / 5) as u8,
            ((2 * a0 + 3 * a1) / 5) as u8,
            ((a0 + 4 * a1) / 5) as u8,
            0,
            255,
        ]
    }
}

fn read_le_u64(data: &[u8], at: usize, bytes: usize) -> u64 {
    let mut raw = [0u8; 8];
    raw[..bytes].copy_from_slice(&data[at..at + bytes]);
    u64::from_le_bytes(raw)
}

#[allow(clippy::too_many_arguments)]
fn preview_bc1(
    data: &[u8],
    offset: usize,
    width: usize,
    height: usize,
    wants_alpha: bool,
    step: usize,
) -> (Vec<u8>, Option<Vec<u8>>) {
    let blocks_wide = width.div_ceil(4).max(1);
    let blocks_high = height.div_ceil(4).max(1);
    let (out_w, out_h) = (width.div_ceil(step), height.div_ceil(step));
    let mut rgb = vec![0u8; out_w * out_h * 3];
    let mut alpha = wants_alpha.then(|| vec![255u8; out_w * out_h]);
    let mut transparent_seen = false;
    let (block_step, sample_step) = ((step / 4).max(1), step.min(4));
    for block_y in (0..blocks_high).step_by(block_step) {
        let row_cursor = offset + block_y * blocks_wide * 8;
        for block_x in (0..blocks_wide).step_by(block_step) {
            let at = row_cursor + block_x * 8;
            let c0 = u16::from_le_bytes([data[at], data[at + 1]]);
            let c1 = u16::from_le_bytes([data[at + 2], data[at + 3]]);
            let bits = u32::from_le_bytes(data[at + 4..at + 8].try_into().unwrap());
            let four_colours = c0 > c1;
            let palette = bc_colour_palette(c0, c1, four_colours);
            let punch_through = wants_alpha && !four_colours;
            for row in (0..4).step_by(sample_step) {
                let y = block_y * 4 + row;
                if y >= height {
                    break;
                }
                for column in (0..4).step_by(sample_step) {
                    let x = block_x * 4 + column;
                    if x >= width {
                        break;
                    }
                    let code = ((bits >> (row * 8 + column * 2)) & 3) as usize;
                    let index = (y / step) * out_w + x / step;
                    rgb[index * 3..index * 3 + 3].copy_from_slice(&palette[code]);
                    if punch_through && code == 3 {
                        if let Some(a) = alpha.as_mut() {
                            a[index] = 0;
                            transparent_seen = true;
                        }
                    }
                }
            }
        }
    }
    if alpha.is_some() && !transparent_seen {
        alpha = None;
    }
    (rgb, alpha)
}

#[allow(clippy::too_many_arguments)]
fn preview_bc23(
    data: &[u8],
    offset: usize,
    width: usize,
    height: usize,
    interpolated: bool,
    step: usize,
) -> (Vec<u8>, Option<Vec<u8>>) {
    let blocks_wide = width.div_ceil(4).max(1);
    let blocks_high = height.div_ceil(4).max(1);
    let (out_w, out_h) = (width.div_ceil(step), height.div_ceil(step));
    let mut rgb = vec![0u8; out_w * out_h * 3];
    let mut alpha = vec![0u8; out_w * out_h];
    let (block_step, sample_step) = ((step / 4).max(1), step.min(4));
    for block_y in (0..blocks_high).step_by(block_step) {
        let row_cursor = offset + block_y * blocks_wide * 16;
        for block_x in (0..blocks_wide).step_by(block_step) {
            let at = row_cursor + block_x * 16;
            let (table, codes) = if interpolated {
                (
                    Some(bc_alpha_table(data[at], data[at + 1])),
                    read_le_u64(data, at + 2, 6),
                )
            } else {
                (None, read_le_u64(data, at, 8))
            };
            let c0 = u16::from_le_bytes([data[at + 8], data[at + 9]]);
            let c1 = u16::from_le_bytes([data[at + 10], data[at + 11]]);
            let bits = u32::from_le_bytes(data[at + 12..at + 16].try_into().unwrap());
            let palette = bc_colour_palette(c0, c1, true);
            for row in (0..4).step_by(sample_step) {
                let y = block_y * 4 + row;
                if y >= height {
                    break;
                }
                for column in (0..4).step_by(sample_step) {
                    let x = block_x * 4 + column;
                    if x >= width {
                        break;
                    }
                    let index = (y / step) * out_w + x / step;
                    let code = ((bits >> (row * 8 + column * 2)) & 3) as usize;
                    rgb[index * 3..index * 3 + 3].copy_from_slice(&palette[code]);
                    let pixel = row * 4 + column;
                    alpha[index] = match table {
                        Some(table) => table[((codes >> (pixel * 3)) & 7) as usize],
                        None => (((codes >> (pixel * 4)) & 15) * 17) as u8,
                    };
                }
            }
        }
    }
    (rgb, Some(alpha))
}

fn preview_bc45(
    data: &[u8],
    offset: usize,
    width: usize,
    height: usize,
    two_channels: bool,
    step: usize,
) -> (Vec<u8>, Option<Vec<u8>>) {
    let blocks_wide = width.div_ceil(4).max(1);
    let blocks_high = height.div_ceil(4).max(1);
    let (out_w, out_h) = (width.div_ceil(step), height.div_ceil(step));
    let mut rgb = vec![0u8; out_w * out_h * 3];
    let (block_step, sample_step) = ((step / 4).max(1), step.min(4));
    let block_bytes = if two_channels { 16 } else { 8 };
    for block_y in (0..blocks_high).step_by(block_step) {
        for block_x in (0..blocks_wide).step_by(block_step) {
            let at = offset + (block_y * blocks_wide + block_x) * block_bytes;
            let red = bc_alpha_table(data[at], data[at + 1]);
            let red_codes = read_le_u64(data, at + 2, 6);
            let green = two_channels.then(|| bc_alpha_table(data[at + 8], data[at + 9]));
            let green_codes = two_channels.then(|| read_le_u64(data, at + 10, 6));
            for row in (0..4).step_by(sample_step) {
                let y = block_y * 4 + row;
                if y >= height {
                    break;
                }
                for column in (0..4).step_by(sample_step) {
                    let x = block_x * 4 + column;
                    if x >= width {
                        break;
                    }
                    let index = (y / step) * out_w + x / step;
                    let pixel = row * 4 + column;
                    let r = red[((red_codes >> (pixel * 3)) & 7) as usize];
                    if let (Some(green), Some(codes)) = (&green, green_codes) {
                        rgb[index * 3] = r;
                        rgb[index * 3 + 1] = green[((codes >> (pixel * 3)) & 7) as usize];
                        rgb[index * 3 + 2] = 255;
                    } else {
                        rgb[index * 3..index * 3 + 3].fill(r);
                    }
                }
            }
        }
    }
    (rgb, None)
}

fn scale_channel(value: u32, mask: u32, empty: u8) -> u8 {
    if mask == 0 {
        return empty;
    }
    let shift = mask.trailing_zeros();
    let top = mask >> shift;
    if top == 0 {
        return empty;
    }
    ((((value >> shift) & top) as u64 * 255) / top as u64) as u8
}

fn preview_raw(
    data: &[u8],
    offset: usize,
    width: usize,
    height: usize,
    header: &PreviewHeader,
    step: usize,
) -> (Vec<u8>, Option<Vec<u8>>) {
    let pixel_bytes = header.bits / 8;
    let row_pitch = preview_raw_row_pitch(header, width);
    let (out_w, out_h) = (width.div_ceil(step), height.div_ceil(step));
    let mut rgb = vec![0u8; out_w * out_h * 3];
    let mut alpha = header.has_alpha.then(|| vec![255u8; out_w * out_h]);
    let [red_mask, green_mask, blue_mask, alpha_mask] = header.masks;
    for out_y in 0..out_h {
        let row_start = offset + out_y * step * row_pitch;
        for out_x in 0..out_w {
            let at = row_start + out_x * step * pixel_bytes;
            let value = read_le_u64(data, at, pixel_bytes) as u32;
            let r = scale_channel(value, red_mask, 0);
            let g = scale_channel(value, green_mask, 0);
            let b = scale_channel(value, blue_mask, 0);
            let index = out_y * out_w + out_x;
            rgb[index * 3] = r;
            rgb[index * 3 + 1] = if header.luminance { r } else { g };
            rgb[index * 3 + 2] = if header.luminance { r } else { b };
            if let Some(a) = alpha.as_mut() {
                a[index] = scale_channel(value, alpha_mask, 255);
            }
        }
    }
    (rgb, alpha)
}

/// Decode a DDS for the Textures tab: DXT1/2/3/4/5, ATI1/BC4, ATI2/BC5,
/// and uncompressed 8/16/24/32-bit mask layouts. Chooses the largest
/// available mip within `max_side`, then subsamples if no smaller mip fits.
/// DX10/BC6H/BC7 are deliberately unsupported.
pub fn preview(data: &[u8], max_side: usize) -> Result<PreviewImage> {
    if max_side == 0 {
        return Err("DDS preview cap must be positive".into());
    }
    let header = preview_header(data)?;
    let (offset, level, width, height) = preview_select_level(&header, max_side, data.len())?;
    let needed = offset
        .checked_add(preview_level_bytes(&header, width, height))
        .ok_or("DDS preview level size overflow")?;
    if data.len() < needed {
        return Err(format!(
            "truncated DDS level: need {needed} bytes, have {}",
            data.len()
        )
        .into());
    }
    let mut step = 1usize;
    while width.max(height) / step > max_side {
        step *= 2;
    }
    let (rgb, alpha) = match header.kind {
        PreviewKind::Bc1 => preview_bc1(data, offset, width, height, header.has_alpha, step),
        PreviewKind::Bc2 | PreviewKind::Bc3 => preview_bc23(
            data,
            offset,
            width,
            height,
            header.kind == PreviewKind::Bc3,
            step,
        ),
        PreviewKind::Bc4 | PreviewKind::Bc5 => preview_bc45(
            data,
            offset,
            width,
            height,
            header.kind == PreviewKind::Bc5,
            step,
        ),
        PreviewKind::Raw => preview_raw(data, offset, width, height, &header, step),
    };
    Ok(PreviewImage {
        width: width.div_ceil(step),
        height: height.div_ceil(step),
        rgb,
        alpha,
        level,
        step,
        format: header.label,
    })
}

fn texture_index(filename: &str) -> Option<usize> {
    let lower = filename.to_lowercase();
    let rest = lower.strip_prefix("texture_")?;
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    digits.parse().ok()
}

/// Result of [`extract`]: the number of texture offsets found and one report
/// line per written file.
#[derive(Debug)]
pub struct ExtractReport {
    pub count: usize,
    pub lines: Vec<String>,
}

/// Extract every DDS blob in `payload` to `out_dir`.
pub fn extract(payload: &[u8], out_dir: &Path) -> Result<ExtractReport> {
    let offsets = find_textures(payload);
    std::fs::create_dir_all(out_dir)?;
    let mut lines = Vec::new();
    for (i, &off) in offsets.iter().enumerate() {
        if off + 20 > payload.len() {
            continue;
        }
        let height = u32::from_le_bytes(payload[off + 12..off + 16].try_into().unwrap());
        let width = u32::from_le_bytes(payload[off + 16..off + 20].try_into().unwrap());
        let calc_size = dds_size_at(payload, off) as usize;
        let next_off = offsets.get(i + 1).copied().unwrap_or(payload.len());
        let end = if calc_size > 0 && calc_size <= next_off - off {
            off + calc_size
        } else {
            next_off
        };
        let path = out_dir.join(format!("texture_{i}_{width}x{height}.dds"));
        std::fs::write(&path, &payload[off..end])?;
        lines.push(format!(
            "  texture_{i}: {width}x{height} -> {} ({} bytes)",
            path.display(),
            end - off
        ));
    }
    Ok(ExtractReport {
        count: offsets.len(),
        lines,
    })
}

pub fn inject(payload: &[u8], textures_dir: &Path) -> Result<Vec<u8>> {
    let mut replacements: BTreeMap<usize, Vec<u8>> = BTreeMap::new();
    for entry in std::fs::read_dir(textures_dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.to_lowercase().ends_with(".dds") {
            continue;
        }
        if let Some(idx) = texture_index(&name) {
            replacements.insert(idx, std::fs::read(entry.path())?);
        }
    }
    if replacements.is_empty() {
        return Ok(payload.to_vec());
    }

    let offsets = find_textures(payload);
    let mut out = Vec::with_capacity(payload.len());
    let mut last_off = 0usize;
    for (i, &off) in offsets.iter().enumerate() {
        out.extend_from_slice(&payload[last_off..off]);
        let calc_size = dds_size_at(payload, off) as usize;
        let next_off = offsets.get(i + 1).copied().unwrap_or(payload.len());
        let (orig_len, trailing) = if calc_size > 0 && calc_size <= next_off - off {
            (calc_size, Some((off + calc_size, next_off)))
        } else {
            (next_off - off, None)
        };
        if let Some(new_dds) = replacements.get(&i) {
            if new_dds.len() <= orig_len {
                out.extend_from_slice(new_dds);
                out.extend(std::iter::repeat_n(0u8, orig_len - new_dds.len()));
            } else {
                out.extend_from_slice(new_dds);
            }
        } else {
            out.extend_from_slice(&payload[off..off + orig_len]);
        }
        if let Some((start, end)) = trailing {
            out.extend_from_slice(&payload[start..end]);
        }
        last_off = next_off;
    }
    out.extend_from_slice(&payload[last_off..]);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dxt1_dds(width: u32, height: u32, mips: u32) -> Vec<u8> {
        let mut d = vec![0u8; 128];
        d[0..4].copy_from_slice(b"DDS ");
        d[12..16].copy_from_slice(&height.to_le_bytes());
        d[16..20].copy_from_slice(&width.to_le_bytes());
        d[28..32].copy_from_slice(&mips.to_le_bytes());
        d[80..84].copy_from_slice(&0x4u32.to_le_bytes());
        d[84..88].copy_from_slice(b"DXT1");
        d
    }

    #[test]
    fn dxt1_size_is_header_plus_blocks() {
        let dds = dxt1_dds(4, 4, 1);
        assert_eq!(dds_size_at(&dds, 0), 128 + 8);
    }

    #[test]
    fn dxt1_mips_halve() {
        let dds = dxt1_dds(8, 8, 3);
        assert_eq!(dds_size_at(&dds, 0), 128 + 32 + 8 + 8);
    }

    #[test]
    fn ati1_size_matches_preview_support() {
        let mut dds = dxt1_dds(8, 8, 1);
        dds[84..88].copy_from_slice(b"ATI1");
        assert_eq!(dds_size_at(&dds, 0), 128 + 32);
    }

    #[test]
    fn truncation_returns_zero() {
        assert_eq!(dds_size_at(b"DDS ", 0), 0);
    }

    #[test]
    fn decode_dxt1_solid_color() {
        let mut dds = dxt1_dds(4, 4, 1);
        // One BC1 block, endpoints = pure red (565 0xF800), all indices 0.
        dds.extend_from_slice(&[0x00, 0xF8, 0x00, 0xF8, 0, 0, 0, 0]);
        let (w, h, px) = decode(&dds).unwrap();
        assert_eq!((w, h), (4, 4));
        assert!(px
            .iter()
            .all(|p| p[0] == 255 && p[1] == 0 && p[2] == 0 && p[3] == 255));
    }
}
