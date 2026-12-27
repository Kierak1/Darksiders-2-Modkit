//! Terrain high-resolution render chunks from a terrain tile asset.
//!
//! Each `world_terrain%08xx%08x` tile contains two useful OBPK members:
//! type 18 (`_hr`, `.thrnode`) tells which of the 256 terrain nodes exist,
//! and type 16 (`.tnode`) stores 17×17 float32 height grids after its table of
//! per-node material layers. The height-array start has no written offset, so
//! it is aligned by matching valid 17×17 grids against the `.thrnode` node
//! mask. One tile is 32768 units; node `i = row*16 + col`, row 0 is the north
//! edge, and heights are absolute world Z.

use crate::map::propmesh::PropMesh;
use crate::pack::{manifest, obp_table, upak};
use crate::Result;
use std::path::Path;

pub const TILE_SIZE: f32 = 32768.0;
pub const NODE_SIZE: f32 = TILE_SIZE / 16.0;
pub const NODE_GRID: usize = 16;
const GRID: usize = 17;
const GRID_FLOATS: usize = GRID * GRID;
const SLOT_BYTES: usize = GRID_FLOATS * 4;
const MIN_Z: f32 = 5_000.0;
const MAX_Z: f32 = 30_000.0;

#[derive(Debug, Clone)]
pub struct TerrainTile {
    pub nodes: Vec<PropMesh>,
}

impl TerrainTile {
    pub fn load(media: &Path, m: &manifest::Manifest, tile_x: i32, tile_y: i32) -> Result<Self> {
        let name = format!(
            "environments/world_terrain{:08x}x{:08x}",
            tile_x as u32, tile_y as u32
        );
        let entry = m
            .find(&name)
            .ok_or_else(|| format!("terrain tile {name} not found"))?;
        let carved = upak::carve(media, m, entry)?;
        let table = obp_table::parse(&carved)?;
        let tnode = table
            .members
            .iter()
            .position(|member| member.type_id == 16)
            .ok_or_else(|| format!("terrain tile {name} has no .tnode member"))?;
        let hr = table
            .members
            .iter()
            .position(|member| member.type_id == 18)
            .ok_or_else(|| format!("terrain tile {name} has no .thrnode member"))?;
        let tnode = obp_table::extract_member(&carved, &table, tnode)?;
        let hr = obp_table::extract_member(&carved, &table, hr)?;
        let mask = active_nodes(&hr)?;
        let (base, _) = find_height_base(&tnode, &mask)
            .ok_or_else(|| format!("terrain tile {name}: could not align .tnode heights"))?;
        let nodes = build_nodes(&tnode, base, &mask, tile_x, tile_y);
        if nodes.is_empty() {
            return Err(format!("terrain tile {name}: no height chunks decoded").into());
        }
        Ok(Self { nodes })
    }
}

/// Read the 256-entry `.thrnode` node-length table and return its non-empty mask.
fn active_nodes(hr: &[u8]) -> Result<[bool; NODE_GRID * NODE_GRID]> {
    let at = |offset: usize| -> Option<u32> {
        hr.get(offset..offset + 4)
            .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
    };
    let control = at(8).ok_or("terrain: truncated thrnode header")? as usize;
    let mut pos = 16usize
        .checked_add(control)
        .ok_or("terrain: header overflow")?;
    let end = at(12)
        .and_then(|n| pos.checked_add(n as usize))
        .filter(|&e| e <= hr.len())
        .ok_or("terrain: thrnode node block out of range")?;
    let mut mask = [false; NODE_GRID * NODE_GRID];
    for active in &mut mask {
        let len = at(pos).ok_or("terrain: truncated thrnode node table")? as usize;
        pos += 4;
        if pos.checked_add(len).is_none_or(|p| p > end) {
            return Err("terrain: thrnode node record out of range".into());
        }
        *active = len != 0;
        pos += len;
    }
    Ok(mask)
}

/// Find the byte offset of the 256 × 289-float height array. There is no
/// serialized offset; alignment is identified by matching valid height grids
/// against the node mask read from `.thrnode`.
fn find_height_base(tnode: &[u8], mask: &[bool; 256]) -> Option<(usize, usize)> {
    if tnode.len() < 256 * SLOT_BYTES {
        return None;
    }
    let mut best = (0usize, 0usize, 0usize); // (matched, continuity, base)
    let max_base = tnode.len() - 256 * SLOT_BYTES;
    let step = max_base.min(4096);
    for base in 0..=step {
        let mut matched = 0usize;
        let mut valid = [false; 256];
        for (i, &active) in mask.iter().enumerate() {
            let mut good = 0usize;
            let slot = base + i * SLOT_BYTES;
            for j in 0..GRID_FLOATS {
                let z =
                    f32::from_le_bytes(tnode[slot + j * 4..slot + j * 4 + 4].try_into().unwrap());
                if z.is_finite() && (MIN_Z..=MAX_Z).contains(&z) {
                    good += 1;
                }
            }
            if good >= 250 {
                valid[i] = true;
                if active {
                    matched += 1;
                }
            }
        }
        if matched < best.0 {
            continue;
        }
        let h = |i: usize, iy: usize, ix: usize| -> f32 {
            let at = base + i * SLOT_BYTES + (iy * GRID + ix) * 4;
            f32::from_le_bytes(tnode[at..at + 4].try_into().unwrap())
        };
        let mut continuity = 0usize;
        for row in 0..NODE_GRID {
            for col in 0..NODE_GRID {
                let i = row * NODE_GRID + col;
                if !valid[i] {
                    continue;
                }
                if col + 1 < NODE_GRID && valid[i + 1] {
                    continuity += (0..GRID)
                        .filter(|&iy| (h(i, iy, 16) - h(i + 1, iy, 0)).abs() < 0.25)
                        .count();
                }
                if row + 1 < NODE_GRID && valid[i + NODE_GRID] {
                    continuity += (0..GRID)
                        .filter(|&ix| (h(i, 16, ix) - h(i + NODE_GRID, 0, ix)).abs() < 0.25)
                        .count();
                }
            }
        }
        if matched > best.0 || (matched == best.0 && continuity > best.1) {
            best = (matched, continuity, base);
        }
    }
    if best.0 >= 1 {
        Some((best.2, best.0))
    } else {
        None
    }
}

fn build_nodes(
    tnode: &[u8],
    base: usize,
    mask: &[bool; 256],
    tile_x: i32,
    tile_y: i32,
) -> Vec<PropMesh> {
    let mut nodes = Vec::new();
    for (i, &active) in mask.iter().enumerate() {
        if !active {
            continue;
        }
        let slot = base + i * SLOT_BYTES;
        let Some(bytes) = tnode.get(slot..slot + SLOT_BYTES) else {
            continue;
        };
        let h: Vec<f32> = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f32::from_le_bytes(*b))
            .collect();
        if h.iter()
            .filter(|z| z.is_finite() && (MIN_Z..=MAX_Z).contains(z))
            .count()
            < 250
        {
            continue;
        }
        let row = i / NODE_GRID;
        let col = i % NODE_GRID;
        let mut positions = Vec::with_capacity(GRID_FLOATS);
        for iy in 0..GRID {
            for ix in 0..GRID {
                let x = tile_x as f32 * TILE_SIZE
                    + col as f32 * NODE_SIZE
                    + ix as f32 * NODE_SIZE / 16.0;
                // Row 0 is the north/top edge of the tile; y falls southward.
                let y = (tile_y as f32 + 1.0) * TILE_SIZE
                    - row as f32 * NODE_SIZE
                    - iy as f32 * NODE_SIZE / 16.0;
                positions.push([x, y, h[iy * GRID + ix]]);
            }
        }
        let mut indices = Vec::with_capacity(16 * 16 * 6);
        for iy in 0..GRID - 1 {
            for ix in 0..GRID - 1 {
                let a = (iy * GRID + ix) as u16;
                let b = a + 1;
                let c = a + GRID as u16;
                let d = c + 1;
                indices.extend_from_slice(&[a, c, b, b, c, d]);
            }
        }
        nodes.push(PropMesh {
            name: format!("terrain_{tile_x}_{tile_y}_{i}"),
            material: "terrain".into(),
            positions,
            indices,
            uvs: Vec::new(),
            color: [118, 116, 104],
        });
    }
    nodes
}

/// Terrain tile containing a world position.
pub fn tile_of(position: [f32; 3]) -> (i32, i32) {
    (
        (position[0] / TILE_SIZE).floor() as i32,
        (position[1] / TILE_SIZE).floor() as i32,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_height_array_by_matching_node_mask() {
        let mut tn = vec![0u8; 2048];
        let base = 77usize;
        tn.resize(base + 256 * SLOT_BYTES, 0);
        for node in [5usize, 6] {
            let slot = base + node * SLOT_BYTES;
            for iy in 0..GRID {
                for ix in 0..GRID {
                    let at = slot + (iy * GRID + ix) * 4;
                    tn[at..at + 4].copy_from_slice(&(14_000.0 + iy as f32).to_le_bytes());
                }
            }
        }
        let mut mask = [false; 256];
        mask[5] = true;
        mask[6] = true;
        assert_eq!(find_height_base(&tn, &mask).map(|x| x.0), Some(base));
        let nodes = build_nodes(&tn, base, &mask, 0, -1);
        assert_eq!(nodes.len(), 2);
        assert_eq!(nodes[0].positions.len(), 289);
        assert_eq!(nodes[0].indices.len(), 512 * 3);
        assert_eq!(nodes[0].positions[0][0], 5.0 * NODE_SIZE);
        assert_eq!(nodes[0].positions[0][1], 0.0);
        assert_eq!(nodes[0].positions[0][2], 14_000.0);
    }
}
