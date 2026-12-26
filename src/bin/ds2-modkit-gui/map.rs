use eframe::egui;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ds2_modkit::map::{propmesh, roommat, roommesh, texmap, townmodels, worldmap};
use ds2_modkit::obsp::payload as obsp_payload;
use ds2_modkit::pack::{dds, manifest, obpk, upak};

use crate::app::App;
use crate::mapdrag;
use crate::render;

/// One decoded maps room: full payload name, mesh, material keys, material
/// diffuse bindings.
pub(crate) type DecodedRoom = (
    String,
    roommesh::RoomMesh,
    HashSet<String>,
    HashMap<String, propmesh::MaterialTex>,
);

/// A triangle with optional per-corner UVs (room/prop raster input).
pub(crate) type TriWithUv = ([[f32; 3]; 3], Option<[[f32; 2]; 3]>);

const MAX_MAP_COORD: f32 = 1.0e9;
const MAX_ROOM_LOCAL_COORD: f32 = 1.0e7 + 16.0;
const MAP_ROOM_BUDGET: usize = 48;
const MAP_PROP_BUDGET: usize = 4096;

fn finite_sphere_bounds(center: [f32; 3], radius: f32) -> Option<([f32; 3], [f32; 3])> {
    if !radius.is_finite() || radius < 0.0 || !center.iter().all(|v| v.is_finite()) {
        return None;
    }
    let lo = [0, 1, 2].map(|k| center[k] - radius);
    let hi = [0, 1, 2].map(|k| center[k] + radius);
    (lo.iter().chain(&hi).all(|v| v.is_finite())).then_some((lo, hi))
}

/// Map-view camera cache key: `(yaw, pitch, dist, target, screen size)`.
pub(crate) type MapRoomCam = (f32, f32, f32, [f32; 3], [usize; 2]);

#[derive(Clone, Copy)]
pub(crate) struct MapEdit {
    pub(crate) pos: [f32; 3],
    pub(crate) rot: Option<[f32; 3]>,
}

/// One decoded maps room, ready for the z-buffer rasterizer.
pub(crate) struct RoomLayer {
    pub(crate) tris: Vec<TriWithUv>,
    /// Material color per triangle, `None` while unclassified.
    pub(crate) tri_colors: Vec<Option<[u8; 3]>>,
    /// Diffuse texture per triangle (index into the app texture table,
    /// `u32::MAX` = no texture).
    pub(crate) tri_tex: Vec<u32>,
    /// Per-batch triangle ranges into `tris`.
    pub(crate) batch_ranges: Vec<(usize, usize)>,
    /// Triangle-shape fingerprints per batch (for re-classification).
    pub(crate) batch_fps: Vec<roommat::Fingerprint>,
    /// Material name per batch after classification.
    pub(crate) batch_mats: Vec<Option<String>>,
    /// Material keys the room defines (classification filter).
    pub(crate) mats: HashSet<String>,
    pub(crate) center: [f32; 3],
    pub(crate) radius: f32,
}

pub(crate) struct PropLayer {
    pub(crate) tris: Vec<([[f32; 3]; 3], [u8; 3])>,
    pub(crate) tri_uv: Vec<Option<[[f32; 2]; 3]>>,
    pub(crate) tri_tex: Vec<u32>,
    pub(crate) center: [f32; 3],
    pub(crate) radius: f32,
    /// Index into `App.map_objects` (cleared whenever that list is reloaded).
    pub(crate) object: usize,
    local_verts: Vec<[f32; 3]>,
    tri_indices: Vec<[usize; 3]>,
    color: [u8; 3],
    /// Normalized material key, kept so texture invalidation can rebind this
    /// layer without rescanning the zone assets.
    tex_key: String,
    applied_pos: [f32; 3],
    applied_rot: [f32; 3],
}

impl PropLayer {
    fn new(
        object: usize,
        mesh: &propmesh::PropMesh,
        rot: [f32; 3],
        pos: [f32; 3],
        tex_key: String,
        tex_id: u32,
    ) -> Self {
        let mesh_uvs = (mesh.uvs.len() >= mesh.positions.len()).then_some(&mesh.uvs);
        let mut tri_indices = Vec::with_capacity(mesh.indices.len() / 3);
        let mut tri_uv = Vec::with_capacity(mesh.indices.len() / 3);
        for t in mesh.indices.as_chunks::<3>().0 {
            let (a, b, c) = (t[0] as usize, t[1] as usize, t[2] as usize);
            if a < mesh.positions.len() && b < mesh.positions.len() && c < mesh.positions.len() {
                tri_indices.push([a, b, c]);
                tri_uv.push(mesh_uvs.map(|uv| [uv[a], uv[b], uv[c]]));
            }
        }
        let mut layer = Self {
            tris: Vec::with_capacity(tri_indices.len()),
            tri_uv,
            tri_tex: vec![tex_id; tri_indices.len()],
            center: [0.0; 3],
            radius: 0.0,
            object,
            local_verts: mesh.positions.clone(),
            tri_indices,
            color: mesh.color,
            tex_key,
            applied_pos: pos,
            applied_rot: rot,
        };
        layer.recompute(rot, pos);
        layer
    }

    fn recompute(&mut self, rot: [f32; 3], pos: [f32; 3]) {
        let world = propmesh::transform(&self.local_verts, rot, pos);
        self.tris.clear();
        self.tris.reserve_exact(self.tri_indices.len());
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        for idx in &self.tri_indices {
            let p = [world[idx[0]], world[idx[1]], world[idx[2]]];
            for v in p {
                for k in 0..3 {
                    lo[k] = lo[k].min(v[k]);
                    hi[k] = hi[k].max(v[k]);
                }
            }
            self.tris.push((p, self.color));
        }
        if self.tris.is_empty() {
            self.center = [0.0; 3];
            self.radius = 0.0;
        } else {
            self.center = [0, 1, 2].map(|k| (lo[k] + hi[k]) * 0.5);
            self.radius = (0..3)
                .map(|k| (hi[k] - self.center[k]).abs())
                .fold(0.0f32, f32::max);
        }
        self.applied_pos = pos;
        self.applied_rot = rot;
    }

    /// Move already-decoded geometry to its object's current pending pose.
    pub(crate) fn apply_pose(&mut self, rot: [f32; 3], pos: [f32; 3]) -> bool {
        let same = self
            .applied_pos
            .iter()
            .zip(pos)
            .all(|(a, b)| a.to_bits() == b.to_bits())
            && self
                .applied_rot
                .iter()
                .zip(rot)
                .all(|(a, b)| a.to_bits() == b.to_bits());
        if !same {
            self.recompute(rot, pos);
        }
        !same
    }

    fn apply_textures(&mut self, by_name: &HashMap<String, u32>) {
        let id = by_name.get(&self.tex_key).copied().unwrap_or(u32::MAX);
        self.tri_tex = vec![id; self.tris.len()];
    }
}

impl RoomLayer {
    fn new(room: &roommesh::RoomMesh) -> Self {
        let mut tris: Vec<TriWithUv> = Vec::new();
        let mut batch_ranges = Vec::with_capacity(room.batches.len());
        let mut batch_fps = Vec::with_capacity(room.batches.len());
        for b in &room.batches {
            let start = tris.len();
            let uv_ok = b.uvs.len() >= b.positions.len();
            let mut accepted_indices = Vec::new();
            for t in b.indices.as_chunks::<3>().0 {
                let (a, b2, c) = (t[0] as usize, t[1] as usize, t[2] as usize);
                if a >= b.positions.len() || b2 >= b.positions.len() || c >= b.positions.len() {
                    continue;
                }
                let local = [b.positions[a], b.positions[b2], b.positions[c]];
                if !local.iter().all(|p| {
                    p.iter()
                        .all(|v| v.is_finite() && v.abs() <= MAX_ROOM_LOCAL_COORD)
                }) {
                    continue;
                }
                let p = [
                    room.world_position(local[0]),
                    room.world_position(local[1]),
                    room.world_position(local[2]),
                ];
                if !p
                    .iter()
                    .all(|p| p.iter().all(|v| v.is_finite() && v.abs() <= MAX_MAP_COORD))
                {
                    continue;
                }
                let uv = uv_ok.then(|| [b.uvs[a], b.uvs[b2], b.uvs[c]]);
                tris.push((p, uv));
                accepted_indices.extend_from_slice(t);
            }
            batch_ranges.push((start, tris.len()));
            batch_fps.push(if accepted_indices.is_empty() {
                roommat::Fingerprint::new()
            } else {
                roommat::fingerprint(&b.positions, &accepted_indices)
            });
        }
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        for (p, _) in &tris {
            for v in p {
                for k in 0..3 {
                    lo[k] = lo[k].min(v[k]);
                    hi[k] = hi[k].max(v[k]);
                }
            }
        }
        let center = if tris.is_empty() {
            if room
                .origin
                .iter()
                .all(|v| v.is_finite() && v.abs() <= MAX_MAP_COORD)
            {
                room.origin
            } else {
                [0.0; 3]
            }
        } else {
            [0, 1, 2].map(|k| (lo[k] + hi[k]) * 0.5)
        };
        let radius = if tris.is_empty() {
            0.0
        } else {
            (0..3)
                .map(|k| (hi[k] - center[k]).abs())
                .fold(0.0f32, f32::max)
        };
        let tri_colors = vec![None; tris.len()];
        let tri_tex = vec![u32::MAX; tris.len()];
        Self {
            tris,
            tri_colors,
            tri_tex,
            batch_ranges,
            batch_fps,
            batch_mats: vec![None; room.batches.len()],
            mats: HashSet::new(),
            center,
            radius,
        }
    }

    /// Assign a flat material color per batch from the zone database.
    fn apply_materials(&mut self, db: &roommat::SourceDb) {
        for (bi, fp) in self.batch_fps.iter().enumerate() {
            let (start, end) = self.batch_ranges[bi];
            let class = roommat::classify_fp(fp, db, Some(&self.mats));
            let color = class
                .as_ref()
                .map(|(name, _)| db.colors.get(name).copied().unwrap_or([150, 150, 150]));
            self.batch_mats[bi] = class.map(|(name, _)| name);
            let n = self.tri_colors.len();
            for c in &mut self.tri_colors[start..end.min(n)] {
                *c = color;
            }
        }
    }

    /// Bind per-batch diffuse textures from the app texture table, matching
    /// the classified source-mesh name to the room's material definitions
    /// through the same normalized key.
    fn apply_textures(&mut self, by_name: &HashMap<String, u32>) {
        for (bi, mat) in self.batch_mats.iter().enumerate() {
            let Some(name) = mat else { continue };
            let Some(id) = by_name.get(&roommat::material_key(name)) else {
                continue;
            };
            let (start, end) = self.batch_ranges[bi];
            let n = self.tri_tex.len();
            for t in &mut self.tri_tex[start..end.min(n)] {
                *t = *id;
            }
        }
    }
}

impl App {
    pub(crate) fn load_map_worlds(&mut self) {
        self.map_world_names.clear();
        let Ok(data) = std::fs::read(self.media.join("worlds.bin")) else {
            self.log("map: worlds.bin not found");
            return;
        };
        match worldmap::parse_worlds(&data) {
            Ok(worlds) => {
                self.map_world_names = worlds.iter().map(|w| w.name.clone()).collect();
                self.log(format!("map: {} worlds", worlds.len()));
            }
            Err(e) => self.log(format!("map: {e}")),
        }
    }

    fn set_map_object_list(&mut self, objects: Vec<worldmap::PlacedObject>) {
        self.map_objects = objects;
        self.map_classes.clear();
        let mut hist: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
        for o in &self.map_objects {
            *hist.entry(o.class.as_str()).or_default() += 1;
        }
        let mut list: Vec<(String, usize)> =
            hist.into_iter().map(|(c, n)| (c.to_string(), n)).collect();
        list.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
        self.map_classes = list;
    }

    pub(crate) fn load_map_objects(&mut self, idx: usize) {
        self.map_objects.clear();
        self.map_selected = None;
        self.props_for = None;
        self.selected_props.clear();
        self.map_edits.clear();
        self.map_drag = None;
        // Preview layers index into map_objects; indices change on reload.
        self.map_props.clear();
        self.map_room_cam = None;
        let Ok(data) = std::fs::read(self.media.join("worlds.bin")) else {
            self.log("map: worlds.bin not found");
            return;
        };
        let Ok(worlds) = worldmap::parse_worlds(&data) else {
            self.log("map: bad worlds.bin");
            return;
        };
        let Some(w) = worlds.get(idx) else { return };
        match worldmap::collect_objects(&data, w) {
            Ok(objects) => {
                self.log(format!("map: {} objects in {}", objects.len(), w.name));
                if !objects.is_empty() {
                    let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
                    for o in &objects {
                        for k in 0..3 {
                            lo[k] = lo[k].min(o.position[k]);
                            hi[k] = hi[k].max(o.position[k]);
                        }
                    }
                    self.cam_target = [0, 1, 2].map(|k| (lo[k] + hi[k]) * 0.5);
                    let span = (0..3).map(|k| hi[k] - lo[k]).fold(0.0f32, f32::max);
                    self.cam_dist = span.max(2000.0) * 1.2;
                }
                self.set_map_object_list(objects);
                self.map_class_on.clear();
            }
            Err(e) => self.log(format!("map: {e}")),
        }
    }

    pub(crate) fn class_enabled(&self, class: &str) -> bool {
        *self.map_class_on.get(class).unwrap_or(&true)
    }

    pub(crate) fn select_first_object(&mut self) {
        self.map_selected = self
            .map_objects
            .iter()
            .position(|o| self.class_enabled(&o.class));
    }

    /// Re-read the selected object's blob and snapshot all of its properties.
    pub(crate) fn refresh_selected_props(&mut self) {
        self.selected_props.clear();
        let Some(i) = self.map_selected else {
            return;
        };
        let o = &self.map_objects[i];
        let Ok(data) = std::fs::read(self.media.join("worlds.bin")) else {
            return;
        };
        let (boff, bsize) = (o.blob_offset, o.blob_size);
        let Some(blob) = data.get(boff..boff + bsize) else {
            return;
        };
        let Ok(parsed) = obsp_payload::parse_payload(blob) else {
            return;
        };
        let Some(target) = obsp_payload::resolve_path(blob, &parsed, &o.path) else {
            return;
        };
        if let obsp_payload::Value::Object(obj) = &target.value {
            for p in &obj.properties {
                let v: String = format!("{}", p.value).chars().take(120).collect();
                self.selected_props.push((p.name.clone(), v));
            }
        }
    }

    pub(crate) fn object_position(&self, i: usize) -> [f32; 3] {
        self.map_edits
            .get(&i)
            .map(|e| e.pos)
            .unwrap_or(self.map_objects[i].position)
    }

    fn object_rotation(&self, i: usize) -> Option<[f32; 3]> {
        self.map_edits
            .get(&i)
            .and_then(|e| e.rot)
            .or(self.map_objects[i].rotation)
    }

    pub(crate) fn set_position_edit(&mut self, i: usize, pos: [f32; 3]) {
        let rot = self.map_edits.get(&i).and_then(|e| e.rot);
        self.map_edits.insert(i, MapEdit { pos, rot });
        self.refresh_prop_previews_for(i);
    }

    pub(crate) fn set_rotation_edit(&mut self, i: usize, rot: [f32; 3]) {
        let pos = self.object_position(i);
        self.map_edits.insert(
            i,
            MapEdit {
                pos,
                rot: Some(rot),
            },
        );
        self.refresh_prop_previews_for(i);
    }

    fn refresh_prop_previews_for(&mut self, i: usize) {
        let Some(o) = self.map_objects.get(i) else {
            return;
        };
        let edit = self.map_edits.get(&i);
        let pos = edit.map(|e| e.pos).unwrap_or(o.position);
        let rot = edit.and_then(|e| e.rot).or(o.rotation).unwrap_or([0.0; 3]);
        let mut changed = false;
        for layer in &mut self.map_props {
            if layer.object == i {
                changed |= layer.apply_pose(rot, pos);
            }
        }
        if changed {
            self.map_room_cam = None;
        }
    }

    /// Re-pose every decoded prop from its object and pending edit. Called once
    /// per Map frame so direct map_edits mutations (revert/revertall) also show.
    fn sync_prop_previews(&mut self) {
        let mut changed = false;
        for layer in &mut self.map_props {
            let Some(o) = self.map_objects.get(layer.object) else {
                continue;
            };
            let edit = self.map_edits.get(&layer.object);
            let pos = edit.map(|e| e.pos).unwrap_or(o.position);
            let rot = edit.and_then(|e| e.rot).or(o.rotation).unwrap_or([0.0; 3]);
            changed |= layer.apply_pose(rot, pos);
        }
        if changed {
            self.map_room_cam = None;
        }
    }

    fn begin_map_drag(&mut self, rect: egui::Rect, press: egui::Pos2, pointer: egui::Pos2) {
        let Some(i) = self.nearest_map_marker(rect, press) else {
            return;
        };
        let start = self.object_position(i);
        let center = rect.center();
        let Some(press_hit) = self.map_camera().plane_hit_z(
            [press.x, press.y],
            [center.x, center.y],
            rect.height(),
            start[2],
        ) else {
            return;
        };
        self.map_drag = Some(mapdrag::MapDrag::begin(i, start, press_hit));
        self.map_selected = Some(i);
        self.move_map_drag(rect, pointer);
    }

    fn move_map_drag(&mut self, rect: egui::Rect, pointer: egui::Pos2) {
        let Some(drag) = self.map_drag.clone() else {
            return;
        };
        if drag.object >= self.map_objects.len() {
            self.map_drag = None;
            return;
        }
        let center = rect.center();
        let Some(hit) = self.map_camera().plane_hit_z(
            [pointer.x, pointer.y],
            [center.x, center.y],
            rect.height(),
            drag.plane_z,
        ) else {
            return;
        };
        let pos = drag.position(hit);
        self.map_selected = Some(drag.object);
        self.set_position_edit(drag.object, pos);
    }

    /// Patch the pending position edits into a copy of worlds.bin.
    pub(crate) fn save_map(&mut self) -> String {
        let path = self.media.join("worlds.bin");
        let Ok(data) = std::fs::read(&path) else {
            self.log("map: worlds.bin not found");
            return "err: worlds.bin not found".into();
        };
        if self.map_edits.is_empty() {
            return "saved worlds.bin patched 0 failed 0".into();
        }
        let mut order: Vec<usize> = self.map_edits.keys().copied().collect();
        order.sort_unstable();
        let mut pose_edits = Vec::with_capacity(order.len());
        for i in order {
            let (Some(o), Some(edit)) = (self.map_objects.get(i), self.map_edits.get(&i)) else {
                let msg = format!("edit refers to missing object {i}");
                self.log(format!("map: save failed: {msg}"));
                return format!("err: {msg}");
            };
            pose_edits.push(worldmap::ObjectPoseEdit {
                blob_offset: o.blob_offset,
                blob_size: o.blob_size,
                path: &o.path,
                position: edit.pos,
                rotation: edit.rot,
            });
        }
        let patched = pose_edits.len();
        let data = match worldmap::patch_object_poses(&data, &pose_edits) {
            Ok(data) => data,
            Err(e) => {
                let msg = format!("save validation failed: {e}");
                self.log(format!("map: {msg}"));
                return format!("err: {msg}");
            }
        };
        let bak = self.media.join("worlds.bin.bak");
        if !bak.exists() {
            if let Err(e) = std::fs::copy(&path, &bak) {
                self.log(format!("map: backup failed: {e}"));
                return format!("err: backup failed: {e}");
            }
        }
        if let Err(e) = write_worlds_atomic(&path, &data) {
            self.log(format!("map: save failed: {e}"));
            return format!("err: save failed: {e}");
        }

        let selected_key = self
            .map_selected
            .and_then(|i| self.map_objects.get(i))
            .map(|o| (o.blob_offset, o.blob_size, o.class.clone(), o.path.clone()));
        let world_idx = self.map_world;
        self.map_edits.clear();
        self.map_drag = None;
        self.log(format!(
            "map: saved worlds.bin ({patched} objects patched, 0 failed); backup at {}",
            bak.display()
        ));

        // Reload the saved file (not the candidate) so every later move and
        // inspector snapshot uses what is actually on disk.
        let reloaded = std::fs::read(&path).ok().and_then(|file| {
            let worlds = worldmap::parse_worlds(&file).ok()?;
            let w = worlds.get(world_idx?)?;
            worldmap::collect_objects(&file, w).ok()
        });
        if let Some(objects) = reloaded {
            self.set_map_object_list(objects);
            self.map_selected = selected_key.and_then(|(off, size, class, path)| {
                self.map_objects.iter().position(|o| {
                    o.blob_offset == off
                        && o.blob_size == size
                        && o.class == class
                        && o.path == path
                })
            });
            self.props_for = None;
            self.refresh_selected_props();
            self.props_for = self.map_selected;
            self.sync_prop_previews();
        } else {
            self.map_selected = None;
            self.props_for = None;
            self.selected_props.clear();
            self.log("map: saved, but objects could not be reloaded from disk");
        }
        format!("saved worlds.bin patched {patched} failed 0")
    }

    /// Spawn a clone of the selected object at `pos`, or delete the selected
    /// object (`spawn = None`). Writes worlds.bin immediately with a one-time
    /// .bak and reloads the object list.
    pub(crate) fn map_struct_edit(&mut self, spawn: Option<[f32; 3]>) -> String {
        if !self.map_edits.is_empty() {
            return "err: save or revert pending moves first".into();
        }
        let Some(i) = self.map_selected else {
            return "err: no selection".into();
        };
        let Some(world_idx) = self.map_world else {
            return "err: no world".into();
        };
        let o = &self.map_objects[i];
        let (boff, bsize, path, cls) =
            (o.blob_offset, o.blob_size, o.path.clone(), o.class.clone());
        let path_file = self.media.join("worlds.bin");
        let Ok(mut data) = std::fs::read(&path_file) else {
            return "err: worlds.bin not found".into();
        };
        let result = match spawn {
            Some(pos) => worldmap::spawn_object(&mut data, boff, bsize, &path, pos),
            None => worldmap::delete_object(&mut data, boff, bsize, &path).map(|()| path.clone()),
        };
        let new_path = match result {
            Ok(new_path) => new_path,
            Err(e) => {
                self.log(format!("map: edit failed: {e}"));
                return format!("err: {e}");
            }
        };
        let bak = self.media.join("worlds.bin.bak");
        if !bak.exists() {
            if let Err(e) = std::fs::copy(&path_file, &bak) {
                self.log(format!("map: backup failed: {e}"));
                return format!("err: backup failed: {e}");
            }
        }
        if let Err(e) = write_worlds_atomic(&path_file, &data) {
            self.log(format!("map: write failed: {e}"));
            return format!("err: write failed: {e}");
        }
        let action = if spawn.is_some() {
            "spawned"
        } else {
            "deleted"
        };
        self.log(format!(
            "map: {action} {cls} {path} -> {new_path}; worlds.bin {} B",
            data.len()
        ));
        self.load_map_objects(world_idx);
        if spawn.is_some() {
            self.map_selected = self
                .map_objects
                .iter()
                .position(|o| o.path == new_path && o.class == cls);
            if let Some(idx) = self.map_selected {
                self.cam_target = self.map_objects[idx].position;
            }
        } else {
            self.select_first_object();
        }
        format!("{action} {new_path}")
    }

    /// Maps-package environment assets as `(lowercased tail, full name)`,
    /// longest tail first (for prefix matching).
    fn maps_assets(&self) -> Result<Vec<(String, String)>, String> {
        let data = std::fs::read(self.media.join("manifest.bin"))
            .map_err(|e| format!("err: manifest.bin: {e}"))?;
        let m = manifest::parse(&data).map_err(|e| format!("err: bad manifest.bin: {e}"))?;
        let mut assets: Vec<(String, String)> = Vec::new();
        for f in m.files.iter().filter(|f| f.pkg_idx != 0xFF) {
            let pkg = m
                .packages
                .get(f.pkg_idx as usize)
                .map(String::as_str)
                .unwrap_or("");
            if pkg != "maps" {
                continue;
            }
            let full = m.full_name(f);
            if let Some(tail) = full.strip_prefix("environments/") {
                if tail.starts_with("terrain") {
                    continue;
                }
                assets.push((tail.to_lowercase(), full));
            }
        }
        assets.sort_by_key(|(t, _)| std::cmp::Reverse(t.len()));
        Ok(assets)
    }

    /// Asset for a region name: tail equals the name or ends with `_<name>`.
    fn region_asset<'a>(assets: &'a [(String, String)], name: &str) -> Option<&'a str> {
        let name = name.to_lowercase();
        assets
            .iter()
            .filter(|(t, _)| *t == name || t.ends_with(&format!("_{name}")))
            .min_by_key(|(t, _)| t.len())
            .map(|(_, full)| full.as_str())
    }

    /// Load the maps room whose region contains (or is nearest to) the camera
    /// target. Region membership comes from `RegionData` + the `RegionCell` /
    /// `RegionPortal` references in `worlds.bin`, so it works for worlds whose
    /// portal names are generic (`dlc1_world`).
    pub(crate) fn load_nearest_room(&mut self) -> String {
        if self.map_objects.is_empty() {
            return "err: load a world first".into();
        }
        let assets = match self.maps_assets() {
            Ok(a) => a,
            Err(e) => return e,
        };

        // 1. Region-based lookup: RegionData name -> asset whose tail is
        //    `<name>` or ends with `_<name>`.
        if let Some(world_idx) = self.map_world {
            let wname = self.map_world_names[world_idx].clone();
            if let Ok(wfile) = std::fs::read(self.media.join("worlds.bin")) {
                if let Ok(worlds) = worldmap::parse_worlds(&wfile) {
                    if let Some(w) = worlds.iter().find(|w| w.name == wname) {
                        if let Some(id) = worldmap::nearest_region(&wfile, w, self.cam_target) {
                            if let Some(region) = worldmap::regions(&wfile, w)
                                .ok()
                                .and_then(|rs| rs.into_iter().find(|r| r.id == id))
                            {
                                if let Some(full) = Self::region_asset(&assets, &region.name) {
                                    let full = full.to_string();
                                    let msg = self.load_room_mesh(&full);
                                    return format!("{msg} (region {} {})", region.id, region.name);
                                }
                                self.log(format!(
                                    "map: region {} {} has no maps asset",
                                    region.id, region.name
                                ));
                            }
                        }
                    }
                }
            }
        }

        // 2. Fallback: match region/portal object names against asset tails.
        let mut best: Option<(f32, String)> = None;
        for o in &self.map_objects {
            let class = o.class.to_lowercase();
            if !class.contains("region") && !class.contains("portal") {
                continue;
            }
            let name = o.name.to_lowercase();
            let Some((_, asset)) = assets.iter().find(|(t, _)| name.starts_with(t)) else {
                continue;
            };
            let d = [0, 1, 2]
                .map(|k| (o.position[k] - self.cam_target[k]).powi(2))
                .into_iter()
                .sum::<f32>();
            if best.as_ref().is_none_or(|(bd, _)| d < *bd) {
                best = Some((d, asset.clone()));
            }
        }
        let Some((d2, asset)) = best else {
            return "err: no region matches a maps asset".into();
        };
        let msg = self.load_room_mesh(&asset);
        format!("{msg} (nearest portal at {:.0} units)", d2.sqrt())
    }

    /// Decode every room asset referenced by the current world's regions on a
    /// pool of background worker threads; results stream into `map_rooms`.
    pub(crate) fn queue_world_rooms(&mut self) -> String {
        let Some(world_idx) = self.map_world else {
            return "err: no world".into();
        };
        let wname = self.map_world_names[world_idx].clone();
        let Ok(wfile) = std::fs::read(self.media.join("worlds.bin")) else {
            return "err: worlds.bin not found".into();
        };
        let Ok(worlds) = worldmap::parse_worlds(&wfile) else {
            return "err: bad worlds.bin".into();
        };
        let Some(w) = worlds.iter().find(|w| w.name == wname) else {
            return format!("err: world {wname} not found");
        };
        let Ok(regions) = worldmap::regions(&wfile, w) else {
            return "err: no region table".into();
        };
        let assets = match self.maps_assets() {
            Ok(a) => a,
            Err(e) => return e,
        };
        let names: Vec<(String, [f32; 3])> = self
            .map_objects
            .iter()
            .filter(|o| o.position.iter().all(|v| v.is_finite()))
            .map(|o| (o.name.to_lowercase(), o.position))
            .filter(|(name, _)| !name.is_empty())
            .collect();
        let focus = worldmap::nearest_region(&wfile, w, self.cam_target);
        let mut candidates: Vec<(f32, String, String)> = Vec::new();
        let mut seen: HashMap<String, usize> = HashMap::new();
        let mut missing = 0usize;
        for r in &regions {
            let Some(asset) = Self::region_asset(&assets, &r.name) else {
                missing += 1;
                continue;
            };
            let rn = r.name.to_lowercase();
            let prefix = format!("{rn}_");
            let mut best = (focus == Some(r.id)).then_some(0.0f32);
            for (name, pos) in &names {
                if name == &rn || name.starts_with(&prefix) {
                    let d2 = (0..3)
                        .map(|k| (pos[k] - self.cam_target[k]).powi(2))
                        .sum::<f32>();
                    if d2.is_finite() && best.is_none_or(|b| d2 < b) {
                        best = Some(d2);
                    }
                }
            }
            let distance = best.unwrap_or(f32::INFINITY);
            let label = format!("{} {}", r.id, r.name);
            if let Some(&i) = seen.get(asset) {
                if distance < candidates[i].0 {
                    candidates[i].0 = distance;
                    candidates[i].2 = label;
                }
            } else {
                seen.insert(asset.to_string(), candidates.len());
                candidates.push((distance, asset.to_string(), label));
            }
        }
        candidates.sort_by(|a, b| a.0.total_cmp(&b.0));
        let available = candidates.len();
        let jobs: Vec<(String, String)> = candidates
            .into_iter()
            .take(MAP_ROOM_BUDGET)
            .map(|(_, asset, label)| (asset, label))
            .collect();
        let note = if missing == 0 {
            String::new()
        } else {
            format!(", {missing} regions without asset")
        };

        // A new window invalidates every presentation cache from the previous
        // one; material definitions are rebuilt from the selected room results.
        self.map_rooms.clear();
        self.map_props.clear();
        self.map_room_rx = None;
        self.map_room_loading = 0;
        self.map_auto_fit = false;
        self.map_room_stream = false;
        self.map_room_anchor = None;
        self.map_room_cam = None;
        self.map_room_tex = None;
        self.map_room_low = false;
        self.map_mat_defs.clear();
        self.map_textures.clear();
        self.map_tex_by_name.clear();
        self.map_tex_loader.clear_cache();
        self.map_tex_status = "loading room previews".into();
        if jobs.is_empty() {
            self.map_materials = None;
            self.map_mat_rx = None;
            self.map_mat_folder.clear();
            return format!("no rooms to load{note}");
        }
        let Ok(data) = std::fs::read(self.media.join("manifest.bin")) else {
            return "err: manifest.bin not found".into();
        };
        let Ok(m) = manifest::parse(&data) else {
            return "err: bad manifest.bin".into();
        };
        // Decode rooms on all cores; results stream back over a channel and
        // are appended to `map_rooms` as they arrive.
        let total = jobs.len();
        self.map_room_loading = total;
        self.map_auto_fit = true;
        self.map_room_stream = true;
        self.map_room_anchor = Some(self.cam_target);
        self.map_room_cam = None;
        let m = std::sync::Arc::new(m);
        let media = self.media.clone();
        let (tx, rx) = mpsc::channel();
        self.map_room_rx = Some(rx);
        // Start the zone material scan alongside the room decode; rooms are
        // colored as soon as the database and their batches are both ready.
        if let Some(folder) = jobs
            .iter()
            .find_map(|(asset, _)| m.find(asset).and_then(|e| roommat::zone_folder(&m, e)))
        {
            if self.map_mat_folder != folder {
                self.map_materials = None;
                self.map_mat_rx = None;
                self.map_mat_folder = folder.clone();
            }
            if self.map_materials.is_none() && self.map_mat_rx.is_none() {
                let (mtx, mrx) = mpsc::channel();
                self.map_mat_rx = Some(mrx);
                let m2 = m.clone();
                let media2 = media.clone();
                std::thread::spawn(move || {
                    let res = roommat::build(&media2, &m2, &folder, None)
                        .map(std::sync::Arc::new)
                        .map_err(|e| e.to_string());
                    let _ = mtx.send(res);
                });
            }
        } else {
            self.map_materials = None;
            self.map_mat_rx = None;
            self.map_mat_folder.clear();
        }
        let threads = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1)
            .clamp(1, 8)
            .min(total);
        let chunk = total.div_ceil(threads);
        for slice in jobs.chunks(chunk) {
            let tx = tx.clone();
            let m = m.clone();
            let media = media.clone();
            let slice = slice.to_vec();
            std::thread::spawn(move || {
                for (asset, label) in slice {
                    let res = decode_room_asset(&media, &m, &asset);
                    if tx.send((label, res)).is_err() {
                        break;
                    }
                }
            });
        }
        drop(tx);
        format!(
            "loading {total} nearby rooms (budget {MAP_ROOM_BUDGET}) of {available} matched assets / {} regions on {threads} threads{note}",
            regions.len()
        )
    }

    /// Replace the nearby room window when the view has travelled far enough.
    fn maybe_stream_nearby_rooms(&mut self) {
        if !self.map_room_stream || self.map_room_loading > 0 {
            return;
        }
        let Some(anchor) = self.map_room_anchor else {
            return;
        };
        if !self.cam_dist.is_finite()
            || self.cam_dist <= 0.0
            || !self.cam_target.iter().all(|v| v.is_finite())
        {
            return;
        }
        let threshold = (self.cam_dist * 1.5).max(5000.0);
        let moved2: f32 = (0..3)
            .map(|k| (self.cam_target[k] - anchor[k]).powi(2))
            .sum();
        if !moved2.is_finite() || moved2 < threshold * threshold {
            return;
        }
        let msg = self.queue_world_rooms();
        self.log(format!("map: stream {msg}"));
    }

    /// Append room results from the loader pool (non-blocking unless `block`).
    fn drain_room_results(&mut self, block: bool) {
        let Some(rx) = self.map_room_rx.take() else {
            return;
        };
        let mut closed = false;
        loop {
            let (label, res) = if block {
                match rx.recv() {
                    Ok(m) => m,
                    Err(_) => {
                        closed = true;
                        break;
                    }
                }
            } else {
                match rx.try_recv() {
                    Ok(m) => m,
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        closed = true;
                        break;
                    }
                }
            };
            self.map_room_loading = self.map_room_loading.saturating_sub(1);
            match res {
                Ok((name, room, mats, defs)) => {
                    self.map_mat_defs.extend(
                        defs.into_iter()
                            .map(|(n, d)| (roommat::material_key(&n), d)),
                    );
                    let mut layer = RoomLayer::new(&room);
                    self.log(format!("map: room {name}: {} tris", layer.tris.len()));
                    if layer.tris.is_empty() {
                        self.log(format!("map: room {name} skipped: no finite triangles"));
                        continue;
                    }
                    layer.mats = mats;
                    if let Some(db) = &self.map_materials {
                        layer.apply_materials(db);
                        layer.apply_textures(&self.map_tex_by_name);
                    }
                    self.map_rooms.push(layer);
                }
                Err(e) => self.log(format!("map: room {label} skipped: {e}")),
            }
        }
        if closed {
            self.map_room_loading = 0;
        }
        if self.map_room_loading == 0 {
            if self.map_auto_fit {
                self.map_auto_fit = false;
                let msg = self.load_props();
                self.log(format!("map: {msg}"));
            }
            // If textures were invalidated while workers were busy, reload now
            // that they can no longer clobber the table.
            if !self.map_mat_defs.is_empty() && self.map_tex_by_name.is_empty() {
                let msg = self.load_room_textures();
                self.log(format!("map: {msg}"));
                for layer in &mut self.map_props {
                    layer.apply_textures(&self.map_tex_by_name);
                }
            }
            self.map_room_cam = None;
        } else {
            self.map_room_rx = Some(rx);
        }
    }

    /// Poll the zone material scan and color every loaded room when it lands.
    fn drain_material_db(&mut self) {
        let Some(rx) = self.map_mat_rx.take() else {
            return;
        };
        match rx.try_recv() {
            Ok(Ok(db)) => {
                self.log(format!(
                    "map: material db {}: {} materials, {} source meshes from {}",
                    self.map_mat_folder,
                    db.fingerprints.len(),
                    db.meshes,
                    db.assets
                ));
                for layer in &mut self.map_rooms {
                    layer.apply_materials(&db);
                }
                self.map_room_cam = None;
                self.map_materials = Some(db);
                let msg = self.load_room_textures();
                self.log(format!("map: {msg}"));
            }
            Ok(Err(e)) => self.log(format!("map: material scan failed: {e}")),
            Err(mpsc::TryRecvError::Empty) => self.map_mat_rx = Some(rx),
            Err(mpsc::TryRecvError::Disconnected) => {}
        }
    }

    /// Apply or report the zone material database for the current rooms.
    pub(crate) fn load_materials(&mut self) -> String {
        if let Some(db) = self.map_materials.clone() {
            for layer in &mut self.map_rooms {
                layer.apply_materials(&db);
            }
            self.map_room_cam = None;
            let tex = self.load_room_textures();
            return format!(
                "applied {} materials to {} rooms; {tex}",
                db.fingerprints.len(),
                self.map_rooms.len()
            );
        }
        if self.map_mat_rx.is_some() {
            return format!("material scan of {} still running", self.map_mat_folder);
        }
        "err: no material database (load nearby rooms first)".into()
    }

    /// Resolve every known material's diffuse DDS and bind it per batch.
    fn load_room_textures(&mut self) -> String {
        let defs: Vec<(String, propmesh::MaterialTex)> = self
            .map_mat_defs
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let names: Vec<String> = defs
            .iter()
            .filter(|(_, d)| !d.diffuse.is_empty())
            .map(|(_, d)| d.diffuse.clone())
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        if names.is_empty() {
            return "no material diffuse bindings".into();
        }
        let Ok(data) = std::fs::read(self.media.join("manifest.bin")) else {
            return "err: manifest.bin not found".into();
        };
        let Ok(m) = manifest::parse(&data) else {
            return "err: bad manifest.bin".into();
        };
        let imgs = self
            .map_tex_loader
            .load_many_preview(&self.media, &m, &names, 512);
        let mut bound = 0usize;
        let mut newly_bound = 0usize;
        for (key, def) in &defs {
            if def.diffuse.is_empty() {
                continue;
            }
            if self.map_tex_by_name.contains_key(key) {
                bound += 1;
                continue;
            }
            let Some(img) = imgs.get(&def.diffuse) else {
                continue;
            };
            let id = self.map_textures.len() as u32;
            self.map_textures.push(img.clone());
            self.map_tex_by_name.insert(key.clone(), id);
            bound += 1;
            newly_bound += 1;
        }
        for layer in &mut self.map_rooms {
            layer.apply_textures(&self.map_tex_by_name);
        }
        self.map_room_cam = None;
        self.map_tex_status = format!(
            "{} diffuse names, {} decoded, {} materials bound ({} new), {} textures bound",
            names.len(),
            imgs.len(),
            bound,
            newly_bound,
            self.map_tex_by_name.len()
        );
        self.map_tex_status.clone()
    }

    /// Drop cached texture indexes/images/bindings after a texture asset was
    /// rewritten; reload now when no room workers are still appending textures.
    pub(crate) fn invalidate_map_textures(&mut self) {
        self.map_tex_loader.clear_cache();
        self.map_textures.clear();
        self.map_tex_by_name.clear();
        for room in &mut self.map_rooms {
            room.tri_tex.fill(u32::MAX);
        }
        for layer in &mut self.map_props {
            layer.tri_tex.fill(u32::MAX);
        }
        self.map_room_cam = None;
        self.map_tex_status = "textures invalidated".into();
        if !self.map_mat_defs.is_empty() && self.map_room_loading == 0 {
            let msg = self.load_room_textures();
            self.log(format!("map: {msg}"));
        }
        for layer in &mut self.map_props {
            layer.apply_textures(&self.map_tex_by_name);
        }
        self.map_room_cam = None;
    }

    /// Load every room now (control-channel path) and report.
    pub(crate) fn flush_room_queue(&mut self) -> String {
        while self.map_room_loading > 0 {
            self.drain_room_results(true);
        }
        while self.map_mat_rx.is_some() {
            self.drain_material_db();
            if self.map_mat_rx.is_some() {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        let tris: usize = self.map_rooms.iter().map(|r| r.tris.len()).sum();
        format!("loaded {} rooms ({} tris)", self.map_rooms.len(), tris)
    }

    pub(crate) fn clear_rooms(&mut self) {
        self.map_rooms.clear();
        self.map_props.clear();
        self.map_room_rx = None;
        self.map_room_loading = 0;
        self.map_auto_fit = false;
        self.map_room_stream = false;
        self.map_room_anchor = None;
        self.map_room_tex = None;
        self.map_room_cam = None;
        self.map_room_low = false;
        self.map_interact_until = None;
        self.map_mat_defs.clear();
        self.map_textures.clear();
        self.map_tex_by_name.clear();
        self.map_tex_loader.clear_cache();
        self.map_tex_status.clear();
        self.map_materials = None;
        self.map_mat_rx = None;
        self.map_mat_folder.clear();
    }

    /// Match the filter against the maps package's environment assets.
    pub(crate) fn find_mesh_assets(&mut self) -> String {
        self.map_mesh_matches.clear();
        let Ok(data) = std::fs::read(self.media.join("manifest.bin")) else {
            return "err: manifest.bin not found".into();
        };
        let Ok(m) = manifest::parse(&data) else {
            return "err: bad manifest.bin".into();
        };
        let filter = self.map_mesh_filter.to_lowercase();
        for f in m.files.iter().filter(|f| f.pkg_idx != 0xFF) {
            let pkg = m
                .packages
                .get(f.pkg_idx as usize)
                .map(String::as_str)
                .unwrap_or("");
            if pkg != "maps" {
                continue;
            }
            let full = m.full_name(f);
            if !full.starts_with("environments/")
                || (!filter.is_empty() && !full.to_lowercase().contains(&filter))
            {
                continue;
            }
            self.map_mesh_matches.push(full);
            if self.map_mesh_matches.len() >= 60 {
                break;
            }
        }
        format!("{} matches", self.map_mesh_matches.len())
    }

    /// Carve + decode a room asset and set it as the visible mesh layer.
    pub(crate) fn load_room_mesh(&mut self, asset: &str) -> String {
        let Ok(data) = std::fs::read(self.media.join("manifest.bin")) else {
            return "err: manifest.bin not found".into();
        };
        let Ok(m) = manifest::parse(&data) else {
            return "err: bad manifest.bin".into();
        };
        match decode_room_asset(&self.media, &m, asset) {
            Ok((full, room, mats, defs)) => {
                self.map_rooms.clear();
                self.map_room_rx = None;
                self.map_room_loading = 0;
                self.map_auto_fit = false;
                self.map_room_stream = false;
                self.map_room_anchor = None;
                self.map_props.clear();
                self.map_mat_defs.clear();
                self.map_textures.clear();
                self.map_tex_by_name.clear();
                self.map_tex_loader.clear_cache();
                self.map_tex_status = "single room".into();
                self.map_mat_defs.extend(
                    defs.into_iter()
                        .map(|(n, d)| (roommat::material_key(&n), d)),
                );
                let mut layer = RoomLayer::new(&room);
                let uv_count = layer.tris.iter().filter(|(_, uv)| uv.is_some()).count();
                layer.mats = mats;
                if let Some(db) = &self.map_materials {
                    layer.apply_materials(db);
                    layer.apply_textures(&self.map_tex_by_name);
                }
                self.map_rooms.push(layer);
                self.map_room_cam = None;
                self.map_show_meshes = true;
                format!(
                    "mesh {full} tris {} uvs {uv_count}",
                    self.map_rooms[0].tris.len()
                )
            }
            Err(e) => format!("err: {e}"),
        }
    }

    /// Decode the zone's static-prop assets and place every matching world
    /// object (trees, rocks, statues, arches) as textured triangles.
    pub(crate) fn load_props(&mut self) -> String {
        self.map_props.clear();
        let world = self
            .map_world
            .and_then(|i| self.map_world_names.get(i))
            .cloned()
            .unwrap_or_default()
            .to_lowercase();
        let (folder, base): (&str, &[&str]) = if self.map_mat_folder.is_empty() {
            if world.starts_with("z2") || world.starts_with("dlc1") {
                ("Zone_02", &["z2_dlc_rocks", "z2_dlc_props", "z2_rocks"])
            } else if world.starts_with("dlc2") {
                ("Zone_DLC02", &["dlc02_rocks"])
            } else if world.starts_with("dlc3") {
                ("Zone_DLC03", &["dlc03_rocks"])
            } else {
                ("Zone_01", &["zone01_flora", "zone01_rocks"])
            }
        } else {
            ("", &[])
        };
        let Ok(data) = std::fs::read(self.media.join("manifest.bin")) else {
            return "err: manifest.bin not found".into();
        };
        let Ok(m) = manifest::parse(&data) else {
            return "err: bad manifest.bin".into();
        };
        // The room scan knows the world's media zone folder; enumerate its
        // vegetation/rock/prop assets instead of a hardcoded list.
        let zone = if folder.is_empty() {
            self.map_mat_folder.clone()
        } else {
            folder.to_string()
        };
        let mut assets: Vec<String> = base
            .iter()
            .map(|n| format!("world/environments/{zone}/{n}"))
            .collect();
        let prefix = format!("world/environments/{}/", zone.to_lowercase());
        for f in m.files.iter().filter(|f| f.pkg_idx != 0xFF) {
            let full = m.full_name(f).replace('\\', "/");
            let low = full.to_lowercase();
            if !low.starts_with(&prefix) {
                continue;
            }
            let fbase = f.name.to_lowercase();
            let wanted = [
                "flora",
                "flower",
                "tree",
                "grass",
                "fern",
                "bush",
                "moss",
                "leaf",
                "wood",
                "rock",
                "prop",
                "statue",
                "town",
                "modularset",
            ]
            .iter()
            .any(|k| fbase.contains(k));
            if wanted && !fbase.starts_with("cs") && !assets.contains(&full) {
                assets.push(full);
            }
        }
        let mut decoded: Vec<propmesh::PropMesh> = Vec::new();
        let mut defs: HashMap<String, propmesh::MaterialTex> = HashMap::new();
        self.log(format!(
            "map: prop assets {} ({})",
            assets.len(),
            assets.join(", ")
        ));
        for a in &assets {
            match decode_asset_payload(&self.media, &m, a) {
                Ok((_, payload)) => {
                    let n = decoded.len();
                    decoded.extend(propmesh::parse_props(&payload));
                    if let Ok(group) = decode_group_models(&self.media, &m, a) {
                        decoded.extend(group);
                    }
                    self.log(format!("map:   {a}: {} records", decoded.len() - n));
                    for (n, d) in propmesh::material_defs(&payload) {
                        defs.entry(roommat::material_key(&n)).or_insert(d);
                    }
                }
                Err(e) => self.log(format!("map: prop asset {a}: {e}")),
            }
        }
        self.map_mat_defs.extend(defs);
        let tex_msg = self.load_room_textures();
        self.log(format!("map: {tex_msg}"));
        // Match objects to records: the object name shorter than the record,
        // or a prefix of it after dropping instance suffixes (`_A_03`).
        let mut placed = 0usize;
        let mut tris = 0usize;
        let mut textured = 0usize;
        let mut uvs = 0usize;
        let mesh_names: Vec<String> = decoded.iter().map(|p| p.name.to_lowercase()).collect();
        let mut matches: Vec<(f32, usize, usize)> = Vec::new();
        for obj_idx in 0..self.map_objects.len() {
            if self.map_objects[obj_idx].class != "StaticObject" {
                continue;
            }
            let lower = self.map_objects[obj_idx].name.to_lowercase();
            let mesh_idx = match_mesh_index(&lower, &mesh_names);
            let Some(mesh_idx) = mesh_idx else {
                continue;
            };
            let obj = &self.map_objects[obj_idx];
            let edit = self.map_edits.get(&obj_idx);
            let pos = edit.map(|e| e.pos).unwrap_or(obj.position);
            let d2: f32 = (0..3).map(|k| (pos[k] - self.cam_target[k]).powi(2)).sum();
            if !d2.is_finite() {
                continue;
            }
            matches.push((d2, obj_idx, mesh_idx));
        }
        let total_matches = matches.len();
        matches.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        for (_, obj_idx, mesh_idx) in matches.into_iter().take(MAP_PROP_BUDGET) {
            let obj = &self.map_objects[obj_idx];
            let mesh = &decoded[mesh_idx];
            let edit = self.map_edits.get(&obj_idx);
            let pos = edit.map(|e| e.pos).unwrap_or(obj.position);
            let rot = edit
                .and_then(|e| e.rot)
                .or(obj.rotation)
                .unwrap_or([0.0; 3]);
            let tex_key = roommat::material_key(if mesh.material.is_empty() {
                &mesh.name
            } else {
                &mesh.material
            });
            let tex_id = self
                .map_tex_by_name
                .get(&tex_key)
                .copied()
                .unwrap_or(u32::MAX);
            let layer = PropLayer::new(obj_idx, mesh, rot, pos, tex_key, tex_id);
            if !layer.tris.is_empty() {
                placed += 1;
                tris += layer.tris.len();
                if tex_id != u32::MAX {
                    textured += layer.tris.len();
                }
                uvs += layer.tri_uv.iter().filter(|u| u.is_some()).count();
                self.map_props.push(layer);
            }
        }
        self.push_tristone_ground();
        self.map_room_cam = None;
        format!(
            "props {placed}/{total_matches} nearby placed (budget {MAP_PROP_BUDGET}), {tris} tris ({textured} textured), {uvs} with uvs, {} records",
            decoded.len()
        )
    }

    /// shortcut: terrain heightfields are not decoded, so fill the Tri-Stone
    /// plaza void with a low stone slab beneath its real stairs and platforms.
    fn push_tristone_ground(&mut self) {
        let not_world = self
            .map_world
            .and_then(|i| self.map_world_names.get(i))
            .is_none_or(|n| !n.eq_ignore_ascii_case("world"));
        let [x, y, z] = self.cam_target;
        if not_world
            || !(x > -500.0
                && x < 7000.0
                && y > -21000.0
                && y < -14000.0
                && z > 13500.0
                && z < 17000.0)
        {
            return;
        }
        let (x0, x1, y0, y1, z0) = (-800.0f32, 7200.0, -20700.0, -14200.0, 14100.0);
        let key = self
            .map_tex_by_name
            .keys()
            .find(|k| *k == "z1_makerbrick")
            .or_else(|| self.map_tex_by_name.keys().find(|k| k.contains("wall")))
            .cloned();
        let tex_id = key
            .as_ref()
            .and_then(|k| self.map_tex_by_name.get(k))
            .copied()
            .unwrap_or(u32::MAX);
        let textured = key.is_some();
        let (nx, ny) = (40usize, 32usize);
        let mut positions = Vec::with_capacity((nx + 1) * (ny + 1));
        let mut uvs = Vec::with_capacity((nx + 1) * (ny + 1));
        for iy in 0..=ny {
            for ix in 0..=nx {
                let px = x0 + (x1 - x0) * ix as f32 / nx as f32;
                let py = y0 + (y1 - y0) * iy as f32 / ny as f32;
                positions.push([px, py, z0]);
                uvs.push([(px - x0) / 512.0, (py - y0) / 512.0]);
            }
        }
        let mut indices = Vec::with_capacity(nx * ny * 6);
        for iy in 0..ny {
            for ix in 0..nx {
                let a = (iy * (nx + 1) + ix) as u16;
                let b = a + 1;
                let c = a + (nx + 1) as u16;
                let d = c + 1;
                indices.extend_from_slice(&[a, b, d, a, d, c]);
            }
        }
        let mesh = propmesh::PropMesh {
            name: "tristone-ground".into(),
            material: key.clone().unwrap_or_default(),
            positions,
            indices,
            uvs: if textured { uvs } else { Vec::new() },
            color: [118, 112, 99],
        };
        let layer = PropLayer::new(
            usize::MAX,
            &mesh,
            [0.0; 3],
            [0.0; 3],
            key.unwrap_or_default(),
            tex_id,
        );
        self.map_props.push(layer);
    }

    /// Decode a DDS file and use it as a full-mesh texture override.
    pub(crate) fn load_room_texture(&mut self, path: &str) -> String {
        let Ok(bytes) = std::fs::read(path) else {
            return format!("err: cannot read {path}");
        };
        let (w, h, px) = match dds::decode(&bytes) {
            Ok(v) => v,
            Err(e) => return format!("err: decode {path}: {e}"),
        };
        self.map_tex_override = Some((path.to_string(), Arc::new(texmap::TexImage { w, h, px })));
        self.map_room_cam = None;
        format!("texture {path} {w}x{h}")
    }

    /// Orbit-camera eye position (`target + dir * dist`).
    pub(crate) fn camera_eye(&self) -> [f32; 3] {
        let (sp, cp) = self.cam_pitch.sin_cos();
        let (sy, cy) = self.cam_yaw.sin_cos();
        [
            self.cam_target[0] + cp * cy * self.cam_dist,
            self.cam_target[1] + cp * sy * self.cam_dist,
            self.cam_target[2] + sp * self.cam_dist,
        ]
    }

    /// Project a world point to screen with the current orbit camera.
    fn project(&self, p: [f32; 3], rect: egui::Rect) -> Option<(egui::Pos2, f32)> {
        let center = rect.center();
        let (screen, depth) = self
            .map_camera()
            .project(p, [center.x, center.y], rect.height())?;
        Some((egui::pos2(screen[0], screen[1]), depth))
    }

    fn map_camera(&self) -> mapdrag::MapCamera {
        mapdrag::MapCamera {
            yaw: self.cam_yaw,
            pitch: self.cam_pitch,
            dist: self.cam_dist,
            target: self.cam_target,
        }
    }

    /// Screen-space pick using the same enabled classes and dense-world marker
    /// cap as drawing.
    fn nearest_map_marker(&self, rect: egui::Rect, at: egui::Pos2) -> Option<usize> {
        if !self.map_show_markers {
            return None;
        }
        let max_dots = if self.map_objects.len() > 20_000 {
            5000
        } else {
            15000
        };
        let mut nearest: Option<(f32, usize)> = None;
        let mut drawn = 0usize;
        for (i, o) in self.map_objects.iter().enumerate() {
            if !self.class_enabled(&o.class) {
                continue;
            }
            let Some((sp, depth)) = self.project(self.object_position(i), rect) else {
                continue;
            };
            if !rect.contains(sp) || depth > self.cam_dist * 12.0 {
                continue;
            }
            drawn += 1;
            let d = (at - sp).length();
            if d < 8.0 && nearest.is_none_or(|(nd, _)| d < nd) {
                nearest = Some((d, i));
            }
            if drawn >= max_dots {
                break;
            }
        }
        nearest.map(|(_, i)| i)
    }

    pub(crate) fn fit_view(&mut self) {
        // Fit from above, looking down at the map (pitch +1.3 is nearly
        // straight down; the orbit camera sits above the target).
        self.cam_pitch = 1.3;
        // Prefer the loaded room meshes; fall back to object positions.
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        let mut any = false;
        for r in &self.map_rooms {
            if r.tris.is_empty() {
                continue;
            }
            if let Some((rlo, rhi)) = finite_sphere_bounds(r.center, r.radius) {
                for k in 0..3 {
                    lo[k] = lo[k].min(rlo[k]);
                    hi[k] = hi[k].max(rhi[k]);
                }
                any = true;
            }
        }
        for p in &self.map_props {
            if let Some((rlo, rhi)) = finite_sphere_bounds(p.center, p.radius) {
                for k in 0..3 {
                    lo[k] = lo[k].min(rlo[k]);
                    hi[k] = hi[k].max(rhi[k]);
                }
                any = true;
            }
        }
        if any {
            self.cam_target = [0, 1, 2].map(|k| (lo[k] + hi[k]) * 0.5);
            let span = (0..3).map(|k| hi[k] - lo[k]).fold(0.0f32, f32::max);
            self.cam_dist = span.max(2000.0) * 1.2;
            return;
        }
        lo = [f32::MAX; 3];
        hi = [f32::MIN; 3];
        any = false;
        for i in 0..self.map_objects.len() {
            if !self.class_enabled(&self.map_objects[i].class) {
                continue;
            }
            let p = self.object_position(i);
            if !p.iter().all(|v| v.is_finite()) {
                continue;
            }
            for k in 0..3 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
            any = true;
        }
        if !any {
            return;
        }
        self.cam_target = [0, 1, 2].map(|k| (lo[k] + hi[k]) * 0.5);
        let span = (0..3).map(|k| hi[k] - lo[k]).fold(0.0f32, f32::max);
        self.cam_dist = span.max(2000.0) * 1.2;
    }

    /// Place the orbit camera in the Tri-Stone town area and stream the
    /// surrounding rooms/props.
    pub(crate) fn open_tristone_view(&mut self) -> String {
        if self
            .map_world
            .and_then(|i| self.map_world_names.get(i))
            .is_none_or(|name| !name.eq_ignore_ascii_case("world"))
        {
            let Some(idx) = self
                .map_world_names
                .iter()
                .position(|name| name.eq_ignore_ascii_case("world"))
            else {
                return "err: world not found".into();
            };
            self.map_world = Some(idx);
            self.load_map_objects(idx);
        }
        self.map_walk = false;
        self.map_walk_fly = false;
        // Face the forge statue from the stair approach, like the title view.
        self.cam_target = [3200.0, -19904.0, 14650.0];
        self.cam_yaw = std::f32::consts::FRAC_PI_2;
        self.cam_pitch = 0.02;
        self.cam_dist = 4200.0;
        self.map_show_meshes = true;
        self.map_show_markers = false;
        self.map_auto_fit = false;
        self.map_room_cam = None;
        let msg = self.queue_world_rooms();
        format!(
            "Tri-Stone camera eye ({:.0}, {:.0}, {:.0}); {msg}",
            self.camera_eye()[0],
            self.camera_eye()[1],
            self.camera_eye()[2]
        )
    }

    pub(crate) fn walk_view_target(&self) -> [f32; 3] {
        let (sp, cp) = self.cam_pitch.sin_cos();
        let (sy, cy) = self.cam_yaw.sin_cos();
        let dir = [cp * cy, cp * sy, sp];
        [
            self.map_walk_pos[0] - dir[0] * self.cam_dist,
            self.map_walk_pos[1] - dir[1] * self.cam_dist,
            self.map_walk_pos[2] - dir[2] * self.cam_dist,
        ]
    }

    fn leave_first_person(&mut self) -> String {
        self.map_walk = false;
        self.map_walk_fly = false;
        self.cam_target = self.map_walk_pos;
        self.cam_pitch = self.cam_pitch.clamp(-1.2, 1.2);
        self.cam_dist = 1400.0;
        "orbit camera".into()
    }

    /// Switch between orbit inspection and a ground-height first-person walk.
    pub(crate) fn toggle_walk_mode(&mut self) -> String {
        if self.map_walk && !self.map_walk_fly {
            return self.leave_first_person();
        }
        let eye = if self.map_walk {
            self.map_walk_pos
        } else {
            self.camera_eye()
        };
        self.map_walk = true;
        self.map_walk_fly = false;
        self.cam_dist = 100.0;
        self.map_walk_pos = eye;
        self.snap_walk_to_ground();
        self.map_show_markers = false;
        self.cam_target = self.walk_view_target();
        format!(
            "first-person walk at ({:.1}, {:.1}, {:.1})",
            self.map_walk_pos[0], self.map_walk_pos[1], self.map_walk_pos[2]
        )
    }

    /// Six-axis first-person camera: mouse look, WASD along view, Q/E down/up.
    pub(crate) fn toggle_fly_mode(&mut self) -> String {
        if self.map_walk && self.map_walk_fly {
            return self.leave_first_person();
        }
        let eye = if self.map_walk {
            self.map_walk_pos
        } else {
            self.camera_eye()
        };
        self.map_walk = true;
        self.map_walk_fly = true;
        self.cam_dist = 100.0;
        self.map_walk_pos = eye;
        self.map_show_markers = false;
        self.cam_target = self.walk_view_target();
        format!(
            "first-person fly at ({:.2}, {:.2}, {:.2})",
            self.map_walk_pos[0], self.map_walk_pos[1], self.map_walk_pos[2]
        )
    }

    pub(crate) fn snap_walk_to_ground(&mut self) {
        const EYE_HEIGHT: f32 = 180.0;
        let ceiling = self.map_walk_pos[2] - 20.0;
        let mut best: Option<f32> = None;
        for room in &self.map_rooms {
            for (tri, _) in &room.tris {
                if let Some(z) = triangle_height(*tri, self.map_walk_pos[0], self.map_walk_pos[1]) {
                    if z <= ceiling && best.is_none_or(|b| z > b) {
                        best = Some(z);
                    }
                }
            }
        }
        for prop in &self.map_props {
            for (tri, _) in &prop.tris {
                if let Some(z) = triangle_height(*tri, self.map_walk_pos[0], self.map_walk_pos[1]) {
                    if z <= ceiling && best.is_none_or(|b| z > b) {
                        best = Some(z);
                    }
                }
            }
        }
        if let Some(z) = best {
            self.map_walk_pos[2] = z + EYE_HEIGHT;
        }
    }

    pub(crate) fn map_ui(&mut self, ui: &mut egui::Ui) {
        self.sync_prop_previews();
        let mut load_world: Option<usize> = None;
        ui.horizontal(|ui| {
            ui.label(format!("{} worlds", self.map_world_names.len()));
            egui::ComboBox::from_id_salt("map_world")
                .selected_text(
                    self.map_world
                        .and_then(|i| self.map_world_names.get(i))
                        .cloned()
                        .unwrap_or_else(|| "-".into()),
                )
                .show_ui(ui, |ui| {
                    for (i, name) in self.map_world_names.iter().enumerate() {
                        if ui
                            .selectable_label(self.map_world == Some(i), name)
                            .clicked()
                        {
                            load_world = Some(i);
                        }
                    }
                });
            ui.label("name filter:");
            ui.add(egui::TextEdit::singleline(&mut self.map_filter).desired_width(150.0));
            if ui.button("All classes").clicked() {
                self.map_class_on.clear();
            }
            if ui.button("No classes").clicked() {
                for (c, _) in &self.map_classes {
                    self.map_class_on.insert(c.clone(), false);
                }
            }
            if ui.button("Fit view").clicked() {
                self.fit_view();
            }
            if ui
                .button("Flip 180")
                .on_hover_text("Rotate the view 180 deg (match the in-game map)")
                .clicked()
            {
                self.cam_yaw += std::f32::consts::PI;
                self.map_room_cam = None;
            }
            if ui
                .add_enabled(
                    !self.map_edits.is_empty(),
                    egui::Button::new("Save worlds.bin"),
                )
                .clicked()
            {
                self.save_map();
            }
            ui.checkbox(&mut self.map_show_log, "Log")
                .on_hover_text("show the global log below the map");
        });
        if let Some(i) = load_world {
            self.map_world = Some(i);
            self.load_map_objects(i);
            self.select_first_object();
            let msg = self.queue_world_rooms();
            self.log(format!("map: {msg}"));
        }
        self.maybe_stream_nearby_rooms();
        // append room results from the background loader pool
        self.drain_room_results(false);
        self.drain_material_db();

        ui.horizontal(|ui| {
            ui.label("mesh:");
            ui.add(
                egui::TextEdit::singleline(&mut self.map_mesh_filter)
                    .desired_width(150.0)
                    .hint_text("z1_ld_rm00"),
            );
            if ui.button("Find").clicked() {
                let msg = self.find_mesh_assets();
                self.log(format!("map: {msg}"));
            }
            if ui
                .button("Auto room")
                .on_hover_text("load the room nearest the view centre")
                .clicked()
            {
                let msg = self.load_nearest_room();
                self.log(format!("map: {msg}"));
            }
            if ui
                .button("Load nearby rooms")
                .on_hover_text("load the nearest room meshes; follows the view as it travels")
                .clicked()
            {
                let msg = self.queue_world_rooms();
                self.log(format!("map: {msg}"));
            }
            if ui
                .button("Tri-Stone view")
                .on_hover_text("jump the camera to the Tri-Stone town area")
                .clicked()
            {
                let msg = self.open_tristone_view();
                self.log(format!("map: {msg}"));
            }
            if ui
                .selectable_label(self.map_walk && !self.map_walk_fly, "First person walk")
                .on_hover_text("ground-height walking mode: WASD walk, drag to look, Shift to run")
                .clicked()
            {
                let msg = self.toggle_walk_mode();
                self.log(format!("map: {msg}"));
            }
            if ui
                .selectable_label(self.map_walk && self.map_walk_fly, "First person fly")
                .on_hover_text(
                    "free camera: drag to look, WASD along view, Q/E down/up, Shift boost",
                )
                .clicked()
            {
                let msg = self.toggle_fly_mode();
                self.log(format!("map: {msg}"));
            }
            if ui
                .button("Materials")
                .on_hover_text("color room batches from their source meshes (zone material scan)")
                .clicked()
            {
                let msg = self.load_materials();
                self.log(format!("map: {msg}"));
            }
            if ui.button("Clear").clicked() {
                self.clear_rooms();
            }
            ui.checkbox(&mut self.map_show_meshes, "show meshes");
            if ui.checkbox(&mut self.map_show_rooms, "rooms").changed() {
                self.map_room_cam = None;
            }
            ui.checkbox(&mut self.map_show_markers, "markers");
            if ui.button("Texture...").clicked() {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("DDS", &["dds"])
                    .pick_file()
                {
                    let msg = self.load_room_texture(&path.display().to_string());
                    self.log(format!("map: {msg}"));
                }
            }
            if self.map_tex_override.is_some() && ui.button("tex off").clicked() {
                self.map_tex_override = None;
                self.map_room_cam = None;
            }
            if let Some((name, tex)) = &self.map_tex_override {
                ui.label(format!(
                    "{}x{} {}",
                    tex.w,
                    tex.h,
                    name.rsplit(['/', '\\']).next().unwrap_or(name)
                ));
            }
            if !self.map_rooms.is_empty() {
                let tris: usize = self.map_rooms.iter().map(|r| r.tris.len()).sum();
                ui.label(format!("{} rooms ({} tris)", self.map_rooms.len(), tris));
            }
            if self.map_room_loading > 0 {
                ui.spinner();
                ui.label(format!(
                    "rooms {}/{}",
                    self.map_rooms.len(),
                    self.map_rooms.len() + self.map_room_loading
                ));
            }
        });
        if !self.map_mesh_matches.is_empty() {
            let mut load: Option<String> = None;
            ui.horizontal_wrapped(|ui| {
                for (i, name) in self.map_mesh_matches.iter().enumerate() {
                    if i >= 12 {
                        ui.label(format!("... {} more", self.map_mesh_matches.len() - 12));
                        break;
                    }
                    if ui.small_button(name).clicked() {
                        load = Some(name.clone());
                    }
                }
            });
            if let Some(name) = load {
                let msg = self.load_room_mesh(&name);
                self.map_mesh_matches.clear();
                self.log(format!("map: {msg}"));
            }
        }

        let enabled_classes = self
            .map_classes
            .iter()
            .filter(|(c, _)| self.class_enabled(c))
            .count();
        ui.horizontal(|ui| {
            ui.label(format!(
                "objects: {}  classes: {}/{}  pending edits: {}",
                self.map_objects.len(),
                enabled_classes,
                self.map_classes.len(),
                self.map_edits.len()
            ));
        });

        let total_h = ui.available_height().max(360.0);
        let show_inspector = self.map_selected.is_some();
        let inspector_w = 312.0;
        ui.horizontal(|ui| {
            // left column: class toggles + object list
            let list_h = (total_h - 170.0).max(160.0);
            ui.vertical(|ui| {
                ui.set_min_width(260.0);
                ui.set_max_width(300.0);
                ui.strong("Classes");
                ui.allocate_ui(egui::vec2(ui.available_width(), 130.0), |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("map_classes")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            for (c, n) in &self.map_classes {
                                let mut on = self.class_enabled(c);
                                ui.horizontal(|ui| {
                                    if ui.checkbox(&mut on, "").changed() {
                                        self.map_class_on.insert(c.clone(), on);
                                    }
                                    let (rect, _) = ui.allocate_exact_size(
                                        egui::vec2(10.0, 10.0),
                                        egui::Sense::hover(),
                                    );
                                    ui.painter().circle_filled(
                                        rect.center(),
                                        5.0,
                                        class_color(c),
                                    );
                                    ui.label(format!("{c} ({n})"));
                                });
                            }
                        });
                });
                ui.strong("Objects");
                let name_filter = self.map_filter.to_lowercase();
                egui::ScrollArea::vertical()
                    .id_salt("map_objects")
                    .max_height(list_h)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let mut shown = 0;
                        for (i, o) in self.map_objects.iter().enumerate() {
                            if !self.class_enabled(&o.class) {
                                continue;
                            }
                            if !name_filter.is_empty()
                                && !o.name.to_lowercase().contains(&name_filter)
                                && !o.path.to_lowercase().contains(&name_filter)
                            {
                                continue;
                            }
                            let edited = self.map_edits.contains_key(&i);
                            let label = if o.name == o.class || o.name.is_empty() {
                                format!("{}{}", if edited { "* " } else { "" }, o.class)
                            } else {
                                format!("{}{} | {}", if edited { "* " } else { "" }, o.class, o.name)
                            };
                            if ui.selectable_label(self.map_selected == Some(i), label).clicked() {
                                self.map_selected = Some(i);
                            }
                            shown += 1;
                            if shown >= 2000 {
                                break;
                            }
                        }
                        if shown == 0 {
                            ui.label("(no matches)");
                        }
                    });
            });
            ui.separator();
            // centre: viewport gets all remaining height, inspector moves right.
            let reserve = if show_inspector { inspector_w + 12.0 } else { 0.0 };
            let centre_w = (ui.available_width() - reserve).max(360.0);
            let view_h = (total_h - 38.0).max(300.0);
            ui.allocate_ui_with_layout(
                egui::vec2(centre_w, total_h),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                let (rect, response) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), view_h),
                    egui::Sense::click_and_drag(),
                );
                let painter = ui.painter_at(rect);
                // Daylight backdrop for scenery; the raster image is transparent
                // where no triangle covers it, so this is the sky/fog colour.
                painter.rect_filled(rect, 2.0, egui::Color32::from_rgb(28, 39, 48));
                // This frame's raw wheel delta (egui's smoothed delta decays
                // over several frames and would multiply the zoom step).
                let wheel = ui.ctx().input(|i| {
                    i.events
                        .iter()
                        .filter_map(|e| match e {
                            egui::Event::MouseWheel { unit, delta, .. } => {
                                Some(match unit {
                                    egui::MouseWheelUnit::Line => delta.y * 50.0,
                                    egui::MouseWheelUnit::Point => delta.y,
                                    egui::MouseWheelUnit::Page => delta.y * 500.0,
                                })
                            }
                            _ => None,
                        })
                        .sum::<f32>()
                });
                let interacting = response.dragged()
                    || wheel != 0.0
                    || self
                        .map_interact_until
                        .is_some_and(|t| Instant::now() < t);
                if self.map_show_meshes && (!self.map_rooms.is_empty() || !self.map_props.is_empty())
                {
                    let ppp = ui.ctx().pixels_per_point();
                    let px_size = [
                        (rect.width() * ppp).round() as usize,
                        (rect.height() * ppp).round() as usize,
                    ];
                    let key = (
                        self.cam_yaw,
                        self.cam_pitch,
                        self.cam_dist,
                        self.cam_target,
                        px_size,
                    );
                    // Re-render when the camera/size changes, at 30% resolution
                    // while dragging/scrolling, then once more at full res.
                    if self.map_room_cam != Some(key) || (self.map_room_low && !interacting) {
                        let render_ppp = if interacting {
                            (ppp * 0.3).max(0.15)
                        } else {
                            ppp
                        };
                        let tex = self
                            .map_tex_override
                            .as_ref()
                            .map(|(_, t)| t.as_ref());
                        let rooms: &[RoomLayer] = if self.map_show_rooms { &self.map_rooms } else { &[] };
                        let img = render::rasterize_room(
                            rooms,
                            &self.map_props,
                            &self.map_textures,
                            tex,
                            (self.cam_yaw, self.cam_pitch, self.cam_dist, self.cam_target),
                            rect,
                            render_ppp,
                        );
                        match &mut self.map_room_tex {
                            Some(t) => t.set(img, egui::TextureOptions::NEAREST),
                            None => {
                                self.map_room_tex = Some(ui.ctx().load_texture(
                                    "room_mesh",
                                    img,
                                    egui::TextureOptions::NEAREST,
                                ))
                            }
                        }
                        self.map_room_cam = Some(key);
                        self.map_room_low = interacting;
                    }
                    if let Some(t) = &self.map_room_tex {
                        painter.image(
                            t.id(),
                            rect,
                            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                            egui::Color32::WHITE,
                        );
                    }
                }
                // Grid and target ring are orbit helpers; hide them in first person.
                let gz = self.cam_target[2];
                let step = (self.cam_dist / 6.0).max(500.0);
                for g in -8..=8 {
                    if self.map_walk {
                        continue;
                    }
                    let a = [g as f32 * step, -8.0 * step, gz];
                    let b = [g as f32 * step, 8.0 * step, gz];
                    if let (Some((pa, _)), Some((pb, _))) = (self.project(a, rect), self.project(b, rect)) {
                        painter.line_segment([pa, pb], egui::Stroke::new(1.0, egui::Color32::from_gray(38)));
                    }
                    let a = [-8.0 * step, g as f32 * step, gz];
                    let b = [8.0 * step, g as f32 * step, gz];
                    if let (Some((pa, _)), Some((pb, _))) = (self.project(a, rect), self.project(b, rect)) {
                        painter.line_segment([pa, pb], egui::Stroke::new(1.0, egui::Color32::from_gray(38)));
                    }
                }
                if !self.map_walk {
                if let Some((o, _)) = self.project(self.cam_target, rect) {
                    painter.circle_stroke(o, 7.0, egui::Stroke::new(1.0, egui::Color32::from_gray(90)));
                }
                }
                // A primary drag that starts on a marker moves that object;
                // empty-space drags still orbit.
                let was_map_dragging = self.map_drag.is_some();
                if !self.map_walk && self.map_drag.is_none() && response.drag_started_by(egui::PointerButton::Primary)
                {
                    let press =
                        ui.input(|i| i.pointer.press_origin()).or(response.interact_pointer_pos());
                    let pointer =
                        ui.input(|i| i.pointer.interact_pos()).or(response.interact_pointer_pos());
                    if let (Some(press), Some(pointer)) = (press, pointer) {
                        self.begin_map_drag(rect, press, pointer);
                    }
                }
                if self.map_drag.is_some() {
                    let (down, pointer, cancel) = ui.input(|i| {
                        (
                            i.pointer.primary_down(),
                            i.pointer.interact_pos(),
                            i.key_pressed(egui::Key::Escape),
                        )
                    });
                    if cancel || !down {
                        self.map_drag = None;
                    } else if let Some(pointer) = pointer {
                        self.move_map_drag(rect, pointer);
                    }
                }
                let allow_camera = self.map_drag.is_none() && !was_map_dragging;
                let mut cam_input = false;
                if allow_camera {
                    // LMB orbit, RMB/MMB pan, WASD/QE fly, shift fast
                    let drag = response.drag_delta();
                    if response.dragged_by(egui::PointerButton::Primary) {
                        self.cam_yaw -= drag.x * 0.006;
                        if self.map_walk {
                            self.cam_pitch = (self.cam_pitch + drag.y * 0.006).clamp(-1.3, 1.3);
                            cam_input = true;
                        } else {
                        // Continuous orbit: past a pole, flip yaw so the user can
                        // keep rotating instead of hitting a hard clamp.
                        let mut p = self.cam_pitch + drag.y * 0.006;
                        if p > std::f32::consts::FRAC_PI_2 {
                            p = std::f32::consts::PI - p;
                            self.cam_yaw += std::f32::consts::PI;
                        } else if p < -std::f32::consts::FRAC_PI_2 {
                            p = -std::f32::consts::PI - p;
                            self.cam_yaw += std::f32::consts::PI;
                        }
                        self.cam_pitch = p.clamp(-1.55, 1.55);
                        cam_input = true;
                        }
                    }
                    if !self.map_walk && (response.dragged_by(egui::PointerButton::Secondary)
                        || response.dragged_by(egui::PointerButton::Middle)
                    ) {
                        let k = self.cam_dist * 0.0016;
                        if let Some((_, right, up)) = self.map_camera().axes() {
                            for kk in 0..3 {
                                self.cam_target[kk] -= right[kk] * drag.x * k;
                                self.cam_target[kk] += up[kk] * drag.y * k;
                            }
                            cam_input = true;
                        }
                    }
                    // Keyboard glide: W/S forward-back, A/D strafe, Q/E down-up.
                    // Speed scales with orbit radius; Shift boosts 4x.
                    let keyboard_active = allow_camera
                        && response.hovered()
                        && !ui.ctx().egui_wants_keyboard_input()
                        && self.map_drag.is_none();
                    let (mut mx, mut my, mut mz) = (0.0f32, 0.0f32, 0.0f32);
                    let mut keys_down = false;
                    if keyboard_active {
                        let (fwd, right) = mapdrag::horizontal_basis(self.cam_yaw);
                        let (sp, cp) = self.cam_pitch.sin_cos();
                        let (sy, cy) = self.cam_yaw.sin_cos();
                        let move_speed = if self.map_walk_fly {
                            900.0
                        } else if self.map_walk {
                            650.0
                        } else {
                            (self.cam_dist * 0.65).clamp(500.0, 200_000.0)
                        };
                        ui.ctx().input(|i| {
                            let f = (i.key_down(egui::Key::W)
                                || i.key_down(egui::Key::ArrowUp)) as i32
                                - (i.key_down(egui::Key::S)
                                    || i.key_down(egui::Key::ArrowDown))
                                    as i32;
                            let r = (i.key_down(egui::Key::D)
                                || i.key_down(egui::Key::ArrowRight)) as i32
                                - (i.key_down(egui::Key::A)
                                    || i.key_down(egui::Key::ArrowLeft))
                                    as i32;
                            let u =
                                i.key_down(egui::Key::E) as i32 - i.key_down(egui::Key::Q) as i32;
                            if f != 0 || r != 0 || u != 0 {
                                keys_down = true;
                                let boost = if i.modifiers.shift {
                                    if self.map_walk_fly { 3.0 } else if self.map_walk { 2.5 } else { 4.0 }
                                } else { 1.0 };
                                let speed = move_speed * boost * i.stable_dt.min(0.1);
                                if self.map_walk_fly {
                                    // Free camera: W/S follows the pitched view, Q/E lifts or sinks.
                                    mx = (-cp * cy * f as f32 + right[0] * r as f32) * speed;
                                    my = (-cp * sy * f as f32 + right[1] * r as f32) * speed;
                                    mz = (-sp * f as f32 + u as f32) * speed;
                                } else {
                                    mx = (fwd[0] * f as f32 + right[0] * r as f32) * speed;
                                    my = (fwd[1] * f as f32 + right[1] * r as f32) * speed;
                                    mz = if self.map_walk { 0.0 } else { u as f32 * speed };
                                }
                            }
                        });
                    }
                    if keys_down {
                        ui.ctx().request_repaint();
                        if self.map_walk {
                            self.map_walk_pos[0] += mx;
                            self.map_walk_pos[1] += my;
                            self.map_walk_pos[2] += mz;
                            if !self.map_walk_fly {
                                self.snap_walk_to_ground();
                            }
                        } else {
                            for k in 0..3 {
                                self.cam_target[k] += [mx, my, mz][k];
                            }
                        }
                        cam_input = true;
                    }
                    if !self.map_walk && response.hovered() && wheel != 0.0 {
                        // One step per scroll event, exponential so a notch changes
                        // the distance by a fixed percentage at any scale.
                        let factor = (1.0 - wheel * 0.0015).clamp(0.5, 2.0);
                        self.cam_dist = (self.cam_dist * factor).clamp(1.0, 500_000.0);
                        cam_input = true;
                    }
                }
                if cam_input {
                    self.map_interact_until =
                        Some(Instant::now() + Duration::from_millis(250));
                }
                if self.map_walk {
                    self.cam_target = self.walk_view_target();
                    self.map_room_cam = None;
                }
                let mut drawn = 0usize;
                // Egui tessellates every marker each frame; cap the marker
                // count for huge worlds so the frame stays cheap.
                let max_dots = if self.map_objects.len() > 20_000 {
                    5000
                } else {
                    15000
                };
                for (i, o) in self.map_objects.iter().enumerate() {
                    if !self.map_show_markers {
                        break;
                    }
                    if !self.class_enabled(&o.class) {
                        continue;
                    }
                    let p = self.object_position(i);
                    let Some((sp, depth)) = self.project(p, rect) else {
                        continue;
                    };
                    if !rect.contains(sp) || depth > self.cam_dist * 12.0 {
                        continue;
                    }
                    let edited = self.map_edits.contains_key(&i);
                    let selected = self.map_selected == Some(i);
                    let color = if selected {
                        egui::Color32::YELLOW
                    } else if edited {
                        egui::Color32::LIGHT_RED
                    } else {
                        class_color(&o.class)
                    };
                    let overlays_mesh = self.map_show_meshes
                        && (!self.map_rooms.is_empty() || !self.map_props.is_empty());
                    let (r, color) = if selected || edited || !overlays_mesh {
                        (if selected { 6.0 } else { 3.0 }, color)
                    } else {
                        (1.6, egui::Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 80))
                    };
                    painter.circle_filled(sp, r, color);
                    drawn += 1;
                    if drawn >= max_dots {
                        break;
                    }
                }
                if response.clicked() {
                    if let Some(i) = response
                        .interact_pointer_pos()
                        .and_then(|pos| self.nearest_map_marker(rect, pos))
                    {
                        self.map_selected = Some(i);
                    }
                }
                // selected marker + label
                if let Some(i) = self.map_selected {
                    let p = self.object_position(i);
                    if let Some((sp, _)) = self.project(p, rect) {
                        painter.circle_stroke(sp, 9.0, egui::Stroke::new(1.5, egui::Color32::YELLOW));
                        painter.text(
                            sp + egui::vec2(12.0, -12.0),
                            egui::Align2::LEFT_TOP,
                            format!("{} {}", self.map_objects[i].class, self.map_objects[i].name),
                            egui::FontId::monospace(11.0),
                            egui::Color32::YELLOW,
                        );
                    }
                }
                let eye = self.camera_eye();
                let help = if self.map_walk_fly {
                    "FIRST PERSON FLY | drag mouse to look | WASD along view | Q/E down/up | Shift boost"
                } else if self.map_walk {
                    "FIRST PERSON | drag mouse to look | WASD walk | Shift run | ground-height follow"
                } else {
                    "LMB orbit | RMB/MMB pan | wheel zoom | drag a marker to move | WASD glide | Q/E down/up | Shift boost"
                };
                painter.text(
                    rect.left_top() + egui::vec2(8.0, 6.0),
                    egui::Align2::LEFT_TOP,
                    format!(
                        "{drawn} drawn | {help}\n\
                         eye ({:.0}, {:.0}, {:.0})  ->  target ({:.0}, {:.0}, {:.0})   yaw {:.2} pitch {:.2} dist {:.0}",
                        eye[0], eye[1], eye[2],
                        self.cam_target[0], self.cam_target[1], self.cam_target[2],
                        self.cam_yaw, self.cam_pitch, self.cam_dist
                    ),
                    egui::FontId::monospace(12.0),
                    egui::Color32::GRAY,
                );

                // On-screen camera controls for mouse-only navigation.
                ui.horizontal(|ui| {
                    ui.label("camera:");
                    let (fwd, right) = mapdrag::horizontal_basis(self.cam_yaw);
                    let step = if self.map_walk { 260.0 } else { (self.cam_dist * 0.25).max(200.0) };
                    let mut mv = [0.0f32; 3];
                    if ui.button("Left").clicked() {
                        mv = [-right[0] * step, -right[1] * step, 0.0];
                    }
                    if ui.button("Right").clicked() {
                        mv = [right[0] * step, right[1] * step, 0.0];
                    }
                    if ui.button("Fwd").clicked() {
                        if self.map_walk_fly {
                            let (sp, cp) = self.cam_pitch.sin_cos();
                            let (sy, cy) = self.cam_yaw.sin_cos();
                            mv = [-cp * cy * step, -cp * sy * step, -sp * step];
                        } else {
                            mv = [fwd[0] * step, fwd[1] * step, 0.0];
                        }
                    }
                    if ui.button("Back").clicked() {
                        if self.map_walk_fly {
                            let (sp, cp) = self.cam_pitch.sin_cos();
                            let (sy, cy) = self.cam_yaw.sin_cos();
                            mv = [cp * cy * step, cp * sy * step, sp * step];
                        } else {
                            mv = [-fwd[0] * step, -fwd[1] * step, 0.0];
                        }
                    }
                    if ui.button("Up").clicked() && (!self.map_walk || self.map_walk_fly) {
                        mv[2] = step;
                    }
                    if ui.button("Down").clicked() && (!self.map_walk || self.map_walk_fly) {
                        mv[2] = -step;
                    }
                    if ui
                        .add_enabled(self.map_selected.is_some(), egui::Button::new("Center"))
                        .clicked()
                    {
                        if let Some(i) = self.map_selected {
                            let pos = self.object_position(i);
                            if self.map_walk {
                                self.map_walk_pos = [pos[0], pos[1], pos[2] + 180.0];
                            } else {
                                self.cam_target = pos;
                            }
                        }
                    }
                    if mv != [0.0; 3] {
                        if self.map_walk {
                            self.map_walk_pos[0] += mv[0];
                            self.map_walk_pos[1] += mv[1];
                            self.map_walk_pos[2] += mv[2];
                            if !self.map_walk_fly {
                                self.snap_walk_to_ground();
                            }
                        } else {
                            for (k, m) in mv.iter().enumerate() {
                                self.cam_target[k] += m;
                            }
                        }
                        self.map_interact_until =
                            Some(Instant::now() + Duration::from_millis(250));
                    }
                });
                },
            );
            if show_inspector {
                ui.separator();
                ui.allocate_ui_with_layout(
                    egui::vec2(inspector_w, total_h),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("map_inspector_scroll")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.set_min_width(inspector_w - 12.0);
                                self.map_inspector(ui);
                            });
                    },
                );
            }
        });
    }

    fn map_inspector(&mut self, ui: &mut egui::Ui) {
        let Some(i) = self.map_selected else {
            ui.strong("Inspector");
            ui.label("Select an object in the list or viewport to edit its position and rotation.");
            return;
        };
        let o = &self.map_objects[i];
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.strong(format!("{} [{}]", o.name, o.class));
            let (rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
            ui.painter()
                .circle_filled(rect.center(), 5.0, class_color(&o.class));
        });
        ui.monospace(format!(
            "{}  blob {:#X}..{:#X}",
            o.path,
            o.blob_offset,
            o.blob_offset + o.blob_size
        ));
        if let Some(rot) = o.rotation {
            ui.monospace(format!(
                "rotation ({:.2}, {:.2}, {:.2})",
                rot[0], rot[1], rot[2]
            ));
        }
        let mut pos = self.object_position(i);
        let mut changed = false;
        ui.horizontal(|ui| {
            for k in 0..3 {
                ui.label(["X", "Y", "Z"][k]);
                changed |= ui
                    .add(egui::DragValue::new(&mut pos[k]).speed(10.0))
                    .changed();
            }
        });
        if changed {
            self.set_position_edit(i, pos);
        }
        if let Some(mut rot) = self.object_rotation(i) {
            let mut rchanged = false;
            ui.horizontal(|ui| {
                ui.label("rot");
                for r in &mut rot {
                    rchanged |= ui
                        .add(egui::DragValue::new(r).speed(0.5).suffix(" deg"))
                        .changed();
                }
            });
            if rchanged {
                self.set_rotation_edit(i, rot);
            }
        }
        if !self.selected_props.is_empty() {
            ui.add_space(2.0);
            egui::ScrollArea::vertical()
                .id_salt("selprops")
                .max_height(260.0)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for (k, v) in &self.selected_props {
                        ui.monospace(format!("{k} = {v}"));
                    }
                });
        }
        ui.horizontal(|ui| {
            let mut op: Option<Option<[f32; 3]>> = None;
            if ui
                .button("Spawn clone")
                .on_hover_text("clone at the view centre")
                .clicked()
            {
                op = Some(Some(self.cam_target));
            }
            if ui
                .button("Delete")
                .on_hover_text("remove this object from worlds.bin")
                .clicked()
            {
                op = Some(None);
            }
            if let Some(op) = op {
                self.map_struct_edit(op);
            }
            if self.map_edits.contains_key(&i) {
                if ui.button("revert").clicked() {
                    self.map_edits.remove(&i);
                }
                if ui.button("focus").clicked() {
                    self.cam_target = pos;
                }
            }
        });
    }

    pub(crate) fn describe_selected(&self) -> String {
        match self.map_selected {
            Some(i) => {
                let o = &self.map_objects[i];
                let p = self.object_position(i);
                format!(
                    "selected {i} {} {} pos {:.1} {:.1} {:.1}{}",
                    o.class,
                    o.name,
                    p[0],
                    p[1],
                    p[2],
                    if self.map_edits.contains_key(&i) {
                        " (edited)"
                    } else {
                        ""
                    }
                )
            }
            None => "selected none".into(),
        }
    }
}

/// Height of a horizontal-plane triangle hit, if `(x, y)` lies inside it.
fn triangle_height(p: [[f32; 3]; 3], x: f32, y: f32) -> Option<f32> {
    let minx = p[0][0].min(p[1][0]).min(p[2][0]);
    let maxx = p[0][0].max(p[1][0]).max(p[2][0]);
    let miny = p[0][1].min(p[1][1]).min(p[2][1]);
    let maxy = p[0][1].max(p[1][1]).max(p[2][1]);
    if x < minx || x > maxx || y < miny || y > maxy {
        return None;
    }
    let den = (p[1][1] - p[2][1]) * (p[0][0] - p[2][0]) + (p[2][0] - p[1][0]) * (p[0][1] - p[2][1]);
    if den.abs() < 1e-4 {
        return None;
    }
    let a = ((p[1][1] - p[2][1]) * (x - p[2][0]) + (p[2][0] - p[1][0]) * (y - p[2][1])) / den;
    let b = ((p[2][1] - p[0][1]) * (x - p[2][0]) + (p[0][0] - p[2][0]) * (y - p[2][1])) / den;
    let c = 1.0 - a - b;
    (a >= -0.001 && b >= -0.001 && c >= -0.001).then(|| a * p[0][2] + b * p[1][2] + c * p[2][2])
}

/// Match a placed object name to a decoded mesh. Try the full name and each
/// suffix-stripped form as an exact match first, so a short shared prefix
/// (`z1_town_...`) cannot steal the object from its real mesh.
fn match_mesh_index(lower: &str, names: &[String]) -> Option<usize> {
    let mut base = lower;
    loop {
        if let Some(i) = names.iter().position(|rec| rec == base) {
            return Some(i);
        }
        let Some(pos) = base.rfind('_') else { break };
        base = &base[..pos];
    }
    None
}

/// Replace worlds.bin through a sibling temp so a failed write keeps the old
/// file intact. The one-time `.bak` stays the pre-first-write baseline.
fn write_worlds_atomic(path: &Path, data: &[u8]) -> Result<(), String> {
    let tmp = path.with_file_name(format!("worlds.bin.tmp.{}", std::process::id()));
    if let Err(e) = std::fs::write(&tmp, data) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("writing temp: {e}"));
    }
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("replacing worlds.bin: {e}"));
    }
    Ok(())
}

/// Carve + decompress one asset payload (thread-safe).
fn decode_asset_payload(
    media: &Path,
    m: &manifest::Manifest,
    asset: &str,
) -> Result<(String, Vec<u8>), String> {
    let entry = m
        .find(asset)
        .ok_or_else(|| format!("asset not found: {asset}"))?;
    let full = m.full_name(entry);
    let carved = upak::carve(media, m, entry).map_err(|e| format!("carve {full}: {e}"))?;
    let payload = obpk::decompress(&carved).map_err(|e| format!("decompress {full}: {e}"))?;
    Ok((full, payload.1))
}

/// Decode grouped `.2` models placed by `.o3d` objects in a media env asset.
fn decode_group_models(
    media: &Path,
    m: &manifest::Manifest,
    asset: &str,
) -> Result<Vec<propmesh::PropMesh>, String> {
    let entry = m
        .find(asset)
        .ok_or_else(|| format!("asset not found: {asset}"))?;
    let carved = upak::carve(media, m, entry).map_err(|e| e.to_string())?;
    let (_, payload) = obpk::decompress(&carved).map_err(|e| e.to_string())?;
    townmodels::parse_group_models(&carved, &payload).map_err(|e| e.to_string())
}

/// Carve + decompress + parse one maps room asset (thread-safe).
fn decode_room_asset(
    media: &Path,
    m: &manifest::Manifest,
    asset: &str,
) -> Result<DecodedRoom, String> {
    let (full, payload) = decode_asset_payload(media, m, asset)?;
    let room = roommesh::parse_room(&payload).map_err(|e| format!("parse {full}: {e}"))?;
    let defs = propmesh::material_defs(&payload);
    let mats = defs.keys().map(|n| roommat::material_key(n)).collect();
    Ok((full, room, mats, defs))
}

fn class_color(class: &str) -> egui::Color32 {
    match class {
        "spawnpoint" => return egui::Color32::from_rgb(235, 80, 80),
        "StaticObject" => return egui::Color32::from_rgb(120, 180, 255),
        "omnilight" => return egui::Color32::from_rgb(240, 220, 120),
        "waypoint" => return egui::Color32::from_rgb(120, 230, 140),
        "blocker" => return egui::Color32::from_rgb(150, 110, 200),
        "EffectObject" => return egui::Color32::from_rgb(255, 160, 220),
        _ => {}
    }
    let mut h = 0u32;
    for b in class.bytes() {
        h = h.wrapping_mul(31).wrapping_add(b as u32);
    }
    let hue = (h % 360) as f32 / 360.0;
    let (r, g, b) = hsl_to_rgb(hue, 0.55, 0.62);
    egui::Color32::from_rgb(r, g, b)
}

fn hsl_to_rgb(h: f32, s: f32, l: f32) -> (u8, u8, u8) {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h * 6.0) % 2.0 - 1.0).abs());
    let m = l - c / 2.0;
    let (r, g, b) = match (h * 6.0) as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    (
        ((r + m) * 255.0) as u8,
        ((g + m) * 255.0) as u8,
        ((b + m) * 255.0) as u8,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_mesh() -> propmesh::PropMesh {
        propmesh::PropMesh {
            name: "test_material".into(),
            material: "test_material".into(),
            positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            indices: vec![0, 1, 2],
            uvs: vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
            color: [1, 2, 3],
        }
    }

    #[test]
    fn mesh_match_prefers_stripped_exact_name_over_short_shared_prefix() {
        let names = vec![
            "z1_town_tarp_b".into(),
            "z1_town_statueface_chunk_a".into(),
            "z1_prop_statueface_door_a".into(),
            "z1_prop_decoface_a".into(),
        ];
        assert_eq!(
            match_mesh_index("z1_town_statueface_chunk_a_01", &names),
            Some(1)
        );
        assert_eq!(match_mesh_index("z1_prop_decoface_a_37", &names), Some(3));
        assert_eq!(match_mesh_index("z1_unknown_mesh_01", &names), None);
    }

    #[test]
    fn prop_layer_follows_pose_and_rebinds_texture() {
        let mesh = test_mesh();
        let mut layer = PropLayer::new(
            5,
            &mesh,
            [0.0, 0.0, 0.0],
            [10.0, 20.0, 30.0],
            "test_material".into(),
            7,
        );
        assert_eq!(layer.object, 5);
        assert_eq!(layer.tri_tex, vec![7]);
        assert_eq!(
            layer.tris[0],
            (
                [[10.0, 20.0, 30.0], [11.0, 20.0, 30.0], [10.0, 21.0, 30.0]],
                [1, 2, 3]
            )
        );

        assert!(layer.apply_pose([0.0, 0.0, 90.0], [100.0, 200.0, 30.0]));
        let (p, _) = layer.tris[0];
        assert!((p[0][0] - 100.0).abs() < 1e-4 && (p[0][1] - 200.0).abs() < 1e-4);
        assert!((p[1][0] - 100.0).abs() < 1e-4 && (p[1][1] - 201.0).abs() < 1e-4);
        assert!((p[2][0] - 99.0).abs() < 1e-4 && (p[2][1] - 200.0).abs() < 1e-4);
        assert!(layer.tri_uv[0].is_some());
        assert!(!layer.apply_pose([0.0, 0.0, 90.0], [100.0, 200.0, 30.0]));

        let mut by_name = HashMap::new();
        by_name.insert("test_material".to_string(), 9);
        layer.apply_textures(&by_name);
        assert_eq!(layer.tri_tex, vec![9]);
        by_name.clear();
        layer.apply_textures(&by_name);
        assert_eq!(layer.tri_tex, vec![u32::MAX]);
    }

    fn test_room(positions: Vec<[f32; 3]>, indices: Vec<u16>) -> roommesh::RoomMesh {
        roommesh::RoomMesh {
            origin: [100.0, 200.0, 300.0],
            scale: 10.0,
            batches: vec![roommesh::Batch {
                name: "glomm_test".into(),
                data_offset: 0,
                index_offset: 0,
                position_offset: 0,
                vertex_stride: 0,
                positions,
                indices,
                uvs: Vec::new(),
            }],
        }
    }

    #[test]
    fn room_layer_skips_bad_vertices_and_keeps_finite_bounds() {
        let room = test_room(
            vec![
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                [f32::NAN, 0.0, 0.0],
                [1.0e38, 0.0, 0.0],
            ],
            vec![0, 1, 2, 0, 1, 3, 2, 3, 4],
        );
        let layer = RoomLayer::new(&room);
        assert_eq!(layer.tris.len(), 1);
        assert_eq!(layer.batch_ranges, vec![(0, 1)]);
        assert_eq!(layer.tri_colors.len(), 1);
        assert_eq!(layer.tri_tex.len(), 1);
        assert!(layer.center.iter().all(|v| v.is_finite()));
        assert!(layer.radius.is_finite() && layer.radius > 0.0);
        assert!(finite_sphere_bounds(layer.center, layer.radius).is_some());
        assert!(finite_sphere_bounds([f32::NAN, 0.0, 0.0], 1.0).is_none());
        assert!(finite_sphere_bounds([0.0; 3], f32::INFINITY).is_none());

        let bad = test_room(
            vec![[f32::NAN, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            vec![0, 1, 2],
        );
        let empty = RoomLayer::new(&bad);
        assert!(empty.tris.is_empty());
        assert!(empty.center.iter().all(|v| v.is_finite()));
        assert_eq!(empty.radius, 0.0);
    }

    #[test]
    fn room_texture_lookup_uses_normalized_material_key() {
        let room = test_room(
            vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            vec![0, 1, 2],
        );
        let mut layer = RoomLayer::new(&room);
        layer.batch_mats = vec![Some("Z2_MetalStrip_DLC".into())];
        let mut by_name = HashMap::new();
        by_name.insert(roommat::material_key("Z2_MetalStrip_DLC"), 42);
        layer.apply_textures(&by_name);
        assert_eq!(layer.tri_tex, vec![42]);
    }

    #[test]
    fn atomic_world_write_replaces_existing_and_leaves_no_temp() {
        let dir = std::env::temp_dir().join(format!("ds2_modkit_map_write_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("worlds.bin");
        std::fs::write(&path, b"old").unwrap();
        write_worlds_atomic(&path, b"new").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("worlds.bin.tmp.")
            })
            .collect();
        assert!(leftovers.is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
