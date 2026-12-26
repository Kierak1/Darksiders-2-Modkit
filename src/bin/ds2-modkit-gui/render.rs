use eframe::egui;
use std::sync::Arc;

use ds2_modkit::map::texmap;

use crate::map::{PropLayer, RoomLayer};

/// Direction towards the key light in world space (z-up), normalized.
const LIGHT_DIR: [f32; 3] = [0.30, 0.40, 0.866];

/// Bilinear-filtered texture alpha below this cuts the pixel out instead of
/// drawing an opaque "card".
const ALPHA_CUTOFF: u8 = 128;

/// Flat fallback color for room triangles whose material is still unknown.
const ROOM_DEFAULT_COLOR: [u8; 3] = [160, 180, 205];

/// Software z-buffer render of world-space room triangles into an egui image.
/// Mirrors `App::project` (same orbit camera, z-up) in pixel space.
/// Camera/view state shared by the rasterizer workers.
struct RasterView {
    w: usize,
    h: usize,
    dir: [f32; 3],
    right: [f32; 3],
    up: [f32; 3],
    /// World-space camera position, used to orient face normals for shading.
    eye: [f32; 3],
    focal: f32,
    target: [f32; 3],
    dist: f32,
    /// Near plane; scales down with the orbit distance so close zooms do not
    /// clip the target away.
    near: f32,
}

impl RasterView {
    fn new(yaw: f32, pitch: f32, dist: f32, target: [f32; 3], w: usize, h: usize) -> Self {
        let (sy, cy) = yaw.sin_cos();
        let (sp, cp) = pitch.sin_cos();
        let dir = [cp * cy, cp * sy, sp];
        let mut right = [-dir[1], dir[0], 0.0];
        let rl = (right[0] * right[0] + right[1] * right[1]).sqrt().max(1e-6);
        right = [right[0] / rl, right[1] / rl, 0.0];
        // True camera up: dir x right (the old right x dir pointed down).
        let up = [
            dir[1] * right[2] - dir[2] * right[1],
            dir[2] * right[0] - dir[0] * right[2],
            dir[0] * right[1] - dir[1] * right[0],
        ];
        let eye = [
            target[0] + dir[0] * dist,
            target[1] + dir[1] * dist,
            target[2] + dir[2] * dist,
        ];
        Self {
            w,
            h,
            dir,
            right,
            up,
            eye,
            focal: h as f32 * 0.9,
            target,
            dist,
            near: (dist * 0.02).clamp(0.5, 10.0),
        }
    }

    #[inline]
    fn project(&self, p: [f32; 3]) -> Option<([f32; 2], f32)> {
        let d = [
            p[0] - self.target[0],
            p[1] - self.target[1],
            p[2] - self.target[2],
        ];
        let vx = d[0] * self.right[0] + d[1] * self.right[1] + d[2] * self.right[2];
        let vy = d[0] * self.up[0] + d[1] * self.up[1] + d[2] * self.up[2];
        let vz = d[0] * self.dir[0] + d[1] * self.dir[1] + d[2] * self.dir[2] - self.dist;
        let depth = -vz;
        if depth < self.near {
            return None;
        }
        Some((
            [
                self.w as f32 / 2.0 + vx * self.focal / depth,
                self.h as f32 / 2.0 - vy * self.focal / depth,
            ],
            depth,
        ))
    }

    /// Room/prop-level cull: behind the camera, tiny on screen, or beyond the
    /// current view distance (roughly target +/- the orbit radius).
    #[inline]
    fn sphere_visible(&self, center: [f32; 3], radius: f32) -> bool {
        let dc = [
            center[0] - self.target[0],
            center[1] - self.target[1],
            center[2] - self.target[2],
        ];
        let depth_c = self.dist - (dc[0] * self.dir[0] + dc[1] * self.dir[1] + dc[2] * self.dir[2]);
        if depth_c + radius < self.near {
            return false;
        }
        if depth_c - radius > self.dist * 1.5 + 8000.0 + radius {
            return false;
        }
        let screen_r = radius * self.focal / (depth_c - radius).max(self.near);
        screen_r >= 1.0
    }
}

/// Bilinear RGBA sample of a texture with wrapping UVs. Texel centres are at
/// `(i + 0.5) / size`, so a UV on a texel centre returns that texel unchanged;
/// UVs outside 0..1 wrap around.
#[inline]
fn sample_tex(tex: &texmap::TexImage, u: f32, v: f32) -> [u8; 4] {
    let (w, h) = (tex.w, tex.h);
    if w == 0 || h == 0 || tex.px.len() < w.saturating_mul(h) {
        return [0, 0, 0, 0];
    }
    if !u.is_finite() || !v.is_finite() {
        return [0, 0, 0, 0];
    }
    let x = (u - u.floor()) * w as f32 - 0.5;
    let y = (v - v.floor()) * h as f32 - 0.5;
    let (x0f, y0f) = (x.floor(), y.floor());
    let (fx, fy) = (x - x0f, y - y0f);
    let x0 = (x0f as isize).rem_euclid(w as isize) as usize;
    let y0 = (y0f as isize).rem_euclid(h as isize) as usize;
    let x1 = if x0 + 1 == w { 0 } else { x0 + 1 };
    let y1 = if y0 + 1 == h { 0 } else { y0 + 1 };
    let (row0, row1) = (y0 * w, y1 * w);
    let (p00, p10) = (tex.px[row0 + x0], tex.px[row0 + x1]);
    let (p01, p11) = (tex.px[row1 + x0], tex.px[row1 + x1]);
    let mut out = [0u8; 4];
    for c in 0..4 {
        let top = p00[c] as f32 * (1.0 - fx) + p10[c] as f32 * fx;
        let bottom = p01[c] as f32 * (1.0 - fx) + p11[c] as f32 * fx;
        out[c] = (top * (1.0 - fy) + bottom * fy).round().clamp(0.0, 255.0) as u8;
    }
    out
}

#[inline]
fn tri_normal(a: [f32; 3], b: [f32; 3], c: [f32; 3]) -> [f32; 3] {
    let (ux, uy, uz) = (b[0] - a[0], b[1] - a[1], b[2] - a[2]);
    let (vx, vy, vz) = (c[0] - a[0], c[1] - a[1], c[2] - a[2]);
    [uy * vz - uz * vy, uz * vx - ux * vz, ux * vy - uy * vx]
}

/// Two-sided directional + hemisphere shading. The normal is flipped towards
/// the eye so unknown winding never turns the visible face black, then lit by
/// a fixed world-space key light. The range stays moderate so texture detail
/// survives and surfaces still separate into floor / wall / ceiling tones.
#[inline]
fn face_shade(normal: [f32; 3], a: [f32; 3], b: [f32; 3], c: [f32; 3], eye: [f32; 3]) -> f32 {
    let nl = (normal[0] * normal[0] + normal[1] * normal[1] + normal[2] * normal[2]).sqrt();
    if nl < 1e-12 {
        return 0.6;
    }
    let mut n = [normal[0] / nl, normal[1] / nl, normal[2] / nl];
    let centroid = [
        (a[0] + b[0] + c[0]) / 3.0,
        (a[1] + b[1] + c[1]) / 3.0,
        (a[2] + b[2] + c[2]) / 3.0,
    ];
    let to_eye = [
        eye[0] - centroid[0],
        eye[1] - centroid[1],
        eye[2] - centroid[2],
    ];
    if n[0] * to_eye[0] + n[1] * to_eye[1] + n[2] * to_eye[2] < 0.0 {
        n = [-n[0], -n[1], -n[2]];
    }
    let diffuse = (n[0] * LIGHT_DIR[0] + n[1] * LIGHT_DIR[1] + n[2] * LIGHT_DIR[2]).max(0.0);
    let hemisphere = 0.5 + 0.5 * n[2];
    (0.55 + 0.42 * diffuse + 0.18 * hemisphere).min(1.15)
}

/// Resolve a triangle's texture once, before the pixel loop: the override wins
/// for every UV-mapped triangle, otherwise the indexed table entry is used.
#[inline]
fn pick_texture<'a>(
    id: u32,
    textures: &'a [Arc<texmap::TexImage>],
    tex_override: Option<&'a texmap::TexImage>,
) -> Option<&'a texmap::TexImage> {
    tex_override.or_else(|| textures.get(id as usize).map(|t| t.as_ref()))
}

/// Shared triangle fill for rooms and props. `pa`/`pb`/`pc` are pixel
/// positions plus view depths from `RasterView::project`.
///
/// Edge weights `w0..w2` are linear in screen space. Depth and UVs are
/// interpolated with 1/view_depth and divided by the interpolated `1/depth`,
/// which makes texture mapping perspective-correct (affine UVs warp on
/// steeply angled floors and walls). Pixels whose bilinear alpha is below
/// `ALPHA_CUTOFF` are cut out without touching the depth buffer, so geometry
/// behind the transparent part still shows.
#[allow(clippy::too_many_arguments)]
fn raster_triangle(
    view: &RasterView,
    pa: ([f32; 2], f32),
    pb: ([f32; 2], f32),
    pc: ([f32; 2], f32),
    texture: Option<(&texmap::TexImage, [[f32; 2]; 3])>,
    base: [u8; 3],
    shade: f32,
    color: &mut [egui::Color32],
    zbuf: &mut [f32],
) {
    let (w, h) = (view.w, view.h);
    let (pa, da) = pa;
    let (pb, db) = pb;
    let (pc, dc) = pc;
    let area = (pb[0] - pa[0]) * (pc[1] - pa[1]) - (pc[0] - pa[0]) * (pb[1] - pa[1]);
    if area.abs() < 1e-6 {
        return;
    }
    let minx = (pa[0].min(pb[0]).min(pc[0]).floor() as isize).clamp(0, w as isize) as usize;
    let maxx = (pa[0].max(pb[0]).max(pc[0]).ceil() as isize + 1).clamp(0, w as isize) as usize;
    let miny = (pa[1].min(pb[1]).min(pc[1]).floor() as isize).clamp(0, h as isize) as usize;
    let maxy = (pa[1].max(pb[1]).max(pc[1]).ceil() as isize + 1).clamp(0, h as isize) as usize;
    if maxx <= minx || maxy <= miny {
        return;
    }
    let inv = 1.0 / area;
    // Edge-weight steps when moving one pixel to the right.
    let dw0dx = (pb[1] - pc[1]) * inv;
    let dw1dx = (pc[1] - pa[1]) * inv;
    let (iza, izb, izc) = (1.0 / da, 1.0 / db, 1.0 / dc);
    // UVs pre-multiplied by 1/depth for perspective-correct interpolation.
    let (mut ua, mut va, mut ub, mut vb, mut uc, mut vc) = (0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
    if let Some((_, uv)) = texture {
        ua = uv[0][0] * iza;
        va = uv[0][1] * iza;
        ub = uv[1][0] * izb;
        vb = uv[1][1] * izb;
        uc = uv[2][0] * izc;
        vc = uv[2][1] * izc;
    }
    let flat = egui::Color32::from_rgb(
        (base[0] as f32 * shade) as u8,
        (base[1] as f32 * shade) as u8,
        (base[2] as f32 * shade) as u8,
    );
    let qx = minx as f32 + 0.5;
    for yy in miny..maxy {
        let qy = yy as f32 + 0.5;
        // Start each row from the exact edge equations, then step right.
        let mut w0 = ((pb[0] - qx) * (pc[1] - qy) - (pc[0] - qx) * (pb[1] - qy)) * inv;
        let mut w1 = ((pc[0] - qx) * (pa[1] - qy) - (pa[0] - qx) * (pc[1] - qy)) * inv;
        let row = yy * w;
        for xx in minx..maxx {
            let w2 = 1.0 - w0 - w1;
            if w0 >= 0.0 && w1 >= 0.0 && w2 >= 0.0 {
                let z = w0 * iza + w1 * izb + w2 * izc;
                let o = row + xx;
                if z > zbuf[o] {
                    match texture {
                        Some((t, _)) => {
                            let u = (w0 * ua + w1 * ub + w2 * uc) / z;
                            let v = (w0 * va + w1 * vb + w2 * vc) / z;
                            let p = sample_tex(t, u, v);
                            // shortcut: alpha is cut out, not blended; upgrade to
                            // a sorted blend pass if glass needs translucency.
                            if p[3] >= ALPHA_CUTOFF {
                                zbuf[o] = z;
                                color[o] = egui::Color32::from_rgb(
                                    (p[0] as f32 * shade) as u8,
                                    (p[1] as f32 * shade) as u8,
                                    (p[2] as f32 * shade) as u8,
                                );
                            }
                        }
                        None => {
                            zbuf[o] = z;
                            color[o] = flat;
                        }
                    }
                }
            }
            w0 += dw0dx;
            w1 += dw1dx;
        }
    }
}

/// Rasterize a slice of rooms+props into `color`/`zbuf` (workers own buffers).
fn rasterize_slice(
    rooms: &[RoomLayer],
    props: &[PropLayer],
    view: &RasterView,
    textures: &[Arc<texmap::TexImage>],
    tex_override: Option<&texmap::TexImage>,
    color: &mut [egui::Color32],
    zbuf: &mut [f32],
) {
    for room in rooms {
        if !view.sphere_visible(room.center, room.radius) {
            continue;
        }
        for (ti, (p3, uv3)) in room.tris.iter().enumerate() {
            let (a, b, c) = (p3[0], p3[1], p3[2]);
            let (Some((pa, da)), Some((pb, db)), Some((pc, dc))) =
                (view.project(a), view.project(b), view.project(c))
            else {
                continue;
            };
            let shade = face_shade(tri_normal(a, b, c), a, b, c, view.eye);
            let base = room
                .tri_colors
                .get(ti)
                .copied()
                .flatten()
                .unwrap_or(ROOM_DEFAULT_COLOR);
            let texture = match *uv3 {
                Some(uv) => {
                    let id = room.tri_tex.get(ti).copied().unwrap_or(u32::MAX);
                    pick_texture(id, textures, tex_override).map(|t| (t, uv))
                }
                None => None,
            };
            raster_triangle(
                view,
                (pa, da),
                (pb, db),
                (pc, dc),
                texture,
                base,
                shade,
                color,
                zbuf,
            );
        }
    }
    // Static props: same fill; flat material color unless a texture is bound.
    for layer in props {
        if !view.sphere_visible(layer.center, layer.radius) {
            continue;
        }
        for (ti, (p3, c)) in layer.tris.iter().enumerate() {
            let (a, b, cc) = (p3[0], p3[1], p3[2]);
            let (Some((pa, da)), Some((pb, db)), Some((pc, dc))) =
                (view.project(a), view.project(b), view.project(cc))
            else {
                continue;
            };
            let shade = face_shade(tri_normal(a, b, cc), a, b, cc, view.eye);
            let texture = match layer.tri_uv.get(ti).copied().flatten() {
                Some(uv) => {
                    let id = layer.tri_tex.get(ti).copied().unwrap_or(u32::MAX);
                    pick_texture(id, textures, tex_override).map(|t| (t, uv))
                }
                None => None,
            };
            raster_triangle(
                view,
                (pa, da),
                (pb, db),
                (pc, dc),
                texture,
                *c,
                shade,
                color,
                zbuf,
            );
        }
    }
}

pub(crate) fn rasterize_room(
    rooms: &[RoomLayer],
    props: &[PropLayer],
    textures: &[Arc<texmap::TexImage>],
    tex_override: Option<&texmap::TexImage>,
    cam: (f32, f32, f32, [f32; 3]),
    rect: egui::Rect,
    ppp: f32,
) -> egui::ColorImage {
    let (yaw, pitch, dist, target) = cam;
    let mut w = ((rect.width() * ppp).round() as usize).clamp(1, 4096);
    let mut h = ((rect.height() * ppp).round() as usize).clamp(1, 4096);
    // shortcut: cap the software frame at 4M pixels; GPUs scale beyond this.
    if w * h > 4_000_000 {
        let scale = (4_000_000.0 / (w * h) as f32).sqrt();
        w = ((w as f32 * scale) as usize).max(1);
        h = ((h as f32 * scale) as usize).max(1);
    }
    let view = RasterView::new(yaw, pitch, dist, target, w, h);
    let mut color = vec![egui::Color32::TRANSPARENT; w * h];
    let mut zbuf = vec![-1.0f32; w * h];
    let mut threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .clamp(1, 8);
    if w * h > 1_500_000 {
        threads = threads.min(4);
    }
    if threads <= 1 || rooms.len() + props.len() < 3 {
        rasterize_slice(
            rooms,
            props,
            &view,
            textures,
            tex_override,
            &mut color,
            &mut zbuf,
        );
    } else {
        // Partition rooms+props across workers, each with its own color/depth
        // buffer; merge by depth (z = 1/depth, larger wins).
        let total = rooms.len() + props.len();
        let chunk = total.div_ceil(threads);
        let mut jobs: Vec<(usize, usize, bool)> = Vec::new();
        let mut s = 0usize;
        while s < total {
            let e = (s + chunk).min(total);
            if s < rooms.len() {
                let re = e.min(rooms.len());
                jobs.push((s, re, true));
                if e > rooms.len() {
                    jobs.push((0, e - rooms.len(), false));
                }
            } else {
                jobs.push((s - rooms.len(), e - rooms.len(), false));
            }
            s = e;
        }
        let results: Vec<(Vec<egui::Color32>, Vec<f32>)> = std::thread::scope(|scope| {
            let view = &view;
            let handles: Vec<_> = jobs
                .into_iter()
                .map(|(lo, hi, is_rooms)| {
                    scope.spawn(move || {
                        let mut c = vec![egui::Color32::TRANSPARENT; w * h];
                        let mut z = vec![-1.0f32; w * h];
                        if is_rooms {
                            rasterize_slice(
                                &rooms[lo..hi],
                                &[],
                                view,
                                textures,
                                tex_override,
                                &mut c,
                                &mut z,
                            );
                        } else {
                            rasterize_slice(
                                &[],
                                &props[lo..hi],
                                view,
                                textures,
                                tex_override,
                                &mut c,
                                &mut z,
                            );
                        }
                        (c, z)
                    })
                })
                .collect();
            handles.into_iter().map(|t| t.join().unwrap()).collect()
        });
        for (c, z) in results {
            for i in 0..color.len() {
                if z[i] > zbuf[i] {
                    zbuf[i] = z[i];
                    color[i] = c[i];
                }
            }
        }
    }
    egui::ColorImage::new([w, h], color)
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

/// Minimal RGBA PNG writer (no extra deps).
pub(crate) fn write_png(path: &std::path::Path, img: &egui::ColorImage) -> std::io::Result<()> {
    use std::io::Write;
    let w = img.width() as u32;
    let h = img.height() as u32;
    let mut raw = Vec::with_capacity((w * h * 4 + h) as usize);
    for y in 0..h {
        raw.push(0u8);
        for x in 0..w {
            let p = img.pixels[(y * w + x) as usize];
            raw.extend_from_slice(&[p.r(), p.g(), p.b(), p.a()]);
        }
    }
    let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    enc.write_all(&raw)?;
    let idat = enc.finish()?;
    let mut out = Vec::new();
    out.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    let chunk = |out: &mut Vec<u8>, tag: &[u8; 4], data: &[u8]| {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(tag);
        out.extend_from_slice(data);
        let mut crc_input = Vec::with_capacity(4 + data.len());
        crc_input.extend_from_slice(tag);
        crc_input.extend_from_slice(data);
        out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
    };
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &idat);
    chunk(&mut out, b"IEND", &[]);
    std::fs::write(path, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tex(w: usize, h: usize, f: impl Fn(usize, usize) -> [u8; 4]) -> Arc<texmap::TexImage> {
        let mut px = Vec::with_capacity(w * h);
        for y in 0..h {
            for x in 0..w {
                px.push(f(x, y));
            }
        }
        Arc::new(texmap::TexImage { w, h, px })
    }

    fn room_layer(
        tris: Vec<crate::map::TriWithUv>,
        tri_colors: Vec<Option<[u8; 3]>>,
        tri_tex: Vec<u32>,
    ) -> RoomLayer {
        RoomLayer {
            tris,
            tri_colors,
            tri_tex,
            batch_ranges: Vec::new(),
            batch_fps: Vec::new(),
            batch_mats: Vec::new(),
            mats: Default::default(),
            center: [0.0; 3],
            radius: 100.0,
        }
    }

    /// World vertex that projects onto `screen` (pixels in a `w`x`h` image) at
    /// `depth` for a yaw=pitch=0 orbit camera whose target is the origin.
    fn world_at(screen: [f32; 2], depth: f32, w: usize, h: usize, dist: f32) -> [f32; 3] {
        let focal = h as f32 * 0.9;
        [
            dist - depth,
            (screen[0] - w as f32 / 2.0) * depth / focal,
            (h as f32 / 2.0 - screen[1]) * depth / focal,
        ]
    }

    #[test]
    fn camera_up_points_to_world_up() {
        let view = RasterView::new(0.0, 0.0, 10.0, [0.0; 3], 100, 100);
        assert!(view.up[2] > 0.999, "level camera up = {:?}", view.up);
        let center = view.project([0.0; 3]).unwrap().0;
        let above = view.project([0.0, 0.0, 1.0]).unwrap().0;
        assert!(
            above[1] < center[1],
            "world +z must project above the image centre"
        );
        let pitched = RasterView::new(0.4, 0.6, 10.0, [0.0; 3], 100, 100);
        assert!(pitched.up[2] > 0.0, "pitched camera up = {:?}", pitched.up);
    }

    #[test]
    fn bilinear_sampling_interpolates_between_texel_centres() {
        let t = tex(2, 2, |x, y| match (x, y) {
            (0, 0) => [255, 0, 0, 255],
            (1, 0) => [0, 255, 0, 255],
            (0, 1) => [0, 0, 255, 255],
            _ => [255, 255, 255, 255],
        });
        // Texel centres return the texel unchanged.
        assert_eq!(sample_tex(&t, 0.25, 0.25), [255, 0, 0, 255]);
        assert_eq!(sample_tex(&t, 0.75, 0.25), [0, 255, 0, 255]);
        assert_eq!(sample_tex(&t, 0.25, 0.75), [0, 0, 255, 255]);
        assert_eq!(sample_tex(&t, 0.75, 0.75), [255, 255, 255, 255]);
        // The shared corner is the equal mix of all four texels.
        assert_eq!(sample_tex(&t, 0.5, 0.5), [128, 128, 128, 255]);
        // 25% / 75% between two texel centres, no vertical mix.
        assert_eq!(sample_tex(&t, 0.375, 0.25), [191, 64, 0, 255]);
    }

    #[test]
    fn sampling_wraps_uvs_and_alpha() {
        let t = tex(2, 2, |x, y| [x as u8 * 80, y as u8 * 60, 0, 255]);
        assert_eq!(sample_tex(&t, 1.0, 0.25), sample_tex(&t, 0.0, 0.25));
        assert_eq!(sample_tex(&t, 1.25, 0.25), sample_tex(&t, 0.25, 0.25));
        assert_eq!(sample_tex(&t, -0.75, 0.25), sample_tex(&t, 0.25, 0.25));
        assert_eq!(sample_tex(&t, 0.25, -0.75), sample_tex(&t, 0.25, 0.25));
        assert_eq!(sample_tex(&t, 1.0, 1.0), sample_tex(&t, 0.0, 0.0));
        // Non-square textures wrap each axis with its own size.
        let strip = tex(3, 2, |x, _| [x as u8 * 100, 0, 0, 255]);
        assert_eq!(sample_tex(&strip, 1.0 / 6.0, 0.25), [0, 0, 0, 255]);
        assert_eq!(sample_tex(&strip, 0.5, 0.25), [100, 0, 0, 255]);
        assert_eq!(sample_tex(&strip, 5.0 / 6.0, 0.25), [200, 0, 0, 255]);
        assert_eq!(sample_tex(&strip, -1.0 / 6.0, 0.25), [200, 0, 0, 255]);
        // Alpha is filtered too, so the cutout edge can be thresholded fairly.
        let fade = tex(2, 1, |x, _| [255, 0, 0, if x == 0 { 0 } else { 255 }]);
        assert_eq!(sample_tex(&fade, 0.375, 0.5)[3], 64);
        assert_eq!(sample_tex(&fade, 0.5, 0.5)[3], 128);
    }

    #[test]
    fn face_shading_is_two_sided_and_lit_from_above() {
        let eye_above = [0.0, 0.0, 30.0];
        let a = [-1.0, -1.0, 0.0];
        let b = [1.0, -1.0, 0.0];
        let c = [0.0, 1.0, 0.0];
        let floor = face_shade(tri_normal(a, b, c), a, b, c, eye_above);
        // Flipping the winding must not change the visible face's brightness.
        let flipped = face_shade(tri_normal(a, c, b), a, c, b, eye_above);
        assert!((floor - flipped).abs() < 1e-6);
        assert!(floor > 0.9, "up-facing floor should be bright, got {floor}");
        let eye_below = [0.0, 0.0, -30.0];
        let ceiling = face_shade(tri_normal(a, b, c), a, b, c, eye_below);
        assert!(ceiling < floor - 0.3, "floor {floor} vs ceiling {ceiling}");
        assert!(
            ceiling >= 0.42,
            "shading must not crush detail to black: {ceiling}"
        );
        let wall = face_shade(
            [1.0, 0.0, 0.0],
            [0.0, -1.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 2.0],
            [30.0, 0.0, 0.0],
        );
        assert!(
            wall > ceiling && wall < floor,
            "wall {wall} should sit between ceiling {ceiling} and floor {floor}"
        );
    }

    #[test]
    fn flat_material_color_is_kept_and_shaded() {
        let view = RasterView::new(0.0, 0.0, 10.0, [0.0; 3], 4, 4);
        let mut color = vec![egui::Color32::TRANSPARENT; 16];
        let mut zbuf = vec![-1.0f32; 16];
        raster_triangle(
            &view,
            ([0.0, 0.0], 10.0),
            ([4.0, 0.0], 10.0),
            ([0.0, 4.0], 10.0),
            None,
            [200, 100, 50],
            1.0,
            &mut color,
            &mut zbuf,
        );
        assert_eq!(color[0], egui::Color32::from_rgb(200, 100, 50));
        assert_eq!(color[15], egui::Color32::TRANSPARENT);
        assert!((zbuf[0] - 0.1).abs() < 1e-6);
        assert_eq!(zbuf[15], -1.0);

        let mut color = vec![egui::Color32::TRANSPARENT; 16];
        let mut zbuf = vec![-1.0f32; 16];
        raster_triangle(
            &view,
            ([0.0, 0.0], 10.0),
            ([4.0, 0.0], 10.0),
            ([0.0, 4.0], 10.0),
            None,
            [200, 100, 50],
            0.5,
            &mut color,
            &mut zbuf,
        );
        assert_eq!(color[0], egui::Color32::from_rgb(100, 50, 25));
    }

    #[test]
    fn perspective_correct_uv_in_synthetic_room_triangle() {
        let (w, h, dist) = (16usize, 16usize, 10.0f32);
        let (da, db, dc) = (dist, 12.5, 5.0);
        let a = world_at([0.0, 0.0], da, w, h, dist);
        let b = world_at([16.0, 0.0], db, w, h, dist);
        let c = world_at([0.0, 16.0], dc, w, h, dist);
        let uv = [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]];
        let ramp = tex(64, 64, |x, y| [x as u8 * 4, y as u8 * 4, 0, 255]);
        let layer = room_layer(
            vec![([a, b, c], Some(uv))],
            vec![Some([255, 0, 0])],
            vec![0],
        );
        let img = rasterize_room(
            &[layer],
            &[],
            std::slice::from_ref(&ramp),
            None,
            (0.0, 0.0, dist, [0.0; 3]),
            egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(w as f32, h as f32)),
            1.0,
        );
        assert_eq!(img.size, [w, h]);

        // Pixel (4,4) has centre (4.5,4.5); on a (0,0)-(16,0)-(0,16) triangle
        // the screen barycentrics are w0=0.4375, w1=w2=0.28125.
        let (w0, w1, w2) = (0.4375f32, 0.28125f32, 0.28125f32);
        let inv = [w0 / da, w1 / db, w2 / dc];
        let z = inv[0] + inv[1] + inv[2];
        let u_persp = (inv[1] * uv[1][0] + inv[2] * uv[2][0]) / z;
        let v_persp = (inv[1] * uv[1][1] + inv[2] * uv[2][1]) / z;
        let affine_u = w1 * uv[1][0] + w2 * uv[2][0];
        let affine_v = w1 * uv[1][1] + w2 * uv[2][1];
        assert!(
            (u_persp - affine_u).abs() > 0.05 && (v_persp - affine_v).abs() > 0.05,
            "test scene must make affine and perspective UVs differ"
        );

        let shade = face_shade(tri_normal(a, b, c), a, b, c, [dist, 0.0, 0.0]);
        let shaded = |u: f32, v: f32| {
            let p = sample_tex(&ramp, u, v);
            egui::Color32::from_rgb(
                (p[0] as f32 * shade) as u8,
                (p[1] as f32 * shade) as u8,
                (p[2] as f32 * shade) as u8,
            )
        };
        let got = img.pixels[4 * w + 4];
        assert_eq!(
            got,
            shaded(u_persp, v_persp),
            "pixel must use perspective-correct UVs"
        );
        assert_ne!(
            got,
            shaded(affine_u, affine_v),
            "old affine UVs would have produced a different pixel"
        );
        assert!(got.r() > 0 && got.g() > 0 && got.a() == 255);
    }

    #[test]
    fn alpha_cutout_skips_transparent_texels_instead_of_drawing_cards() {
        let (w, h, dist) = (8usize, 8usize, 10.0f32);
        let a = world_at([0.0, 0.0], dist, w, h, dist);
        let b = world_at([8.0, 0.0], dist, w, h, dist);
        let c = world_at([0.0, 8.0], dist, w, h, dist);
        let uv = [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]];
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(w as f32, h as f32));
        let layer = room_layer(vec![([a, b, c], Some(uv))], vec![None], vec![0]);
        let cam = (0.0, 0.0, dist, [0.0; 3]);

        let clear = tex(1, 1, |_, _| [255, 0, 255, 0]);
        let img = rasterize_room(&[layer], &[], &[clear], None, cam, rect, 1.0);
        assert!(
            img.pixels.iter().all(|p| *p == egui::Color32::TRANSPARENT),
            "alpha-0 texture must stay cut out, not draw an opaque card"
        );

        let solid = tex(1, 1, |_, _| [255, 0, 255, 255]);
        let img = rasterize_room(
            &[room_layer(
                vec![(
                    [
                        world_at([0.0, 0.0], dist, w, h, dist),
                        world_at([8.0, 0.0], dist, w, h, dist),
                        world_at([0.0, 8.0], dist, w, h, dist),
                    ],
                    Some(uv),
                )],
                vec![None],
                vec![0],
            )],
            &[],
            &[solid],
            None,
            cam,
            rect,
            1.0,
        );
        let opaque = img.pixels.iter().filter(|p| p.a() == 255).count();
        assert!(opaque > 0, "opaque texture should still fill the triangle");
        let drawn = img.pixels.iter().find(|p| p.a() == 255).unwrap();
        let shade = face_shade(tri_normal(a, b, c), a, b, c, [dist, 0.0, 0.0]);
        let lit = (255.0 * shade) as u8;
        assert_eq!(*drawn, egui::Color32::from_rgb(lit, 0, lit));
    }
}
