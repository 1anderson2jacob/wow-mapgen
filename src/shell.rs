//! Models that are open on a side, such as rocks made to stand in a cliff.
//!
//! The client draws most triangles from one side only. So whoever looks into an
//! open rock sees straight through it. This draws a model from all around, as the
//! client does, and measures how much of it can be seen through.

use crate::model::Point;
use anyhow::{Context, Result, ensure};

/// Sides that a model is looked at from, and how steeply down, in degrees.
const AROUND: usize = 12;
const DOWN: [f64; 3] = [8.0, 25.0, 50.0];
/// Spots across a picture.
const ACROSS: usize = 48;
/// Yards that the camera can be from what it sees, for ground in between.
const SIGHT: f64 = 30.0;
/// Yards between two looks at the ground on the way.
const STEP: f64 = 1.5;
/// Yards that two triangles may be apart and count as one.
const TOUCH: f64 = 0.05;

// Offsets into the 3.3.5a M2 header, the .skin file, and their parts.
const VERTICES: usize = 0x3C;
const VERTEX: usize = 48;
const MATERIALS: usize = 0x70;
const BOTH_SIDES: usize = 4;
const CUT_OUT: usize = 1;

/// The triangles of a model that hide what is behind them, and whether each is drawn from both sides.
#[derive(Clone, Default)]
pub struct Shell {
    triangles: Vec<([Point; 3], bool)>,
}

/// How far a model can be seen through, from the side where that is worst.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Opening {
    /// Square yards.
    pub area: f64,
    /// Share of all that is seen of the model from there.
    pub share: f64,
    /// Where the camera is, in degrees counterclockwise from north.
    pub side: f64,
}

/// The part of a file that holds one little number.
fn part<const N: usize>(data: &[u8], at: usize) -> Result<[u8; N]> {
    let found = data.get(at..at + N).context("the file is cut short")?;
    Ok(found.try_into().expect("as long as asked"))
}

fn short(data: &[u8], at: usize) -> Result<usize> {
    Ok(u16::from_le_bytes(part(data, at)?).into())
}

fn long(data: &[u8], at: usize) -> Result<usize> {
    Ok(u32::from_le_bytes(part(data, at)?) as usize)
}

impl Opening {
    /// Whether a model with this opening on level ground is made to be set into
    /// something, such as a cliff. Of the placements of solid ones on stock maps, 8%
    /// fail `shows`.
    pub fn is_open(&self) -> bool {
        self.area >= 1.0 && self.share >= 1.0 / 3.0
    }

    /// Whether players would notice it on the map.
    pub fn shows(&self) -> bool {
        self.area >= 3.0 && self.share >= 0.1
    }

    /// The side of the model that it is on.
    pub fn name(&self) -> &'static str {
        ["front", "left", "back", "right"][(self.side / 90.0).round() as usize % 4]
    }
}

impl Shell {
    /// Reads the drawn triangles from a model and its first `.skin` file.
    pub fn parse(model: &[u8], skin: &[u8]) -> Result<Self> {
        ensure!(model.starts_with(b"MD20"), "not an M2 model");
        ensure!(skin.starts_with(b"SKIN"), "not a skin file");
        let (vertices, first) = (long(model, VERTICES)?, long(model, VERTICES + 4)?);
        let (materials, looks) = (long(model, MATERIALS)?, long(model, MATERIALS + 4)?);
        let [(_, lookup), (_, corners), _, (_, meshes), (batches, batch)] =
            [4, 12, 20, 28, 36].map(|at| (long(skin, at), long(skin, at + 4)));
        let (lookup, corners, meshes, batch) = (lookup?, corners?, meshes?, batch?);
        let mut seen = vec![];
        let mut triangles = vec![];
        for i in 0..batches? {
            let at = batch + 24 * i;
            let (mesh, material) = (short(skin, at + 4)?, short(skin, at + 10)?);
            // Further layers lie on the same triangles.
            if seen.contains(&mesh) || material >= materials {
                continue;
            }
            seen.push(mesh);
            let (flags, blend) = (
                short(model, looks + 4 * material)?,
                short(model, looks + 4 * material + 2)?,
            );
            // The rest is glass, glow and the like.
            if blend > CUT_OUT {
                continue;
            }
            let mesh = meshes + 48 * mesh;
            let start = short(skin, mesh + 8)? + (short(skin, mesh + 2)? << 16);
            let corner = |i: usize| -> Result<Point> {
                let vertex = short(skin, lookup + 2 * short(skin, corners + 2 * i)?)?;
                ensure!(vertex < vertices, "bad vertex");
                let at = first + VERTEX * vertex;
                let mut p = [0.0; 3];
                for (axis, v) in p.iter_mut().enumerate() {
                    *v = f64::from(f32::from_le_bytes(part(model, at + 4 * axis)?));
                }
                Ok(p)
            };
            for t in 0..short(skin, mesh + 10)? / 3 {
                let t = start + 3 * t;
                // Leaves are cut out of their triangles. They hide what is behind
                // them, and nobody minds which side of them shows.
                let both = flags & BOTH_SIDES != 0 || blend == CUT_OUT;
                triangles.push(([corner(t)?, corner(t + 1)?, corner(t + 2)?], both));
            }
        }
        Ok(Self { triangles })
    }

    /// How far it can be seen through on level ground.
    pub fn opening(&self) -> Opening {
        self.opening_at(|p| p, |_, _| Some(0.0))
    }

    /// How far it can be seen through where `place` puts it, with the height of
    /// the ground from `ground`.
    pub fn opening_at(
        &self,
        place: impl Fn(Point) -> Point,
        ground: impl Fn(f64, f64) -> Option<f64>,
    ) -> Opening {
        let triangles: Vec<_> = self
            .triangles
            .iter()
            .map(|(t, both)| (t.map(&place), *both))
            .collect();
        let mut worst = Opening::default();
        for i in 0..AROUND {
            let side = 360.0 * i as f64 / AROUND as f64;
            for down in DOWN {
                let found = look(&triangles, side, down, &ground);
                if found.area > worst.area {
                    worst = found;
                }
            }
        }
        worst
    }
}

fn dot(a: Point, b: Point) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// Draws triangles as seen from one side, without perspective.
fn look(
    triangles: &[([Point; 3], bool)],
    side: f64,
    down: f64,
    ground: &impl Fn(f64, f64) -> Option<f64>,
) -> Opening {
    let ((sin, cos), (rise, flat)) = (side.to_radians().sin_cos(), down.to_radians().sin_cos());
    // To the camera, to the right in the picture, and up in it.
    let back = [flat * cos, flat * sin, rise];
    let right = [-sin, cos, 0.0];
    let up = [-rise * cos, -rise * sin, flat];
    let drawn: Vec<([Point; 3], bool)> = triangles
        .iter()
        .map(|(t, both)| (t.map(|p| [dot(p, right), dot(p, up), dot(p, back)]), *both))
        .collect();
    let range = |axis: usize| {
        let all = drawn.iter().flat_map(|(t, _)| t.iter().map(|p| p[axis]));
        all.fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| {
            (lo.min(v), hi.max(v))
        })
    };
    let ((right0, right1), (up0, up1)) = (range(0), range(1));
    let size = (right1 - right0).max(up1 - up0) / ACROSS as f64;
    if size.is_nan() || size <= 0.0 || size.is_infinite() {
        return Opening::default();
    }
    // The nearest front and the nearest back at each spot.
    let mut near = vec![[f64::NEG_INFINITY; 2]; ACROSS * ACROSS];
    for ([a, b, c], both) in &drawn {
        let twice = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
        if twice.abs() < 1e-9 {
            continue;
        }
        // Corners that go round to the left are a front, as in buildings.
        let is_back = usize::from(!both && twice < 0.0);
        let spots = |axis: usize, start: f64| {
            let (lo, hi) = (
                a[axis].min(b[axis]).min(c[axis]),
                a[axis].max(b[axis]).max(c[axis]),
            );
            let index = |v: f64| ((v - start) / size - 0.5).max(0.0);
            index(lo).ceil() as usize..=(index(hi).floor() as usize).min(ACROSS - 1)
        };
        for row in spots(1, up0) {
            for col in spots(0, right0) {
                let p = [right0, up0];
                let p = [
                    p[0] + (col as f64 + 0.5) * size,
                    p[1] + (row as f64 + 0.5) * size,
                ];
                let edge = |a: &Point, b: &Point| {
                    ((b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])) / twice
                };
                let (u, v, w) = (edge(b, c), edge(c, a), edge(a, b));
                if u >= 0.0 && v >= 0.0 && w >= 0.0 {
                    let depth = u * a[2] + v * b[2] + w * c[2];
                    let best = &mut near[row * ACROSS + col][is_back];
                    *best = best.max(depth);
                }
            }
        }
    }
    let (mut through, mut seen) = (0, 0);
    for (i, [front, behind]) in near.into_iter().enumerate() {
        let (row, col) = ((i / ACROSS) as f64 + 0.5, (i % ACROSS) as f64 + 0.5);
        let at = |depth: f64| {
            let (r, u) = (right0 + col * size, up0 + row * size);
            [0, 1, 2].map(|i| r * right[i] + u * up[i] + depth * back[i])
        };
        let is_out = |p: Point| ground(p[0], p[1]).is_none_or(|z| p[2] > z);
        if front > f64::NEG_INFINITY && is_out(at(front)) {
            seen += 1;
        } else if behind > front + TOUCH && is_out(at(behind)) {
            let mut way = (1..=(SIGHT / STEP) as usize).map(|i| at(behind + i as f64 * STEP));
            if way.all(is_out) {
                seen += 1;
                through += 1;
            }
        }
    }
    Opening {
        area: f64::from(through) * size * size,
        share: f64::from(through) / f64::from(seen.max(1)),
        side,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A block 10 yards long, 6 wide and 8 high, half a yard of it in the ground,
    /// without some of its sides: front, back, left, right, top, bottom.
    fn block(missing: &[usize]) -> Shell {
        let corner = |i: usize| {
            let pick = |bit: usize, lo, hi| if i >> bit & 1 == 1 { hi } else { lo };
            [pick(0, -5.0, 5.0), pick(1, -3.0, 3.0), pick(2, -0.5, 7.5)]
        };
        // Corners go round to the left as seen from outside.
        let sides = [
            [1, 3, 7, 5],
            [2, 0, 4, 6],
            [3, 2, 6, 7],
            [0, 1, 5, 4],
            [4, 5, 7, 6],
            [0, 2, 3, 1],
        ];
        let mut triangles = vec![];
        for (i, [a, b, c, d]) in sides.into_iter().enumerate() {
            if !missing.contains(&i) {
                triangles.push(([a, b, c].map(corner), false));
                triangles.push(([a, c, d].map(corner), false));
            }
        }
        Shell { triangles }
    }

    #[test]
    fn a_closed_block_hides_what_is_behind() {
        assert_eq!(block(&[]).opening(), Opening::default());
        // Nobody sees its bottom, because it is in the ground.
        assert_eq!(block(&[5]).opening(), Opening::default());
    }

    #[test]
    fn a_missing_side_is_found() {
        for (i, name) in ["front", "back", "left", "right"].into_iter().enumerate() {
            let opening = block(&[i]).opening();
            assert!(opening.is_open() && opening.shows(), "{opening:?}");
            assert_eq!(opening.name(), name);
            // Most of a side that is 6 or 10 yards wide.
            let side = if i < 2 { 45.0 } else { 75.0 };
            assert!(
                (0.8 * side..1.3 * side).contains(&opening.area),
                "{opening:?}"
            );
        }
    }

    #[test]
    fn a_slope_hides_it() {
        let open = block(&[0]);
        // Steep ground that rises from under the block to the front.
        let slope = |x: f64, _| Some(((x + 3.0) * 2.0).clamp(0.0, 30.0));
        assert!(!open.opening_at(|p| p, slope).shows());
        // Turned round, or beside a wall too far away.
        let around = |p: Point| [-p[0], -p[1], p[2]];
        assert!(open.opening_at(around, slope).shows());
        let far = |x: f64, _| Some(if x > 20.0 { 30.0 } else { 0.0 });
        assert!(open.opening_at(|p| p, far).shows());
    }

    #[test]
    fn leaves_cover_and_sheets_have_two_sides() {
        let mut shell = block(&[0]);
        let front = block(&[1, 2, 3, 4, 5]).triangles;
        // A curtain in the opening, drawn from both sides.
        shell
            .triangles
            .extend(front.iter().map(|(t, _)| (*t, true)));
        assert_eq!(shell.opening(), Opening::default());
    }
}
