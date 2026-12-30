//! Finds the deck of a bridge: the way from one end of the model to the other.
//! A bridge is set down by the ends of its deck. Its origin says little, because
//! what is under it is a river bed or the bottom of a gorge.

use crate::{
    ground::{HEAD, WALKABLE},
    model::{Point, Turn},
};
use anyhow::{Context, Result};
use std::collections::HashMap;

const TABLE: &str = include_str!("bridges.tsv");
/// Distance between the spots at which a model is looked at, in yards.
const STEP: f64 = 0.5;
/// Models with more spots than this are no bridges.
const MOST: usize = 4_000_000;
/// Floors closer than this in height are one, in yards.
const JOIN: f64 = 0.3;
/// The highest step from one spot to another, in yards. It is generous, because
/// planks and ropes leave gaps.
const RISE: f64 = 0.9;
/// How many spots a step can bridge.
const REACH: isize = 2;
/// Square yards below which something is not a deck.
const SMALL: f64 = 10.0;
/// A bridge at less than this angle to its model's own axes is taken as being in
/// line with them, in degrees.
const ASKEW: f64 = 10.0;
/// A way over a bridge that is shorter than this share of it doesn't lead from
/// end to end.
const WHOLE: f64 = 0.7;
/// What makes a pier: how many yards it goes down below the deck beside it, and
/// on how many square yards it stands. Without these, ropes, arches and the
/// underside of the deck count too.
const DEEP: f64 = 7.0;
const BASE: usize = 12;
/// Posts stand on less, but at least on this much, and go down about as far as
/// anything of the bridge does. Others are decorations halfway up.
const POST: usize = 6;
const LOWEST: f64 = 3.0;
/// Yards that a pier may stick out beyond the side of the walkway.
const BESIDE: i64 = 4;
/// Something this much higher than the deck beside it is a curb or railing.
const CURB: f64 = 0.35;
/// How far behind its end a deck has to be above the ground, in yards.
const TIP: f64 = 2.0;
/// Banks that differ by less than this in height need no tilt, in yards.
const EVEN: f64 = 0.2;
/// The most that a bridge is tilted to meet its banks, in degrees.
pub const TILT: f64 = 5.0;

/// The way over a bridge, in the model's own axes.
#[derive(Clone, Debug)]
pub struct Deck {
    /// The middle of each end. The second is farther to the front, or to the
    /// left if the bridge runs that way.
    pub ends: [Point; 2],
    /// Typical yards from side to side.
    pub width: f64,
    /// Whether players can walk from one end to the other, as far as the deck
    /// itself goes.
    pub whole: bool,
    /// Where players can stand on its walkway, half a yard apart.
    pub spots: Vec<Point>,
    /// What it stands on. Rope bridges and many small ones have none.
    pub piers: Vec<Pier>,
}

/// A part far below the deck, with a broad base. Of the ones of stock bridges,
/// nearly all are in the ground.
#[derive(Clone, Debug)]
pub struct Pier {
    /// Spots of its base, a yard apart.
    pub base: Vec<Point>,
}

impl Pier {
    /// How far a point's height is above the ground, for the typical spot of the
    /// base. None if that is off the map.
    pub fn gap(&self, off: impl Fn(Point) -> Option<f64>) -> Option<f64> {
        let gaps: Option<Vec<f64>> = self.base.iter().map(|p| off(*p)).collect();
        Some(middle_of(gaps?))
    }

    fn bottom(&self) -> f64 {
        self.base.iter().map(|p| p[2]).fold(f64::INFINITY, f64::min)
    }
}

/// How a bridge lies between two points.
pub struct Lie {
    pub at: Point,
    pub facing: f64,
    pub lean: [f64; 2],
    /// Degrees from how the model is, up to the second end.
    pub tilt: f64,
    /// The tilt that would bring both ends to the ground.
    pub wanted: f64,
}

impl Deck {
    /// Looks for a deck in a model's solid triangles. What is only drawn doesn't
    /// count, because some bridges have decorations that hang below.
    pub fn find(solid: &[[Point; 3]]) -> Option<Self> {
        let nodes = nodes(solid)?;
        let mut pieces = pieces(&nodes);
        // Without posts and anchors, which can lie beyond the deck.
        let most = pieces.iter().map(Vec::len).max().unwrap_or(0);
        pieces.retain(|p| p.len() as f64 * STEP * STEP >= SMALL && 4 * p.len() >= most);
        let all = follow(&pieces.concat(), i64::MAX)?;
        let found: Vec<Self> = pieces
            .iter()
            .filter_map(|p| follow(p, REACH as i64))
            .collect();
        // Of those that go all the way, the widest: not the top of a wall.
        let most = found.iter().map(Self::length).fold(0.0, f64::max);
        if most < WHOLE * all.length() {
            return Some(Self {
                whole: false,
                ..all
            });
        }
        let far = found.into_iter().filter(|d| d.length() >= 0.9 * most);
        let mut deck = far.max_by_key(|d| d.spots.len())?;
        deck.piers = piers(solid, &deck.spots);
        Some(deck)
    }

    /// Yards from its lower end down to where all of its piers stand in the
    /// ground, at most. None if it has no piers.
    pub fn drop(&self) -> Option<f64> {
        let low = self.ends[0][2].min(self.ends[1][2]);
        let drops = self.piers.iter().map(|p| low - p.bottom());
        drops.reduce(f64::min)
    }

    /// Yards from end to end, seen from above.
    pub fn length(&self) -> f64 {
        let [a, b] = self.ends;
        (b[0] - a[0]).hypot(b[1] - a[1])
    }

    /// The spots on the first yards behind both ends.
    pub fn tips(&self) -> impl Iterator<Item = &Point> {
        let ([a, b], length) = (self.ends, self.length());
        let way = [0, 1].map(|i| (b[i] - a[i]) / length);
        let along = move |p: &Point| (p[0] - a[0]) * way[0] + (p[1] - a[1]) * way[1];
        let spots = self.spots.iter();
        spots.filter(move |p| along(p) < TIP || along(p) > length - TIP)
    }

    /// The spot nearest the middle between its ends.
    pub fn middle(&self) -> Point {
        let [a, b] = self.ends;
        let off = |p: &Point| ((a[0] + b[0]) / 2.0 - p[0]).hypot((a[1] + b[1]) / 2.0 - p[1]);
        let nearest = self.spots.iter().min_by(|p, q| off(p).total_cmp(&off(q)));
        nearest.copied().unwrap_or(a)
    }

    /// Lays the middle of the bridge in the middle between two points on its
    /// banks, `[x, y, z]`, with its second end towards the second one. Tilts it
    /// if one bank is higher.
    pub fn lay(&self, banks: [Point; 2]) -> Lie {
        let ([a, b], length) = (self.ends, self.length());
        let own = (b[2] - a[2]).atan2(length).to_degrees();
        let rise = banks[1][2] - banks[0][2];
        let whole = length.hypot(b[2] - a[2]);
        let wanted = (rise / whole).clamp(-1.0, 1.0).asin().to_degrees() - own;
        let tilt = match (rise - (b[2] - a[2])).abs() {
            off if off < EVEN => 0.0,
            _ => wanted.clamp(-TILT, TILT),
        };
        // The world's up, in the axes of a model that is tilted along its deck.
        let (sin, cos) = tilt.to_radians().sin_cos();
        let up = [
            sin * (b[0] - a[0]) / length,
            sin * (b[1] - a[1]) / length,
            cos,
        ];
        let lean = [(-up[0]).asin(), up[1].atan2(up[2])].map(f64::to_degrees);
        let way = |from: Point, to: Point| (to[1] - from[1]).atan2(to[0] - from[0]).to_degrees();
        let level = Turn::new(0.0, lean);
        let facing = way(banks[0], banks[1]) - way(level.apply(a), level.apply(b));
        let middle = |p: [Point; 2]| [0, 1, 2].map(|i| (p[0][i] + p[1][i]) / 2.0);
        let off = Turn::new(facing, lean).apply(middle(self.ends));
        let to = middle(banks);
        Lie {
            at: [0, 1, 2].map(|i| to[i] - off[i]),
            facing: facing.rem_euclid(360.0),
            lean,
            tilt,
            wanted,
        }
    }
}

/// Where there is a floor with room to stand, by its spot.
type Nodes = Vec<([isize; 2], Point)>;

fn nodes(solid: &[[Point; 3]]) -> Option<Nodes> {
    let (mut lo, mut hi) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
    for p in solid.iter().flatten() {
        lo = [0, 1].map(|i| lo[i].min(p[i]));
        hi = [0, 1].map(|i| hi[i].max(p[i]));
    }
    let size = [0, 1].map(|i| ((hi[i] - lo[i]) / STEP).ceil().max(0.0) as usize + 1);
    if solid.is_empty() || size[0].saturating_mul(size[1]) > MOST {
        return None;
    }
    // Everything above and below each spot, and whether one can stand on it.
    let mut all: Vec<(usize, f64, bool)> = vec![];
    for [a, b, c] in solid {
        let (u, v) = (
            [0, 1, 2].map(|i| b[i] - a[i]),
            [0, 1, 2].map(|i| c[i] - a[i]),
        );
        let up = u[0] * v[1] - u[1] * v[0];
        if up.abs() < 1e-9 {
            continue;
        }
        let aside = (u[1] * v[2] - u[2] * v[1]).hypot(u[2] * v[0] - u[0] * v[2]);
        let stands = aside.atan2(up).to_degrees() < WALKABLE;
        let range = |i: usize| {
            let (least, most) = (a[i].min(b[i]).min(c[i]), a[i].max(b[i]).max(c[i]));
            let first = ((least - lo[i]) / STEP - 0.5).ceil().max(0.0) as usize;
            let last = ((most - lo[i]) / STEP - 0.5).floor();
            first..(last + 1.0).max(0.0) as usize
        };
        for i in range(0) {
            for j in range(1) {
                let [x, y] = [(i, 0), (j, 1)].map(|(n, k)| lo[k] + (n as f64 + 0.5) * STEP);
                let (dx, dy) = (x - a[0], y - a[1]);
                let (s, t) = ((dx * v[1] - dy * v[0]) / up, (dy * u[0] - dx * u[1]) / up);
                if s.min(t).min(1.0 - s - t) >= -1e-6 {
                    all.push((i * size[1] + j, a[2] + s * u[2] + t * v[2], stands));
                }
            }
        }
    }
    all.sort_unstable_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));
    let mut out = vec![];
    for stack in all.chunk_by(|a, b| a.0 == b.0) {
        for (i, (spot, z, _)) in stack.iter().enumerate().filter(|(_, s)| s.2) {
            let mut above = stack[i + 1..].iter();
            // The highest of a few boards is the one to stand on.
            let covered = |o: &(usize, f64, bool)| o.1 < z + HEAD && (o.1 > z + JOIN || o.2);
            if above.any(covered) {
                continue;
            }
            let (i, j) = (spot / size[1], spot % size[1]);
            let at = |n: usize, k: usize| lo[k] + (n as f64 + 0.5) * STEP;
            out.push(([i as isize, j as isize], [at(i, 0), at(j, 1), *z]));
        }
    }
    Some(out)
}

/// Splits spots into those that can be reached from each other.
fn pieces(nodes: &Nodes) -> Vec<Vec<Point>> {
    let mut at: HashMap<[isize; 2], Vec<usize>> = HashMap::new();
    for (i, (spot, _)) in nodes.iter().enumerate() {
        at.entry(*spot).or_default().push(i);
    }
    let mut piece = vec![usize::MAX; nodes.len()];
    let mut out: Vec<Vec<Point>> = vec![];
    for start in 0..nodes.len() {
        if piece[start] != usize::MAX {
            continue;
        }
        piece[start] = out.len();
        let (mut stack, mut points) = (vec![start], vec![]);
        while let Some(i) = stack.pop() {
            let ([row, col], p) = nodes[i];
            points.push(p);
            for next in (-REACH..=REACH)
                .flat_map(|down| (-REACH..=REACH).map(move |right| [row + down, col + right]))
                .filter_map(|spot| at.get(&spot))
                .flatten()
            {
                if piece[*next] == usize::MAX && (nodes[*next].1[2] - p[2]).abs() <= RISE {
                    piece[*next] = out.len();
                    stack.push(*next);
                }
            }
        }
        out.push(points);
    }
    out
}

/// Spots by how far along a way they are, and then by how far aside, in steps.
type Rows = HashMap<i64, HashMap<i64, Vec<Point>>>;

/// Follows a walkway from its middle to both sides, until it stops. Railings and
/// side walls can reach farther, and be connected with it. `gap` is how many
/// steps may be missing.
fn follow(points: &[Point], gap: i64) -> Option<Deck> {
    let reach = |axis: usize| {
        let values = points.iter().map(|p| p[axis]);
        let least = values.clone().reduce(f64::min)?;
        Some(values.reduce(f64::max)? - least)
    };
    let mut way = if reach(0)? >= reach(1)? {
        [1.0, 0.0]
    } else {
        [0.0, 1.0]
    };
    let mut deck = None;
    // Few bridges are at an angle to their own axes, and those need a few tries.
    for _ in 0..4 {
        let mut rows = Rows::new();
        for p in points {
            let along = p[0] * way[0] + p[1] * way[1];
            let side = p[1] * way[0] - p[0] * way[1];
            let row = rows.entry((along / STEP).floor() as i64).or_default();
            let spots = row.entry((side / STEP).round() as i64).or_default();
            spots.push(*p);
        }
        let new = walkway(&rows, way, gap)?;
        let length = new.length();
        if length < 1.0 {
            return None;
        }
        let turned = [0, 1].map(|i| (new.ends[1][i] - new.ends[0][i]) / length);
        deck = Some(new);
        if turned[0] * way[0] + turned[1] * way[1] > ASKEW.to_radians().cos() {
            break;
        }
        way = turned;
    }
    let mut deck = deck?;
    let [a, b] = deck.ends;
    let main = usize::from((b[1] - a[1]).abs() > (b[0] - a[0]).abs());
    if b[main] < a[main] {
        deck.ends.reverse();
    }
    Some(deck)
}

/// The part of a row that is level with some spot, up to a curb, a railing or an
/// edge on both sides.
struct Run {
    row: i64,
    from: i64,
    to: i64,
    /// With how far aside each is.
    spots: Vec<(i64, Point)>,
}

impl Run {
    fn new(row: i64, spots: &HashMap<i64, Vec<Point>>, start: i64, z: f64) -> Option<Self> {
        let near = |i: i64, z: f64| {
            let all = spots.get(&i)?.iter();
            all.min_by(|a, b| (a[2] - z).abs().total_cmp(&(b[2] - z).abs()))
        };
        let mut run = Self {
            row,
            from: start,
            to: start,
            spots: vec![(start, *near(start, z)?)],
        };
        for sign in [-1, 1] {
            let (mut last, mut z) = (start, run.spots[0].1[2]);
            // A gap of one spot may be between planks.
            while let Some((i, p)) = (1..=REACH as i64).find_map(|n| {
                let i = last + sign * n;
                Some((i, *near(i, z).filter(|p| (p[2] - z).abs() <= CURB)?))
            }) {
                (last, z) = (i, p[2]);
                run.spots.push((i, p));
            }
            match sign {
                1 => run.to = last,
                _ => run.from = last,
            }
        }
        Some(run)
    }

    fn middle(&self) -> i64 {
        (self.from + self.to).div_euclid(2)
    }

    fn width(&self) -> f64 {
        (self.to - self.from + 1) as f64 * STEP
    }

    /// The height in its middle.
    fn height(&self) -> f64 {
        let middle = self.middle();
        let near = self.spots.iter().min_by_key(|(i, _)| (i - middle).abs());
        near.expect("a run has spots").1[2]
    }

    /// The next one from here, one or more rows on.
    fn next(&self, rows: &Rows, sign: i64, gap: i64, last: i64) -> Option<Self> {
        let (middle, z) = (self.middle(), self.height());
        (1..=gap.min(last)).find_map(|n| {
            let row = self.row + sign * n;
            let spots = rows.get(&row)?;
            // It may turn aside by as much as it goes on.
            let reach = REACH as i64 * n;
            let near = spots.iter().filter(|(i, all)| {
                let rise = |p: &Point| (p[2] - z).abs() <= RISE * n as f64;
                (**i - middle).abs() <= reach && all.iter().any(rise)
            });
            let start = near
                .map(|(i, _)| *i)
                .min_by_key(|i| ((i - middle).abs(), *i))?;
            Self::new(row, spots, start, z)
        })
    }
}

fn walkway(rows: &Rows, way: [f64; 2], gap: i64) -> Option<Deck> {
    let (first, last) = (*rows.keys().min()?, *rows.keys().max()?);
    let half = (first + last).div_euclid(2);
    // The widest run in the middle: not the top of a wall.
    let start = rows.keys().min_by_key(|row| ((*row - half).abs(), **row))?;
    let spots = &rows[start];
    let runs = spots
        .iter()
        .flat_map(|(i, all)| all.iter().map(move |p| Run::new(*start, spots, *i, p[2])));
    let widest = runs
        .flatten()
        .max_by_key(|run| (run.to - run.from, -run.from))?;
    let mut runs = vec![widest];
    for sign in [1, -1] {
        runs.reverse();
        while let Some(next) = runs[runs.len() - 1].next(rows, sign, gap, last - first) {
            runs.push(next);
        }
    }
    let width = middle_of(runs.iter().map(Run::width).collect());
    // An end cut at an angle has a tip that is no use.
    let full: Vec<&Run> = runs.iter().filter(|r| r.width() >= width / 2.0).collect();
    // They go from the front to the back now.
    let end = |run: &Run, edge: i64| {
        let along = (run.row + edge) as f64 * STEP;
        let side = (run.from + run.to) as f64 / 2.0 * STEP;
        [
            along * way[0] - side * way[1],
            along * way[1] + side * way[0],
            run.height(),
        ]
    };
    let ends = [end(full[full.len() - 1], 0), end(full[0], 1)];
    Some(Deck {
        ends,
        width,
        whole: true,
        spots: runs
            .into_iter()
            .flat_map(|r| r.spots)
            .map(|(_, p)| p)
            .collect(),
        piers: vec![],
    })
}

/// Finds what a deck stands on.
fn piers(solid: &[[Point; 3]], deck: &[Point]) -> Vec<Pier> {
    let square = |p: &Point| [p[0].floor() as i64, p[1].floor() as i64];
    let mut above: HashMap<[i64; 2], Vec<Point>> = HashMap::new();
    for p in deck {
        above.entry(square(p)).or_default().push(*p);
    }
    // The lowest part in each square yard. Walls are looked at too, because piers
    // can be open at the bottom.
    let mut lowest: HashMap<[i64; 2], f64> = HashMap::new();
    let bottom = solid.iter().flatten().map(|p| p[2]);
    let bottom = bottom.fold(f64::INFINITY, f64::min);
    for [a, b, c] in solid {
        let (u, v) = (
            [0, 1, 2].map(|i| b[i] - a[i]),
            [0, 1, 2].map(|i| c[i] - a[i]),
        );
        let long = |v: Point| v[0].hypot(v[1]).hypot(v[2]);
        let across = [0, 1, 2].map(|i| c[i] - b[i]);
        let parts = (long(u).max(long(v)).max(long(across)) / STEP)
            .ceil()
            .max(1.0) as usize;
        for i in 0..=parts {
            for j in 0..=parts - i {
                let (s, t) = (i as f64 / parts as f64, j as f64 / parts as f64);
                let p = [0, 1, 2].map(|k| a[k] + s * u[k] + t * v[k]);
                let low = lowest.entry(square(&p)).or_insert(p[2]);
                *low = low.min(p[2]);
            }
        }
    }
    let deep = |[x, y]: [i64; 2], low: f64| {
        let near = (-BESIDE..=BESIDE)
            .flat_map(|i| (-BESIDE..=BESIDE).map(move |j| [x + i, y + j]))
            .filter_map(|s| above.get(&s))
            .flatten();
        let away = |p: &Point| (p[0] - x as f64 - 0.5).hypot(p[1] - y as f64 - 0.5);
        let nearest = near.min_by(|p, q| away(p).total_cmp(&away(q)));
        nearest.is_some_and(|p| p[2] - low >= DEEP)
    };
    lowest.retain(|square, low| deep(*square, *low));
    // Those side by side are one.
    let mut all: Vec<[i64; 2]> = lowest.keys().copied().collect();
    all.sort_unstable();
    let mut found = vec![];
    for start in all {
        let Some(z) = lowest.remove(&start) else {
            continue;
        };
        let (mut stack, mut pier) = (vec![start], vec![(start, z)]);
        while let Some([x, y]) = stack.pop() {
            for next in (-1..=1).flat_map(|i| (-1..=1).map(move |j| [x + i, y + j])) {
                if let Some(z) = lowest.remove(&next) {
                    stack.push(next);
                    pier.push((next, z));
                }
            }
        }
        let foot = pier.iter().map(|p| p.1).fold(f64::INFINITY, f64::min);
        pier.retain(|(_, z)| *z < foot + 1.0);
        if pier.len() >= BASE || (pier.len() >= POST && foot < bottom + LOWEST) {
            let base = pier.into_iter();
            let base = base.map(|([x, y], z)| [x as f64 + 0.5, y as f64 + 0.5, z]);
            found.push(Pier {
                base: base.collect(),
            });
        }
    }
    found
}

fn middle_of(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    values[values.len() / 2]
}

/// What the table says about a stock bridge.
#[derive(Clone, Copy, Debug)]
pub struct Entry {
    pub path: &'static str,
    /// Yards from end to end, and from side to side.
    pub length: f64,
    pub width: f64,
    /// Whether the deck goes all the way.
    pub whole: bool,
    /// What `Deck::drop` says.
    pub drop: Option<f64>,
}

/// The stock bridges.
pub struct Bridges(Vec<Entry>);

impl Bridges {
    pub fn load() -> Result<Self> {
        let entry = |line: &'static str| {
            let mut parts = line.split('\t');
            let mut next = || parts.next().context("bridges.tsv is damaged");
            Ok(Entry {
                path: next()?,
                length: next()?.parse()?,
                width: next()?.parse()?,
                whole: next()? == "whole",
                drop: match next()? {
                    "" => None,
                    drop => Some(drop.parse()?),
                },
            })
        };
        TABLE.lines().map(entry).collect::<Result<_>>().map(Self)
    }

    pub fn get(&self, path: &str) -> Option<&Entry> {
        self.0.iter().find(|e| e.path == path)
    }

    /// The bridges that come nearest to a length, best first.
    pub fn fitting(&self, length: f64) -> Vec<&Entry> {
        let mut all: Vec<&Entry> = self.0.iter().filter(|e| e.whole).collect();
        let off = |e: &Entry| (e.length - length).abs();
        all.retain(|e| off(e) <= (0.1 * length).max(3.0));
        all.sort_by(|a, b| off(a).total_cmp(&off(b)));
        all
    }
}

/// Whether a file is a bridge, by its name. Its shape doesn't tell: farms, walls
/// and docks have a way from one end to the other too.
pub fn is_bridge(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.contains("bridge") || name.contains("thandolspan")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A plate that rises along x, from `z[0]` to `z[1]`.
    fn ramp(a: [f64; 2], b: [f64; 2], z: [f64; 2]) -> Vec<[Point; 3]> {
        let (p, q) = ([a[0], a[1], z[0]], [b[0], a[1], z[1]]);
        let (r, s) = ([b[0], b[1], z[1]], [a[0], b[1], z[0]]);
        vec![[p, q, r], [p, r, s]]
    }

    /// An arch 30 yards long and 6 wide, with railings that reach farther and
    /// steps up to them, and a footing far below.
    fn arch() -> Vec<[Point; 3]> {
        let mut all = vec![
            ramp([-15.0, -3.0], [0.0, 3.0], [1.0, 4.0]),
            ramp([0.0, -3.0], [15.0, 3.0], [4.0, 1.0]),
            ramp([-4.0, -4.0], [4.0, 4.0], [-20.0, -20.0]),
        ];
        for y in [-4.0, 3.0] {
            all.push(ramp([-19.0, y], [0.0, y + 1.0], [1.2, 4.6]));
            all.push(ramp([0.0, y], [19.0, y + 1.0], [4.6, 1.2]));
        }
        all.concat()
    }

    #[test]
    fn a_deck_ends_where_its_walkway_does() {
        let deck = Deck::find(&arch()).unwrap();
        for (end, x) in deck.ends.iter().zip([-15.0, 15.0]) {
            let off = [end[0] - x, end[1], end[2] - 1.1];
            assert!(off.iter().all(|v| v.abs() < 0.3), "{:?}", deck.ends);
        }
        assert!(deck.whole && (deck.width - 6.0).abs() <= 1.0, "{deck:?}");
        // It stands on its footing.
        assert_eq!(deck.piers.len(), 1);
        assert!(
            (deck.drop().unwrap() - 21.1).abs() < 0.3,
            "{:?}",
            deck.drop()
        );
        let mut high = arch();
        high.retain(|t| t[0][2] > -10.0);
        assert!(Deck::find(&high).unwrap().piers.is_empty());
        // Without its middle, both parts are still one bridge.
        let gap = [
            ramp([-15.0, -3.0], [-5.0, 3.0], [0.0, 0.0]),
            ramp([5.0, -3.0], [15.0, 3.0], [0.0, 0.0]),
        ];
        let deck = Deck::find(&gap.concat()).unwrap();
        assert!(!deck.whole && (deck.length() - 30.0).abs() < 0.6);
        assert!(Deck::find(&[]).is_none());
    }

    #[test]
    fn a_bridge_meets_both_banks() {
        // Its ends are neither level nor in line with its axes, and far from the
        // origin.
        let deck = Deck {
            ends: [[3.0, -20.0, 7.0], [8.0, 9.0, 8.0]],
            width: 6.0,
            whole: true,
            spots: vec![],
            piers: vec![],
        };
        let long = deck.length();
        for degrees in [0.0f64, 40.0, 135.0, 260.0] {
            for rise in [1.0, 1.1, -0.5, 3.0, 9.0] {
                let (sin, cos) = degrees.to_radians().sin_cos();
                let from = [100.0, -200.0, 50.0];
                let to = [from[0] + long * cos, from[1] + long * sin, 50.0 + rise];
                let lie = deck.lay([from, to]);
                let turn = Turn::new(lie.facing, lie.lean);
                let ends = deck.ends.map(|p| {
                    let p = turn.apply(p);
                    [0, 1, 2].map(|i| p[i] + lie.at[i])
                });
                let what = format!("{degrees} degrees, {rise} up: {ends:?}, tilt {}", lie.tilt);
                for (end, bank) in ends.iter().zip([from, to]) {
                    let off = (end[0] - bank[0]).hypot(end[1] - bank[1]);
                    assert!(off < 0.5, "{what}");
                    let least = if rise > 5.0 { 1.0 } else { 0.0 };
                    let up = (end[2] - bank[2]).abs();
                    assert!((least..least + 2.0).contains(&up), "{what}");
                    assert!(rise > 5.0 || up < 0.11, "{what}");
                }
                assert_eq!(lie.tilt.abs() > TILT - 0.01, rise > 5.0, "{what}");
                assert!((rise - 1.0).abs() > EVEN || lie.tilt == 0.0, "{what}");
                // It doesn't lean to its side: what is level across stays so.
                let across = turn.apply([-29.0, 5.0, 0.0]);
                assert!(across[2].abs() < 1e-9, "{what}");
            }
        }
    }

    #[test]
    fn the_table_suggests_bridges_that_fit() {
        let bridges = Bridges::load().unwrap();
        let some = bridges.fitting(30.0);
        assert!(
            some.len() > 5
                && some
                    .iter()
                    .all(|b| b.whole && (b.length - 30.0).abs() <= 3.0)
        );
        assert!(bridges.fitting(1000.0).is_empty());
    }
}
