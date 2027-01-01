//! Where the water is. Worked out once for the whole map, so that the files,
//! the queries and the scatters can't disagree.
//!
//! The game keeps water in the same squares as the ground, each wet or dry,
//! with a height at every corner.

use crate::{
    ground::{Mesh, SQUARE, SQUARES, SWIM, corner, tile_at},
    spec::{Feature, JOIN, Liquid, MapSpec, Tile, Water},
};

use std::{
    borrow::Cow,
    collections::HashMap,
    hash::{Hash, Hasher},
};

/// Squares along one side of a chunk.
pub const SIDE: usize = 8;
/// Corners along one side of a tile.
const CORNERS: usize = SQUARES + 1;
/// Water this much deeper than the ground where it ends counts as an open edge.
const OPEN: f64 = 0.25;

/// A water or a river from the spec, with its id.
type Waters<'a> = (&'a str, Cow<'a, Water>);

/// How far from the end of a river another water may begin, in yards, for the
/// river to be meant to reach it, and how far apart their surfaces may be.
const MOUTH: f64 = 50.0;
const STEP: f64 = 3.0;

/// One water feature.
#[derive(Clone)]
pub struct Source {
    pub id: String,
    pub liquid: Liquid,
    /// Square yards it covers.
    pub area: f64,
    /// Square yards of that too deep to stand in.
    pub deep: f64,
    pub deepest: f64,
    /// Lowest and highest surface.
    pub level: [f64; 2],
}

/// The water in one chunk, as its files need it.
pub struct ChunkWater {
    pub liquid: Liquid,
    /// Whether each of 8x8 squares is wet, from the north-west, east first.
    pub wet: [bool; SIDE * SIDE],
    /// Surface at each of 9x9 corners. NaN where no wet square touches.
    pub levels: [f64; (SIDE + 1) * (SIDE + 1)],
}

#[derive(Default)]
pub struct Lakes {
    tiles: Vec<Tile>,
    pub sources: Vec<Source>,
    /// For each square, tile by tile: 1 + the index of its source, or 0.
    squares: Vec<usize>,
    /// Surface at the corners of the squares, tile by tile.
    levels: Vec<f64>,
    /// Things that are allowed but probably not intended.
    pub warnings: Vec<String>,
}

impl Lakes {
    pub fn new(spec: &MapSpec, meshes: &[Mesh]) -> Self {
        let waters = spec.waters();
        // They come first among the waters.
        let is_river = |f: &&Feature| matches!(f, Feature::River(_));
        let rivers = spec.features.values().filter(is_river).count();
        if waters.is_empty() {
            return Self::default();
        }
        let mut lakes = Self {
            tiles: spec.tiles.clone(),
            sources: waters
                .iter()
                .map(|(id, w)| Source {
                    id: id.to_string(),
                    liquid: w.liquid,
                    area: 0.0,
                    deep: 0.0,
                    deepest: 0.0,
                    level: [f64::INFINITY, f64::NEG_INFINITY],
                })
                .collect(),
            squares: vec![0; spec.tiles.len() * SQUARES * SQUARES],
            levels: vec![],
            warnings: vec![],
        };
        for (i, square) in lakes.squares.iter_mut().enumerate() {
            let (tile, row, col) = place(i);
            let mesh = &meshes[tile];
            let [north, west] = corner(spec.tiles[tile]);
            let at = |r: f64, c: f64| [north - r * SQUARE, west - c * SQUARE];
            let (r, c) = (row as f64, col as f64);
            let ground = [
                (at(r, c), mesh.corner(row, col)),
                (at(r, c + 1.0), mesh.corner(row, col + 1)),
                (at(r + 1.0, c), mesh.corner(row + 1, col)),
                (at(r + 1.0, c + 1.0), mesh.corner(row + 1, col + 1)),
                (at(r + 0.5, c + 0.5), mesh.centre(row, col)),
            ];
            let [x, y] = ground[4].0;
            let fills = |w: &Water| {
                ground.iter().any(|([x, y], z)| *z < w.surface(*x, *y))
                    && w.beyond(x, y) < SQUARE / 2.0
            };
            let found = waters.iter().rposition(|(_, w)| fills(w)).map(|last| {
                // A river between its banks may pass above a lake or sea.
                let level = |i: usize| waters[i].1.surface(x, y);
                let above = (0..rivers.min(last)).filter(|i| level(*i) > level(last) + JOIN);
                let above = above.filter(|i| fills(&waters[*i].1));
                above
                    .max_by(|a, b| level(*a).total_cmp(&level(*b)))
                    .unwrap_or(last)
            });
            *square = found.map_or(0, |i| i + 1);
        }
        lakes.keep_one_kind_per_chunk();
        lakes.find_levels(&waters);
        lakes.find_open_edges(meshes);
        lakes.find_cuts(&waters, meshes);
        lakes.measure(meshes);
        lakes
    }

    /// The water of some tiles, given by their numbers.
    pub fn part(&self, tiles: &[usize]) -> Self {
        if self.squares.is_empty() {
            return Self::default();
        }
        fn of<T: Clone>(all: &[T], tiles: &[usize], size: usize) -> Vec<T> {
            let parts = tiles.iter().map(|t| &all[t * size..(t + 1) * size]);
            parts.flatten().cloned().collect()
        }
        Self {
            tiles: tiles.iter().map(|t| self.tiles[*t]).collect(),
            sources: self.sources.clone(),
            squares: of(&self.squares, tiles, SQUARES * SQUARES),
            levels: of(&self.levels, tiles, CORNERS * CORNERS),
            warnings: vec![],
        }
    }

    /// Adds all that decides where water is.
    pub fn hash_into(&self, hash: &mut impl Hasher) {
        self.squares.hash(hash);
        for level in &self.levels {
            level.to_bits().hash(hash);
        }
        for source in &self.sources {
            (source.liquid == Liquid::Lava).hash(hash);
        }
    }

    /// A chunk can hold two liquids, but the server only reads the first, so
    /// the one covering least goes. Ocean and water count as the same, since
    /// water can be at height 0 as well.
    fn keep_one_kind_per_chunk(&mut self) {
        let mut lost = vec![0; self.sources.len()];
        for tile in 0..self.tiles.len() {
            for chunk in 0..256 {
                let squares: Vec<usize> =
                    (0..SIDE * SIDE).map(|i| inside(tile, chunk, i)).collect();
                let burns = |i: usize| self.sources[i - 1].liquid == Liquid::Lava;
                let wet = || squares.iter().map(|s| self.squares[*s]).filter(|s| *s > 0);
                let lava = wet().filter(|s| burns(*s)).count();
                if lava == 0 || lava == wet().count() {
                    continue;
                }
                let keep_lava = 2 * lava > wet().count();
                let mut gone: Vec<usize> = wet().filter(|s| burns(*s) != keep_lava).collect();
                for &square in &squares {
                    if self.squares[square] > 0 && burns(self.squares[square]) != keep_lava {
                        self.squares[square] = 0;
                    }
                }
                gone.sort_unstable();
                gone.dedup();
                for source in gone {
                    lost[source - 1] += 1;
                }
            }
        }
        for (source, chunks) in self.sources.iter().zip(lost) {
            if chunks > 0 {
                self.warnings.push(format!(
                    "{} is left out of {chunks} chunk(s), because a chunk (33 yd) can't hold both \
                     water and lava",
                    source.id
                ));
            }
        }
    }

    /// The square `row` and `col` squares from a tile's north-west corner,
    /// which may be on another tile. None if it is off the map.
    fn square(&self, tile: usize, row: isize, col: isize) -> Option<usize> {
        let side = SQUARES as isize;
        let inside = (0..side).contains(&row) && (0..side).contains(&col);
        let tile = if inside {
            tile
        } else {
            let [east, south] = self.tiles[tile].map(|v| v as isize);
            let other = [east + col.div_euclid(side), south + row.div_euclid(side)];
            self.tiles
                .iter()
                .position(|t| t.map(|v| v as isize) == other)?
        };
        let (row, col) = (row.rem_euclid(side), col.rem_euclid(side));
        Some((tile * SQUARES + row as usize) * SQUARES + col as usize)
    }

    /// Where two waters meet, the later one sets the height of the corners they
    /// share, so the surface has no gaps.
    fn find_levels(&mut self, waters: &[Waters]) {
        self.levels = (0..self.tiles.len() * CORNERS * CORNERS)
            .map(|i| {
                let (tile, row, col) =
                    (i / (CORNERS * CORNERS), i / CORNERS % CORNERS, i % CORNERS);
                let (r, c) = (row as isize, col as isize);
                let around = [(r - 1, c - 1), (r - 1, c), (r, c - 1), (r, c)];
                let source = around
                    .iter()
                    .filter_map(|&(r, c)| self.square(tile, r, c))
                    .map(|s| self.squares[s])
                    .max()
                    .filter(|s| *s > 0);
                let [north, west] = corner(self.tiles[tile]);
                source.map_or(f64::NAN, |s| {
                    let (x, y) = (north - row as f64 * SQUARE, west - col as f64 * SQUARE);
                    waters[s - 1].1.surface(x, y)
                })
            })
            .collect();
    }

    /// Water that ends where the ground is lower than its surface.
    fn find_open_edges(&mut self, meshes: &[Mesh]) {
        // Edges and the place of the deepest one, for each source.
        let mut open = vec![(0, 0.0, [0.0; 2]); self.sources.len()];
        for (i, &source) in self.squares.iter().enumerate() {
            if source == 0 {
                continue;
            }
            let (tile, row, col) = place(i);
            let (r, c) = (row as isize, col as isize);
            // Each neighbour, and the corners shared with it.
            for (next, corners) in [
                ((r - 1, c), [(row, col), (row, col + 1)]),
                ((r + 1, c), [(row + 1, col), (row + 1, col + 1)]),
                ((r, c - 1), [(row, col), (row + 1, col)]),
                ((r, c + 1), [(row, col + 1), (row + 1, col + 1)]),
            ] {
                let next = self.square(tile, next.0, next.1);
                if next.is_none_or(|n| self.squares[n] > 0) {
                    continue;
                }
                let depth = corners
                    .iter()
                    .map(|&(r, c)| self.level(tile, r, c) - meshes[tile].corner(r, c))
                    .fold(0.0, f64::max);
                if depth > OPEN {
                    let found = &mut open[source - 1];
                    found.0 += 1;
                    if depth > found.1 {
                        let [x, y] = corner(self.tiles[tile]);
                        let (r, c) = (row as f64 + 0.5, col as f64 + 0.5);
                        (found.1, found.2) = (depth, [x - r * SQUARE, y - c * SQUARE]);
                    }
                }
            }
        }
        for (source, (edges, depth, [x, y])) in self.sources.iter().zip(open) {
            if edges > 0 {
                self.warnings.push(format!(
                    "{} stops in the open along about {:.0} yd of its edge, where the ground is \
                     lower than its surface. The worst is near {x:.0}, {y:.0}, by {depth:.1} yd. \
                     Widen it, lower it or raise the ground",
                    source.id,
                    f64::from(edges) * SQUARE
                ));
            }
        }
    }

    /// Numbers the bodies of water that hang together, from 1. Gives the number
    /// for each square, 0 if it is dry.
    fn bodies(&self, meshes: &[Mesh]) -> Vec<u32> {
        let mut bodies = vec![0; self.squares.len()];
        let mut last = 0;
        for start in 0..self.squares.len() {
            if self.squares[start] == 0 || bodies[start] > 0 {
                continue;
            }
            last += 1;
            bodies[start] = last;
            let mut open = vec![start];
            while let Some(square) = open.pop() {
                let (tile, row, col) = place(square);
                let (r, c) = (row as isize, col as isize);
                // A film of water over a dam doesn't join what is on its sides.
                let flows = |corners: [(usize, usize); 2]| {
                    let depth = |(r, c)| self.level(tile, r, c) - meshes[tile].corner(r, c);
                    corners.into_iter().any(|c| depth(c) > OPEN)
                };
                for (next, corners) in [
                    ((r - 1, c), [(row, col), (row, col + 1)]),
                    ((r + 1, c), [(row + 1, col), (row + 1, col + 1)]),
                    ((r, c - 1), [(row, col), (row + 1, col)]),
                    ((r, c + 1), [(row, col + 1), (row + 1, col + 1)]),
                ] {
                    if let Some(next) = self.square(tile, next.0, next.1)
                        && self.squares[next] > 0
                        && bodies[next] == 0
                        && flows(corners)
                    {
                        bodies[next] = last;
                        open.push(next);
                    }
                }
            }
        }
        bodies
    }

    /// The square at a point. None if it is off the map.
    fn square_at(&self, x: f64, y: f64) -> Option<usize> {
        let tile = self.tiles.iter().position(|t| Some(*t) == tile_at(x, y))?;
        let [north, west] = corner(self.tiles[tile]);
        let index = |v: f64| ((v / SQUARE) as usize).min(SQUARES - 1);
        Some((tile * SQUARES + index(north - x)) * SQUARES + index(west - y))
    }

    /// Rivers that dry ground cuts in two, or keeps from the lake, sea or river
    /// that they should run into.
    fn find_cuts(&mut self, waters: &[Waters], meshes: &[Mesh]) {
        if waters.iter().all(|(_, w)| w.points.is_none()) {
            return;
        }
        let bodies = self.bodies(meshes);
        // The largest body of each source. A puddle behind a dam isn't the lake.
        let mut sizes = vec![HashMap::<u32, usize>::new(); waters.len()];
        for (source, body) in self.squares.iter().zip(&bodies).filter(|(s, _)| **s > 0) {
            *sizes[source - 1].entry(*body).or_default() += 1;
        }
        let main: Vec<Option<u32>> = sizes
            .iter()
            .map(|s| s.iter().max_by_key(|(b, n)| (**n, **b)).map(|(b, _)| *b))
            .collect();
        let middle = |square: usize| {
            let (tile, row, col) = place(square);
            let [north, west] = corner(self.tiles[tile]);
            let (r, c) = (row as f64 + 0.5, col as f64 + 0.5);
            [north - r * SQUARE, west - c * SQUARE]
        };
        // The highest dry ground on a straight way, and how far it is above `level`.
        let dam = |from: [f64; 2], to: [f64; 2], level: f64| {
            let squares = way(from, to).filter_map(|[x, y]| self.square_at(x, y));
            squares
                .map(|s| {
                    let (tile, row, col) = place(s);
                    (meshes[tile].centre(row, col) - level, middle(s))
                })
                .max_by(|a, b| a.0.total_cmp(&b.0))
        };
        let mut found = vec![];
        for (i, (id, water)) in waters.iter().enumerate() {
            let Some(points) = &water.points else {
                continue;
            };
            let flat = |p: &[f64; 3]| [p[0], p[1]];
            // The wet spots along its course, and the body that each is in.
            let wet: Vec<([f64; 2], u32)> = points
                .windows(2)
                .flat_map(|p| way(flat(&p[0]), flat(&p[1])))
                .filter_map(|at| Some((at, bodies[self.square_at(at[0], at[1])?])))
                .filter(|(_, body)| *body > 0)
                .collect();
            let (Some(first), Some(last)) = (wet.first(), wet.last()) else {
                continue;
            };
            if let Some(cut) = wet.windows(2).find(|w| w[0].1 != w[1].1) {
                let [x, y] = [0, 1].map(|i| (cut[0].0[i] + cut[1].0[i]) / 2.0);
                // Two heights of water that meet like a wall get their own warning.
                if let Some((high, [x, y])) = dam(cut[0].0, cut[1].0, water.surface(x, y))
                    && high > -OPEN
                {
                    found.push(format!(
                        "{id} is cut in two near {x:.0}, {y:.0}, where the ground is {:.1} yd \
                         above its surface. inspect names what raises it there. A road needs a \
                         bridge",
                        high.max(0.0)
                    ));
                }
            }
            for (end, body) in [(&points[0], first.1), (&points[points.len() - 1], last.1)] {
                let [x, y, z] = *end;
                if self.square_at(x, y).is_none() {
                    continue;
                }
                let nearest = (self.squares.iter().zip(&bodies).enumerate())
                    .filter(|(_, (s, b))| **s > 0 && **s != i + 1 && main[**s - 1] == Some(**b))
                    .map(|(square, (s, b))| {
                        let to = middle(square);
                        ((to[0] - x).hypot(to[1] - y), s - 1, *b, to)
                    })
                    .filter(|(distance, other, ..)| {
                        let other = &waters[*other].1;
                        let is_level = (other.surface(x, y) - z).abs() <= STEP;
                        let has_outline = other.area.is_some() || other.points.is_some();
                        *distance <= MOUTH && is_level || has_outline && other.beyond(x, y) <= 0.0
                    })
                    .min_by(|a, b| a.0.total_cmp(&b.0));
                let Some((_, other, _, to)) = nearest.filter(|(_, _, b, _)| *b != body) else {
                    continue;
                };
                let Some((high, [hx, hy])) = dam([x, y], to, z) else {
                    continue;
                };
                found.push(format!(
                    "{id} ends at {x:.0}, {y:.0} without reaching {0}: the ground between them is \
                     up to {1:.1} yd above its surface, near {hx:.0}, {hy:.0}. End its course well \
                     inside {0}, at the height of that surface ({2:.1}), and lower what inspect says \
                     raises the ground there. Banks made from levels do that; those of a river \
                     feature don't",
                    waters[other].0,
                    high.max(0.0),
                    waters[other].1.surface(x, y)
                ));
            }
        }
        self.warnings.extend(found);
    }

    fn measure(&mut self, meshes: &[Mesh]) {
        let mut steepest = vec![(0.0, [0.0; 2]); self.sources.len()];
        for i in 0..self.squares.len() {
            let Some(source) = self.squares[i].checked_sub(1) else {
                continue;
            };
            let (tile, row, col) = place(i);
            let around = [
                (row, col),
                (row, col + 1),
                (row + 1, col),
                (row + 1, col + 1),
            ];
            let levels = around.map(|(r, c)| self.level(tile, r, c));
            let middle = levels.iter().sum::<f64>() / 4.0;
            let depth = middle - meshes[tile].centre(row, col);
            // Diagonally or straight across, the most the surface drops.
            let drop = levels.iter().fold(f64::NEG_INFINITY, |a, b| a.max(*b))
                - levels.iter().fold(f64::INFINITY, |a, b| a.min(*b));
            if drop > steepest[source].0 {
                let [x, y] = corner(self.tiles[tile]);
                let (r, c) = (row as f64 + 0.5, col as f64 + 0.5);
                steepest[source] = (drop, [x - r * SQUARE, y - c * SQUARE]);
            }
            let source = &mut self.sources[source];
            for level in levels {
                source.level = [source.level[0].min(level), source.level[1].max(level)];
            }
            source.deepest = source.deepest.max(depth);
            // Squares at the shore are only partly covered.
            source.area += if depth > 0.0 { SQUARE * SQUARE } else { 0.0 };
            source.deep += if depth > SWIM { SQUARE * SQUARE } else { 0.0 };
        }
        for (source, (drop, [x, y])) in self.sources.iter().zip(steepest) {
            // Steeper than 45 degrees.
            if drop > SQUARE {
                self.warnings.push(format!(
                    "the surface of {} drops {drop:.1} yd within {SQUARE:.0} yd near {x:.0}, \
                     {y:.0}, which looks like a wall of water. If it meets another water there, \
                     bring their heights together or keep them apart",
                    source.id
                ));
            }
        }
        for source in self.sources.iter().filter(|s| s.area == 0.0) {
            self.warnings.push(format!(
                "{} covers nothing, because no ground in its outline is lower than its surface",
                source.id
            ));
        }
    }

    fn level(&self, tile: usize, row: usize, col: usize) -> f64 {
        self.levels[(tile * CORNERS + row) * CORNERS + col]
    }

    /// Height of the surface at a point `south` and `east` yards into a tile,
    /// and whose it is. The ground may still be higher there.
    pub fn surface(&self, tile: usize, south: f64, east: f64) -> Option<(f64, &Source)> {
        if self.sources.is_empty() {
            return None;
        }
        let (s, e) = (south / SQUARE, east / SQUARE);
        let row = (s as usize).min(SQUARES - 1);
        let col = (e as usize).min(SQUARES - 1);
        let source = self.squares[(tile * SQUARES + row) * SQUARES + col].checked_sub(1)?;
        let (down, right) = (s - row as f64, e - col as f64);
        let side = |r: usize| {
            self.level(tile, r, col) * (1.0 - right) + self.level(tile, r, col + 1) * right
        };
        let level = side(row) * (1.0 - down) + side(row + 1) * down;
        Some((level, &self.sources[source]))
    }

    /// The water in one of a tile's chunks. None if it is dry.
    pub fn chunk(&self, tile: Tile, chunk: usize) -> Option<ChunkWater> {
        let tile = self.tiles.iter().position(|t| *t == tile)?;
        let sources: [usize; SIDE * SIDE] =
            std::array::from_fn(|i| self.squares[inside(tile, chunk, i)]);
        let mut liquid = None;
        for source in sources.iter().filter_map(|s| s.checked_sub(1)) {
            let kind = self.sources[source].liquid;
            liquid = match liquid {
                None => Some(kind),
                Some(same) if same == kind => liquid,
                // Only water can hold the heights of both.
                Some(_) => Some(Liquid::Water),
            };
        }
        let (row, col) = (chunk / 16 * SIDE, chunk % 16 * SIDE);
        Some(ChunkWater {
            liquid: liquid?,
            wet: sources.map(|s| s > 0),
            levels: std::array::from_fn(|i| {
                self.level(tile, row + i / (SIDE + 1), col + i % (SIDE + 1))
            }),
        })
    }
}

/// Points at most half a square apart on a straight line, its ends included.
fn way(from: [f64; 2], to: [f64; 2]) -> impl Iterator<Item = [f64; 2]> {
    let length = (to[0] - from[0]).hypot(to[1] - from[1]);
    let steps = (length / SQUARE * 2.0).ceil().max(1.0) as usize;
    (0..=steps).map(move |i| {
        let t = i as f64 / steps as f64;
        [0, 1].map(|axis| from[axis] + t * (to[axis] - from[axis]))
    })
}

/// Tile, row and column of a square.
fn place(square: usize) -> (usize, usize, usize) {
    (
        square / (SQUARES * SQUARES),
        square / SQUARES % SQUARES,
        square % SQUARES,
    )
}

/// The `i`th square of a chunk.
fn inside(tile: usize, chunk: usize, i: usize) -> usize {
    let (row, col) = (chunk / 16 * SIDE + i / SIDE, chunk % 16 * SIDE + i % SIDE);
    (tile * SQUARES + row) * SQUARES + col
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ground::Ground;
    use serde_json::{Value, json};

    fn ground(features: Value) -> Ground {
        let mut spec: MapSpec = serde_json::from_value(json!({
            "id": 900, "name": "Test", "tiles": [[31, 32], [32, 32]],
            "base_texture": "tileset/a.blp"
        }))
        .unwrap();
        for f in features.as_array().unwrap() {
            spec.add(serde_json::from_value(f.clone()).unwrap());
        }
        spec.validate().unwrap();
        Ground::new(&spec)
    }

    #[test]
    fn a_river_runs_downhill_between_its_banks() {
        let course = [[-50, 300, 40], [-300, 0, 30], [-450, -300, 10]];
        let bed = course.map(|[x, y, z]| [x, y, z - 4]);
        let g = ground(json!([
            {"kind": "level", "points": course, "width": 80, "edge": 60},
            {"kind": "level", "points": bed, "width": 10, "edge": 15},
            {"kind": "water", "points": course.map(|[x, y, z]| [x, y, z - 1]), "width": 50}
        ]));
        assert!(g.water.warnings.is_empty(), "{:?}", g.water.warnings);
        let river = &g.water.sources[0];
        assert!((river.deepest - 3.0).abs() < 0.3, "{}", river.deepest);
        assert!(river.level[0] < 10.0 && river.level[1] > 38.0);
        for [x, y, z] in course {
            let (x, y) = (f64::from(x), f64::from(y));
            let surface = g.height(x, y).unwrap() + g.depth(x, y).unwrap().0;
            assert!((surface - f64::from(z - 1)).abs() < 0.3);
        }
    }

    /// Two lakes 300 yards apart, and something between them.
    fn lakes(between: Value) -> Ground {
        let lake = |y: i32| {
            [
                json!({"kind": "hill", "at": [-260, y], "height": -13, "radius": 80}),
                json!({"kind": "water", "height": -2, "area":
                    [[-170, y - 90], [-170, y + 90], [-350, y + 90], [-350, y - 90]]}),
            ]
        };
        let mut all = [lake(200), lake(-100)].concat();
        all.extend(between.as_array().unwrap().clone());
        ground(json!(all))
    }

    #[test]
    fn a_river_opens_into_lakes() {
        let river = json!({"kind": "river", "points": [[-260, 180, -2], [-260, -80, -2]],
            "width": 20});
        let g = lakes(json!([river]));
        assert!(g.water.warnings.is_empty(), "{:?}", g.water.warnings);
        // Deep enough to swim all the way, and dry on both banks.
        for y in -80..180 {
            let depth = g.depth(-260.0, f64::from(y)).unwrap().0;
            assert!(depth > SWIM, "{depth} at {y}");
        }
        assert!(g.depth(-245.0, 50.0).is_none() && g.depth(-275.0, 50.0).is_none());
        // No bank stands in the lake, beside the river or beyond its end.
        for [x, y] in [
            [-245, 180],
            [-275, 180],
            [-260, 195],
            [-245, -80],
            [-260, -95],
        ] {
            let (x, y) = (f64::from(x), f64::from(y));
            let without = lakes(json!([])).height(x, y).unwrap();
            assert!(
                g.height(x, y).unwrap() <= without + 1e-9,
                "a bank at {x}, {y}"
            );
        }
    }

    #[test]
    fn a_river_has_banks_where_the_ground_is_low() {
        // Over a hollow and through a hill, and down to a sea.
        let g = ground(json!([
            {"kind": "level", "points": [[-266, 500, 5], [-266, -100, 5]], "width": 900, "edge": 0},
            {"kind": "level", "points": [[-266, -500, -20], [-266, -300, -20]], "width": 900,
                "edge": 150},
            {"kind": "hill", "at": [-266, 300], "height": -9, "radius": 60},
            {"kind": "hill", "at": [-266, 100], "height": 25, "radius": 60},
            {"kind": "water", "liquid": "ocean"},
            {"kind": "river", "points": [[-266, 450, 6], [-266, 0, 3], [-266, -250, 0]],
                "width": 24, "edge": 30}
        ]));
        assert!(g.water.warnings.is_empty(), "{:?}", g.water.warnings);
        let sources: Vec<_> = g.water.sources.iter().map(|s| (&*s.id, s.liquid)).collect();
        assert_eq!(
            sources,
            [("river-6", Liquid::Water), ("water-5", Liquid::Ocean)]
        );
        for y in [300.0, 100.0] {
            assert!((g.depth(-266.0, y).unwrap().0 - 3.0).abs() < 0.3);
        }
    }

    #[test]
    fn a_river_on_a_dam_stays_between_its_banks() {
        // 30 yards above the ground beside it, and at an angle to the squares.
        for edge in [0, 10, 40] {
            let g = ground(json!([{"kind": "river", "width": 14, "edge": edge,
                "points": [[-60, 400, 32], [-300, 100, 30], [-480, -400, 28]]}]));
            assert!(
                g.water.warnings.is_empty(),
                "{edge}: {:?}",
                g.water.warnings
            );
            let river = &g.water.sources[0];
            assert!(river.area < 1.3 * 14.0 * 930.0, "{edge}: {}", river.area);
        }
    }

    #[test]
    fn a_river_that_is_cut_off_is_reported() {
        let said = |between: Value| lakes(between).water.warnings;
        let course = |z: i32| [[-260, 180, z], [-260, -80, z]];
        // Made by hand, with banks that reach into the lakes.
        let warnings = said(json!([
            {"kind": "level", "points": course(0), "width": 50, "edge": 30},
            {"kind": "level", "points": course(-5), "width": 6, "edge": 9},
            {"kind": "water", "points": course(-2), "width": 34}
        ]));
        let [first, last] = &warnings[..] else {
            panic!("{warnings:?}")
        };
        assert!(
            first.starts_with(
                "water-7 ends at -260, 180 without reaching water-2: the ground \
                               between them is up to 2.0 yd above its surface"
            ),
            "{first}"
        );
        assert!(
            last.contains("-260, -80 without reaching water-4"),
            "{last}"
        );

        // Too short, and with a road across it.
        let river = |from: i32| json!({"kind": "river", "points": [[-260, from, -2], [-260, -80, -2]], "width": 20});
        let warnings = said(json!([river(100)]));
        assert!(
            warnings.len() == 1 && warnings[0].contains("without reaching water-2"),
            "{warnings:?}"
        );
        let warnings = said(json!([river(180),
            {"kind": "level", "points": [[-200, 50, 1], [-320, 50, 1]], "width": 8, "edge": 8}]));
        assert!(
            warnings.len() == 1
                && warnings[0].starts_with("river-5 is cut in two near -2")
                && warnings[0].contains("the ground is 3.0 yd above"),
            "{warnings:?}"
        );
        // A spring far from any lake is fine.
        assert!(
            said(
                json!([{"kind": "river", "points": [[-60, 50, 3], [-260, 50, -2],
            [-260, -80, -2]], "width": 12}])
            )
            .is_empty()
        );
    }

    #[test]
    fn rivers_meet() {
        let points = [[-100, 50, -1], [-260, 50, -2]];
        let g = lakes(json!([
            {"kind": "river", "points": [[-260, 180, -2], [-260, -80, -2]], "width": 24},
            {"kind": "river", "points": points, "width": 16}
        ]));
        assert!(g.water.warnings.is_empty(), "{:?}", g.water.warnings);
        for x in -260..-100 {
            assert!(g.depth(f64::from(x), 50.0).unwrap().0 > 1.5, "dry at {x}");
        }
    }

    #[test]
    fn water_in_the_open_is_reported() {
        let g = ground(json!([{"kind": "water", "height": 3,
            "area": [[-200, 100], [-200, 200], [-300, 200], [-300, 100]]}]));
        let [warning] = &g.water.warnings[..] else {
            panic!("{:?}", g.water.warnings)
        };
        assert!(
            warning.starts_with("water-1 stops in the open along about 4"),
            "{warning}"
        );
        let dry = ground(json!([{"kind": "water", "height": -3}]));
        assert!(dry.water.warnings[0].contains("covers nothing"));
        assert!(dry.water.chunk([31, 32], 0).is_none());
    }

    #[test]
    fn chunks_hold_one_kind_and_agree_on_their_edges() {
        // Two halves of a flooded map that meet inside chunks.
        let g = |liquid: &str, height: i32| {
            ground(json!([
                {"kind": "water", "liquid": "ocean"},
                {"kind": "hill", "at": [-266, 0], "height": -30, "radius": 9000},
                {"kind": "water", "liquid": liquid, "height": height,
                    "area": [[0, 260], [0, 90], [-600, 90], [-600, 260]]}
            ]))
        };
        let sea = g("water", 2);
        let kinds: Vec<_> = (0..16)
            .map(|i| sea.water.chunk([31, 32], i).unwrap().liquid)
            .collect();
        assert_eq!(
            (kinds[0], kinds[10], kinds[15]),
            (Liquid::Ocean, Liquid::Water, Liquid::Ocean)
        );
        for i in 0..15 {
            let [a, b] = [i, i + 1].map(|i| sea.water.chunk([31, 32], i).unwrap());
            for row in 0..9 {
                assert_eq!(a.levels[row * 9 + 8], b.levels[row * 9]);
            }
        }
        for i in 0..256 {
            let c = sea.water.chunk([31, 32], i).unwrap();
            let sea_level = c.levels.iter().all(|l| *l == 0.0);
            assert!(c.liquid != Liquid::Ocean || sea_level);
        }
        let warns = |g: &Ground| g.water.warnings.iter().any(|w| w.contains("wall of water"));
        assert!(!warns(&sea) && warns(&g("water", 9)));
        let burning = g("lava", 2);
        assert!(
            burning
                .water
                .warnings
                .iter()
                .any(|w| w.contains("both water and lava"))
        );
        for i in 0..256 {
            burning.water.chunk([31, 32], i);
        }
    }
}
