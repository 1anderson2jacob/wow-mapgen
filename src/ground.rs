//! The ground as the game sees it: the triangles in the map files, and where a
//! player can walk on them.

mod floors;
mod holes;
mod sight;
mod walk;

pub use floors::State;
pub use holes::{Below, below};
pub use walk::{Barrier, Floor, REACH, Region};

use crate::{
    feet::Foot,
    model::Placed,
    spec::{Feature, Liquid, MapSpec, TILE, Tile},
    terrain::Terrain,
    water::{Lakes, Source},
};
use floors::Floors;
use holes::Earth;
use std::{
    collections::{HashMap, HashSet},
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
/// Yards that the floors of rooms should be above the ground at least, and how far
/// a building is lifted for that.
const CLEAR: f64 = 0.1;
const MOST_LIFT: f64 = 0.3;
/// A floor this little above the ground still shows it, in yards.
const SUNK: f64 = 0.02;
/// Square yards of level floor that are worth lifting a building, and how much of
/// it may stay below.
const HALL: f64 = 10.0;
const SPECK: f64 = 1.0;
/// Feet of walls this far above the ground that a building was made for need
/// ground of their own, in yards.
const RAISED: f64 = 1.0;
/// How far roots reach beyond the foot of a trunk, in yards.
const ROOTS: f64 = 10.0;
/// How deep below the ground a floor must be to count as a cellar or cave.
const CELLAR: f64 = 2.5;

/// Grass grows through floors that are less than this above the ground, in
/// yards. Of the client's 365 kinds of grass, 99% are less high.
const GRASS: f64 = 2.0;

/// Square yards below which an area isn't worth reporting.
pub const SMALL: f64 = 100.0;
/// The same for a floor.
pub const SMALL_FLOOR: f64 = 20.0;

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
#[derive(Clone)]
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
    Lava,
}

#[derive(Default)]
pub struct Ground {
    tiles: Vec<Tile>,
    meshes: Vec<Mesh>,
    pub water: Lakes,
    cells: Vec<Cell>,
    floors: Floors,
    /// 1 for the largest region, 0 for blocked spots.
    regions_at: Vec<u32>,
    pub regions: Vec<Region>,
    /// Index of the object that blocks a cell.
    blockers: HashMap<usize, usize>,
    /// Index of the building over a cell, or within a yard of it.
    buildings_at: HashMap<usize, usize>,
    /// Squares with a building's floor near the ground, numbered like the cells.
    floored: HashSet<usize>,
    /// Squares of the ground that are left out, numbered like the cells.
    /// With the index of the building that each is for.
    holes: HashMap<usize, usize>,
    /// Ids of buildings whose rooms stay full of earth.
    filled: HashSet<String>,
    /// Indices of the buildings that are caves: made to be covered by a hill.
    caves: HashSet<usize>,
    earth: Earth,
}

/// Where a building meets the ground.
struct Site {
    /// Index of the building among the objects.
    object: usize,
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

impl Ground {
    pub fn new(spec: &MapSpec) -> Self {
        let terrain = Terrain::new(spec);
        let meshes: Vec<Mesh> = spec.tiles.iter().map(|&t| Mesh::new(&terrain, t)).collect();
        let filled = spec.features.iter().filter(|(_, f)| match f {
            Feature::Building(b) => b.filled,
            _ => false,
        });
        Self {
            tiles: spec.tiles.clone(),
            water: Lakes::new(spec, &meshes),
            meshes,
            filled: filled.map(|(id, _)| id.clone()).collect(),
            ..Self::default()
        }
    }

    /// Works out where the buildings among the objects meet the ground, so that
    /// `building_near` knows them, and opens the ground where it keeps players out
    /// of their rooms. `usual` has the height above the ground at
    /// which each was meant to stand, or None if it stands on another building.
    /// Returns warnings where one doesn't fit.
    pub fn settle(&mut self, objects: &[Placed], usual: &[Option<f64>]) -> Vec<String> {
        let mut warnings = self.dig(objects, usual);
        let this = &*self;
        let buildings: Vec<_> = objects
            .iter()
            .enumerate()
            .filter(|(_, o)| o.building.is_some())
            .collect();
        let workers = thread::available_parallelism().map_or(1, |n| n.get().min(8));
        let part = buildings.len().div_ceil(workers).max(1);
        let sites: Vec<Site> = thread::scope(|scope| {
            let site = |(i, o): &(usize, &Placed)| {
                let plane = usual[*i].map(|height| o.at[2] - height);
                this.site(*i, o, plane)
            };
            let work: Vec<_> = buildings
                .chunks(part)
                .map(|some| scope.spawn(move || some.iter().map(site).collect::<Vec<_>>()))
                .collect();
            work.into_iter()
                .flat_map(|w| w.join().expect("placing a building panicked"))
                .collect()
        });
        for site in &sites {
            let cells = site.outline.iter().map(|cell| (*cell, site.object));
            self.buildings_at.extend(cells);
            self.floored.extend(&site.floored);
        }
        for site in sites {
            let these = site.warnings.into_iter();
            warnings.extend(these.map(|text| (site.object, text)));
        }
        warnings.sort_by_key(|(object, _)| *object);
        warnings.into_iter().map(|(_, text)| text).collect()
    }

    /// How much higher a building has to be so that no ground shows on a level floor
    /// of its rooms. Players who stand on such ground are outdoors to the client,
    /// which then stops drawing the building around them. 0 if a small lift isn't
    /// enough.
    pub fn clear_floors(&self, object: &Placed) -> f64 {
        const COLUMN: f64 = floors::COLUMN * floors::COLUMN;
        // Most have no level floor near the ground, which is quick to see.
        let is_near = |t: &[[f64; 3]; 3]| {
            let middle = [0, 1, 2].map(|i| (t[0][i] + t[1][i] + t[2][i]) / 3.0);
            let is_level = t.iter().all(|p| (p[2] - middle[2]).abs() < 0.05);
            let near = |p: &[f64; 3]| {
                let ground = self.height(p[0], p[1]);
                ground.is_some_and(|ground| (-MISFIT..CLEAR).contains(&(p[2] - ground)))
            };
            is_level && t.iter().chain([&middle]).any(near)
        };
        if !object.solid().any(|t| is_near(&t)) {
            return 0.0;
        }
        // By height, in steps of 5 hundredths of a yard.
        let mut levels: HashMap<i64, Vec<f64>> = HashMap::new();
        for (z, gap) in floors::level_floors(self, object) {
            if (-MISFIT..CLEAR).contains(&gap) {
                let level = (z * 20.0).round() as i64;
                levels.entry(level).or_default().push(gap);
            }
        }
        let mut lift: f64 = 0.0;
        for mut gaps in levels.into_values() {
            if gaps.len() as f64 * COLUMN < HALL {
                continue;
            }
            // The lowest spot, but not for the sake of a few columns.
            gaps.sort_by(f64::total_cmp);
            let lowest = gaps[(SPECK / COLUMN) as usize];
            if lowest < SUNK {
                lift = lift.max(CLEAR - lowest);
            }
        }
        if lift > MOST_LIFT { 0.0 } else { lift }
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
    /// grows there, because it would show inside, nor in a hole.
    pub fn is_floored(&self, x: f64, y: f64) -> bool {
        self.cell_at(x, y).is_some_and(|cell| {
            self.floored.contains(&square_of(cell)) || self.holes.contains_key(&Self::hole_of(cell))
        })
    }

    /// `plane` is the height of the ground that the building was made for, or
    /// None if it stands on another building, so that it needn't fit the ground.
    fn site(&self, index: usize, object: &Placed, plane: Option<f64>) -> Site {
        let mut outline = vec![];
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
        outline.sort_unstable();
        outline.dedup();
        surfaces.sort_unstable_by(|a, b| a.cell.cmp(&b.cell).then(a.z.total_cmp(&b.z)));

        // Parts that need higher ground than the rest, such as the other trunks of
        // a tree: their middle, their radius and how far above the ground they are.
        let turn = object.turn();
        let raised = |foot: &Foot| {
            let gaps: Option<Vec<f64>> = foot
                .edges
                .iter()
                .map(|p| {
                    let [x, y, z] = object.to_world(turn, *p);
                    Some(z - self.height(x, y)?)
                })
                .collect();
            let (mut gaps, middle) = (gaps?, object.to_world(turn, foot.middle()));
            gaps.sort_by(f64::total_cmp);
            (middle[2] > plane? + RAISED).then_some((middle, foot.radius(), gaps[gaps.len() / 2]))
        };
        let raised: Vec<([f64; 3], f64, f64)> =
            object.model.feet.iter().filter_map(raised).collect();
        // Ground that is there for one of them may bury its roots.
        let is_hill = |cell: usize| {
            let at = self.position(cell);
            raised.iter().any(|(middle, radius, gap)| {
                *gap <= MISFIT && flat_distance([middle[0], middle[1]], at) < radius + ROOTS
            })
        };

        let mut floored = HashSet::new();
        // Where the ground comes through a floor that should be above it.
        let mut through: Vec<(f64, usize)> = vec![];
        for all in surfaces.chunk_by(|a, b| a.cell == b.cell) {
            let cell = all[0].cell;
            let ground = self.height_of(cell);
            let low = |s: &Surface| s.floor && (-MISFIT..GRASS).contains(&(s.z - ground));
            if all.iter().any(low) {
                floored.insert(square_of(cell));
            }
            let Some(plane) = plane else { continue };
            if self.holes.contains_key(&Self::hole_of(cell)) {
                continue;
            }
            for (i, s) in all.iter().enumerate().filter(|(_, s)| s.floor) {
                let room = all[i + 1..].iter().find(|o| o.z > s.z + 0.1);
                // A floor has room to stand under a ceiling. Without that check,
                // the foundation would count.
                if room.is_none_or(|o| o.z < s.z + HEAD) {
                    continue;
                }
                // A room that is wholly below the ground isn't in its way.
                let buried = room.is_some_and(|o| o.z < ground);
                if s.z > plane - MISFIT && ground > s.z + MISFIT && !buried && !is_hill(cell) {
                    through.push((ground - s.z, cell));
                }
            }
        }
        // A cave needs a hill, so what is said of it is in `dig`.
        let plane = plane.filter(|_| !self.caves.contains(&index));
        let Some(plane) = plane else {
            return Site {
                object: index,
                outline,
                floored,
                warnings: vec![],
            };
        };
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
        for (i, ([x, y, z], radius, gap)) in raised.iter().enumerate() {
            if *gap <= MISFIT {
                continue;
            }
            let hangs = format!(
                "{id} has a part that hangs {gap:.1} yd above the ground around {x:.0}, {y:.0}: its \
                 walls are open at the bottom, as if they stood on a hill."
            );
            let away = |x2: f64, y2: f64| flat_distance([*x, *y], [x2, y2]);
            let width = (2.0 * radius + 4.0).ceil();
            // A hill under the origin would lift the whole building.
            let [ox, oy, _] = object.at;
            let mut room = away(ox, oy) - width / 2.0 - 1.0;
            if room < 1.0 {
                warnings.push(format!(
                    "{hangs} That is where its origin is, so instead of a hill it needs a raise \
                     that is {:.1} lower",
                    gap + 1.0
                ));
                continue;
            }
            // Nor may it bury the feet beside it.
            for (j, ([x2, y2, _], radius2, _)) in raised.iter().enumerate() {
                if i != j {
                    room = room.min(away(*x2, *y2) - radius2 - width / 2.0);
                }
            }
            let edge = room.min(2.5 * gap).max(1.0);
            warnings.push(format!(
                "{hangs} A level after the others with points [[{x:.1}, {y:.1}, {:.1}]], width \
                 {width:.0} and edge {:.0} would reach it. It must not reach the building's origin, \
                 or everything rises with it",
                z + 1.0,
                edge.floor()
            ));
        }
        Site {
            object: index,
            outline,
            floored,
            warnings,
        }
    }

    /// Works out where players can walk around the objects, and the separate
    /// regions. Until then, only heights, slopes and water are known, which is what
    /// placing the objects takes.
    pub fn finish(&mut self, objects: &[Placed]) {
        self.blockers.clear();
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
        self.floors = Floors::new(self, objects);
        self.find_regions();
    }

    /// The cells where an object is in a player's way. Buildings have floors.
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
        STEPS.iter().filter_map(move |&(down, right)| {
            let next = self.next_cell(cell, down, right)?;
            Some((next, down != 0 && right != 0))
        })
    }

    /// The cell some steps south and east of one.
    fn next_cell(&self, cell: usize, down: isize, right: isize) -> Option<usize> {
        let side = SIDE as isize;
        let index = cell / (SIDE * SIDE);
        let r = (cell % (SIDE * SIDE) / SIDE) as isize + down;
        let c = (cell % SIDE) as isize + right;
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
        Some((index * SIDE + r) * SIDE + c)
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
}

impl Mesh {
    fn heights(&self) -> impl Iterator<Item = f64> {
        self.corners.iter().chain(&self.centres).copied()
    }

    /// Ground at one height.
    fn level(z: f64) -> Self {
        Self {
            corners: vec![z; (SQUARES + 1) * (SQUARES + 1)],
            centres: vec![z; SQUARES * SQUARES],
        }
    }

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
pub fn distance_to_shape(shape: &[[f64; 3]], p: [f64; 2]) -> f64 {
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
    use holes::HOLE;
    use serde_json::json;
    use walk::Route;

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

    fn go(g: &Ground, from: [f64; 2], to: [f64; 2], swim: bool) -> Result<Route, String> {
        let spot = |[x, y]: [f64; 2]| g.spot(x, y, None);
        g.route(spot(from)?, spot(to)?, swim)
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
        let route = go(&g, north, south, true).unwrap();
        assert!(!route.blocked.is_empty());
        let first = &route.blocked[0];
        assert!(first.steepest > WALKABLE && first.from[0] < -240.0 && first.from[0] > -266.0);

        let joined = spec(
            json!([[31, 32]]),
            json!([wall(), {
            "kind": "level", "points": [[-200, 400, 0], [-330, 400, 0]], "width": 12, "edge": 20}]),
        );
        let route = go(&ground(&joined), north, south, true).unwrap();
        assert!(route.blocked.is_empty());
        assert!(route.yards > flat_distance(north, south) + 50.0);
        assert!(route.points.iter().any(|p| (p.at[1] - 400.0).abs() < 20.0));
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
        let swum = go(&g, west, east, true).unwrap();
        assert!(swum.blocked.is_empty() && (swum.yards - 210.0).abs() < 4.0);
        let dry = go(&g, west, east, false).unwrap();
        assert!(dry.blocked.is_empty() && dry.swum == 0.0 && dry.yards > 230.0);
        for p in &swum.points {
            assert!(swum.swum > 100.0 && g.region(p.at[0], p.at[1]) == Some(1));
        }
        let into = go(&g, west, [-266.0, 0.0], false).unwrap();
        assert_eq!(into.blocked[0].water, ["water-2"]);
    }

    #[test]
    fn lava_is_in_the_way() {
        let g = ground(&pond("lava"));
        assert_eq!(g.region(-266.0, 0.0), Some(0));
        assert!(g.lava() > 0.02 && g.regions[0].swimming == 0.0);
        let around = go(&g, [-266.0, 105.0], [-266.0, -105.0], true).unwrap();
        assert!(around.blocked.is_empty() && around.yards > 230.0);
        let into = go(&g, [-266.0, 105.0], [-266.0, 0.0], true).unwrap();
        assert_eq!(into.blocked[0].water, ["water-2"]);
    }

    #[test]
    fn routes_cross_from_tile_to_tile() {
        let s = spec(json!([[31, 32], [32, 32]]), json!([]));
        let g = ground(&s);
        assert_eq!(g.regions.len(), 1);
        let route = go(&g, [-100.0, 200.0], [-100.0, -200.0], true).unwrap();
        assert!(route.blocked.is_empty() && (route.yards - 400.0).abs() < 2.0);
        let apart = ground(&spec(json!([[31, 32], [33, 32]]), json!([])));
        assert!(go(&apart, [-100.0, 200.0], [-100.0, -800.0], true).is_err());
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
                    room: None,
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
                room: None,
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
            room: None,
        }
    }

    /// Settles some buildings and works out the floors.
    fn with(mut g: Ground, all: &[Placed]) -> Ground {
        g.settle(all, &vec![Some(0.0); all.len()]);
        g.finish(all);
        g
    }

    /// A level plate, and a wall over a line, both given by two corners.
    fn plate(a: [f64; 2], b: [f64; 2], z: f64) -> Vec<[[f64; 3]; 3]> {
        ramp(a, b, [z, z])
    }

    /// A plate that rises along x, from `z[0]` to `z[1]`.
    fn ramp(a: [f64; 2], b: [f64; 2], z: [f64; 2]) -> Vec<[[f64; 3]; 3]> {
        let (p, q) = ([a[0], a[1], z[0]], [b[0], a[1], z[1]]);
        let (r, s) = ([b[0], b[1], z[1]], [a[0], b[1], z[0]]);
        vec![[p, q, r], [p, r, s]]
    }

    fn upright(a: [f64; 2], b: [f64; 2], z: [f64; 2]) -> Vec<[[f64; 3]; 3]> {
        let at = |p: [f64; 2], z: f64| [p[0], p[1], z];
        let (p, q, r, s) = (at(a, z[0]), at(b, z[0]), at(b, z[1]), at(a, z[1]));
        vec![[p, q, r], [p, r, s]]
    }

    fn building(parts: Vec<Vec<[[f64; 3]; 3]>>) -> Model {
        Model::new([[-20.0, -20.0, -9.0], [20.0, 20.0, 20.0]], parts.concat())
    }

    #[test]
    fn a_route_leads_through_an_open_door() {
        let g = Ground::new(&spec(json!([[31, 32]]), json!([])));
        let model = house(false);
        let all = [build(&model, &g, 0.0)];
        let g = with(g, &all);
        assert_eq!(g.regions.iter().filter(|r| r.outside).count(), 1);
        assert_eq!(g.region(-266.0, 266.0), Some(1));
        // The floor and the roof.
        let floors = g.floors_at(-266.0, 266.0).unwrap();
        let about: Vec<_> = floors.iter().map(|f| (f.reached, f.roofed)).collect();
        assert_eq!(about, [(true, true), (false, false)]);
        assert!((floors[0].z - 0.3).abs() < 0.01 && (floors[1].z - 5.0).abs() < 0.01);
        assert!(g.floors_at(-200.0, 266.0).is_none());
        // Its door is on the side that is 30 degrees west of north. From behind
        // it, the way leads around.
        let route = go(&g, [-292.0, 266.0], [-266.0, 266.0], true).unwrap();
        assert!(
            route.blocked.is_empty() && route.yards > 34.0,
            "{}",
            route.yards
        );
        let last = &route.points[route.points.len() - 1];
        assert!((last.at[2] - 0.3).abs() < 0.01 && last.on == Some(0));
        // Nobody gets onto the roof.
        let roof = g.spot(-266.0, 266.0, Some(4.0)).unwrap();
        let inside = g.spot(-266.0, 266.0, None).unwrap();
        let route = g.route(inside, roof, true).unwrap();
        let barrier = &route.blocked[0];
        assert_eq!(barrier.objects, [0]);
        let [before, after] = barrier.heights.unwrap();
        assert!(before < 0.5 && after > 4.9);
        assert!(g.spot(-266.0, 266.0, Some(2.7)).is_err());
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
        g.settle(&[build(&model, &g, 3.0)], &[Some(3.0)]);
        assert!(!g.is_floored(-266.0, 266.0));
    }

    #[test]
    fn stairs_lead_to_the_floor_above() {
        // A hall on the ground with a floor at 4, which has a hole for stairs.
        let hall = |steps: usize| {
            let rise = 4.0 / steps as f64;
            let run = 6.0 / steps as f64;
            let mut parts = vec![
                plate([2.0, -8.0], [10.0, 8.0], 4.0),
                plate([2.0, -8.0], [10.0, 8.0], 8.0),
            ];
            for i in 0..steps {
                let (x, z) = (-4.0 + i as f64 * run, i as f64 * rise);
                parts.push(plate([x, -1.5], [x + run, 1.5], z + rise));
                parts.push(upright([x, -1.5], [x, 1.5], [z, z + rise]));
            }
            building(parts)
        };
        // Steps of 0.33 and 0.67 yards can be climbed, but not of 1.
        for (steps, climbs) in [(12, true), (6, true), (4, false)] {
            for facing in [0.0, 17.0, 45.0, 90.0] {
                let g = Ground::new(&spec(json!([[31, 32]]), json!([])));
                let model = hall(steps);
                let mut all = [build(&model, &g, 0.0)];
                all[0].facing = facing;
                let g = with(g, &all);
                let (sin, cos) = f64::to_radians(facing).sin_cos();
                let (x, y) = (-266.0 + 7.0 * cos, 266.0 + 7.0 * sin);
                let (up, down) = (g.spot(x, y, Some(4.0)), g.spot(x, y, None));
                let route = g.route(down.unwrap(), up.unwrap(), true).unwrap();
                let what = format!("{steps} steps, facing {facing}");
                assert_eq!(route.blocked.is_empty(), climbs, "{what}");
                assert!(!climbs || route.yards > 14.0, "{what}");
                let sum = &g.floor_sums(1)[0];
                assert_eq!(sum.highest > 3.9, climbs, "{what}");
            }
        }
    }

    #[test]
    fn a_bridge_leads_over_and_leaves_a_way_under() {
        // From bank to bank over a dry bed 6 yards deep, along x.
        let bed = json!([{"kind": "level", "points": [[-266, 600, -6], [-266, -100, -6]],
            "width": 20, "edge": 4}]);
        let g = Ground::new(&spec(json!([[31, 32]]), bed));
        let model = building(vec![plate([-18.0, -3.0], [18.0, 3.0], 0.2)]);
        let mut all = [build(&model, &g, 0.0)];
        (all[0].facing, all[0].at[2]) = (0.0, 0.0);
        let g = with(g, &all);
        let over = go(&g, [-240.0, 266.0], [-292.0, 266.0], true).unwrap();
        assert!(over.blocked.is_empty() && (over.yards - 52.0).abs() < 2.0);
        let under = go(&g, [-266.0, 240.0], [-266.0, 292.0], true).unwrap();
        assert!(under.blocked.is_empty() && (under.yards - 52.0).abs() < 2.0);
        assert!(under.points.iter().all(|p| p.at[2] < -5.0));
        // The bed is ground level, and the bridge takes a height.
        let heights: Vec<f64> = g
            .floors_at(-266.0, 266.0)
            .unwrap()
            .iter()
            .map(|f| f.z)
            .collect();
        assert!((heights[0] + 6.0).abs() < 0.01 && (heights[1] - 0.2).abs() < 0.01);
    }

    #[test]
    fn players_swim_under_a_bridge_and_walk_over_it() {
        // A river 5 yards deep and 20 wide, along y, and a deck over it. Even
        // with little air, swimmers get through.
        let river = json!([
            {"kind": "level", "points": [[-266, 600, -6], [-266, -100, -6]], "width": 20, "edge": 4},
            {"kind": "water", "height": -1}]);
        for z in [0.2, 3.0] {
            let g = Ground::new(&spec(json!([[31, 32]]), river.clone()));
            let ends = [
                ramp([-22.0, -3.0], [-16.0, 3.0], [0.0, z]),
                ramp([16.0, -3.0], [22.0, 3.0], [z, 0.0]),
            ];
            let model = building([&ends[..], &[plate([-16.0, -3.0], [16.0, 3.0], z)]].concat());
            let mut all = [build(&model, &g, 0.0)];
            (all[0].facing, all[0].at[2]) = (0.0, 0.0);
            let g = with(g, &all);
            let under = go(&g, [-266.0, 240.0], [-266.0, 292.0], true).unwrap();
            assert!(under.blocked.is_empty(), "deck at {z}");
            assert!((under.swum - 52.0).abs() < 2.0, "{}", under.swum);
            let over = go(&g, [-240.0, 266.0], [-292.0, 266.0], false).unwrap();
            assert!(over.blocked.is_empty() && over.yards < 54.0, "deck at {z}");
        }
    }

    #[test]
    fn a_house_in_water_is_swum_to() {
        let basin = json!([{"kind": "hill", "at": [-266, 266], "height": -8, "radius": 110,
            "flat_radius": 60}, {"kind": "water", "height": -1}]);
        let g = Ground::new(&spec(json!([[31, 32]]), basin));
        // A platform just above the water, with a ramp into it.
        let model = building(vec![
            plate([0.0, -8.0], [12.0, 8.0], 0.0),
            ramp([-8.0, -4.0], [0.0, 4.0], [-4.0, 0.0]),
        ]);
        let mut all = [build(&model, &g, 0.0)];
        (all[0].facing, all[0].at[2]) = (0.0, -0.5);
        let g = with(g, &all);
        let to = g.spot(-260.0, 266.0, Some(-0.5)).unwrap();
        let from = g.spot(-370.0, 266.0, None).unwrap();
        let route = g.route(from, to, true).unwrap();
        assert!(
            route.blocked.is_empty() && route.swum > 40.0,
            "{}",
            route.swum
        );
        let route = g.route(from, to, false).unwrap();
        assert_eq!(route.blocked[0].water, ["water-2"]);
    }

    #[test]
    fn a_house_says_where_the_ground_does_not_fit() {
        let ramp = json!({"kind": "level", "points": [[-500, 266, 0], [-100, 266, 100]],
            "width": 400, "edge": 5});
        let mut g = Ground::new(&spec(json!([[31, 32]]), json!([ramp])));
        let model = house(false);
        // The ground rises 2 yards from the middle to a corner. That is as deep
        // as the walls go, but more than the floor is high.
        let said = g.settle(&[build(&model, &g, 0.0)], &[Some(0.0)]);
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(!said[0].contains("hangs") && said[0].contains("through its floor"));
        // If it stands on its walls instead, one side hangs in the air.
        let said = g.settle(&[build(&model, &g, 2.0)], &[Some(2.0)]);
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
        let said = g.settle(&[build(&model, &g, 2.0)], &[Some(2.0)]);
        assert!(said.is_empty(), "{said:?}");
    }

    #[test]
    fn a_house_on_another_need_not_fit_the_ground() {
        let mut g = Ground::new(&spec(json!([[31, 32]]), json!([])));
        let model = house(true);
        let high = [build(&model, &g, 9.0)];
        assert!(!g.settle(&high, &[Some(0.0)]).is_empty());
        assert!(g.settle(&high, &[None]).is_empty());
        assert_eq!(g.building_near(-266.0, 266.0, 0.0), Some(0));
    }

    /// A square house with a cellar, and stairs along x that lead down into it
    /// through its floor. `half` is half its width.
    fn with_cellar(half: f64) -> Model {
        let wall = |a: [f64; 2], b: [f64; 2]| upright(a, b, [-7.0, 5.0]);
        let below = |a: [f64; 2], b: [f64; 2]| {
            let mut ceiling = plate(a, b, -0.4);
            ceiling.iter_mut().for_each(|t| t.swap(1, 2));
            ceiling
        };
        let mut parts = vec![
            // The floor, with an opening from -4 to 4 and 2.4 yards wide.
            plate([-half, -half], [half, -1.2], 0.3),
            plate([-half, 1.2], [half, half], 0.3),
            plate([-half, -1.2], [-4.0, 1.2], 0.3),
            plate([4.0, -1.2], [half, 1.2], 0.3),
            plate([-half, -half], [half, half], 5.0),
            plate([-half, -half], [half, half], -6.0),
            // The ceiling of the cellar, with the same opening.
            below([-half, -half], [half, -1.2]),
            below([-half, 1.2], [half, half]),
            below([-half, -1.2], [-4.0, 1.2]),
            below([4.0, -1.2], [half, 1.2]),
            // Trim around the opening, between floor and ceiling.
            upright([-4.0, -1.2], [4.0, -1.2], [-0.4, 0.3]),
            upright([-4.0, 1.2], [4.0, 1.2], [-0.4, 0.3]),
            upright([-4.0, -1.2], [-4.0, 1.2], [-0.4, 0.3]),
            upright([4.0, -1.2], [4.0, 1.2], [-0.4, 0.3]),
            wall([-half, -half], [-half, half]),
            wall([-half, -half], [half, -half]),
            wall([-half, half], [half, half]),
            wall([half, -half], [half, -2.0]),
            wall([half, 2.0], [half, half]),
            // Below the door.
            upright([half, -2.0], [half, 2.0], [-7.0, 0.3]),
        ];
        for i in 0..14 {
            let (x, z) = (-4.0 + f64::from(i) * 8.0 / 14.0, 0.3 - f64::from(i) * 0.45);
            parts.push(plate([x, -1.2], [x + 8.0 / 14.0, 1.2], z));
        }
        drawn(Model::new(
            [[-half, -half, -7.0], [half, half, 5.0]],
            parts.concat(),
        ))
    }

    /// Draws the solid parts from both sides, but ceilings only from below.
    fn drawn(mut model: Model) -> Model {
        let is_ceiling = |[a, b, c]: &[[f64; 3]; 3]| {
            (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]) < 0.0
        };
        let all = model.solid.iter().map(|t| (*t, !is_ceiling(t)));
        model.drawn = all.collect();
        model
    }

    fn cellar_route(g: &Ground, at: [f64; 2]) -> Route {
        let down = g.spot(at[0] + 3.0, at[1] + 4.0, Some(-6.0)).unwrap();
        let outside = g.spot(at[0] + 30.0, at[1], None).unwrap();
        g.route(outside, down, true).unwrap()
    }

    #[test]
    fn the_ground_opens_over_a_cellar() {
        // Wide enough that no hole sticks out, wherever it stands.
        let model = with_cellar(14.0);
        for off in [0.0, 1.7, 5.0] {
            let mut g = Ground::new(&spec(json!([[31, 32]]), json!([])));
            let mut all = [build(&model, &g, 0.0)];
            (all[0].facing, all[0].at) = (0.0, [-266.0 - off, 266.0 + off, 0.0]);
            let at = [all[0].at[0], all[0].at[1]];
            assert_eq!(g.settle(&all, &[Some(0.0)]), [""; 0], "{off}");
            g.finish(&all);
            assert!(g.holes_for(0) > 0);
            // The way leads down there, and the header of the chunk has the hole.
            let route = cellar_route(&g, at);
            assert!(route.blocked.is_empty() && route.yards > 35.0, "{off}");
            let count: u32 = (0..256).map(|i| g.holes([31, 32], i).count_ones()).sum();
            assert_eq!(count as usize, g.holes_for(0));
            let [south, east] = [-at[0], TILE - at[1]];
            let (row, col) = ((south / HOLE) as usize, (east / HOLE) as usize);
            let bits = g.holes([31, 32], row / 4 * 16 + col / 4);
            assert_eq!(bits >> (row % 4 * 4 + col % 4) & 1, 1);
            assert!(g.is_open(at[0], at[1]) && g.is_floored(at[0], at[1]));
            assert!(!g.is_open(at[0] + 30.0, at[1]));
        }
        // It can stay full of earth, and other houses need no hole.
        for (model, filled) in [
            (&model, true),
            (&house(true), false),
            (&house(false), false),
        ] {
            let mut g = Ground::new(&spec(json!([[31, 32]]), json!([])));
            let all = [build(model, &g, 0.0)];
            if filled {
                g.filled.insert(all[0].id.clone());
            }
            assert_eq!(g.settle(&all, &[Some(0.0)]), [""; 0]);
            assert_eq!(g.holes_for(0), 0);
        }
    }

    #[test]
    fn a_hole_that_sticks_out_stays_shut_and_the_advice_fits() {
        let model = with_cellar(5.5);
        for facing in [0.0, 30.0] {
            let mut g = Ground::new(&spec(json!([[31, 32]]), json!([])));
            let mut all = [build(&model, &g, 0.0)];
            all[0].facing = facing;
            let said = g.settle(&all, &[Some(0.0)]);
            assert_eq!(said.len(), 1, "{said:?}");
            assert!(said[0].contains("stays shut") && g.holes_for(0) == 0);
            g.finish(&all);
            assert!(!cellar_route(&g, [-266.0, 266.0]).blocked.is_empty());

            let (_, advice) = said[0]
                .split_once("With at ")
                .expect("it says where it fits");
            let numbers: Vec<f64> = advice
                .split(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-'))
                .filter_map(|n| n.parse().ok())
                .collect();
            let at = [numbers[0], numbers[1]];
            assert!(flat_distance(at, [-266.0, 266.0]) < 0.8 * HOLE);
            let mut g = Ground::new(&spec(json!([[31, 32]]), json!([])));
            all[0].at = [at[0], at[1], 0.0];
            all[0].facing = numbers.get(2).copied().unwrap_or(facing);
            assert_eq!(g.settle(&all, &[Some(0.0)]), [""; 0]);
            g.finish(&all);
            assert!(cellar_route(&g, at).blocked.is_empty());
        }
    }

    /// A tunnel 40 yards long along x, open to the north. Its ceiling can only be
    /// seen from inside, but its mouth has a roof, rock and wide ground around it.
    fn tunnel() -> Model {
        let mut ceiling = plate([-20.0, -4.0], [13.0, 4.0], 6.0);
        ceiling.iter_mut().for_each(|t| t.swap(1, 2));
        let parts = [
            plate([-20.0, -4.0], [20.0, 4.0], 0.0),
            plate([20.0, -14.0], [30.0, 14.0], 0.0),
            ceiling,
            plate([13.0, -4.0], [20.0, 4.0], 7.0),
            upright([13.0, -4.0], [13.0, 4.0], [6.0, 7.0]),
            // Rock on both sides.
            plate([-20.0, -14.0], [20.0, -4.0], 7.0),
            plate([-20.0, 4.0], [20.0, 14.0], 7.0),
            upright([20.0, -14.0], [20.0, -4.0], [0.0, 7.0]),
            upright([20.0, 4.0], [20.0, 14.0], [0.0, 7.0]),
            upright([-20.0, -14.0], [20.0, -14.0], [0.0, 7.0]),
            upright([-20.0, 14.0], [20.0, 14.0], [0.0, 7.0]),
            upright([-20.0, -4.0], [20.0, -4.0], [0.0, 7.0]),
            upright([-20.0, 4.0], [20.0, 4.0], [0.0, 7.0]),
            upright([-20.0, -4.0], [-20.0, 4.0], [0.0, 7.0]),
        ];
        drawn(Model::new(
            [[-20.0, -14.0, 0.0], [30.0, 14.0, 9.0]],
            parts.concat(),
        ))
    }

    #[test]
    fn a_building_is_lifted_off_the_ground_on_its_floor() {
        let hall = |z: f64| {
            let roof = plate([-6.0, -6.0], [6.0, 6.0], 5.0);
            building(vec![plate([-6.0, -6.0], [6.0, 6.0], z), roof])
        };
        let g = Ground::new(&spec(json!([[31, 32]]), json!([])));
        let lift = |model: &Model| g.clear_floors(&build(model, &g, 0.0));
        // Just below the ground, high enough, and too deep for a small lift.
        assert!((lift(&hall(-0.16)) - 0.26).abs() < 0.01);
        assert!((lift(&hall(0.0)) - 0.1).abs() < 0.01);
        assert_eq!(lift(&hall(0.05)), 0.0);
        assert_eq!(lift(&hall(-0.4)), 0.0);
        // A ramp only passes the height of the ground, and a landing is small.
        let roof = plate([-6.0, -6.0], [6.0, 6.0], 5.0);
        let slope = ramp([-6.0, -6.0], [6.0, 6.0], [-2.0, 2.0]);
        assert_eq!(lift(&building(vec![slope, roof.clone()])), 0.0);
        let landing = plate([-1.0, -1.0], [1.0, 1.0], -0.1);
        assert_eq!(lift(&building(vec![landing, roof])), 0.0);
    }

    #[test]
    fn a_cave_says_what_hill_it_needs() {
        let model = tunnel();
        let about = below(&model, 0.0).unwrap();
        let (mouths, top) = about.cave.unwrap();
        assert!((top - 6.0).abs() < 0.01 && mouths[0].width > 20.0, "{top}");
        assert!(mouths[0].at[0] > 10.0 && mouths[0].at[2].abs() < 0.01);
        assert!(below(&house(false), 0.0).is_none());

        let place = |features| {
            let mut g = Ground::new(&spec(json!([[31, 32]]), features));
            let mut all = [build(&model, &g, 0.0)];
            (all[0].facing, all[0].at) = (0.0, [-266.0, 262.88, 0.0]);
            let said = g.settle(&all, &[Some(0.0)]);
            g.finish(&all);
            (g, said)
        };
        // On level ground, players would see into it from above.
        let (_, said) = place(json!([]));
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].contains("sticks out of the ground by up to 6.0 yd"));
        // In a plain that is too high, its mouth is buried.
        let (_, said) = place(
            json!([{"kind": "level", "points": [[-266, 266, 12]], "width": 200,
            "edge": 5}]),
        );
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].contains("is 12.0 yd below the ground"));
        // In a hill that is too low, the end of its rock stands in the air.
        let (_, said) = place(
            json!([{"kind": "level", "points": [[-305, 266, 6.4]], "width": 105,
            "edge": 1}]),
        );
        let rim = said.iter().find(|s| s.contains("rock ends in the air"));
        assert!(
            rim.is_some_and(|s| s.contains("has to be at 7.0 or higher")),
            "{said:?}"
        );
        // In a hill that starts behind the mouth, players walk in.
        let hill = json!([{"kind": "level", "points": [[-305, 266, 8]], "width": 105, "edge": 1}]);
        let (g, said) = place(hill);
        assert_eq!(said, [""; 0]);
        assert!(g.holes_for(0) > 0);
        let inside = g.spot(-280.0, 266.0, Some(0.0)).unwrap();
        let outside = g.spot(-200.0, 266.0, None).unwrap();
        assert!(g.route(outside, inside, true).unwrap().blocked.is_empty());
    }
}
