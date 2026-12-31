//! Reads what the map needs to know about a model: how big it is and which
//! parts are solid.

use crate::{
    feet::Foot,
    ground::{HEAD, WALKABLE, clip},
};
use anyhow::{Context, Result, ensure};

pub type Point = [f64; 3];

pub struct Model {
    /// Lowest and highest corner, in the model's own axes (front, left, up).
    pub bounds: [Point; 2],
    /// Triangles that players collide with. Empty for grass and the like.
    pub solid: Vec<[Point; 3]>,
    /// For a building, how many of those are its own. The rest is furniture.
    pub walls: usize,
    /// For a building, the number of the indoor room that each of those is in.
    pub rooms: Vec<Option<u32>>,
    /// For a building, what hides things without being in anybody's way, such as
    /// cloth and leaves.
    pub details: Vec<[Point; 3]>,
    /// For a building, all that is drawn, and whether from both sides.
    pub drawn: Vec<([Point; 3], bool)>,
    /// For a building, the walls that are open at the bottom.
    pub feet: Vec<Foot>,
    /// Lowest and highest corner, front and left, of the solid parts from the
    /// ground up to a player's height. None if there are none.
    foot: Option<[[f64; 2]; 2]>,
    /// Yards that the solid parts reach below the origin.
    depth: f64,
}

// Offsets into the 3.3.5a M2 header.
const BOUNDS: usize = 0xA0;
const SOLID_INDICES: usize = 0xD8;
const SOLID_VERTICES: usize = 0xE0;

/// The client sorts models by their longest side on the map, in yards, and shows
/// those of the smallest class only up to 30 yards from the camera.
const TINY: f64 = 1.0;
/// Things at least this long are made a bit larger, so that they aren't in that
/// class: up to `SEEN`, which is just enough. For smaller ones it would show.
const NEARLY: f64 = 0.9;
const SEEN: f64 = 1.03;

impl Model {
    pub fn new(bounds: [Point; 2], solid: Vec<[Point; 3]>) -> Self {
        let mut foot: Option<[[f64; 2]; 2]> = None;
        for triangle in &solid {
            for p in clip(&clip(triangle, 0.0, 1.0), HEAD, -1.0) {
                let [lo, hi] = foot.get_or_insert([[p[0], p[1]]; 2]);
                for axis in 0..2 {
                    lo[axis] = lo[axis].min(p[axis]);
                    hi[axis] = hi[axis].max(p[axis]);
                }
            }
        }
        let depth = solid.iter().flatten().fold(0.0, |d: f64, p| d.max(-p[2]));
        Self {
            bounds,
            solid,
            walls: 0,
            rooms: vec![],
            details: vec![],
            drawn: vec![],
            feet: vec![],
            foot,
            depth,
        }
    }

    /// Yards to lower the model on a slope, so that the side facing downhill
    /// doesn't float. Many trees need none, because their roots go deep. This
    /// comes close to how Blizzard places the same models.
    pub fn sink(&self, slope: f64) -> f64 {
        let drop = self.radius() * slope.min(60.0).to_radians().tan();
        (drop - self.depth).max(0.0)
    }

    /// Yards from the origin that the solid parts reach near the ground, such
    /// as a tree's trunk. 0 if nothing is solid.
    pub fn radius(&self) -> f64 {
        let corners = self.foot.iter().flatten().flatten();
        corners.fold(0.0, |r, v| r.max(v.abs()))
    }

    /// Yards along its longest side.
    pub fn longest(&self) -> f64 {
        let [lo, hi] = self.bounds;
        (0..3).map(|i| hi[i] - lo[i]).fold(0.0, f64::max)
    }

    /// Whether the game shows it only within 30 yards of the camera, even though
    /// `seen_scale` helps where it can.
    pub fn is_tiny(&self, scale: f64) -> bool {
        self.longest() * self.seen_scale(scale) <= TINY
    }

    /// The scale to give it on the map: the same, unless a bit more keeps it from
    /// vanishing 30 yards from the camera.
    pub fn seen_scale(&self, scale: f64) -> f64 {
        let size = self.longest() * scale;
        if (NEARLY..SEEN).contains(&size) {
            scale * SEEN / size
        } else {
            scale
        }
    }

    pub fn parse(data: &[u8]) -> Result<Self> {
        ensure!(data.starts_with(b"MD20"), "not an M2 model");
        let bytes = |at: usize| -> Result<[u8; 4]> {
            let b = data
                .get(at..at + 4)
                .context("the model file is cut short")?;
            Ok(b.try_into().expect("4 bytes"))
        };
        let number = |at| Ok::<_, anyhow::Error>(u32::from_le_bytes(bytes(at)?) as usize);
        let point = |at: usize| -> Result<Point> {
            let mut p = [0.0; 3];
            for (i, v) in p.iter_mut().enumerate() {
                *v = f64::from(f32::from_le_bytes(bytes(at + 4 * i)?));
            }
            Ok(p)
        };
        let (count, indices) = (number(SOLID_INDICES)?, number(SOLID_INDICES + 4)?);
        let (vertices, first) = (number(SOLID_VERTICES)?, number(SOLID_VERTICES + 4)?);
        ensure!(
            indices + 2 * count <= data.len() && first + 12 * vertices <= data.len(),
            "the model's collision data runs past the end of the file"
        );
        let corner = |i: usize| -> Result<Point> {
            let at = indices + 2 * i;
            let vertex = usize::from(u16::from_le_bytes([data[at], data[at + 1]]));
            ensure!(vertex < vertices, "bad collision vertex");
            point(first + 12 * vertex)
        };
        Ok(Self::new(
            [point(BOUNDS)?, point(BOUNDS + 12)?],
            (0..count / 3)
                .map(|t| Ok([corner(3 * t)?, corner(3 * t + 1)?, corner(3 * t + 2)?]))
                .collect::<Result<_>>()?,
        ))
    }
}

/// An object, a building or a scattered thing from the spec, set down on the
/// ground.
#[derive(Clone)]
pub struct Placed<'a> {
    pub id: String,
    /// Its id in the game files.
    pub unique: u32,
    pub path: &'a str,
    pub model: &'a Model,
    /// World position of the model's origin.
    pub at: Point,
    /// Degrees counterclockwise from north.
    pub facing: f64,
    /// Degrees that it leans to the front and to the right. Only for buildings.
    pub lean: [f64; 2],
    pub scale: f64,
    /// The number of its furniture set, if it is a building.
    pub building: Option<u16>,
    /// The number of the indoor room that it stands in, if it stands in one.
    pub room: Option<u32>,
}

/// A solid part of a model that isn't too steep to walk on, at some point.
#[derive(Clone, Copy, Debug)]
pub struct Surface {
    pub z: f64,
    /// In degrees.
    pub slope: f64,
    /// The number of the building's indoor room that it is in.
    pub room: Option<u32>,
}

/// Turns a point around the origin. One row for each world axis.
#[derive(Clone, Copy)]
pub struct Turn([Point; 3]);

impl Turn {
    /// Leans to the right, then to the front, and then faces its way. This
    /// reproduces the boxes in Blizzard's files.
    pub fn new(facing: f64, lean: [f64; 2]) -> Self {
        let (sin, cos) = facing.to_radians().sin_cos();
        let (sf, cf) = lean[0].to_radians().sin_cos();
        let (sr, cr) = lean[1].to_radians().sin_cos();
        Self([
            [cos * cf, cos * sf * sr - sin * cr, cos * sf * cr + sin * sr],
            [sin * cf, sin * sf * sr + cos * cr, sin * sf * cr - cos * sr],
            [-sf, cf * sr, cf * cr],
        ])
    }

    /// How something is turned, as seen from this: turning by the result and
    /// then by this is the same as turning by `other`. A quaternion, x, y, z, w.
    pub fn to(&self, other: &Self) -> [f64; 4] {
        let m: [Point; 3] = std::array::from_fn(|i| {
            std::array::from_fn(|j| (0..3).map(|k| self.0[k][i] * other.0[k][j]).sum())
        });
        // The largest of the four comes from the diagonal, the rest from it.
        let squares = [
            1.0 + m[0][0] - m[1][1] - m[2][2],
            1.0 - m[0][0] + m[1][1] - m[2][2],
            1.0 - m[0][0] - m[1][1] + m[2][2],
            1.0 + m[0][0] + m[1][1] + m[2][2],
        ];
        let (x, y, z) = (m[2][1] - m[1][2], m[0][2] - m[2][0], m[1][0] - m[0][1]);
        let (xy, xz, yz) = (m[0][1] + m[1][0], m[0][2] + m[2][0], m[1][2] + m[2][1]);
        let rows = [
            [squares[0], xy, xz, x],
            [xy, squares[1], yz, y],
            [xz, yz, squares[2], z],
            [x, y, z, squares[3]],
        ];
        let best = (0..4).max_by(|a, b| squares[*a].total_cmp(&squares[*b]));
        let row = rows[best.expect("there are four")];
        let length = row.iter().map(|v| v * v).sum::<f64>().sqrt();
        row.map(|v| v / length)
    }

    /// The opposite of `apply`.
    pub fn undo(&self, p: Point) -> Point {
        [0, 1, 2].map(|i| (0..3).map(|row| self.0[row][i] * p[row]).sum())
    }

    pub fn apply(&self, p: Point) -> Point {
        self.0
            .map(|row| row[0] * p[0] + row[1] * p[1] + row[2] * p[2])
    }
}

impl Placed<'_> {
    /// Whether it goes into a copy of the building it stands in, because the
    /// game wouldn't show it there on the map. A building can't.
    pub fn is_in_copy(&self) -> bool {
        self.room.is_some() && self.building.is_none()
    }

    /// Yards from a point to the solid parts near the ground, seen from above
    /// and taken as a box. None if nothing is solid.
    pub fn distance(&self, x: f64, y: f64) -> Option<f64> {
        let [lo, hi] = self.model.foot?;
        Some(self.distance_to_box(lo, hi, x, y))
    }

    /// Yards from a point to the box around the whole model, seen from above.
    pub fn distance_to_bounds(&self, x: f64, y: f64) -> f64 {
        let [lo, hi] = self.model.bounds;
        self.distance_to_box([lo[0], lo[1]], [hi[0], hi[1]], x, y)
    }

    fn distance_to_box(&self, lo: [f64; 2], hi: [f64; 2], x: f64, y: f64) -> f64 {
        let (sin, cos) = self.facing.to_radians().sin_cos();
        let (dx, dy) = ((x - self.at[0]) / self.scale, (y - self.at[1]) / self.scale);
        let (front, left) = (cos * dx + sin * dy, cos * dy - sin * dx);
        let beyond = |v: f64, axis: usize| (lo[axis] - v).max(v - hi[axis]).max(0.0);
        beyond(front, 0).hypot(beyond(left, 1)) * self.scale
    }

    pub fn turn(&self) -> Turn {
        Turn::new(self.facing, self.lean)
    }

    /// The surfaces above each other at a point, from the lowest. Tables and
    /// foundations count, whether or not there is room to stand.
    pub fn floors(&self, x: f64, y: f64) -> Vec<Surface> {
        let mut out = vec![];
        for (i, [a, b, c]) in self.solid().enumerate() {
            let (u, v) = (
                [0, 1, 2].map(|i| b[i] - a[i]),
                [0, 1, 2].map(|i| c[i] - a[i]),
            );
            let up = u[0] * v[1] - u[1] * v[0];
            if up < 1e-9 {
                continue;
            }
            let (dx, dy) = (x - a[0], y - a[1]);
            let (s, t) = ((dx * v[1] - dy * v[0]) / up, (dy * u[0] - dx * u[1]) / up);
            // A bit more, so that no point falls between two triangles.
            if s.min(t).min(1.0 - s - t) < -1e-6 {
                continue;
            }
            let aside = (u[1] * v[2] - u[2] * v[1]).hypot(u[2] * v[0] - u[0] * v[2]);
            let slope = aside.atan2(up).to_degrees();
            if slope < WALKABLE {
                out.push(Surface {
                    z: a[2] + s * u[2] + t * v[2],
                    slope,
                    room: self.model.rooms.get(i).copied().flatten(),
                });
            }
        }
        out.sort_by(|a, b| a.z.total_cmp(&b.z));
        out
    }

    /// Every solid triangle in world coordinates.
    pub fn solid(&self) -> impl Iterator<Item = [Point; 3]> {
        let turn = self.turn();
        let solid = self.model.solid.iter();
        solid.map(move |triangle| triangle.map(|p| self.to_world(turn, p)))
    }

    /// From the model's own axes to world coordinates.
    pub fn to_world(&self, turn: Turn, p: Point) -> Point {
        let p = turn.apply(p);
        [0, 1, 2].map(|i| self.at[i] + self.scale * p[i])
    }

    /// The corners of the box around the model, turned with it.
    fn corners(&self) -> [Point; 8] {
        let (bounds, turn) = (self.model.bounds, self.turn());
        std::array::from_fn(|corner| {
            let p = [0, 1, 2].map(|axis| bounds[corner >> axis & 1][axis]);
            self.to_world(turn, p)
        })
    }

    /// Lowest and highest world x, y and z of that box.
    pub fn extent(&self) -> [Point; 2] {
        let corners = self.corners();
        let first = [corners[0]; 2];
        corners.iter().fold(first, |[lo, hi], p| {
            [
                [0, 1, 2].map(|i| lo[i].min(p[i])),
                [0, 1, 2].map(|i| hi[i].max(p[i])),
            ]
        })
    }

    /// Whether a chunk or another square, given by its lowest and highest world
    /// `[x, y]`, has to list this. Both rules reproduce the lists in Blizzard's
    /// files: for a model it is the upright box around it that counts, and for
    /// a building the box that is turned with it.
    pub fn touches(&self, lo: [f64; 2], hi: [f64; 2]) -> bool {
        let [least, most] = self.extent();
        if (0..2).any(|i| least[i] > hi[i] || most[i] < lo[i]) {
            return false;
        }
        if self.building.is_none() {
            return true;
        }
        // Two convex shapes are apart if some side of one has the other wholly
        // beyond it.
        let corners = self.corners();
        let square = [lo, [lo[0], hi[1]], hi, [hi[0], lo[1]]];
        [1, 2, 4].iter().all(|next| {
            let side = [0, 1].map(|i| corners[*next][i] - corners[0][i]);
            let across = |p: [f64; 2]| p[0] * side[1] - p[1] * side[0];
            let range = |values: &mut dyn Iterator<Item = f64>| {
                values.fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| {
                    (lo.min(v), hi.max(v))
                })
            };
            let ours = range(&mut corners.iter().map(|p| across([p[0], p[1]])));
            let theirs = range(&mut square.iter().map(|p| across(*p)));
            ours.0 <= theirs.1 && theirs.0 <= ours.1
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_things_grow_a_bit_so_that_they_show_from_afar() {
        // The barrel that the user could only see from close by.
        let barrel = Model::new([[-0.43, -0.47, 0.0], [0.43, 0.52, 0.992]], vec![]);
        let size = |scale: f64| barrel.longest() * barrel.seen_scale(scale);
        assert!((size(1.0) - SEEN).abs() < 1e-9 && !barrel.is_tiny(1.0));
        assert!((size(0.95) - SEEN).abs() < 1e-9);
        // What is large enough stays, and so does what would have to grow a lot.
        assert_eq!(barrel.seen_scale(1.05), 1.05);
        assert_eq!(barrel.seen_scale(0.5), 0.5);
        assert!(barrel.is_tiny(0.5));
    }

    #[test]
    fn facing_turns_the_front_counterclockwise_from_north() {
        let model = Model::new([[0.0, -1.0, 0.0], [10.0, 1.0, 5.0]], vec![]);
        let mut placed = Placed {
            id: "object-1".into(),
            unique: 1,
            path: "",
            model: &model,
            at: [100.0, 200.0, 0.0],
            facing: 0.0,
            lean: [0.0; 2],
            scale: 2.0,
            building: None,
            room: None,
        };
        assert_eq!(placed.extent(), [[100.0, 198.0, 0.0], [120.0, 202.0, 10.0]]);
        placed.facing = 90.0; // west, so y grows
        let [lo, hi] = placed.extent();
        assert!((hi[1] - 220.0).abs() < 1e-9 && (lo[1] - 200.0).abs() < 1e-9);
    }

    #[test]
    fn distance_is_to_the_solid_part_near_the_ground() {
        // A fence 10 yards long to the front, under a beam that is out of reach.
        let fence = [[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [10.0, 0.0, 2.0]];
        let beam = [[0.0, 50.0, 9.0], [0.0, -50.0, 9.0], [0.0, 50.0, 10.0]];
        let model = Model::new([[0.0; 3]; 2], vec![fence, beam]);
        let placed = Placed {
            id: "object-1".into(),
            unique: 1,
            path: "",
            model: &model,
            at: [100.0, 200.0, 0.0],
            facing: 90.0,
            lean: [0.0; 2],
            scale: 2.0,
            building: None,
            room: None,
        };
        assert_eq!(model.radius(), 10.0);
        let distance = |x, y| placed.distance(x, y).unwrap();
        assert!(distance(100.0, 215.0) < 1e-9);
        assert!((distance(103.0, 224.0) - 5.0).abs() < 1e-9);
        assert!((distance(100.0, 190.0) - 10.0).abs() < 1e-9);
    }

    #[test]
    fn a_building_leans_to_the_front_and_to_the_right() {
        let model = Model::new([[0.0; 3], [10.0, 4.0, 2.0]], vec![]);
        let mut placed = Placed {
            id: "building-1".into(),
            unique: 1,
            path: "",
            model: &model,
            at: [0.0; 3],
            facing: 90.0,
            lean: [30.0, 0.0],
            scale: 1.0,
            building: Some(0),
            room: None,
        };
        // The front faces west and goes down.
        let front = placed.turn().apply([10.0, 0.0, 0.0]);
        assert!((front[1] - 8.66).abs() < 0.01 && (front[2] + 5.0).abs() < 1e-9);
        placed.lean = [0.0, 30.0];
        // The left side is south, and goes up.
        let left = placed.turn().apply([0.0, 4.0, 0.0]);
        assert!((left[0] + 3.46).abs() < 0.01 && (left[2] - 2.0).abs() < 1e-9);
    }

    #[test]
    fn floors_are_what_can_be_stood_on() {
        let plate = |z: f64, rise: f64| {
            let (a, b) = ([-9.0, -9.0, z], [9.0, -9.0, z + rise]);
            let (c, d) = ([9.0, 9.0, z + rise], [-9.0, 9.0, z]);
            [[a, b, c], [a, c, d]]
        };
        // A floor, its underside, a steep roof, and a floor that rises to the front.
        let under = plate(1.0, 0.0).map(|[a, b, c]| [a, c, b]);
        let solid = [plate(9.0, 9.0), plate(2.0, 0.0), under, plate(20.0, 36.0)].concat();
        let model = Model::new([[-9.0, -9.0, 1.0], [9.0, 9.0, 56.0]], solid);
        let placed = Placed {
            id: "building-1".into(),
            unique: 1,
            path: "",
            model: &model,
            at: [100.0, 200.0, 50.0],
            facing: 90.0,
            lean: [0.0; 2],
            scale: 1.0,
            building: Some(0),
            room: None,
        };
        // The front is west, where y grows. The point is on both triangles' edge
        // at first.
        for (x, y, rise) in [(100.0, 200.0, 0.0), (101.0, 204.0, 2.0)] {
            let mut floors = placed.floors(x, y);
            // On the edge, both triangles count.
            floors.dedup_by(|a, b| (a.z - b.z).abs() < 1e-9);
            let want = [(52.0, 0.0), (63.5 + rise, 26.565)];
            assert_eq!(floors.len(), 2, "{floors:?}");
            for (floor, want) in floors.iter().zip(want) {
                assert!((floor.z - want.0).abs() < 1e-6, "{floors:?}");
                assert!((floor.slope - want.1).abs() < 0.001, "{floors:?}");
            }
        }
        assert!(placed.floors(100.0, 210.0).is_empty());
        let turn = Turn::new(33.0, [12.0, -25.0]);
        let there = turn.undo(turn.apply([1.0, 2.0, 3.0]));
        assert!((0..3).all(|i| (there[i] - [1.0, 2.0, 3.0][i]).abs() < 1e-9));
    }

    #[test]
    fn a_turned_building_misses_the_corners_of_its_upright_box() {
        let model = Model::new([[-50.0, -1.0, 0.0], [50.0, 1.0, 5.0]], vec![]);
        let mut wall = Placed {
            id: "building-1".into(),
            unique: 1,
            path: "",
            model: &model,
            at: [0.0; 3],
            facing: 45.0,
            lean: [0.0; 2],
            scale: 1.0,
            building: Some(0),
            room: None,
        };
        assert!(wall.touches([20.0, 20.0], [30.0, 30.0]));
        assert!(!wall.touches([20.0, -30.0], [30.0, -20.0]));
        wall.building = None;
        assert!(wall.touches([20.0, -30.0], [30.0, -20.0]));
    }
}
