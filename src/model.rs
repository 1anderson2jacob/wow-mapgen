//! Reads what the map needs to know about a model: how big it is and which
//! parts are solid.

use anyhow::{Context, Result, ensure};

type Point = [f64; 3];

pub struct Model {
    /// Lowest and highest corner, in the model's own axes (front, left, up).
    pub bounds: [Point; 2],
    /// Triangles that players collide with. Empty for grass and the like.
    pub solid: Vec<[Point; 3]>,
}

// Offsets into the 3.3.5a M2 header.
const BOUNDS: usize = 0xA0;
const SOLID_INDICES: usize = 0xD8;
const SOLID_VERTICES: usize = 0xE0;

impl Model {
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
        Ok(Self {
            bounds: [point(BOUNDS)?, point(BOUNDS + 12)?],
            solid: (0..count / 3)
                .map(|t| Ok([corner(3 * t)?, corner(3 * t + 1)?, corner(3 * t + 2)?]))
                .collect::<Result<_>>()?,
        })
    }
}

/// An object from the spec, set down on the ground.
pub struct Placed<'a> {
    pub id: &'a str,
    pub path: &'a str,
    pub model: &'a Model,
    /// World position of the model's origin.
    pub at: Point,
    /// Degrees counterclockwise from north.
    pub facing: f64,
    pub scale: f64,
}

impl Placed<'_> {
    /// From the model's own axes to world coordinates.
    pub fn to_world(&self, p: Point) -> Point {
        let (sin, cos) = self.facing.to_radians().sin_cos();
        let s = self.scale;
        [
            self.at[0] + s * (cos * p[0] - sin * p[1]),
            self.at[1] + s * (sin * p[0] + cos * p[1]),
            self.at[2] + s * p[2],
        ]
    }

    /// Lowest and highest world `[x, y]` the model covers. This box decides
    /// which chunks list the model; it reproduces the lists in Blizzard's files.
    pub fn footprint(&self) -> [[f64; 2]; 2] {
        let [lo, hi] = self.model.bounds;
        let mut out = [[f64::INFINITY; 2], [f64::NEG_INFINITY; 2]];
        for corner in 0..8 {
            let pick = |axis: usize| {
                if corner >> axis & 1 == 0 {
                    lo[axis]
                } else {
                    hi[axis]
                }
            };
            let p = self.to_world([pick(0), pick(1), pick(2)]);
            for axis in 0..2 {
                out[0][axis] = out[0][axis].min(p[axis]);
                out[1][axis] = out[1][axis].max(p[axis]);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn facing_turns_the_front_counterclockwise_from_north() {
        let model = Model {
            bounds: [[0.0, -1.0, 0.0], [10.0, 1.0, 5.0]],
            solid: vec![],
        };
        let mut placed = Placed {
            id: "object-1",
            path: "",
            model: &model,
            at: [100.0, 200.0, 0.0],
            facing: 0.0,
            scale: 2.0,
        };
        assert_eq!(placed.footprint(), [[100.0, 198.0], [120.0, 202.0]]);
        placed.facing = 90.0; // west, so y grows
        let [lo, hi] = placed.footprint();
        assert!((hi[1] - 220.0).abs() < 1e-9 && (lo[1] - 200.0).abs() < 1e-9);
    }
}
