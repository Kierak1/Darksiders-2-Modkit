//! `.2` model geometry used by media environment props (e.g. `zone02_town`).
//!
//! Ported from Darkstractor `formats/model.py` (MIT, BOTProT800), see
//! `THIRD-PARTY-NOTICES.md`. Static vertex format 60, skinned format 64.

use crate::Result;

#[derive(Debug, Clone)]
pub struct MaterialRange {
    pub name: String,
    pub first_vertex: usize,
    pub vertex_count: usize,
    pub first_index: usize,
    pub index_count: usize,
}

#[derive(Debug, Clone)]
pub struct Submesh {
    pub skinned: bool,
    pub bounds: [f32; 6],
    pub materials: Vec<MaterialRange>,
    pub positions: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    pub indices: Vec<u16>,
}

#[derive(Debug, Clone, Default)]
pub struct Model {
    pub submeshes: Vec<Submesh>,
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn skip(&mut self, n: usize) -> Result<usize> {
        let end = self.pos.checked_add(n).ok_or("model: offset overflow")?;
        if end > self.data.len() {
            return Err("model: truncated".into());
        }
        let start = self.pos;
        self.pos = end;
        Ok(start)
    }
    fn u8(&mut self) -> Result<u8> {
        Ok(self.data[self.skip(1)?])
    }
    fn u16(&mut self) -> Result<u16> {
        let o = self.skip(2)?;
        Ok(u16::from_le_bytes(self.data[o..o + 2].try_into().unwrap()))
    }
    fn u32(&mut self) -> Result<u32> {
        let o = self.skip(4)?;
        Ok(u32::from_le_bytes(self.data[o..o + 4].try_into().unwrap()))
    }
    fn i32(&mut self) -> Result<i32> {
        Ok(self.u32()? as i32)
    }
    fn f32(&mut self) -> Result<f32> {
        let o = self.skip(4)?;
        Ok(f32::from_le_bytes(self.data[o..o + 4].try_into().unwrap()))
    }
    fn name(&mut self) -> Result<String> {
        if self.u8()? != 0xff {
            return Err("model: bad name tag".into());
        }
        let len = self.u16()? as usize;
        let o = self.skip(len)?;
        Ok(String::from_utf8_lossy(&self.data[o..o + len]).into_owned())
    }
}

fn read_vec3(data: &[u8], start: usize, stride: usize, count: usize) -> Vec<[f32; 3]> {
    (0..count)
        .filter_map(|i| {
            let o = start + i * stride;
            let b = data.get(o..o + 12)?;
            Some([
                f32::from_le_bytes(b[0..4].try_into().unwrap()),
                f32::from_le_bytes(b[4..8].try_into().unwrap()),
                f32::from_le_bytes(b[8..12].try_into().unwrap()),
            ])
        })
        .collect()
}

fn read_vec2(data: &[u8], start: usize, stride: usize, count: usize) -> Vec<[f32; 2]> {
    (0..count)
        .filter_map(|i| {
            let o = start + i * stride;
            let b = data.get(o..o + 8)?;
            Some([
                f32::from_le_bytes(b[0..4].try_into().unwrap()),
                f32::from_le_bytes(b[4..8].try_into().unwrap()),
            ])
        })
        .collect()
}

pub fn parse_model(data: &[u8]) -> Result<Model> {
    let mut r = Reader { data, pos: 0 };
    let geometry = r.u32()? as usize;
    let count = r.u32()? as usize;
    if r.u32()? as usize != count || count == 0 || count > 4096 || geometry > data.len() {
        return Err("model: bad header".into());
    }
    let index_counts: Vec<u32> = (0..count).map(|_| r.u32()).collect::<Result<_>>()?;
    if r.u32()? as usize != count {
        return Err("model: bad vertex-count marker".into());
    }
    let vertex_counts: Vec<i32> = (0..count).map(|_| r.i32()).collect::<Result<_>>()?;
    if r.i32()? != -(count as i32) {
        return Err("model: bad vertex-count terminator".into());
    }
    let extras: Vec<u32> = (0..count)
        .map(|_| {
            let n = r.u32()?;
            let _scale = r.f32()?;
            Ok(n)
        })
        .collect::<Result<_>>()?;
    struct Rec {
        skinned: bool,
        vertices: usize,
        index_offset: usize,
        bounds: [f32; 6],
        materials: Vec<MaterialRange>,
    }
    let mut recs = Vec::with_capacity(count);
    for position in 0..count {
        let skinned = match r.u8()? {
            0 => false,
            1 => true,
            _ => return Err("model: bad mesh kind".into()),
        };
        let vertices = r.u32()? as usize;
        let format = r.u32()?;
        let index_offset = r.u32()? as usize;
        let first = r.u32()?;
        let second = r.u32()?;
        let bounds = [r.f32()?, r.f32()?, r.f32()?, r.f32()?, r.f32()?, r.f32()?];
        if vertex_counts[position].unsigned_abs() as usize != vertices
            || format != if skinned { 64 } else { 60 }
        {
            return Err("model: unsupported vertex format".into());
        }
        let (material_count, bone_count) = if skinned {
            (first as usize, second as usize)
        } else {
            (second as usize, 0)
        };
        for _ in 0..bone_count {
            let _name = r.name()?;
            for _ in 0..16 {
                let _ = r.f32()?;
            }
            let _ = r.u32()?;
        }
        let mut materials = Vec::with_capacity(material_count);
        for _ in 0..material_count {
            let name = r.name()?;
            let _part = r.i32()?;
            let _zero = r.i32()?;
            let vc = r.i32()?;
            let first_vertex = r.i32()?;
            let index_count = r.i32()?;
            let first_index = r.i32()?;
            if vc < 0
                || first_vertex < 0
                || index_count < 0
                || first_index < 0
                || first_vertex as usize + vc as usize > vertices
                || first_index as usize + index_count as usize > index_counts[position] as usize
            {
                return Err("model: bad material range".into());
            }
            materials.push(MaterialRange {
                name,
                first_vertex: first_vertex as usize,
                vertex_count: vc as usize,
                first_index: first_index as usize,
                index_count: index_count as usize,
            });
        }
        recs.push(Rec {
            skinned,
            vertices,
            index_offset,
            bounds,
            materials,
        });
    }
    if r.pos != geometry {
        return Err("model: header end mismatch".into());
    }
    let mut starts: Vec<usize> = recs
        .iter()
        .map(|rec| geometry + rec.index_offset - 8)
        .collect();
    starts.push(data.len());
    let mut model = Model::default();
    for (i, rec) in recs.iter().enumerate() {
        let start = starts[i];
        let end = starts[i + 1];
        if start < geometry || end < start || end > data.len() {
            return Err("model: bad block range".into());
        }
        let mut b = Reader { data, pos: start };
        let index_bytes = b.u32()? as usize;
        if b.u32()? != 2
            || index_bytes != index_counts[i] as usize * 2
            || !index_counts[i].is_multiple_of(3)
        {
            return Err("model: bad index block".into());
        }
        let io = b.skip(index_bytes)?;
        let indices: Vec<u16> = data[io..io + index_bytes]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|x| u16::from_le_bytes(*x))
            .collect();
        if indices.iter().any(|&x| x as usize >= rec.vertices) {
            return Err("model: index out of range".into());
        }
        let (positions, uvs) = if rec.skinned {
            let uv_start = b.skip(20 * rec.vertices)?;
            let main_start = b.skip(52 * rec.vertices)?;
            let _ = (b.skip(20 * rec.vertices)?, b.skip(rec.vertices)?);
            (
                read_vec3(data, main_start + 4, 52, rec.vertices),
                read_vec2(data, uv_start, 20, rec.vertices),
            )
        } else {
            let pos_start = b.skip(12 * rec.vertices)?;
            let attr_start = b.skip(48 * rec.vertices)?;
            let _ = b.skip(16 * extras[i] as usize)?;
            (
                read_vec3(data, pos_start, 12, rec.vertices),
                read_vec2(data, attr_start + 28, 48, rec.vertices),
            )
        };
        model.submeshes.push(Submesh {
            skinned: rec.skinned,
            bounds: rec.bounds,
            materials: rec.materials.clone(),
            positions,
            uvs,
            indices,
        });
    }
    Ok(model)
}
