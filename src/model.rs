//! Reads what the map needs to know about a model: how big it is and which
//! parts are solid.

use crate::ground::{HEAD, clip};
use anyhow::{Context, Result, ensure};

pub type Point = [f64; 3];

pub struct Model {
    /// Lowest and highest corner, in the model's own axes (front, left, up).
    pub bounds: [Point; 2],
    /// Triangles that players collide with. Empty for grass and the like.
    pub solid: Vec<[Point; 3]>,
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
}

/// Turns a point around the origin. One row for each world axis.
#[derive(Clone, Copy)]
pub struct Turn([Point; 3]);

impl Turn {
    pub fn apply(&self, p: Point) -> Point {
        self.0
            .map(|row| row[0] * p[0] + row[1] * p[1] + row[2] * p[2])
    }
}

impl Placed<'_> {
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

    /// How the model is turned: it leans to the right, then to the front, and
    /// then faces its way. This reproduces the boxes in Blizzard's files.
    pub fn turn(&self) -> Turn {
        let (sin, cos) = self.facing.to_radians().sin_cos();
        let (sf, cf) = self.lean[0].to_radians().sin_cos();
        let (sr, cr) = self.lean[1].to_radians().sin_cos();
        Turn([
            [cos * cf, cos * sf * sr - sin * cr, cos * sf * cr + sin * sr],
            [sin * cf, sin * sf * sr + cos * cr, sin * sf * cr - cos * sr],
            [-sf, cf * sr, cf * cr],
        ])
    }

    /// Every solid triangle in world coordinates.
    pub fn solid(&self) -> impl Iterator<Item = [Point; 3]> {
        let turn = self.turn();
        let solid = self.model.solid.iter();
        solid.map(move |triangle| triangle.map(|p| self.to_world(turn, p)))
    }

    /// From the model's own axes to world coordinates.
    fn to_world(&self, turn: Turn, p: Point) -> Point {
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
        };
        assert!(wall.touches([20.0, 20.0], [30.0, 30.0]));
        assert!(!wall.touches([20.0, -30.0], [30.0, -20.0]));
        wall.building = None;
        assert!(wall.touches([20.0, -30.0], [30.0, -20.0]));
    }
}
