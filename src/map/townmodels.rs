//! Grouped `.2` models placed by `.o3d` visuals inside media environment
//! archives such as `world/environments/Zone_02/zone02_town`.

use crate::hash::crc64;
use crate::map::modelmesh::{self, Model};
use crate::map::propmesh::{self, PropMesh};
use crate::map::texmap::ResourceDir;
use crate::obsp::payload::{self, ObjectValue, Value};
use crate::pack::obp_table;
use crate::Result;
use std::collections::{HashMap, HashSet};

type Mat = [[f32; 4]; 4];
type Point = [f32; 3];

fn ident() -> Mat {
    [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

fn mul(a: Mat, b: Mat) -> Mat {
    let mut out = [[0.0; 4]; 4];
    for (r, row) in out.iter_mut().enumerate() {
        for (c, cell) in row.iter_mut().enumerate() {
            *cell = (0..4).map(|k| a[r][k] * b[k][c]).sum();
        }
    }
    out
}

fn rotation(axis: usize, degrees: f32) -> Mat {
    let (s, c) = degrees.to_radians().sin_cos();
    let (i, j) = [(1, 2), (2, 0), (0, 1)][axis];
    let mut m = ident();
    m[i][i] = c;
    m[i][j] = -s;
    m[j][i] = s;
    m[j][j] = c;
    m
}

fn array3(v: Option<&Value>) -> Point {
    let Some(Value::Array(items)) = v else {
        return [0.0; 3];
    };
    let num = |i: usize| match items.get(i) {
        Some(Value::Float(x)) => *x,
        Some(Value::Int(x)) => *x as f32,
        _ => 0.0,
    };
    [num(0), num(1), num(2)]
}

fn child<'a>(o: &'a ObjectValue, name: &str) -> Option<&'a Value> {
    o.properties
        .iter()
        .find(|p| p.name.eq_ignore_ascii_case(name))
        .map(|p| &p.value)
}

fn node_matrix(o: &ObjectValue) -> Mat {
    let [x, y, z] = array3(child(o, "Position"));
    let [rx, ry, rz] = array3(child(o, "Rotation"));
    let mut m = ident();
    m[0][3] = x;
    m[1][3] = y;
    m[2][3] = z;
    for (axis, angle) in [(2, rz), (1, ry), (0, rx)] {
        if angle != 0.0 {
            m = mul(m, rotation(axis, angle));
        }
    }
    m
}

fn collect_nodes(v: &Value, parent: Mat, out: &mut HashMap<String, Mat>) {
    let Value::Object(o) = v else { return };
    let mut world = parent;
    if o.class_ref.as_deref() == Some("Node3D") {
        world = mul(parent, node_matrix(o));
        if let Some(name) = child(o, "Name").and_then(text) {
            out.entry(name.to_lowercase()).or_insert(world);
        }
    }
    if let Some(Value::Array(children)) = child(o, "Children") {
        for child in children {
            collect_nodes(child, world, out);
        }
    }
}

fn transform(m: &Mat, p: Point) -> Point {
    [
        m[0][0] * p[0] + m[0][1] * p[1] + m[0][2] * p[2] + m[0][3],
        m[1][0] * p[0] + m[1][1] * p[1] + m[1][2] * p[2] + m[1][3],
        m[2][0] * p[0] + m[2][1] * p[1] + m[2][2] * p[2] + m[2][3],
    ]
}

struct Visual {
    name: String,
    mesh_id: usize,
    node: Option<String>,
    skinned: bool,
}

fn text(v: &Value) -> Option<&str> {
    match v {
        Value::Str(s) | Value::Ref(s) => Some(s),
        _ => None,
    }
}

fn visuals(p: &payload::Payload, nodes: &HashMap<String, Mat>) -> Vec<Visual> {
    let mut found = Vec::new();
    let mut lower = HashSet::new();
    let Some(Value::Array(items)) = p.get("Visuals").map(|p| &p.value) else {
        return found;
    };
    for item in items {
        let Value::Object(o) = item else { continue };
        let kind = o.class_ref.as_deref().unwrap_or("");
        if !matches!(kind, "StaticMeshVisual" | "SkinMeshVisual" | "ClothVisual") {
            continue;
        }
        let (Some(name), Some(Value::Int(id))) =
            (child(o, "MeshName").and_then(text), child(o, "MeshID"))
        else {
            continue;
        };
        let node = child(o, "RefNode").and_then(text).map(str::to_lowercase);
        found.push(Visual {
            name: name.to_lowercase(),
            mesh_id: *id as usize,
            node,
            skinned: kind != "StaticMeshVisual",
        });
        if let Some(Value::Array(lods)) = child(o, "LODMeshID") {
            for lod in lods.iter().skip(1) {
                if let Value::Int(id) = lod {
                    lower.insert((name.to_lowercase(), *id as usize));
                }
            }
        }
    }
    let _ = nodes;
    found.retain(|v| !lower.contains(&(v.name.clone(), v.mesh_id)));
    found
}

/// Decode one environment archive's grouped models and `.o3d` placements.
pub fn parse_group_models(carved: &[u8], decompressed: &[u8]) -> Result<Vec<PropMesh>> {
    let table = obp_table::parse(carved)?;
    let Some(dir) = ResourceDir::parse(&carved[..carved.len().min(4096)]) else {
        return Ok(Vec::new());
    };
    let Some(group) = dir.groups.iter().find(|g| g.field0 == 2) else {
        return Ok(Vec::new());
    };
    let model_members: Vec<usize> = table
        .members
        .iter()
        .enumerate()
        .filter(|(_, m)| m.type_id == 2)
        .map(|(i, _)| i)
        .collect();
    if group.hashes.len() != model_members.len() {
        return Err("group models: resource hash order does not match .2 members".into());
    }
    let hash_to_member: HashMap<u64, usize> = group
        .hashes
        .iter()
        .copied()
        .zip(model_members.iter().copied())
        .collect();
    let o3d_members: Vec<usize> = table
        .members
        .iter()
        .enumerate()
        .filter(|(_, m)| m.type_id == 1)
        .map(|(i, _)| i)
        .collect();
    let o3ds = obp_table::extract_members(carved, &table, &o3d_members)?;
    let models = obp_table::extract_members(carved, &table, &model_members)?;
    let mut parsed: HashMap<usize, Model> = HashMap::new();
    let mut bad_models = HashSet::new();
    for (idx, bytes) in &models {
        match modelmesh::parse_model(bytes) {
            Ok(m) => {
                parsed.insert(*idx, m);
            }
            Err(_) => {
                bad_models.insert(*idx);
            }
        }
    }
    let colors = propmesh::material_colors(decompressed);
    let mut out = Vec::new();
    for (_, bytes) in &o3ds {
        let Ok(p) = payload::parse_payload(bytes) else {
            continue;
        };
        let mut nodes = HashMap::new();
        if let Some(Value::Object(sk)) = p.get("Skeleton").map(|p| &p.value) {
            if let Some(Value::Array(children)) = child(sk, "Children") {
                for child in children {
                    collect_nodes(child, ident(), &mut nodes);
                }
            }
        }
        for visual in visuals(&p, &nodes) {
            let hash = crc64(visual.name.trim_end_matches(".2").as_bytes());
            let Some(&member) = hash_to_member.get(&hash) else {
                continue;
            };
            if bad_models.contains(&member) {
                continue;
            }
            let Some(model) = parsed.get(&member) else {
                continue;
            };
            let Some(submesh) = model.submeshes.get(visual.mesh_id) else {
                continue;
            };
            let matrix = if visual.skinned {
                ident()
            } else {
                visual
                    .node
                    .as_ref()
                    .and_then(|n| nodes.get(n))
                    .copied()
                    .unwrap_or_else(ident)
            };
            let positions: Vec<Point> = submesh
                .positions
                .iter()
                .map(|&p| transform(&matrix, p))
                .collect();
            let uvs: Vec<[f32; 2]> = submesh.uvs.iter().map(|&[u, v]| [u, v + 1.0]).collect();
            let material = submesh
                .materials
                .first()
                .map(|m| m.name.clone())
                .unwrap_or_else(|| visual.name.clone());
            let color = colors
                .get(&material)
                .copied()
                .or_else(|| colors.get(&visual.name).copied())
                .unwrap_or([142, 137, 126]);
            out.push(PropMesh {
                name: visual.name.clone(),
                material,
                positions,
                indices: submesh.indices.clone(),
                uvs,
                color,
            });
        }
    }
    Ok(out)
}
