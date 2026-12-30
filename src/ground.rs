//! The ground as the game sees it: the triangles in the map files, and where a
//! player can walk on them.

use crate::{
    model::Placed,
    spec::{Liquid, MapSpec, TILE, Tile},
    terrain::Terrain,
    water::{Lakes, Source},
};
use std::{
    cmp::Reverse,
    collections::{BinaryHeap, HashMap, HashSet},
    thread,
};

/// Squares of four triangles along one side of a tile.
pub const SQUARES: usize = 128;
pub const SQUARE: f64 = TILE / SQUARES as f64;
/// Walking cells along one side of a square.
const FINE: usize = 4;
const SIDE: usize = SQUARES * FINE;
/// Size of a walking cell, about a yard.
pub const CELL: f64 = TILE / SIDE as f64;
/// Steepest slope a player can walk up, in degrees. Confirmed in the client.
pub const WALKABLE: f64 = 50.0;
/// Water deeper than this is swum in, not walked through: three quarters of a
/// player's height, as in AzerothCore.
pub const SWIM: f64 = 0.75 * 2.03128;
/// Normal speeds, in yards per second.
pub const RUN_SPEED: f64 = 7.0;
pub const SWIM_SPEED: f64 = 4.722;
/// Solid parts between these heights above the ground block a player.
const KNEE: f64 = 0.5;
pub const HEAD: f64 = 2.0;
/// Cells this close to something solid are blocked. Wide enough that a thin
/// wall leaves no gap between cells.
const CLEARANCE: f64 = 0.75;

/// How far the ground may be off before a building doesn't fit on it, in yards.
const MISFIT: f64 = 0.5;
/// How deep below the ground a floor must be to count as a cellar or cave.
const CELLAR: f64 = 2.5;

/// Grass grows through floors that are less than this above the ground, in
/// yards. Of the client's 365 kinds of grass, 99% are less high.
const GRASS: f64 = 2.0;

/// Square yards below which an area isn't worth reporting.
pub const SMALL: f64 = 100.0;

/// World `[x, y]` of a tile's north-west corner.
pub fn corner(tile: Tile) -> [f64; 2] {
    [
        (32.0 - tile[1] as f64) * TILE,
        (32.0 - tile[0] as f64) * TILE,
    ]
}

/// The square that a cell is in. Squares are numbered like cells.
fn square_of(cell: usize) -> usize {
    let (row, col) = (cell / SIDE, cell % SIDE);
    row / FINE * SQUARES + col / FINE
}

/// The tile that holds a point.
pub fn tile_at(x: f64, y: f64) -> Option<Tile> {
    let (east, south) = (32.0 - y / TILE, 32.0 - x / TILE);
    let inside = |v: f64| (0.0..64.0).contains(&v);
    (inside(east) && inside(south)).then_some([east as usize, south as usize])
}

/// Heights at the corners and centres of every square of one tile.
pub struct Mesh {
    corners: Vec<f64>,
    centres: Vec<f64>,
}

#[derive(Clone, Copy, PartialEq)]
enum Cell {
    Free,
    /// Water too deep to stand in.
    Swim,
    Steep,
    Solid,
    /// Indoors, which isn't worked out yet.
    Inside,
    Lava,
}

/// A connected area a player can walk and swim around in.
pub struct Region {
    pub square_yards: f64,
    /// How much of that is water to swim in.
    pub swimming: f64,
    /// A spot well inside it, on foot if there is one.
    pub inside: [f64; 2],
}

pub struct Ground {
    tiles: Vec<Tile>,
    meshes: Vec<Mesh>,
    pub water: Lakes,
    cells: Vec<Cell>,
    /// 1 for the largest region, 0 for blocked cells.
    regions_at: Vec<u32>,
    pub regions: Vec<Region>,
    /// Index of the object that blocks a cell.
    blockers: HashMap<usize, usize>,
    /// Index of the building over a cell, or within a yard of it.
    buildings_at: HashMap<usize, usize>,
    /// Squares with a building's floor near the ground, numbered like the cells.
    floored: HashSet<usize>,
    sites: Vec<Site>,
}

/// Where a building meets the ground.
struct Site {
    /// Its index among the objects.
    object: usize,
    /// Cells where it is in a player's way.
    solid: Vec<usize>,
    /// Cells with a floor near the ground and something overhead.
    inside: Vec<usize>,
    /// Cells with any of it above the ground.
    outline: Vec<usize>,
    /// Squares with a floor near the ground.
    floored: HashSet<usize>,
    warnings: Vec<String>,
}

/// A level part of a building above or below the middle of a cell.
struct Surface {
    cell: usize,
    z: f64,
    /// Whether players can stand on it.
    floor: bool,
}

pub struct Route {
    /// Corners of the path, start and end included.
    pub points: Vec<[f64; 2]>,
    pub yards: f64,
    /// How much of that is swum.
    pub swum: f64,
    /// Stretches that can't be crossed. Empty if the route works.
    pub blocked: Vec<Barrier>,
}

/// Where the shortest way through is blocked.
pub struct Barrier {
    pub from: [f64; 2],
    pub to: [f64; 2],
    pub steepest: f64,
    /// Indices of objects in the way.
    pub objects: Vec<usize>,
    /// Ids of lava in the way, and of water if swimming isn't allowed.
    pub water: Vec<String>,
}

impl Ground {
    pub fn new(spec: &MapSpec) -> Self {
        let terrain = Terrain::new(spec);
        let meshes: Vec<Mesh> = spec.tiles.iter().map(|&t| Mesh::new(&terrain, t)).collect();
        Self {
            tiles: spec.tiles.clone(),
            water: Lakes::new(spec, &meshes),
            meshes,
            cells: vec![],
            regions_at: vec![],
            regions: vec![],
            blockers: HashMap::new(),
            buildings_at: HashMap::new(),
            floored: HashSet::new(),
            sites: vec![],
        }
    }

    /// Works out where the buildings among the objects meet the ground, so that
    /// `building_near` knows them. `usual` has the height above the ground at
    /// which each was meant to stand. Returns warnings where one doesn't fit.
    pub fn settle(&mut self, objects: &[Placed], usual: &[f64]) -> Vec<String> {
        let this = &*self;
        let buildings: Vec<_> = objects
            .iter()
            .enumerate()
            .filter(|(_, o)| o.building.is_some())
            .collect();
        let workers = thread::available_parallelism().map_or(1, |n| n.get().min(8));
        let part = buildings.len().div_ceil(workers).max(1);
        self.sites = thread::scope(|scope| {
            let site = |(i, o): &(usize, &Placed)| this.site(*i, o, o.at[2] - usual[*i]);
            let work: Vec<_> = buildings
                .chunks(part)
                .map(|some| scope.spawn(move || some.iter().map(site).collect::<Vec<_>>()))
                .collect();
            work.into_iter()
                .flat_map(|w| w.join().expect("placing a building panicked"))
                .collect()
        });
        for site in &self.sites {
            let cells = site.outline.iter().map(|cell| (*cell, site.object));
            self.buildings_at.extend(cells);
            self.floored.extend(&site.floored);
        }
        let warnings = self.sites.iter().flat_map(|s| s.warnings.clone());
        warnings.collect()
    }

    /// The building with a part above the ground within some yards of a point.
    pub fn building_near(&self, x: f64, y: f64, yards: f64) -> Option<usize> {
        if self.buildings_at.is_empty() {
            return None;
        }
        // The outline is already this much too wide.
        let reach = (yards - CLEARANCE).max(0.0);
        let steps = (reach / CELL).ceil() as i32;
        (-steps..=steps).find_map(|i| {
            (-steps..=steps).find_map(|j| {
                let (dx, dy) = (f64::from(i) * CELL, f64::from(j) * CELL);
                let near = dx.hypot(dy) <= reach;
                let cell = near.then(|| self.cell_at(x + dx, y + dy)).flatten()?;
                self.buildings_at.get(&cell).copied()
            })
        })
    }

    /// Whether a point is in a square with a building's floor near the ground: up
    /// to `GRASS` above it, or so little below it that nobody is warned. No grass
    /// grows there, because it would show inside.
    pub fn is_floored(&self, x: f64, y: f64) -> bool {
        self.cell_at(x, y)
            .is_some_and(|cell| self.floored.contains(&square_of(cell)))
    }

    /// `plane` is the height of the ground that the building was made for.
    fn site(&self, index: usize, object: &Placed, plane: f64) -> Site {
        let (mut solid, mut outline) = (vec![], vec![]);
        let mut surfaces: Vec<Surface> = vec![];
        // How far down its walls go at each cell. Floors don't count, because the
        // walls around them hide what is below.
        let mut lowest: HashMap<usize, f64> = HashMap::new();
        for triangle in object.solid() {
            let [a, b, c] = triangle;
            let (u, v) = (
                [0, 1, 2].map(|i| b[i] - a[i]),
                [0, 1, 2].map(|i| c[i] - a[i]),
            );
            let normal = [
                u[1] * v[2] - u[2] * v[1],
                u[2] * v[0] - u[0] * v[2],
                u[0] * v[1] - u[1] * v[0],
            ];
            let steepness = normal[0]
                .hypot(normal[1])
                .atan2(normal[2].abs())
                .to_degrees();
            let bottom = a[2].min(b[2]).min(c[2]);
            self.block(triangle, &mut solid);
            self.each_cell_near(&triangle, |cell, at, distance| {
                let ground = self.height(at[0], at[1]).expect("cells lie on tiles");
                let above = clip(&triangle, ground, 1.0);
                if distance_to_shape(&above, at) <= CLEARANCE {
                    outline.push(cell);
                }
                let mut low = bottom;
                if distance == 0.0 && normal[2].abs() > 1e-9 {
                    let across = normal[0] * (at[0] - a[0]) + normal[1] * (at[1] - a[1]);
                    low = a[2] - across / normal[2];
                    let floor = steepness < WALKABLE && normal[2] > 0.0;
                    surfaces.push(Surface {
                        cell,
                        z: low,
                        floor,
                    });
                }
                if steepness >= WALKABLE {
                    let lowest = lowest.entry(cell).or_insert(low);
                    *lowest = lowest.min(low);
                }
            });
        }
        for cells in [&mut solid, &mut outline] {
            cells.sort_unstable();
            cells.dedup();
        }
        surfaces.sort_unstable_by(|a, b| a.cell.cmp(&b.cell).then(a.z.total_cmp(&b.z)));

        let mut inside = vec![];
        let mut floored = HashSet::new();
        // Where the ground comes through a floor that should be above it.
        let mut through: Vec<(f64, usize)> = vec![];
        let (mut deepest, mut deep) = (0.0f64, 0);
        for all in surfaces.chunk_by(|a, b| a.cell == b.cell) {
            let cell = all[0].cell;
            let ground = self.height_of(cell);
            let top = all[all.len() - 1].z;
            let near = |s: &&Surface| s.floor && (-KNEE..=HEAD).contains(&(s.z - ground));
            if top > ground + HEAD && all.iter().any(|s| near(&s)) {
                inside.push(cell);
            }
            let low = |s: &Surface| s.floor && (-MISFIT..GRASS).contains(&(s.z - ground));
            if all.iter().any(low) {
                floored.insert(square_of(cell));
            }
            for (i, s) in all.iter().enumerate().filter(|(_, s)| s.floor) {
                let room = all[i + 1..].iter().find(|o| o.z > s.z + 0.1);
                // A floor has room to stand under a ceiling. Without that check,
                // the foundation would count.
                if room.is_none_or(|o| o.z < s.z + HEAD) {
                    continue;
                }
                if s.z > plane - MISFIT && ground > s.z + MISFIT {
                    through.push((ground - s.z, cell));
                } else if s.z < plane - CELLAR && s.z < ground - HEAD {
                    deepest = deepest.max(ground - s.z);
                    deep += 1;
                }
            }
        }
        // Walls that would reach the ground if it were as it should be.
        let feet: Vec<(usize, f64)> = lowest
            .into_iter()
            .filter(|(_, low)| *low <= plane + 0.3)
            .collect();
        let hanging: Vec<(f64, usize)> = feet
            .iter()
            .map(|(cell, low)| (low - self.height_of(*cell), *cell))
            .filter(|(gap, _)| *gap > MISFIT)
            .collect();

        let id = &object.id;
        let mut warnings = vec![];
        let worst = |all: &[(f64, usize)]| {
            let worst = all.iter().max_by(|a, b| a.0.total_cmp(&b.0));
            // A few cells are a matter of rounding.
            let (by, cell) = worst.filter(|_| all.len() > 4)?;
            let [x, y] = self.position(*cell);
            Some(format!("{by:.1} yd at {x:.0}, {y:.0}"))
        };
        let misfits = [
            worst(&hanging).map(|w| format!("hangs above the ground by up to {w}")),
            worst(&through).map(|w| format!("has ground coming through its floor by up to {w}")),
        ];
        let misfits: Vec<String> = misfits.into_iter().flatten().collect();
        if !misfits.is_empty() && !feet.is_empty() {
            let spots = feet.iter().map(|(cell, _)| self.position(*cell));
            let (mut lo, mut hi) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
            for p in spots.clone() {
                lo = [lo[0].min(p[0]), lo[1].min(p[1])];
                hi = [hi[0].max(p[0]), hi[1].max(p[1])];
            }
            let middle = [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0];
            let reach = spots.fold(0.0, |r: f64, p| r.max(flat_distance(p, middle)));
            warnings.push(format!(
                "{id} {}; a level with points [[{:.1}, {:.1}, {:.1}]] and width {:.0} would fit it",
                misfits.join(" and "),
                middle[0],
                middle[1],
                self.height(object.at[0], object.at[1]).unwrap_or(plane),
                (2.0 * reach + 2.0).ceil()
            ));
        }
        if f64::from(deep) * CELL * CELL > 10.0 {
            warnings.push(format!(
                "{id} has rooms up to {deepest:.0} yd below the ground, which players can't get \
                 into: holes in the ground aren't supported yet"
            ));
        }
        Site {
            object: index,
            solid,
            inside,
            outline,
            floored,
            warnings,
        }
    }

    /// Works out where players can walk around the objects, and the separate
    /// regions. Until then, only heights, slopes and water are known, which is what
    /// placing the objects takes.
    pub fn finish(&mut self, objects: &[Placed]) {
        let any_lava = self.water.sources.iter().any(|s| s.liquid == Liquid::Lava);
        self.cells = (0..self.tiles.len() * SIDE * SIDE)
            .map(|i| {
                let [x, y] = self.position(i);
                let slope = self.slope(x, y).expect("cells lie on tiles");
                match self.depth(x, y) {
                    _ if any_lava && self.lava_touches(x, y) => Cell::Lava,
                    Some((depth, _)) if depth > SWIM => Cell::Swim,
                    _ if slope.0 < WALKABLE => Cell::Free,
                    _ => Cell::Steep,
                }
            })
            .collect();
        let workers = thread::available_parallelism().map_or(1, |n| n.get().min(8));
        let part = objects.len().div_ceil(workers).max(1);
        let this = &*self;
        let blocked: Vec<Vec<Vec<usize>>> = thread::scope(|scope| {
            let work: Vec<_> = objects
                .chunks(part)
                .map(|some| scope.spawn(|| some.iter().map(|o| this.blocked_by(o)).collect()))
                .collect();
            work.into_iter()
                .map(|w| w.join().expect("finding blocked cells panicked"))
                .collect()
        });
        for (object, cells) in blocked.into_iter().flatten().enumerate() {
            for cell in cells {
                self.cells[cell] = Cell::Solid;
                self.blockers.insert(cell, object);
            }
        }
        for site in std::mem::take(&mut self.sites) {
            let solid = site.solid.iter().map(|cell| (*cell, Cell::Solid));
            let inside = site.inside.iter().map(|cell| (*cell, Cell::Inside));
            for (cell, kind) in inside.chain(solid) {
                self.cells[cell] = kind;
                self.blockers.insert(cell, site.object);
            }
        }
        self.find_regions();
    }

    /// The cells where an object is in a player's way. Buildings have a site.
    fn blocked_by(&self, object: &Placed) -> Vec<usize> {
        let mut cells = vec![];
        if object.building.is_some() {
            return cells;
        }
        for triangle in object.solid() {
            self.block(triangle, &mut cells);
        }
        cells.sort_unstable();
        cells.dedup();
        cells
    }

    /// Calls `visit` with every cell whose middle is within `CLEARANCE` of a
    /// triangle seen from above, that middle, and how far away it is.
    fn each_cell_near(
        &self,
        triangle: &[[f64; 3]; 3],
        mut visit: impl FnMut(usize, [f64; 2], f64),
    ) {
        let range = |axis: usize| {
            let values = triangle.map(|p| p[axis]);
            (
                values.into_iter().fold(f64::INFINITY, f64::min) - CLEARANCE,
                values.into_iter().fold(f64::NEG_INFINITY, f64::max) + CLEARANCE,
            )
        };
        let ((x0, x1), (y0, y1)) = (range(0), range(1));
        // One step more than needed, so the far edge is covered.
        for i in 0..=((x1 - x0) / CELL) as usize + 1 {
            for j in 0..=((y1 - y0) / CELL) as usize + 1 {
                let Some(cell) = self.cell_at(x0 + i as f64 * CELL, y0 + j as f64 * CELL) else {
                    continue;
                };
                let at = self.position(cell);
                let distance = distance_to_shape(triangle, at);
                if distance <= CLEARANCE {
                    visit(cell, at, distance);
                }
            }
        }
    }

    fn block(&self, triangle: [[f64; 3]; 3], cells: &mut Vec<usize>) {
        self.each_cell_near(&triangle, |cell, at, _| {
            let ground = self.height(at[0], at[1]).expect("cells lie on tiles");
            // Where a player's feet are, standing or swimming here.
            let depth = self.depth(at[0], at[1]).map_or(0.0, |d| d.0);
            let feet = ground + (depth - SWIM).max(0.0);
            // Only the part the body would hit.
            let above_knee = clip(&triangle, feet + KNEE, 1.0);
            let part = clip(&above_knee, feet + HEAD, -1.0);
            if distance_to_shape(&part, at) <= CLEARANCE {
                cells.push(cell);
            }
        });
    }

    fn find_regions(&mut self) {
        let mut seen = vec![false; self.cells.len()];
        let mut found: Vec<Vec<usize>> = vec![];
        for start in 0..self.cells.len() {
            if !self.passable(start, true) || seen[start] {
                continue;
            }
            seen[start] = true;
            let mut members = vec![start];
            let mut next = 0;
            while next < members.len() {
                for (cell, diagonal) in self.neighbours(members[next]) {
                    if !diagonal && self.passable(cell, true) && !seen[cell] {
                        seen[cell] = true;
                        members.push(cell);
                    }
                }
                next += 1;
            }
            // The hollow inside of a trunk or a rock is not a place to walk.
            let small = (members.len() as f64) * CELL * CELL < SMALL;
            if let Some((object, alone)) = self.enclosing(&members)
                && (small || alone)
            {
                for cell in members {
                    self.cells[cell] = Cell::Solid;
                    self.blockers.insert(cell, object);
                }
                continue;
            }
            found.push(members);
        }
        found.sort_by_key(|m| Reverse(m.len()));
        self.regions_at = vec![0; self.cells.len()];
        self.regions = Vec::with_capacity(found.len());
        for (i, members) in found.iter().enumerate() {
            for &cell in members {
                self.regions_at[cell] = i as u32 + 1;
            }
        }
        for members in &found {
            // The member closest to the average position.
            let mut sum = [0.0; 2];
            for &cell in members {
                let p = self.position(cell);
                sum = [sum[0] + p[0], sum[1] + p[1]];
            }
            let middle = sum.map(|v| v / members.len() as f64);
            // Any spot on foot is better than any in the water.
            let distance = |c: &usize| {
                let swim = if self.cells[*c] == Cell::Swim {
                    1e6
                } else {
                    0.0
                };
                flat_distance(self.position(*c), middle) + swim
            };
            let swim = members.iter().filter(|c| self.cells[**c] == Cell::Swim);
            let inside = members
                .iter()
                .min_by(|a, b| distance(a).total_cmp(&distance(b)))
                .expect("a region has cells");
            self.regions.push(Region {
                square_yards: members.len() as f64 * CELL * CELL,
                swimming: swim.count() as f64 * CELL * CELL,
                inside: self.position(*inside),
            });
        }
    }

    /// The object that shuts an area in, if nothing but solid parts surrounds
    /// it, and whether it does so alone.
    fn enclosing(&self, members: &[usize]) -> Option<(usize, bool)> {
        let mut found = None;
        for &member in members {
            let around: Vec<usize> = self.neighbours(member).map(|(cell, _)| cell).collect();
            // Fewer than eight means the edge of the map.
            let open = |c: &usize| matches!(self.cells[*c], Cell::Steep | Cell::Lava);
            if around.len() < 8 || around.iter().any(open) {
                return None;
            }
            for object in around.iter().filter_map(|c| self.blockers.get(c)) {
                let (first, alone) = found.unwrap_or((*object, true));
                found = Some((first, alone && first == *object));
            }
        }
        found
    }

    /// Cells are numbered tile by tile, each from its north-west corner, east first.
    fn position(&self, cell: usize) -> [f64; 2] {
        let [x, y] = corner(self.tiles[cell / (SIDE * SIDE)]);
        let (row, col) = (cell % (SIDE * SIDE) / SIDE, cell % SIDE);
        [x - (row as f64 + 0.5) * CELL, y - (col as f64 + 0.5) * CELL]
    }

    /// Height of the ground in the middle of a cell.
    fn height_of(&self, cell: usize) -> f64 {
        let [x, y] = self.position(cell);
        self.height(x, y).expect("cells lie on tiles")
    }

    fn cell_at(&self, x: f64, y: f64) -> Option<usize> {
        let (index, south, east) = self.locate(x, y)?;
        let step = |v: f64| ((v / CELL) as usize).min(SIDE - 1);
        Some((index * SIDE + step(south)) * SIDE + step(east))
    }

    /// Index of the tile holding a point, and yards south and east within it.
    fn locate(&self, x: f64, y: f64) -> Option<(usize, f64, f64)> {
        let tile = tile_at(x, y)?;
        let index = self.tiles.iter().position(|t| *t == tile)?;
        let [north, west] = corner(tile);
        Some((index, north - x, west - y))
    }

    /// The up to eight cells around one, and whether each is a diagonal step.
    fn neighbours(&self, cell: usize) -> impl Iterator<Item = (usize, bool)> + '_ {
        const STEPS: [(isize, isize); 8] = [
            (-1, 0),
            (1, 0),
            (0, -1),
            (0, 1),
            (-1, -1),
            (-1, 1),
            (1, -1),
            (1, 1),
        ];
        let side = SIDE as isize;
        let index = cell / (SIDE * SIDE);
        let (row, col) = (
            (cell % (SIDE * SIDE) / SIDE) as isize,
            (cell % SIDE) as isize,
        );
        STEPS.iter().filter_map(move |&(down, right)| {
            let (r, c) = (row + down, col + right);
            let inside = (0..side).contains(&r) && (0..side).contains(&c);
            let index = if inside {
                index
            } else {
                let [east, south] = self.tiles[index].map(|v| v as isize);
                let tile = [east + c.div_euclid(side), south + r.div_euclid(side)];
                self.tiles
                    .iter()
                    .position(|t| t.map(|v| v as isize) == tile)?
            };
            let (r, c) = (r.rem_euclid(side) as usize, c.rem_euclid(side) as usize);
            Some(((index * SIDE + r) * SIDE + c, down != 0 && right != 0))
        })
    }

    pub fn height(&self, x: f64, y: f64) -> Option<f64> {
        self.triangle(x, y).map(|t| t.0)
    }

    /// Height at one of the 9x9 corners of the squares in a tile's chunk.
    pub fn corner(&self, tile: Tile, chunk: usize, row: usize, col: usize) -> f64 {
        let index = self.tiles.iter().position(|t| *t == tile);
        let mesh = &self.meshes[index.expect("the tile is on the map")];
        mesh.corner(chunk / 16 * 8 + row, chunk % 16 * 8 + col)
    }

    /// How deep the water is at a point, and whose it is. None if it is dry.
    pub fn depth(&self, x: f64, y: f64) -> Option<(f64, &Source)> {
        let (index, south, east) = self.locate(x, y)?;
        let (level, source) = self.water.surface(index, south, east)?;
        let depth = level - self.height(x, y)?;
        (depth > 0.0).then_some((depth, source))
    }

    /// Whether there is lava in the middle or at a corner of the cell around a
    /// point.
    fn lava_touches(&self, x: f64, y: f64) -> bool {
        const HALF: f64 = CELL / 2.0;
        let spots = [
            (0.0, 0.0),
            (HALF, HALF),
            (HALF, -HALF),
            (-HALF, HALF),
            (-HALF, -HALF),
        ];
        spots.iter().any(|(dx, dy)| {
            let water = self.depth(x + dx, y + dy);
            water.is_some_and(|(_, source)| source.liquid == Liquid::Lava)
        })
    }

    /// Whether lava keeps players from a point: in it, or within a yard.
    pub fn burns(&self, x: f64, y: f64) -> bool {
        self.cell_at(x, y)
            .is_some_and(|c| self.cells[c] == Cell::Lava)
    }

    /// Share of the map covered by lava.
    pub fn lava(&self) -> f64 {
        let lava = self.cells.iter().filter(|c| **c == Cell::Lava).count();
        lava as f64 / self.cells.len() as f64
    }

    /// Whether a player can be in a cell, on foot or, if `swim`, swimming.
    fn passable(&self, cell: usize, swim: bool) -> bool {
        match self.cells[cell] {
            Cell::Free => true,
            Cell::Swim => swim,
            _ => false,
        }
    }

    /// Steepness in degrees, and the compass direction that leads downhill.
    pub fn slope(&self, x: f64, y: f64) -> Option<(f64, &'static str)> {
        let (_, south, east) = self.triangle(x, y)?;
        let degrees = south.hypot(east).atan().to_degrees();
        // Downhill is where the ground falls; compass angles run clockwise from north.
        let bearing = (-east).atan2(south).to_degrees().rem_euclid(360.0);
        const NAMES: [&str; 8] = ["N", "NE", "E", "SE", "S", "SW", "W", "NW"];
        Some((degrees, NAMES[(bearing / 45.0).round() as usize % 8]))
    }

    /// Height at a point, and height gained per yard going south and east.
    fn triangle(&self, x: f64, y: f64) -> Option<(f64, f64, f64)> {
        let (index, south, east) = self.locate(x, y)?;
        let mesh = &self.meshes[index];
        let (s, e) = (south / SQUARE, east / SQUARE);
        let row = (s as usize).min(SQUARES - 1);
        let col = (e as usize).min(SQUARES - 1);
        let (nw, ne) = (mesh.corner(row, col), mesh.corner(row, col + 1));
        let (sw, se) = (mesh.corner(row + 1, col), mesh.corner(row + 1, col + 1));
        let centre = mesh.centre(row, col);
        // Position from the centre, -0.5 to 0.5 across the square.
        let (ds, de) = (s - row as f64 - 0.5, e - col as f64 - 0.5);
        // Each triangle has one side of the square and the centre as corners.
        let (south, east) = if ds.abs() >= de.abs() {
            if ds < 0.0 {
                (2.0 * centre - nw - ne, ne - nw)
            } else {
                (sw + se - 2.0 * centre, se - sw)
            }
        } else if de < 0.0 {
            (sw - nw, 2.0 * centre - nw - sw)
        } else {
            (se - ne, ne + se - 2.0 * centre)
        };
        Some((
            centre + south * ds + east * de,
            south / SQUARE,
            east / SQUARE,
        ))
    }

    /// Lowest and highest point of the map.
    pub fn range(&self) -> (f64, f64) {
        self.meshes
            .iter()
            .flat_map(|m| m.corners.iter().chain(&m.centres))
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), h| {
                (lo.min(*h), hi.max(*h))
            })
    }

    /// Number of the region at a point, 0 if a player can't walk there.
    pub fn region(&self, x: f64, y: f64) -> Option<u32> {
        self.cell_at(x, y).map(|c| self.regions_at[c])
    }

    /// The object that blocks a point, if one does.
    pub fn blocker(&self, x: f64, y: f64) -> Option<usize> {
        self.blockers.get(&self.cell_at(x, y)?).copied()
    }

    /// Whether a point is inside a building, where routes don't go yet.
    pub fn is_indoors(&self, x: f64, y: f64) -> bool {
        self.cell_at(x, y)
            .is_some_and(|c| self.cells[c] == Cell::Inside)
    }

    /// Quickest way between two points, without jumping or dropping down, and
    /// swimming only if `swim`. If there is none, the way with the least
    /// blocked ground.
    pub fn route(&self, from: [f64; 2], to: [f64; 2], swim: bool) -> Result<Route, String> {
        let find = |p: [f64; 2]| {
            self.cell_at(p[0], p[1])
                .ok_or_else(|| format!("{}, {} is not on the map", p[0], p[1]))
        };
        let (start, goal) = (find(from)?, find(to)?);
        /// Makes crossing blocked ground a last resort.
        const BLOCKED: f64 = 1000.0;
        let target = self.position(goal);
        let estimate = |c: usize| flat_distance(self.position(c), target) / CELL;
        let free = |c: usize| self.passable(c, swim);

        // A*, with costs in thousandths of a cell so they can be ordered.
        let key = |v: f64| (v * 1000.0) as u64;
        let mut cost: HashMap<usize, f64> = HashMap::from([(start, 0.0)]);
        let mut came: HashMap<usize, usize> = HashMap::new();
        let mut open = BinaryHeap::from([(Reverse(key(estimate(start))), start)]);
        let mut done = vec![false; self.cells.len()];
        while let Some((_, cell)) = open.pop() {
            if cell == goal {
                break;
            }
            if std::mem::replace(&mut done[cell], true) {
                continue;
            }
            let here = cost[&cell];
            for (next, diagonal) in self.neighbours(cell) {
                if done[next] {
                    continue;
                }
                let step = if diagonal {
                    std::f64::consts::SQRT_2
                } else {
                    1.0
                };
                // A diagonal step past a blocked corner counts as blocked.
                let clear =
                    free(next) && free(cell) && (!diagonal || self.corners_free(cell, next, swim));
                let slowness = match self.cells[next] {
                    _ if !clear => BLOCKED,
                    Cell::Swim => RUN_SPEED / SWIM_SPEED,
                    _ => 1.0,
                };
                let total = here + step * slowness;
                if cost.get(&next).is_none_or(|c| total < *c) {
                    cost.insert(next, total);
                    came.insert(next, cell);
                    open.push((Reverse(key(total + estimate(next))), next));
                }
            }
        }
        if start != goal && !came.contains_key(&goal) {
            return Err("the two points are on tiles that don't touch".into());
        }
        let mut path = vec![goal];
        while let Some(previous) = came.get(path.last().expect("not empty")) {
            path.push(*previous);
        }
        path.reverse();

        let blocked = self.barriers(&path, swim);
        let points = if blocked.is_empty() {
            self.straighten(&path)
        } else {
            vec![from, to]
        };
        let swims = |p: &[f64; 2]| {
            let cell = self.cell_at(p[0], p[1]);
            cell.is_some_and(|c| self.cells[c] == Cell::Swim)
        };
        Ok(Route {
            swum: points
                .windows(2)
                .filter(|p| p.iter().all(swims))
                .map(|p| flat_distance(p[0], p[1]))
                .sum(),
            yards: points.windows(2).map(|p| flat_distance(p[0], p[1])).sum(),
            points,
            blocked,
        })
    }

    /// Whether both cells beside a diagonal step are free.
    fn corners_free(&self, a: usize, b: usize, swim: bool) -> bool {
        let ([ax, ay], [bx, by]) = (self.position(a), self.position(b));
        [(ax, by), (bx, ay)]
            .iter()
            .all(|&(x, y)| self.cell_at(x, y).is_some_and(|c| self.passable(c, swim)))
    }

    fn barriers(&self, path: &[usize], swim: bool) -> Vec<Barrier> {
        let mut out = vec![];
        for part in path.chunk_by(|a, b| self.passable(*a, swim) == self.passable(*b, swim)) {
            if self.passable(part[0], swim) {
                continue;
            }
            let mut objects: Vec<usize> = part
                .iter()
                .filter_map(|c| self.blockers.get(c).copied())
                .collect();
            objects.sort_unstable();
            objects.dedup();
            let wet = |c: &&usize| matches!(self.cells[**c], Cell::Swim | Cell::Lava);
            let mut water: Vec<String> = part
                .iter()
                .filter(wet)
                .filter_map(|c| {
                    let [x, y] = self.position(*c);
                    self.depth(x, y).map(|(_, source)| source.id.clone())
                })
                .collect();
            water.sort_unstable();
            water.dedup();
            let steepest = part
                .iter()
                .filter(|c| !wet(c))
                .filter_map(|c| {
                    let [x, y] = self.position(*c);
                    self.slope(x, y).map(|s| s.0)
                })
                .fold(0.0, f64::max);
            out.push(Barrier {
                from: self.position(part[0]),
                to: self.position(part[part.len() - 1]),
                steepest,
                objects,
                water,
            });
        }
        out
    }

    /// Drops every point of a path that a straight line can skip. Keeps the
    /// ones where walking turns into swimming.
    fn straighten(&self, path: &[usize]) -> Vec<[f64; 2]> {
        let mut points = vec![self.position(path[0])];
        let mut at = 0;
        while at + 1 < path.len() {
            let mut next = at + 1;
            // Doubling steps, then single ones, to keep long paths quick.
            let mut step = 1;
            while step > 0 {
                let try_to = next + step;
                if try_to < path.len() && self.clear_line(path[at], path[try_to]) {
                    next = try_to;
                    step *= 2;
                } else {
                    step /= 2;
                }
            }
            points.push(self.position(path[next]));
            at = next;
        }
        points
    }

    /// Whether the straight line between two cells is all walked or all swum.
    fn clear_line(&self, a: usize, b: usize) -> bool {
        let kind = self.cells[a];
        let (a, b) = (self.position(a), self.position(b));
        let steps = (flat_distance(a, b) / CELL * 4.0).ceil();
        (0..=steps as usize).all(|i| {
            let t = i as f64 / steps;
            self.cell_at(a[0] + t * (b[0] - a[0]), a[1] + t * (b[1] - a[1]))
                .is_some_and(|c| self.cells[c] == kind)
        })
    }
}

impl Mesh {
    /// Height at a corner of a square, counted from the tile's north-west one.
    pub fn corner(&self, row: usize, col: usize) -> f64 {
        self.corners[row * (SQUARES + 1) + col]
    }

    /// Height in the middle of a square.
    pub fn centre(&self, row: usize, col: usize) -> f64 {
        self.centres[row * SQUARES + col]
    }

    fn new(terrain: &Terrain, tile: Tile) -> Self {
        let mut mesh = Self {
            corners: Vec::with_capacity((SQUARES + 1) * (SQUARES + 1)),
            centres: Vec::with_capacity(SQUARES * SQUARES),
        };
        for row in 0..=SQUARES {
            for col in 0..=SQUARES {
                let [x, y] = vertex(tile, 2 * row, 2 * col);
                mesh.corners.push(terrain.height(x, y));
            }
        }
        for row in 0..SQUARES {
            for col in 0..SQUARES {
                let [x, y] = vertex(tile, 2 * row + 1, 2 * col + 1);
                mesh.centres.push(terrain.height(x, y));
            }
        }
        mesh
    }
}

/// World `[x, y]` of a point `row` and `col` half squares from a tile's
/// north-west corner. Counts from the middle of the world, so that tiles
/// sharing an edge get exactly the same points on it.
pub fn vertex(tile: Tile, row: usize, col: usize) -> [f64; 2] {
    let half = |tile: usize, step: usize| {
        let steps = 2 * SQUARES as i64;
        (32 * steps - tile as i64 * steps - step as i64) as f64 * SQUARE / 2.0
    };
    [half(tile[1], row), half(tile[0], col)]
}

pub fn flat_distance(a: [f64; 2], b: [f64; 2]) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

/// Keeps the part of a flat shape above `z` (`side` 1) or below it (`side` -1).
pub fn clip(shape: &[[f64; 3]], z: f64, side: f64) -> Vec<[f64; 3]> {
    let mut out = Vec::with_capacity(shape.len() + 1);
    for (i, a) in shape.iter().enumerate() {
        let b = &shape[(i + 1) % shape.len()];
        let (da, db) = ((a[2] - z) * side, (b[2] - z) * side);
        if da >= 0.0 {
            out.push(*a);
        }
        if da * db < 0.0 {
            let t = da / (da - db);
            out.push([0, 1, 2].map(|k| a[k] + t * (b[k] - a[k])));
        }
    }
    out
}

/// Distance from a point to a convex shape, seen from above. Infinite if the
/// shape is empty.
fn distance_to_shape(shape: &[[f64; 3]], p: [f64; 2]) -> f64 {
    let (mut left, mut right) = (false, false);
    let mut best = f64::INFINITY;
    for (i, a) in shape.iter().enumerate() {
        let b = &shape[(i + 1) % shape.len()];
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let (px, py) = (p[0] - a[0], p[1] - a[1]);
        let cross = dx * py - dy * px;
        left |= cross > 0.0;
        right |= cross < 0.0;
        let length = dx * dx + dy * dy;
        let t = if length > 0.0 {
            ((px * dx + py * dy) / length).clamp(0.0, 1.0)
        } else {
            0.0
        };
        best = best.min((px - t * dx).hypot(py - t * dy));
    }
    // On the same side of every edge means inside, unless it has no area at all.
    if left != right { 0.0 } else { best }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Model;
    use serde_json::json;

    fn spec(tiles: serde_json::Value, features: serde_json::Value) -> MapSpec {
        let mut spec: MapSpec = serde_json::from_value(json!({
            "id": 900, "name": "Test", "tiles": tiles, "base_texture": "tileset/a.blp"
        }))
        .unwrap();
        for f in features.as_array().unwrap() {
            spec.add(serde_json::from_value(f.clone()).unwrap());
        }
        spec
    }

    fn ground(spec: &MapSpec) -> Ground {
        let mut g = Ground::new(spec);
        g.finish(&[]);
        g
    }

    /// Runs west to east across the middle of tile [31, 32], x -533 to 0.
    fn wall() -> serde_json::Value {
        json!({"kind": "ridge", "points": [[-266, 600], [-266, -100]], "height": 60, "width": 40})
    }

    #[test]
    fn tiles_and_corners_agree() {
        assert_eq!(tile_at(-600.0, 100.0), Some([31, 33]));
        let [x, y] = corner([31, 33]);
        assert!((x + TILE).abs() < 1e-9 && (y - TILE).abs() < 1e-9);
        assert_eq!(vertex([30, 33], 7, 256), vertex([31, 33], 7, 0));
        assert_eq!(tile_at(99999.0, 0.0), None);
    }

    #[test]
    fn height_and_slope_follow_the_ground() {
        // A 45 degree ramp going up to the north.
        let s = spec(
            json!([[31, 32]]),
            json!([{"kind": "level",
            "points": [[-500, 266, 0], [-100, 266, 400]], "width": 400, "edge": 5}]),
        );
        let g = ground(&s);
        assert!((g.height(-300.0, 266.0).unwrap() - 200.0).abs() < 0.01);
        let (degrees, down) = g.slope(-300.0, 266.0).unwrap();
        assert!((degrees - 45.0).abs() < 0.01);
        assert_eq!(down, "S");
        assert_eq!(g.height(300.0, 266.0), None);
    }

    #[test]
    fn a_ridge_splits_the_map_and_a_pass_joins_it() {
        let (north, south) = ([-50.0, 266.0], [-480.0, 266.0]);
        let split = spec(json!([[31, 32]]), json!([wall()]));
        let g = ground(&split);
        assert_ne!(g.region(-50.0, 266.0), g.region(-480.0, 266.0));
        let route = g.route(north, south, true).unwrap();
        assert!(!route.blocked.is_empty());
        let first = &route.blocked[0];
        assert!(first.steepest > WALKABLE && first.from[0] < -240.0 && first.from[0] > -266.0);

        let joined = spec(
            json!([[31, 32]]),
            json!([wall(), {
            "kind": "level", "points": [[-200, 400, 0], [-330, 400, 0]], "width": 12, "edge": 20}]),
        );
        let route = ground(&joined).route(north, south, true).unwrap();
        assert!(route.blocked.is_empty());
        assert!(route.yards > flat_distance(north, south) + 50.0);
        assert!(route.points.iter().any(|p| (p[1] - 400.0).abs() < 20.0));
    }

    /// A basin 8 yards deep, 100 yards across at the bottom, on the edge of two
    /// tiles, with some liquid in it up to 1 yard below the ground around it.
    fn pond(liquid: &str) -> MapSpec {
        spec(
            json!([[31, 32], [32, 32]]),
            json!([
                {"kind": "hill", "at": [-266, 0], "height": -8, "radius": 110, "flat_radius": 50},
                {"kind": "water", "height": -1, "liquid": liquid}
            ]),
        )
    }

    #[test]
    fn deep_water_is_swum_and_shallow_water_is_walked() {
        let g = ground(&pond("water"));
        let (depth, source) = g.depth(-266.0, 0.0).unwrap();
        assert!((depth - 7.0).abs() < 1e-9 && source.id == "water-2");
        assert!(g.depth(-100.0, 0.0).is_none());
        assert!(g.water.warnings.is_empty(), "{:?}", g.water.warnings);
        assert_eq!(g.regions.len(), 1);
        assert!(g.regions[0].swimming > 100.0 * 100.0);
        let [x, y] = g.regions[0].inside;
        assert!(g.depth(x, y).is_none_or(|d| d.0 <= SWIM));

        // Across is quicker than around only for a swimmer going the long way.
        let (west, east) = ([-266.0, 105.0], [-266.0, -105.0]);
        let swum = g.route(west, east, true).unwrap();
        assert!(swum.blocked.is_empty() && (swum.yards - 210.0).abs() < 4.0);
        let dry = g.route(west, east, false).unwrap();
        assert!(dry.blocked.is_empty() && dry.swum == 0.0 && dry.yards > 230.0);
        for p in &swum.points {
            assert!(swum.swum > 100.0 && g.region(p[0], p[1]) == Some(1));
        }
        let into = g.route(west, [-266.0, 0.0], false).unwrap();
        assert_eq!(into.blocked[0].water, ["water-2"]);
    }

    #[test]
    fn lava_is_in_the_way() {
        let g = ground(&pond("lava"));
        assert_eq!(g.region(-266.0, 0.0), Some(0));
        assert!(g.lava() > 0.02 && g.regions[0].swimming == 0.0);
        let around = g.route([-266.0, 105.0], [-266.0, -105.0], true).unwrap();
        assert!(around.blocked.is_empty() && around.yards > 230.0);
        let into = g.route([-266.0, 105.0], [-266.0, 0.0], true).unwrap();
        assert_eq!(into.blocked[0].water, ["water-2"]);
    }

    #[test]
    fn routes_cross_from_tile_to_tile() {
        let s = spec(json!([[31, 32], [32, 32]]), json!([]));
        let g = ground(&s);
        assert_eq!(g.regions.len(), 1);
        let route = g.route([-100.0, 200.0], [-100.0, -200.0], true).unwrap();
        assert!(route.blocked.is_empty() && (route.yards - 400.0).abs() < 2.0);
        let apart = ground(&spec(json!([[31, 32], [33, 32]]), json!([])));
        assert!(
            apart
                .route([-100.0, 200.0], [-100.0, -800.0], true)
                .is_err()
        );
    }

    #[test]
    fn a_thin_wall_blocks_but_a_high_beam_does_not() {
        let s = spec(json!([[31, 32]]), json!([]));
        let quad = |lo: f64, hi: f64| {
            let (a, b) = ([0.0, -900.0, lo], [0.0, 900.0, lo]);
            let (c, d) = ([0.0, -900.0, hi], [0.0, 900.0, hi]);
            Model::new([a, d], vec![[a, b, c], [b, c, d]])
        };
        for (model, regions) in [(quad(0.0, 3.0), 2), (quad(3.0, 6.0), 1)] {
            for facing in [0.0, 17.0, 45.0] {
                let mut g = Ground::new(&s);
                g.finish(&[Placed {
                    id: "object-1".into(),
                    unique: 1,
                    path: "",
                    model: &model,
                    at: [-266.4, 266.4, 0.0],
                    facing,
                    lean: [0.0; 2],
                    scale: 1.0,
                    building: None,
                }]);
                let large = g.regions.iter().filter(|r| r.square_yards > 100.0);
                assert_eq!(large.count(), regions, "facing {facing}");
            }
        }
    }

    #[test]
    fn the_inside_of_a_trunk_or_a_big_rock_is_solid() {
        let s = spec(json!([[31, 32]]), json!([]));
        let ring = [
            [-4.0, -4.0],
            [-4.0, 4.0],
            [4.0, 4.0],
            [4.0, -4.0],
            [-4.0, -4.0],
        ];
        let trunk = Model::new(
            [[-4.0, -4.0, 0.0], [4.0, 4.0, 9.0]],
            ring.windows(2)
                .map(|w| {
                    [
                        [w[0][0], w[0][1], -1.0],
                        [w[1][0], w[1][1], -1.0],
                        [w[0][0], w[0][1], 99.0],
                    ]
                })
                .collect(),
        );
        for scale in [1.0, 5.0] {
            let mut g = Ground::new(&s);
            g.finish(&[Placed {
                id: "object-1".into(),
                unique: 1,
                path: "",
                model: &trunk,
                at: [-266.0, 266.0, 0.0],
                facing: 0.0,
                lean: [0.0; 2],
                scale,
                building: None,
            }]);
            assert_eq!(g.regions.len(), 1);
            assert_eq!(g.region(-266.0, 266.0), Some(0));
            assert_eq!(g.blocker(-266.0, 266.0), Some(0));
        }
    }

    /// A house 12 yards square, with a floor at 0.3, a ceiling at 5, walls that
    /// go 2 yards into the ground, and a door 4 yards wide in its front.
    fn house(cellar: bool) -> Model {
        let quad = |a: [f64; 3], b: [f64; 3], c: [f64; 3], d: [f64; 3]| [[a, b, c], [a, c, d]];
        let level = |z: f64| {
            quad(
                [-6.0, -6.0, z],
                [6.0, -6.0, z],
                [6.0, 6.0, z],
                [-6.0, 6.0, z],
            )
        };
        let wall = |a: [f64; 2], b: [f64; 2]| {
            let at = |p: [f64; 2], z: f64| [p[0], p[1], z];
            quad(at(a, -2.0), at(b, -2.0), at(b, 5.0), at(a, 5.0))
        };
        let mut solid = vec![
            level(0.3),
            level(5.0),
            wall([-6.0, -6.0], [-6.0, 6.0]),
            wall([-6.0, -6.0], [6.0, -6.0]),
            wall([-6.0, 6.0], [6.0, 6.0]),
            wall([6.0, -6.0], [6.0, -2.0]),
            wall([6.0, 2.0], [6.0, 6.0]),
        ];
        if cellar {
            solid.push(level(-6.0));
        }
        Model::new([[-6.0, -6.0, -6.0], [6.0, 6.0, 5.0]], solid.concat())
    }

    fn build<'a>(model: &'a Model, ground: &Ground, usual: f64) -> Placed<'a> {
        let [x, y] = [-266.0, 266.0];
        Placed {
            id: "building-9".into(),
            unique: 9,
            path: "",
            model,
            at: [x, y, ground.height(x, y).unwrap() + usual],
            facing: 30.0,
            lean: [0.0; 2],
            scale: 1.0,
            building: Some(0),
        }
    }

    #[test]
    fn routes_and_scatters_go_around_a_house_with_an_open_door() {
        let mut g = Ground::new(&spec(json!([[31, 32]]), json!([])));
        let model = house(false);
        let all = [build(&model, &g, 0.0)];
        assert!(g.settle(&all, &[0.0]).is_empty());
        g.finish(&all);
        assert_eq!(g.regions.len(), 1);
        assert!(g.is_indoors(-266.0, 266.0) && g.region(-266.0, 266.0) == Some(0));
        assert_eq!(g.blocker(-266.0, 266.0), Some(0));
        let route = g.route([-240.0, 266.0], [-292.0, 266.0], true).unwrap();
        assert!(route.blocked.is_empty() && route.yards > 54.0);
        assert_eq!(g.building_near(-266.0, 266.0, 0.0), Some(0));
        // A corner is 8.5 yards out, at 45 degrees from its front.
        let (sin, cos) = 75f64.to_radians().sin_cos();
        let (x, y) = (-266.0 + 12.0 * cos, 266.0 + 12.0 * sin);
        assert_eq!(g.building_near(x, y, 1.0), None);
        assert_eq!(g.building_near(x, y, 5.0), Some(0));
        // Grass would come through the floor, which is at 0.3.
        assert!(g.is_floored(-266.0, 266.0) && !g.is_floored(x, y));
        // A floor out of its reach leaves it alone.
        let mut g = Ground::new(&spec(json!([[31, 32]]), json!([])));
        g.settle(&[build(&model, &g, 3.0)], &[3.0]);
        assert!(!g.is_floored(-266.0, 266.0));
    }

    #[test]
    fn a_house_says_where_the_ground_does_not_fit() {
        let ramp = json!({"kind": "level", "points": [[-500, 266, 0], [-100, 266, 100]],
            "width": 400, "edge": 5});
        let mut g = Ground::new(&spec(json!([[31, 32]]), json!([ramp])));
        let model = house(false);
        // The ground rises 2 yards from the middle to a corner. That is as deep
        // as the walls go, but more than the floor is high.
        let said = g.settle(&[build(&model, &g, 0.0)], &[0.0]);
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(!said[0].contains("hangs") && said[0].contains("through its floor"));
        // If it stands on its walls instead, one side hangs in the air.
        let said = g.settle(&[build(&model, &g, 2.0)], &[2.0]);
        assert!(
            said[0].contains("hangs above the ground by up to"),
            "{said:?}"
        );

        // The level that it asks for fits it.
        let numbers: Vec<f64> = said[0]
            .split(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-'))
            .filter_map(|n| n.parse().ok())
            .collect();
        let [x, y, z, width] = numbers[numbers.len() - 4..] else {
            unreachable!()
        };
        let pad = json!({"kind": "level", "points": [[x, y, z]], "width": width, "edge": 5});
        let mut g = Ground::new(&spec(json!([[31, 32]]), json!([ramp, pad])));
        let said = g.settle(&[build(&model, &g, 2.0)], &[2.0]);
        assert!(said.is_empty(), "{said:?}");
    }

    #[test]
    fn a_cellar_is_reported_but_a_foundation_is_not() {
        for cellar in [false, true] {
            let mut g = Ground::new(&spec(json!([[31, 32]]), json!([])));
            let model = house(cellar);
            let said = g.settle(&[build(&model, &g, 0.0)], &[0.0]);
            assert_eq!(said.len(), usize::from(cellar), "{said:?}");
            assert!(said.iter().all(|s| s.contains("rooms up to 6 yd below")));
        }
    }
}
