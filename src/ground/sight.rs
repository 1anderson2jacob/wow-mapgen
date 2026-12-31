//! What players would see through a hole in the ground.
//!
//! The client draws most walls from one side only, so rock that is solid can
//! still show the void behind it. This follows lines of sight through a spot of
//! the ground: back to where the camera can be, and on to what is drawn behind.

use super::{Cell, Ground, HEAD, flat_distance};
use crate::model::{Placed, Point};
use std::collections::HashMap;

/// Size of the squares that triangles are looked up by, in yards.
const SQUARE: f64 = 2.0;
/// Steps along a line, in yards.
const STEP: f64 = 0.75;
/// How far from a spot the camera is looked for, and how far on something drawn.
const BACK: f64 = 25.0;
const ON: f64 = 90.0;
/// How far above a player's feet the camera can be.
const CAMERA: f64 = 12.0;
/// Lines of sight around a spot, and how steeply they go up, in degrees.
const AROUND: usize = 12;
const UP: [f64; 6] = [-15.0, 5.0, 20.0, 40.0, 60.0, 85.0];

/// The drawn triangles of some buildings.
pub struct Scene {
    triangles: Vec<([Point; 3], bool)>,
    squares: HashMap<[i32; 2], Vec<u32>>,
    lowest: f64,
}

fn minus(a: Point, b: Point) -> Point {
    [0, 1, 2].map(|i| a[i] - b[i])
}

fn cross(a: Point, b: Point) -> Point {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn dot(a: Point, b: Point) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn along(from: Point, way: Point, yards: f64) -> Point {
    [0, 1, 2].map(|i| from[i] + way[i] * yards)
}

impl Scene {
    pub fn new(objects: &[Placed]) -> Self {
        let mut scene = Self {
            triangles: vec![],
            squares: HashMap::new(),
            lowest: f64::INFINITY,
        };
        for o in objects {
            let turn = o.turn();
            for (triangle, both) in &o.model.drawn {
                let t = triangle.map(|p| o.to_world(turn, p));
                let range = |axis: usize| {
                    let v = t.map(|p| p[axis] / SQUARE);
                    let lo = v.into_iter().fold(f64::INFINITY, f64::min).floor() as i32;
                    lo..=v.into_iter().fold(f64::NEG_INFINITY, f64::max).floor() as i32
                };
                let index = scene.triangles.len() as u32;
                for i in range(0) {
                    for j in range(1) {
                        scene.squares.entry([i, j]).or_default().push(index);
                    }
                }
                scene.lowest = t.iter().map(|p| p[2]).fold(scene.lowest, f64::min);
                scene.triangles.push((t, *both));
            }
        }
        scene
    }

    /// Yards from a point to the first triangle that is drawn when looking along
    /// `sight`, on a line that goes along `way`, within some yards.
    fn hit(&self, from: Point, way: Point, sight: Point, yards: f64) -> Option<f64> {
        let mut best: Option<f64> = None;
        let flat = way[0].hypot(way[1]);
        let mut last = None;
        let mut gone = 0.0;
        loop {
            let p = along(from, way, gone);
            let square = [p[0], p[1]].map(|v| (v / SQUARE).floor() as i32);
            if last != Some(square) {
                last = Some(square);
                for index in self.squares.get(&square).into_iter().flatten() {
                    let ([a, b, c], both) = &self.triangles[*index as usize];
                    let (u, v) = (minus(*b, *a), minus(*c, *a));
                    // Front faces are those whose corners go round to the left.
                    if !both && dot(cross(u, v), sight) >= 0.0 {
                        continue;
                    }
                    let h = cross(way, v);
                    let det = dot(u, h);
                    if det.abs() < 1e-12 {
                        continue;
                    }
                    let w = minus(from, *a);
                    let s = dot(w, h) / det;
                    let k = cross(w, u);
                    let t = dot(way, k) / det;
                    let far = dot(v, k) / det;
                    let inside = s >= -1e-6 && t >= -1e-6 && s + t <= 1.0 + 1e-6;
                    if inside && far > 0.02 && far <= yards && best.is_none_or(|b| far < b) {
                        best = Some(far);
                    }
                }
            }
            // Whatever is found before the next square is the first.
            if gone >= yards || best.is_some_and(|b| b <= gone) || flat < 1e-6 {
                return best;
            }
            gone += SQUARE / 4.0 / flat.max(0.05);
        }
    }
}

impl Scene {
    /// Whether something is drawn within some yards straight below a point.
    pub fn is_above(&self, p: Point, yards: f64) -> bool {
        let down = [0.0, 0.0, -1.0];
        self.hit(p, down, down, yards).is_some()
    }
}

impl Ground {
    /// Whether players would see the void through a spot of the ground, if it
    /// were open.
    pub(super) fn shows_void(&self, scene: &Scene, x: f64, y: f64) -> bool {
        self.lines(x, y).any(|(spot, back, sight)| {
            self.is_seen_from(scene, spot, back, sight) && self.ends_in_void(scene, spot, sight)
        })
    }

    /// Whether players see a spot of the ground.
    pub(super) fn is_seen(&self, scene: &Scene, x: f64, y: f64) -> bool {
        self.lines(x, y)
            .any(|(spot, back, sight)| self.is_seen_from(scene, spot, back, sight))
    }

    /// Lines of sight to a spot of the ground from above it: the spot, the way
    /// back to the camera, and the way that it looks.
    fn lines(&self, x: f64, y: f64) -> impl Iterator<Item = (Point, Point, Point)> {
        let z = self.height(x, y);
        let slope = |dx: f64, dy: f64| Some(self.height(x + dx, y + dy)? - z?);
        let (north, west) = (slope(0.25, 0.0), slope(0.0, 0.25));
        let up = [
            -north.unwrap_or(0.0) / 0.25,
            -west.unwrap_or(0.0) / 0.25,
            1.0,
        ];
        let around = UP
            .into_iter()
            .flat_map(|degrees| (0..AROUND).map(move |i| (degrees, i)));
        z.into_iter().flat_map(move |z| {
            around.clone().filter_map(move |(degrees, i)| {
                let (rise, flat) = degrees.to_radians().sin_cos();
                let turn = (i as f64 + 0.5) * std::f64::consts::TAU / AROUND as f64;
                let back = [flat * turn.cos(), flat * turn.sin(), rise];
                let sight = back.map(|v| -v);
                (dot(back, up) >= 0.15).then_some(([x, y, z], back, sight))
            })
        })
    }

    fn is_seen_from(&self, scene: &Scene, spot: Point, back: Point, sight: Point) -> bool {
        let clear = scene.hit(spot, back, sight, BACK).unwrap_or(BACK);
        let mut gone = STEP;
        while gone < clear {
            let p = along(spot, back, gone);
            let Some(ground) = self.height(p[0], p[1]) else {
                return false;
            };
            if self.holds_camera(p, ground) {
                return true;
            }
            gone += STEP;
        }
        false
    }

    /// Whether the camera of a player can be at a point.
    fn holds_camera(&self, [x, y, z]: Point, ground: f64) -> bool {
        let Some(cell) = self.cell_at(x, y) else {
            return false;
        };
        match self.floors.at(self, x, y) {
            Some(nodes) => nodes.into_iter().any(|i| {
                let node = &self.floors.nodes[i];
                let feet = f64::from(node.z);
                (feet + 0.5..feet + CAMERA).contains(&z)
                    && node.is_under(z - feet)
                    && self.is_reached(self.regions_at[self.spot_of(i)])
            }),
            None => {
                (ground + 0.5..ground + CAMERA).contains(&z)
                    && matches!(self.cells[cell], Cell::Free | Cell::Swim)
                    && self.is_reached(self.regions_at[cell])
            }
        }
    }

    fn ends_in_void(&self, scene: &Scene, spot: Point, sight: Point) -> bool {
        let far = scene.hit(spot, sight, sight, ON);
        let mut below = true;
        let mut gone = STEP;
        while gone < far.unwrap_or(ON) {
            let p = along(spot, sight, gone);
            if p[2] < scene.lowest - HEAD {
                return true;
            }
            // Ground can only be seen from above.
            if let Some(ground) = self.height(p[0], p[1]) {
                if !below && p[2] < ground && flat_distance([p[0], p[1]], [spot[0], spot[1]]) > 0.1
                {
                    return false;
                }
                below = p[2] < ground;
            }
            gone += STEP;
        }
        far.is_none()
    }
}
