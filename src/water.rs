//! Where the water is. Worked out once for the whole map, so that the files,
//! the queries and the scatters can't disagree.
//!
//! The game keeps water in the same squares as the ground, each wet or dry,
//! with a height at every corner.

use crate::{
    ground::{Mesh, SQUARE, SQUARES, SWIM, corner},
    spec::{Feature, Liquid, MapSpec, Tile, Water},
    terrain::{along, beyond},
};

use std::hash::{Hash, Hasher};

/// Squares along one side of a chunk.
pub const SIDE: usize = 8;
/// Corners along one side of a tile.
const CORNERS: usize = SQUARES + 1;
/// Water this much deeper than the ground where it ends counts as an open edge.
const OPEN: f64 = 0.25;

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

impl Water {
    /// Height of the surface at a point, as if it reached everywhere.
    fn surface(&self, x: f64, y: f64) -> f64 {
        match &self.points {
            Some(points) => along(points, x, y).1,
            None => self.height.unwrap_or(0.0),
        }
    }

    /// Whether its outline reaches into the square around a point.
    fn covers(&self, x: f64, y: f64) -> bool {
        let distance = match &self.points {
            Some(points) => along(points, x, y).0 - self.width / 2.0,
            None => beyond(&self.area, &None, 0.0, x, y),
        };
        distance < SQUARE / 2.0
    }
}

impl Lakes {
    pub fn new(spec: &MapSpec, meshes: &[Mesh]) -> Self {
        let waters: Vec<(&String, &Water)> = spec
            .features
            .iter()
            .filter_map(|(id, f)| match f {
                Feature::Water(w) => Some((id, w)),
                _ => None,
            })
            .collect();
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
            let found = waters.iter().rposition(|(_, w)| {
                ground.iter().any(|([x, y], z)| *z < w.surface(*x, *y)) && w.covers(x, y)
            });
            *square = found.map_or(0, |i| i + 1);
        }
        lakes.keep_one_kind_per_chunk();
        lakes.find_levels(&waters);
        lakes.find_open_edges(meshes);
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
    fn find_levels(&mut self, waters: &[(&String, &Water)]) {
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
