//! Finds the feet of a building: walls that simply stop at the bottom, with
//! nothing below. They are open there, so they are meant to stand in the ground.
//! A tree with several trunks has some far above its lowest one, and those need
//! higher ground.

use crate::{
    ground::{WALKABLE, clip, distance_to_shape},
    model::Point,
};
use std::collections::{BTreeMap, HashMap};

/// Corners closer than this are the same, in yards.
const WELD: f64 = 0.05;
/// An open edge with something level below it, or this little above it, belongs
/// to a wall that stands on that.
const ABOVE: f64 = 2.0;
/// What makes a foot, in yards: how long its edges are together, how far they
/// spread to either side of a line, and how far the walls go up. Without these,
/// planks, branches and logs count too. Of the feet that are left in upright
/// stock buildings, 99% are in the ground.
const LENGTH: f64 = 20.0;
const SPREAD: f64 = 2.0;
const RISE: f64 = 3.0;
/// Feet closer than this in height are one, if they overlap.
const STEP: f64 = 3.0;
/// Size of the squares that level triangles are looked up by.
const SQUARE: f64 = 4.0;

/// Open edges at the bottom of walls, in the building's own axes.
#[derive(Clone, Debug)]
pub struct Foot {
    /// The middle of each edge.
    pub edges: Vec<Point>,
}

impl Foot {
    /// Their middle. Its height is that of the middle one, because single
    /// roots can go much deeper.
    pub fn middle(&self) -> Point {
        let mean = |axis: usize| {
            let sum: f64 = self.edges.iter().map(|p| p[axis]).sum();
            sum / self.edges.len() as f64
        };
        let mut heights: Vec<f64> = self.edges.iter().map(|p| p[2]).collect();
        heights.sort_by(f64::total_cmp);
        [mean(0), mean(1), heights[heights.len() / 2]]
    }

    /// Yards from the middle to the farthest edge, seen from above.
    pub fn radius(&self) -> f64 {
        let [x, y, _] = self.middle();
        let far = self.edges.iter().map(|p| (p[0] - x).hypot(p[1] - y));
        far.fold(0.0, f64::max)
    }

    /// The typical distance from a line through the edges.
    fn spread(&self) -> f64 {
        let middle = self.middle();
        let mean = |i: usize, j: usize| {
            let parts = self.edges.iter();
            let sum: f64 = parts.map(|p| (p[i] - middle[i]) * (p[j] - middle[j])).sum();
            sum / self.edges.len() as f64
        };
        let (sum, difference) = (mean(0, 0) + mean(1, 1), mean(0, 0) - mean(1, 1));
        let least = (sum - difference.hypot(2.0 * mean(0, 1))) / 2.0;
        least.max(0.0).sqrt()
    }

    fn overlaps(&self, other: &Self) -> bool {
        let (a, b) = (self.middle(), other.middle());
        (a[0] - b[0]).hypot(a[1] - b[1]) < self.radius().max(other.radius())
    }
}

/// What a triangle of a building is.
#[derive(Clone, Copy, PartialEq)]
pub enum Part {
    Solid,
    /// Solid, in an indoor room.
    Indoor,
    /// Players don't collide with it: leaves, cloth and other details.
    Detail,
}

/// `parts` says what each of the triangles is. Only solid ones outdoors can be
/// feet, which leaves out treetops and ceilings.
pub fn feet(triangles: &[[Point; 3]], parts: &[Part]) -> Vec<Foot> {
    let mut ids = HashMap::new();
    let mut id = |p: Point| {
        let next = ids.len();
        *ids.entry(p.map(|v| (v / WELD).round() as i64))
            .or_insert(next)
    };
    let corners: Vec<[usize; 3]> = triangles.iter().map(|t| t.map(&mut id)).collect();
    let mut shared: HashMap<[usize; 2], usize> = HashMap::new();
    let edge = |t: &[usize; 3], i: usize| {
        let (a, b) = (t[i], t[(i + 1) % 3]);
        [a.min(b), a.max(b)]
    };
    for t in &corners {
        for i in 0..3 {
            *shared.entry(edge(t, i)).or_default() += 1;
        }
    }
    let mut level: HashMap<[i64; 2], Vec<usize>> = HashMap::new();
    let square = |v: f64| (v / SQUARE).floor() as i64;
    for (i, t) in triangles.iter().enumerate().filter(|(_, t)| !is_steep(t)) {
        let range = |axis: usize| {
            let values = t.map(|p| p[axis]);
            let lo = values.into_iter().fold(f64::INFINITY, f64::min);
            let hi = values.into_iter().fold(f64::NEG_INFINITY, f64::max);
            square(lo)..=square(hi)
        };
        for x in range(0) {
            for y in range(1) {
                level.entry([x, y]).or_default().push(i);
            }
        }
    }
    let is_held = |p: Point| {
        let near = level.get(&[square(p[0]), square(p[1])]);
        near.into_iter()
            .flatten()
            .any(|i| height_in(&triangles[*i], p[0], p[1]).is_some_and(|z| z < p[2] + ABOVE))
    };

    let mut open = vec![];
    let walls = triangles.iter().zip(&corners).zip(parts);
    let walls = walls.filter(|((t, _), part)| **part == Part::Solid && is_steep(t));
    for ((t, ids), _) in walls {
        for i in 0..3 {
            let (a, b, top) = (t[i], t[(i + 1) % 3], t[(i + 2) % 3]);
            let along = (a[0] - b[0]).hypot(a[1] - b[1]);
            let ends = edge(ids, i);
            if ends[0] == ends[1]
                || shared[&ends] > 1
                || top[2] < a[2].max(b[2]) + 0.3
                || (a[2] - b[2]).abs() > 0.75 * along
            {
                continue;
            }
            let middle = [0, 1, 2].map(|k| (a[k] + b[k]) / 2.0);
            // A quarter of a yard to either side of the wall.
            let aside = [(a[1] - b[1]) / along, (b[0] - a[0]) / along].map(|v| v / 4.0);
            let beside = |s: f64| {
                [
                    middle[0] + s * aside[0],
                    middle[1] + s * aside[1],
                    middle[2],
                ]
            };
            if !is_held(beside(1.0)) && !is_held(beside(-1.0)) {
                open.push((ends, middle, along, top[2] - middle[2]));
            }
        }
    }

    // Edges that share a corner belong together.
    let mut parent: Vec<usize> = (0..ids.len()).collect();
    fn root(parent: &mut [usize], mut i: usize) -> usize {
        while parent[i] != i {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }
    for ([a, b], ..) in &open {
        let (a, b) = (root(&mut parent, *a), root(&mut parent, *b));
        parent[a] = b;
    }
    // For each piece, its edges with their length and the rise of the wall.
    let mut pieces: BTreeMap<usize, Vec<(Point, f64, f64)>> = BTreeMap::new();
    for ([a, _], middle, along, rise) in open {
        let piece = pieces.entry(root(&mut parent, a)).or_default();
        piece.push((middle, along, rise));
    }
    let mut found: Vec<Foot> = vec![];
    for piece in pieces.into_values() {
        let length: f64 = piece.iter().map(|p| p.1).sum();
        let rise = piece.iter().map(|p| p.1 * p.2).sum::<f64>() / length;
        let foot = Foot {
            edges: piece.into_iter().map(|p| p.0).collect(),
        };
        if length >= LENGTH && rise >= RISE && foot.spread() >= SPREAD {
            found.push(foot);
        }
    }
    found.sort_by(|a, b| a.middle()[2].total_cmp(&b.middle()[2]));
    let mut feet: Vec<Foot> = vec![];
    for foot in found {
        match feet.iter_mut().find(|lower| lower.overlaps(&foot)) {
            None => feet.push(foot),
            Some(lower) if foot.middle()[2] - lower.middle()[2] < STEP => {
                lower.edges.extend(foot.edges);
            }
            Some(_) => {}
        }
    }
    // If the building goes on below, it stands on that, and this only hangs
    // around it.
    let solid = triangles.iter().zip(parts);
    let solid = solid.filter(|(_, part)| **part != Part::Detail);
    let solid: Vec<&[Point; 3]> = solid.map(|(t, _)| t).collect();
    feet.retain(|foot| {
        let ([x, y, z], radius) = (foot.middle(), foot.radius());
        !solid
            .iter()
            .any(|t| goes_below(t, [x, y], radius, z - STEP))
    });
    feet
}

/// Whether a triangle has a part lower than `z` within some yards of a point.
fn goes_below(t: &[Point; 3], [x, y]: [f64; 2], radius: f64, z: f64) -> bool {
    let apart = |axis: usize, at: f64| {
        let values = t.map(|p| p[axis] - at);
        values.iter().all(|v| *v > radius) || values.iter().all(|v| *v < -radius)
    };
    let low = t.iter().any(|p| p[2] < z);
    low && !apart(0, x) && !apart(1, y) && distance_to_shape(&clip(t, z, -1.0), [x, y]) < radius
}

fn is_steep([a, b, c]: &[Point; 3]) -> bool {
    let (u, v) = (
        [0, 1, 2].map(|i| b[i] - a[i]),
        [0, 1, 2].map(|i| c[i] - a[i]),
    );
    let up = (u[0] * v[1] - u[1] * v[0]).abs();
    let aside = (u[1] * v[2] - u[2] * v[1]).hypot(u[2] * v[0] - u[0] * v[2]);
    aside.atan2(up).to_degrees() >= WALKABLE
}

/// Height of a triangle above a point, if it covers that.
fn height_in([a, b, c]: &[Point; 3], x: f64, y: f64) -> Option<f64> {
    let (u, v) = (
        [0, 1, 2].map(|i| b[i] - a[i]),
        [0, 1, 2].map(|i| c[i] - a[i]),
    );
    let up = u[0] * v[1] - u[1] * v[0];
    let (dx, dy) = (x - a[0], y - a[1]);
    let (s, t) = ((dx * v[1] - dy * v[0]) / up, (dy * u[0] - dx * u[1]) / up);
    (up.abs() > 1e-9 && s.min(t).min(1.0 - s - t) > -0.01).then(|| a[2] + s * u[2] + t * v[2])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tube without ends, with six sides.
    fn tube(at: [f64; 2], radius: f64, z: [f64; 2]) -> Vec<[Point; 3]> {
        let corner = |i: usize, z: f64| {
            let (sin, cos) = (i as f64 * std::f64::consts::FRAC_PI_3).sin_cos();
            [at[0] + radius * cos, at[1] + radius * sin, z]
        };
        (0..6)
            .flat_map(|i| {
                let (a, b) = (corner(i, z[0]), corner((i + 1) % 6, z[0]));
                let (c, d) = (corner((i + 1) % 6, z[1]), corner(i, z[1]));
                [[a, b, c], [a, c, d]]
            })
            .collect()
    }

    fn plate(at: [f64; 2], size: f64, z: f64) -> Vec<[Point; 3]> {
        let p = |x: f64, y: f64| [at[0] + x * size, at[1] + y * size, z];
        let (a, b, c, d) = (p(-1.0, -1.0), p(1.0, -1.0), p(1.0, 1.0), p(-1.0, 1.0));
        vec![[a, b, c], [a, c, d]]
    }

    fn heights(parts: &[Vec<[Point; 3]>]) -> Vec<f64> {
        let all = parts.concat();
        let feet = feet(&all, &vec![Part::Solid; all.len()]);
        feet.iter().map(|f| f.middle()[2]).collect()
    }

    #[test]
    fn trunks_have_feet_at_any_height() {
        let low = tube([0.0, 0.0], 6.0, [-8.0, 40.0]);
        let high = tube([80.0, 0.0], 6.0, [12.0, 40.0]);
        assert_eq!(heights(&[low.clone(), high.clone()]), [-8.0, 12.0]);
        // Something around the first one, higher up, has no ground of its own.
        let ring = tube([0.0, 0.0], 9.0, [20.0, 30.0]);
        assert_eq!(heights(&[low.clone(), ring]), [-8.0]);
        // Neither does a closed box, nor a tower that stands on a floor.
        let closed = [high.clone(), plate([80.0, 0.0], 20.0, 12.0)];
        assert!(heights(&closed).is_empty());
        let floor = [high.clone(), plate([80.0, 0.0], 20.0, 3.0)];
        assert!(heights(&floor).is_empty());
        // Treetops and rooms are not solid or not outside.
        for part in [Part::Detail, Part::Indoor] {
            assert!(feet(&high, &vec![part; high.len()]).is_empty());
        }
        // A skirt around a tower that has a closed base.
        let base = [
            plate([80.0, 0.0], 4.0, 0.0),
            tube([80.0, 0.0], 4.0, [0.0, 12.0]),
        ];
        assert!(heights(&[base.concat(), high.clone()]).is_empty());
        // Nor is a small pipe a foot.
        assert!(heights(&[tube([0.0, 0.0], 1.0, [5.0, 20.0])]).is_empty());
    }
}
