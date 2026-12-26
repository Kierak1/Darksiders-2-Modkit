//! Pure viewport ray/projection math for dragging placed objects on a
//! horizontal plane.

#[derive(Clone, Debug)]
pub(crate) struct MapDrag {
    pub(crate) object: usize,
    pub(crate) plane_z: f32,
    /// Starting object XY minus the press ray's plane hit, so grabbing a marker
    /// off-centre does not make it jump.
    pub(crate) grab_offset: [f32; 2],
}

impl MapDrag {
    pub(crate) fn begin(object: usize, start: [f32; 3], press_hit: [f32; 3]) -> Self {
        Self {
            object,
            plane_z: start[2],
            grab_offset: [start[0] - press_hit[0], start[1] - press_hit[1]],
        }
    }

    pub(crate) fn position(&self, hit: [f32; 3]) -> [f32; 3] {
        [
            hit[0] + self.grab_offset[0],
            hit[1] + self.grab_offset[1],
            self.plane_z,
        ]
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct MapCamera {
    pub(crate) yaw: f32,
    pub(crate) pitch: f32,
    pub(crate) dist: f32,
    pub(crate) target: [f32; 3],
}

impl MapCamera {
    /// `(target -> camera, screen right, screen up)`.
    pub(crate) fn axes(self) -> Option<([f32; 3], [f32; 3], [f32; 3])> {
        if !self.yaw.is_finite()
            || !self.pitch.is_finite()
            || !self.dist.is_finite()
            || self.dist <= 0.0
            || !self.target.iter().all(|v| v.is_finite())
        {
            return None;
        }
        let (sy, cy) = self.yaw.sin_cos();
        let (sp, cp) = self.pitch.sin_cos();
        let dir = [cp * cy, cp * sy, sp];
        let mut right = [-dir[1], dir[0], 0.0];
        let rl = (right[0] * right[0] + right[1] * right[1]).sqrt();
        if rl < 1e-6 {
            return None;
        }
        right = [right[0] / rl, right[1] / rl, 0.0];
        let up = [
            dir[1] * right[2] - dir[2] * right[1],
            dir[2] * right[0] - dir[0] * right[2],
            dir[0] * right[1] - dir[1] * right[0],
        ];
        Some((dir, right, up))
    }

    /// World point -> viewport pixel position and its depth along the view.
    pub(crate) fn project(
        self,
        p: [f32; 3],
        center: [f32; 2],
        height: f32,
    ) -> Option<([f32; 2], f32)> {
        if !p.iter().all(|v| v.is_finite())
            || !center.iter().all(|v| v.is_finite())
            || !height.is_finite()
            || height <= 0.0
        {
            return None;
        }
        let (dir, right, up) = self.axes()?;
        let d = [
            p[0] - self.target[0],
            p[1] - self.target[1],
            p[2] - self.target[2],
        ];
        let vx = d[0] * right[0] + d[1] * right[1] + d[2] * right[2];
        let vy = d[0] * up[0] + d[1] * up[1] + d[2] * up[2];
        let depth = self.dist - (d[0] * dir[0] + d[1] * dir[1] + d[2] * dir[2]);
        if depth < 10.0 {
            return None;
        }
        let focal = height * 0.9;
        Some((
            [
                center[0] + vx * focal / depth,
                center[1] - vy * focal / depth,
            ],
            depth,
        ))
    }

    /// Viewport pixel position -> world point on the horizontal plane `z`.
    pub(crate) fn plane_hit_z(
        self,
        screen: [f32; 2],
        center: [f32; 2],
        height: f32,
        z: f32,
    ) -> Option<[f32; 3]> {
        if !screen.iter().all(|v| v.is_finite())
            || !center.iter().all(|v| v.is_finite())
            || !height.is_finite()
            || height <= 0.0
            || !z.is_finite()
        {
            return None;
        }
        let (dir, right, up) = self.axes()?;
        let focal = height * 0.9;
        let nx = (screen[0] - center[0]) / focal;
        let ny = (center[1] - screen[1]) / focal;
        let origin = [
            self.target[0] + dir[0] * self.dist,
            self.target[1] + dir[1] * self.dist,
            self.target[2] + dir[2] * self.dist,
        ];
        let ray = [
            -dir[0] + right[0] * nx + up[0] * ny,
            -dir[1] + right[1] * nx + up[1] * ny,
            -dir[2] + right[2] * nx + up[2] * ny,
        ];
        if ray[2].abs() < 1e-9 {
            return None;
        }
        let t = (z - origin[2]) / ray[2];
        if !t.is_finite() || t <= 0.0 {
            return None;
        }
        let hit = [
            origin[0] + ray[0] * t,
            origin[1] + ray[1] * t,
            origin[2] + ray[2] * t,
        ];
        hit.iter().all(|v| v.is_finite()).then_some(hit)
    }
}

/// Horizontal screen-forward (toward what the camera looks at) and screen-right
/// for an orbit camera with only a yaw applied.
pub(crate) fn horizontal_basis(yaw: f32) -> ([f32; 3], [f32; 3]) {
    let (sy, cy) = yaw.sin_cos();
    ([-cy, -sy, 0.0], [-sy, cy, 0.0])
}

#[cfg(test)]
mod tests {
    use super::*;

    const CENTER: [f32; 2] = [400.0, 300.0];
    const HEIGHT: f32 = 600.0;

    fn camera() -> MapCamera {
        MapCamera {
            yaw: 0.6,
            pitch: 0.5,
            dist: 12000.0,
            target: [100.0, -200.0, 300.0],
        }
    }

    #[test]
    fn screen_center_hits_target_plane_at_target() {
        let cam = camera();
        let hit = cam
            .plane_hit_z(CENTER, CENTER, HEIGHT, cam.target[2])
            .unwrap();
        for (got, want) in hit.iter().zip(cam.target) {
            assert!((got - want).abs() < 1e-2, "{got} vs {want}");
        }
    }

    #[test]
    fn world_above_target_projects_above_screen_centre() {
        let cam = camera();
        let (_, _, up) = cam.axes().unwrap();
        assert!(
            up[2] > 0.0,
            "world up must have positive screen-up component"
        );
        let above = [cam.target[0], cam.target[1], cam.target[2] + 500.0];
        let (screen, depth) = cam.project(above, CENTER, HEIGHT).unwrap();
        assert!(depth > 0.0);
        assert!(
            screen[1] < CENTER[1],
            "point above the target must project above screen centre: {screen:?}"
        );
    }

    #[test]
    fn horizontal_basis_faces_scene_and_keeps_screen_right() {
        let cam = camera();
        let (dir, right, _) = cam.axes().unwrap();
        let (forward, flat_right) = horizontal_basis(cam.yaw);
        let planar = [dir[0], dir[1]];
        let len = (planar[0] * planar[0] + planar[1] * planar[1]).sqrt();
        assert!((forward[0] + planar[0] / len).abs() < 1e-5);
        assert!((forward[1] + planar[1] / len).abs() < 1e-5);
        assert_eq!(forward[2], 0.0);
        for k in 0..2 {
            assert!((flat_right[k] - right[k]).abs() < 1e-5);
        }
        assert!((forward[0] * flat_right[0] + forward[1] * flat_right[1]).abs() < 1e-6);
        assert_eq!(horizontal_basis(0.0).0, [-1.0, 0.0, 0.0]);
        assert_eq!(horizontal_basis(0.0).1, [0.0, 1.0, 0.0]);
    }

    #[test]
    fn off_center_project_and_ray_round_trip() {
        let cam = camera();
        let (dir, right, up) = cam.axes().unwrap();
        let point =
            [0, 1, 2].map(|k| cam.target[k] + right[k] * 600.0 + up[k] * 250.0 + dir[k] * 100.0);
        let (screen, depth) = cam.project(point, CENTER, HEIGHT).unwrap();
        assert!(screen[0] > CENTER[0] && screen[1] < CENTER[1]);
        assert!(depth > 0.0 && depth < cam.dist);
        let hit = cam.plane_hit_z(screen, CENTER, HEIGHT, point[2]).unwrap();
        for (got, want) in hit.iter().zip(point) {
            assert!((got - want).abs() < 0.05, "{got} vs {want}");
        }
    }

    #[test]
    fn drag_keeps_grab_offset() {
        let drag = MapDrag::begin(7, [10.0, 20.0, 30.0], [11.5, 19.25, 30.0]);
        let pos = drag.position([50.0, 60.0, 999.0]);
        assert!((pos[0] - 48.5).abs() < 1e-5);
        assert!((pos[1] - 60.75).abs() < 1e-5);
        assert_eq!(pos[2], 30.0);
        assert_eq!(drag.object, 7);
    }

    #[test]
    fn rejects_invalid_rays_and_points_behind_camera() {
        let cam = camera();
        assert!(cam
            .plane_hit_z(CENTER, CENTER, 0.0, cam.target[2])
            .is_none());
        assert!(cam
            .plane_hit_z([f32::NAN, 1.0], CENTER, HEIGHT, cam.target[2])
            .is_none());
        assert!(cam
            .plane_hit_z(CENTER, CENTER, HEIGHT, f32::INFINITY)
            .is_none());
        let flat = MapCamera { pitch: 0.0, ..cam };
        assert!(flat
            .plane_hit_z(CENTER, CENTER, HEIGHT, cam.target[2])
            .is_none());
        // Above the camera while looking down: the plane is behind the ray.
        assert!(cam.plane_hit_z(CENTER, CENTER, HEIGHT, 20000.0).is_none());
        let (dir, _, _) = cam.axes().unwrap();
        let behind = [
            cam.target[0] + dir[0] * (cam.dist + 100.0),
            cam.target[1] + dir[1] * (cam.dist + 100.0),
            cam.target[2] + dir[2] * (cam.dist + 100.0),
        ];
        assert!(cam.project(behind, CENTER, HEIGHT).is_none());
        let bad = MapCamera {
            dist: f32::NAN,
            ..cam
        };
        assert!(bad
            .plane_hit_z(CENTER, CENTER, HEIGHT, cam.target[2])
            .is_none());
    }
}
