//! Floors in and around buildings.
//!
//! The rest of the map has one height for each cell of about a yard. Around a
//! building, each cell is split into 4x4 columns instead, and a column has any
//! number of floors above each other, the ground among them. This is how
//! AzerothCore's pathing tool sees the world too, only with other limits.

use super::{CELL, Ground, HEAD, SIDE, SWIM, TILE, WALKABLE, flat_distance, holes::Earth, tile_at};
use crate::{model::Placed, spec::Liquid};
use std::{
    collections::HashMap,
    sync::atomic::{AtomicUsize, Ordering},
    thread,
};

/// Columns along one side of a cell.
pub const PARTS: usize = 4;
pub const COLUMNS: usize = PARTS * PARTS;
/// Width of a column, about a quarter of a yard.
pub const COLUMN: f64 = CELL / PARTS as f64;
/// The highest step players can walk up, in yards. In the client, they could
/// walk up edges of 0.84 and 0.91, but not of 1.07 and 1.17. At its corner, they
/// got onto the one of 1.07 too, which routes don't count on.
pub const STEP: f64 = 0.9;
/// Parts of a building closer than this to each other are one piece.
const JOIN: f64 = 0.05;
/// Steeper than this, something is a wall, in degrees.
const UPRIGHT: f64 = 85.0;
/// Triangles that a thread takes at a time.
const BATCH: usize = 2000;
const NONE: u32 = u32::MAX;

/// Steps to the four columns or cells beside one: south or north, then east or
/// west.
const SIDES: [(isize, isize); 4] = [(-1, 0), (1, 0), (0, -1), (0, 1)];

#[derive(Clone, Copy, PartialEq)]
pub enum State {
    Free,
    Swim,
    /// Too close to a wall or an edge to stand there.
    Tight,
    Lava,
}

/// A place to stand in one column.
pub struct Node {
    /// Where the feet are.
    pub z: f32,
    /// The floor in this column. Lower than the feet halfway up a steep edge.
    base: f32,
    /// The lowest thing overhead.
    top: f32,
    column: u32,
    /// Index of the object it belongs to, or `NONE` for the ground.
    owner: u32,
    pub state: State,
}

impl Node {
    pub fn owner(&self) -> Option<usize> {
        (self.owner != NONE).then_some(self.owner as usize)
    }

    pub fn is_roofed(&self) -> bool {
        self.top.is_finite()
    }

    pub fn column(&self) -> usize {
        self.column as usize
    }

    /// Whether something this many yards above the feet is below the ceiling.
    pub fn is_under(&self, above: f64) -> bool {
        f64::from(self.z) + above < f64::from(self.top)
    }

    /// Whether a player can step from one to the other, if they are side by
    /// side. There is never more than one such floor in a column, because
    /// floors are farther apart than twice a step.
    fn meets(&self, other: &Self) -> bool {
        let (low, high) = (self.top.min(other.top), self.z.max(other.z));
        // From floor to floor, so that an edge isn't climbed in two halves.
        let up = high - self.base.min(other.base);
        f64::from(up) <= STEP && f64::from(low - high) >= HEAD
    }
}

/// The part of a solid triangle in one column.
struct Span {
    cell: u32,
    part: u8,
    /// Whether players can stand on it.
    floor: bool,
    /// Whether it faces down, like a ceiling. From above, players see through it.
    ceiling: bool,
    owner: u32,
    lo: f32,
    hi: f32,
}

/// The height of the highest triangle of some details in each column that they
/// touch: leaves, cloth and the like, which aren't solid but hide what is below.
pub fn details(
    ground: &Ground,
    triangles: impl Iterator<Item = [[f64; 3]; 3]>,
    mut visit: impl FnMut(usize, f64),
) {
    for triangle in triangles {
        cut(&triangle, |[row, col], _, _, hi| {
            let cell = ground.cell_of([row / PARTS, col / PARTS]);
            if let Some(columns) = cell.and_then(|c| ground.floors.columns_of(c)) {
                visit(columns.start + row % PARTS * PARTS + col % PARTS, hi);
            }
        });
    }
}

/// The level floors of a building's rooms, one for each column: how high it is, and
/// how far above the ground. Only the one closest to the ground counts. Rooms have
/// a ceiling, with room to stand.
pub fn level_floors(ground: &Ground, object: &Placed) -> Vec<(f64, f64)> {
    let mut columns: HashMap<[usize; 2], Vec<(f64, f64, bool)>> = HashMap::new();
    for triangle in object.solid() {
        let heights = triangle.map(|p| p[2]);
        let least = heights.into_iter().fold(f64::INFINITY, f64::min);
        let is_level = heights.iter().all(|z| z - least < JOIN);
        cut(&triangle, |column, [floor, _], lo, hi| {
            let part = (lo, hi, floor && is_level);
            columns.entry(column).or_default().push(part);
        });
    }
    let edge = 32.0 * TILE;
    let closest = |([row, col], mut parts): ([usize; 2], Vec<(f64, f64, bool)>)| {
        let at = |v: usize| edge - (v as f64 + 0.5) * COLUMN;
        let ground = ground.height(at(row), at(col))?;
        parts.sort_by(|a, b| a.0.total_cmp(&b.0));
        let floors = parts.iter().enumerate().filter_map(|(i, (_, z, floor))| {
            let next = parts[i + 1..].iter().find(|p| p.1 > z + JOIN)?;
            (*floor && next.0 - z >= HEAD).then_some((*z, z - ground))
        });
        floors.min_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
    };
    columns.into_iter().filter_map(closest).collect()
}

/// What is only worked out while looking for places to open the ground.
#[derive(Default)]
pub struct Look {
    /// The highest solid thing in each column that is at the ground or below it,
    /// except for ceilings. Infinitely low if there is nothing.
    pub under: Vec<f32>,
    /// Columns with nothing of a building above the ground.
    pub sky: Vec<bool>,
    /// The height of the ceiling in columns where nothing covers it, or NaN.
    pub lids: Vec<f32>,
    /// Nodes where the floor ends in the open, with nothing below, and on which
    /// of the four sides: north, south, west or east.
    pub ledges: Vec<(u32, usize)>,
}

/// What is next to a column.
enum Beside {
    Column(usize),
    /// A cell of the map that has no columns.
    Cell(usize),
    Edge,
}

#[derive(Default)]
pub struct Floors {
    /// For each cell of the map, the number of its columns' first group, or
    /// `NONE`. Empty if the map has no buildings.
    slots: Vec<u32>,
    /// The cell of each slot, and the four beside it.
    cells: Vec<u32>,
    around: Vec<[u32; 4]>,
    /// A building in each slot, or `NONE`.
    owners: Vec<u32>,
    /// Where the nodes of each column start.
    first: Vec<u32>,
    pub nodes: Vec<Node>,
    pub look: Option<Look>,
}

impl Floors {
    pub fn new(ground: &Ground, objects: &[Placed]) -> Self {
        let every: Vec<usize> = (0..objects.len()).collect();
        let (buildings, models): (Vec<usize>, Vec<usize>) =
            every.iter().partition(|i| objects[**i].building.is_some());
        if buildings.is_empty() {
            return Self::default();
        }
        let mut parts = rasterize(ground, objects, &buildings, |_| true);

        // Every cell with a part of a building, and the ones around those, so
        // that nothing solid touches the edge.
        let mut slots = vec![NONE; ground.tiles.len() * SIDE * SIDE];
        let mut cells: Vec<u32> = vec![];
        for span in parts.iter().flatten() {
            if slots[span.cell as usize] == NONE {
                slots[span.cell as usize] = 0;
                cells.push(span.cell);
            }
        }
        for i in 0..cells.len() {
            for (cell, _) in ground.neighbours(cells[i] as usize) {
                if slots[cell] == NONE {
                    slots[cell] = 0;
                    cells.push(cell as u32);
                }
            }
        }
        cells.sort_unstable();
        for (slot, cell) in (0u32..).zip(&cells) {
            slots[*cell as usize] = slot;
        }
        let beside = |cell: &u32| {
            SIDES.map(|(down, right)| {
                let next = ground.next_cell(*cell as usize, down, right);
                next.map_or(NONE, |c| c as u32)
            })
        };
        let around = cells.iter().map(beside).collect();
        let mut owners = vec![NONE; cells.len()];
        for span in parts.iter().flatten() {
            owners[slots[span.cell as usize] as usize] = span.owner;
        }

        // Trees, barrels and the like only matter here if they are close.
        let close = |o: &Placed| {
            let [lo, hi] = o.extent();
            let steps = |axis: usize| ((hi[axis] - lo[axis]) / CELL) as usize + 1;
            (0..=steps(0)).any(|i| {
                (0..=steps(1)).any(|j| {
                    let cell = ground.cell_at(lo[0] + i as f64 * CELL, lo[1] + j as f64 * CELL);
                    cell.is_some_and(|c| slots[c] != NONE)
                })
            })
        };
        let models: Vec<usize> = models.into_iter().filter(|i| close(&objects[*i])).collect();
        parts.extend(rasterize(ground, objects, &models, |cell| {
            slots[cell] != NONE
        }));

        // Sorted by column.
        let column = |s: &Span| slots[s.cell as usize] as usize * COLUMNS + usize::from(s.part);
        let mut starts = vec![0u32; cells.len() * COLUMNS + 1];
        for span in parts.iter().flatten() {
            starts[column(span) + 1] += 1;
        }
        for i in 1..starts.len() {
            starts[i] += starts[i - 1];
        }
        let mut next = starts.clone();
        let mut order: Vec<(u32, u32)> = vec![(0, 0); starts[starts.len() - 1] as usize];
        for (p, part) in (0u32..).zip(&parts) {
            for (i, span) in (0u32..).zip(part) {
                let at = &mut next[column(span)];
                order[*at as usize] = (p, i);
                *at += 1;
            }
        }

        let mut floors = Self {
            slots,
            cells,
            around,
            owners,
            first: vec![],
            nodes: vec![],
            look: None,
        };
        let looks = !matches!(ground.earth, Earth::There);
        let in_column = |column: usize| {
            let these = starts[column] as usize..starts[column + 1] as usize;
            let these = order[these].iter();
            these.map(|(p, i)| &parts[*p as usize][*i as usize])
        };
        let stacks = floors.each_part(|columns| {
            let (mut nodes, mut counts) = (vec![], vec![]);
            let (mut under, mut sky, mut lids) = (vec![], vec![], vec![]);
            let mut spans: Vec<&Span> = vec![];
            for column in columns {
                spans.clear();
                spans.extend(in_column(column));
                let before = nodes.len();
                let at = floors.middle(ground, column);
                let is_hole = ground
                    .holes
                    .contains_key(&Ground::hole_of(floors.cells[column / COLUMNS] as usize));
                stand(ground, at, column, is_hole, &mut spans, &mut nodes);
                counts.push((nodes.len() - before) as u32);
                if looks {
                    let height = ground.height(at[0], at[1]).expect("columns lie on tiles");
                    let reach = (height + STEP) as f32;
                    let below = spans.iter().filter(|s| !s.ceiling && s.lo <= reach);
                    under.push(below.map(|s| s.hi).fold(f32::NEG_INFINITY, f32::max));
                    sky.push(spans.iter().all(|s| s.hi <= reach));
                    let highest = |ceiling: bool| {
                        let these = spans.iter().filter(|s| s.ceiling == ceiling);
                        these.map(|s| s.hi).fold(f32::NEG_INFINITY, f32::max)
                    };
                    let (lid, cover) = (highest(true), highest(false));
                    lids.push(if lid > cover + JOIN as f32 {
                        lid
                    } else {
                        f32::NAN
                    });
                }
            }
            (nodes, counts, under, sky, lids)
        });
        floors.first.push(0);
        let mut look = Look::default();
        for (nodes, counts, under, sky, lids) in stacks {
            look.under.extend(under);
            look.sky.extend(sky);
            look.lids.extend(lids);
            for count in counts {
                floors
                    .first
                    .push(floors.first[floors.first.len() - 1] + count);
            }
            floors.nodes.extend(nodes);
        }

        if looks {
            let ends = floors.each_part(|columns| {
                let nodes = floors.first[columns.start]..floors.first[columns.end];
                let end = |n: u32| {
                    let node = &floors.nodes[n as usize];
                    let head = node.z + HEAD as f32;
                    let is_end = |side: &usize| match floors.beside(node.column(), *side) {
                        Beside::Column(next) => in_column(next).all(|s| s.lo >= head),
                        Beside::Cell(_) => true,
                        Beside::Edge => false,
                    };
                    let side = (0..4).filter(|_| node.owner != NONE).find(is_end)?;
                    Some((n, side))
                };
                nodes.filter_map(end).collect::<Vec<_>>()
            });
            look.ledges = ends.concat();
            floors.look = Some(look);
        }

        // A body needs room on all four sides.
        let tight = floors.each_part(|columns| {
            let nodes = floors.first[columns.start]..floors.first[columns.end];
            let cramped = |n: &u32| (0..4).any(|side| !floors.is_open(ground, *n as usize, side));
            nodes.filter(cramped).collect::<Vec<_>>()
        });
        for node in tight.into_iter().flatten() {
            let state = &mut floors.nodes[node as usize].state;
            if *state != State::Lava {
                *state = State::Tight;
            }
        }
        floors
    }

    /// Does some work on all columns, split over threads, in order.
    fn each_part<T: Send>(&self, work: impl Fn(std::ops::Range<usize>) -> T + Sync) -> Vec<T> {
        let columns = self.cells.len() * COLUMNS;
        let part = columns.div_ceil(workers()).max(1);
        let work = &work;
        thread::scope(|scope| {
            let threads: Vec<_> = (0..columns)
                .step_by(part)
                .map(|start| scope.spawn(move || work(start..(start + part).min(columns))))
                .collect();
            let join = |t: thread::ScopedJoinHandle<T>| t.join().expect("finding floors panicked");
            threads.into_iter().map(join).collect()
        })
    }

    /// Whether a cell is split into columns.
    pub fn has(&self, cell: usize) -> bool {
        self.slots.get(cell).is_some_and(|slot| *slot != NONE)
    }

    /// A building with a part in a cell.
    pub fn owner(&self, cell: usize) -> Option<usize> {
        let owner = self.owners[*self.slots.get(cell).filter(|s| **s != NONE)? as usize];
        (owner != NONE).then_some(owner as usize)
    }

    /// The columns of a cell, if it is split into any.
    pub fn columns_of(&self, cell: usize) -> Option<std::ops::Range<usize>> {
        let slot = *self.slots.get(cell).filter(|s| **s != NONE)? as usize;
        Some(slot * COLUMNS..(slot + 1) * COLUMNS)
    }

    /// A building in the cell of a column.
    pub fn owner_of_column(&self, column: usize) -> Option<usize> {
        self.owner(self.cells[column / COLUMNS] as usize)
    }

    /// Whether a column is next to a cell without columns.
    pub fn is_at_rim(&self, column: usize) -> bool {
        (0..4).any(|side| matches!(self.beside(column, side), Beside::Cell(_)))
    }

    /// The up to four columns beside one.
    pub fn columns_beside(&self, column: usize, mut visit: impl FnMut(usize)) {
        for side in 0..4 {
            if let Beside::Column(next) = self.beside(column, side) {
                visit(next);
            }
        }
    }

    /// World `[x, y]` of the middle of a column.
    pub fn middle(&self, ground: &Ground, column: usize) -> [f64; 2] {
        let [x, y] = ground.position(self.cells[column / COLUMNS] as usize);
        let part = column % COLUMNS;
        let off = |i: usize| (i as f64 + 0.5) * COLUMN - CELL / 2.0;
        [x - off(part / PARTS), y - off(part % PARTS)]
    }

    pub fn position(&self, ground: &Ground, node: usize) -> [f64; 2] {
        self.middle(ground, self.nodes[node].column as usize)
    }

    /// The cell that a node is in.
    pub fn cell(&self, node: usize) -> usize {
        self.cells[self.nodes[node].column as usize / COLUMNS] as usize
    }

    /// The nodes above each other at a point, from the lowest. None if there are
    /// no columns there.
    pub fn at(&self, ground: &Ground, x: f64, y: f64) -> Option<std::ops::Range<usize>> {
        let cell = ground.cell_at(x, y)?;
        let slot = *self.slots.get(cell).filter(|s| **s != NONE)? as usize;
        let [cx, cy] = ground.position(cell);
        let part = |v: f64| (((v + CELL / 2.0) / COLUMN) as usize).min(PARTS - 1);
        Some(self.of_column(slot * COLUMNS + part(cx - x) * PARTS + part(cy - y)))
    }

    /// All nodes in a cell.
    pub fn in_cell(&self, cell: usize) -> std::ops::Range<usize> {
        match self.slots.get(cell) {
            Some(slot) if *slot != NONE => {
                let start = *slot as usize * COLUMNS;
                self.first[start] as usize..self.first[start + COLUMNS] as usize
            }
            _ => 0..0,
        }
    }

    fn of_column(&self, column: usize) -> std::ops::Range<usize> {
        self.first[column] as usize..self.first[column + 1] as usize
    }

    fn beside(&self, column: usize, side: usize) -> Beside {
        let (slot, part) = (column / COLUMNS, column % COLUMNS);
        let (down, right) = SIDES[side];
        let row = (part / PARTS) as isize + down;
        let col = (part % PARTS) as isize + right;
        let size = PARTS as isize;
        let part = (row.rem_euclid(size) * size + col.rem_euclid(size)) as usize;
        if (0..size).contains(&row) && (0..size).contains(&col) {
            return Beside::Column(slot * COLUMNS + part);
        }
        match self.around[slot][side] {
            NONE => Beside::Edge,
            cell => match self.slots[cell as usize] {
                NONE => Beside::Cell(cell as usize),
                slot => Beside::Column(slot as usize * COLUMNS + part),
            },
        }
    }

    /// Whether a node is level with the open ground.
    fn meets_ground(&self, ground: &Ground, node: usize) -> bool {
        let [x, y] = self.position(ground, node);
        let feet = ground.feet(x, y).unwrap_or(f64::NEG_INFINITY);
        let Node { z, base, .. } = self.nodes[node];
        (f64::from(z) - feet).max(feet - f64::from(base)) <= STEP
    }

    fn next_to(&self, node: usize, column: usize) -> Option<usize> {
        let mut nodes = self.of_column(column);
        nodes.find(|other| self.nodes[node].meets(&self.nodes[*other]))
    }

    fn is_open(&self, ground: &Ground, node: usize, side: usize) -> bool {
        match self.beside(self.nodes[node].column as usize, side) {
            Beside::Column(column) => self.next_to(node, column).is_some(),
            Beside::Cell(_) => self.meets_ground(ground, node),
            Beside::Edge => true,
        }
    }

    /// The nodes that a player can step to from one, with the two that a
    /// diagonal step passes, and the cell of open ground beside it.
    pub fn links(
        &self,
        ground: &Ground,
        node: usize,
        mut to_node: impl FnMut(usize, Option<[usize; 2]>),
        mut to_cell: impl FnMut(usize),
    ) {
        let column = self.nodes[node].column as usize;
        let sides: [Option<usize>; 4] =
            std::array::from_fn(|side| match self.beside(column, side) {
                Beside::Column(next) => self.next_to(node, next),
                Beside::Cell(cell) => {
                    if self.meets_ground(ground, node) {
                        to_cell(cell);
                    }
                    None
                }
                Beside::Edge => None,
            });
        for next in sides.into_iter().flatten() {
            to_node(next, None);
        }
        let step = |from: usize, side: usize| {
            let column = self.nodes[from].column as usize;
            match self.beside(column, side) {
                Beside::Column(next) => self.next_to(from, next),
                _ => None,
            }
        };
        for down in 0..2 {
            for right in 2..4 {
                if let (Some(a), Some(b)) = (sides[down], sides[right])
                    && let Some(corner) = step(a, right)
                    && step(b, down) == Some(corner)
                {
                    to_node(corner, Some([a, b]));
                }
            }
        }
    }

    /// The nodes along the side of a split cell that faces a cell of open
    /// ground, given as the step from that to the split one.
    pub fn along(
        &self,
        ground: &Ground,
        cell: usize,
        step: (isize, isize),
        mut visit: impl FnMut(usize),
    ) {
        let start = self.slots[cell] as usize * COLUMNS;
        for i in 0..PARTS {
            let part = match step {
                (1, 0) => i,
                (-1, 0) => (PARTS - 1) * PARTS + i,
                (0, 1) => i * PARTS,
                _ => i * PARTS + PARTS - 1,
            };
            for node in self.of_column(start + part) {
                if self.meets_ground(ground, node) {
                    visit(node);
                }
            }
        }
    }

    /// The nearest node with room to stand that can be stepped to from a tight
    /// one within a yard, because players can stand closer to walls than this.
    pub fn with_room(&self, ground: &Ground, node: usize) -> usize {
        let start = self.position(ground, node);
        let (mut seen, mut i) = (vec![node], 0);
        while i < seen.len() {
            let here = seen[i];
            if self.nodes[here].state != State::Tight {
                return here;
            }
            let mut found = vec![];
            self.links(ground, here, |next, _| found.push(next), |_| ());
            for next in found {
                let near = flat_distance(self.position(ground, next), start) <= 1.0;
                if near && !seen.contains(&next) {
                    seen.push(next);
                }
            }
            i += 1;
        }
        node
    }

    /// Square yards of floor of each object: reached from outside, and under a
    /// roof but not reached, with the lowest and highest that is reached.
    pub fn sums(&self, objects: usize, reached: impl Fn(usize) -> bool) -> Vec<Sum> {
        let mut sums = vec![Sum::default(); objects];
        for (i, node) in self.nodes.iter().enumerate() {
            let Some(owner) = node.owner().filter(|_| node.state == State::Free) else {
                continue;
            };
            let (sum, z) = (&mut sums[owner], f64::from(node.z));
            if reached(i) {
                sum.reached += COLUMN * COLUMN;
                sum.lowest = sum.lowest.min(z);
                sum.highest = sum.highest.max(z);
            } else if node.is_roofed() {
                sum.missed += COLUMN * COLUMN;
            }
        }
        sums
    }
}

/// How much of a building's floors players can reach.
#[derive(Clone)]
pub struct Sum {
    pub reached: f64,
    pub missed: f64,
    pub lowest: f64,
    pub highest: f64,
}

impl Default for Sum {
    fn default() -> Self {
        Self {
            reached: 0.0,
            missed: 0.0,
            lowest: f64::INFINITY,
            highest: f64::NEG_INFINITY,
        }
    }
}

fn workers() -> usize {
    thread::available_parallelism().map_or(1, |n| n.get().min(8))
}

/// Cuts the solid triangles of some objects into columns, in the cells that
/// are wanted.
fn rasterize(
    ground: &Ground,
    objects: &[Placed],
    which: &[usize],
    wanted: impl Fn(usize) -> bool + Sync,
) -> Vec<Vec<Span>> {
    let batches: Vec<(usize, usize)> = which
        .iter()
        .flat_map(|i| {
            let count = objects[*i].model.solid.len();
            (0..count).step_by(BATCH).map(move |start| (*i, start))
        })
        .collect();
    let next = AtomicUsize::new(0);
    let work = || {
        let mut out = vec![];
        while let Some((i, start)) = batches.get(next.fetch_add(1, Ordering::Relaxed)) {
            for triangle in objects[*i].solid().skip(*start).take(BATCH) {
                cut(&triangle, |[row, col], [floor, ceiling], lo, hi| {
                    let Some(cell) = ground.cell_of([row / PARTS, col / PARTS]) else {
                        return;
                    };
                    if wanted(cell) {
                        out.push(Span {
                            cell: cell as u32,
                            part: (row % PARTS * PARTS + col % PARTS) as u8,
                            floor,
                            ceiling,
                            owner: *i as u32,
                            lo: lo as f32,
                            hi: hi as f32,
                        });
                    }
                });
            }
        }
        out
    };
    thread::scope(|scope| {
        let threads: Vec<_> = (0..workers()).map(|_| scope.spawn(work)).collect();
        let join = |t: thread::ScopedJoinHandle<_>| t.join().expect("cutting walls panicked");
        threads.into_iter().map(join).collect()
    })
}

/// Calls `visit` with every column that a triangle touches, counted south and
/// east from the corner of the world, whether players can stand on it, whether it
/// faces down, and its lowest and highest point in there.
fn cut(triangle: &[[f64; 3]; 3], mut visit: impl FnMut([usize; 2], [bool; 2], f64, f64)) {
    let [a, b, c] = triangle;
    let (u, v) = (
        [0, 1, 2].map(|i| b[i] - a[i]),
        [0, 1, 2].map(|i| c[i] - a[i]),
    );
    let up = u[0] * v[1] - u[1] * v[0];
    let aside = (u[1] * v[2] - u[2] * v[1]).hypot(u[2] * v[0] - u[0] * v[2]);
    let floor = up > 0.0 && aside.atan2(up).to_degrees() < WALKABLE;
    let ceiling = up < 0.0 && aside.atan2(-up).to_degrees() < UPRIGHT;
    let edge = 32.0 * TILE;
    let shape = triangle.map(|p| [(edge - p[0]) / COLUMN, (edge - p[1]) / COLUMN, p[2]]);
    let range = |shape: &[[f64; 3]], axis: usize| {
        let values = shape.iter().map(|p| p[axis]);
        let least = values.clone().fold(f64::INFINITY, f64::min);
        (least, values.fold(f64::NEG_INFINITY, f64::max))
    };
    let (first, last) = range(&shape, 0);
    let (mut row, mut strip) = (Vec::with_capacity(8), Vec::with_capacity(8));
    let mut piece = Vec::with_capacity(8);
    for r in first.max(0.0) as usize..=last.max(0.0) as usize {
        keep(&shape, 0, r as f64, 1.0, &mut strip);
        keep(&strip, 0, r as f64 + 1.0, -1.0, &mut row);
        if row.is_empty() {
            continue;
        }
        let (first, last) = range(&row, 1);
        for c in first.max(0.0) as usize..=last.max(0.0) as usize {
            keep(&row, 1, c as f64, 1.0, &mut strip);
            keep(&strip, 1, c as f64 + 1.0, -1.0, &mut piece);
            if !piece.is_empty() {
                let (lo, hi) = range(&piece, 2);
                visit([r, c], [floor, ceiling], lo, hi);
            }
        }
    }
}

/// The part of a flat shape on one side of a line across the map.
fn keep(shape: &[[f64; 3]], axis: usize, at: f64, side: f64, out: &mut Vec<[f64; 3]>) {
    out.clear();
    for (i, a) in shape.iter().enumerate() {
        let b = &shape[(i + 1) % shape.len()];
        let (da, db) = ((a[axis] - at) * side, (b[axis] - at) * side);
        if da >= 0.0 {
            out.push(*a);
        }
        if da * db < 0.0 {
            let t = da / (da - db);
            out.push([0, 1, 2].map(|k| a[k] + t * (b[k] - a[k])));
        }
    }
}

/// Finds the places to stand in one column. `is_hole` says that the ground is left
/// out there.
fn stand(
    ground: &Ground,
    at: [f64; 2],
    column: usize,
    is_hole: bool,
    spans: &mut [&Span],
    out: &mut Vec<Node>,
) {
    let [x, y] = at;
    let height = ground.height(x, y).expect("columns lie on tiles") as f32;
    let earth = Span {
        cell: 0,
        part: 0,
        ceiling: false,
        floor: ground.slope(x, y).is_some_and(|s| s.0 < WALKABLE),
        owner: NONE,
        lo: height,
        hi: height,
    };
    spans.sort_unstable_by(|a, b| a.lo.total_cmp(&b.lo));

    /// Solid parts without room between them.
    struct Block {
        lo: f32,
        hi: f32,
        owner: u32,
        /// The highest floor in it.
        floor: f32,
    }
    let mut blocks: Vec<Block> = Vec::with_capacity(8);
    let below = spans.partition_point(|s| s.lo <= height);
    let (under, over) = spans.split_at(below);
    let is_gone = match &ground.earth {
        Earth::There => is_hole,
        Earth::Nowhere => true,
        Earth::OutOfRooms(filled) => cuts_a_room(height, under, over, filled),
    };
    for span in under
        .iter()
        .copied()
        .chain((!is_gone).then_some(&earth))
        .chain(over.iter().copied())
    {
        let floor = if span.floor {
            span.hi
        } else {
            f32::NEG_INFINITY
        };
        match blocks.last_mut() {
            Some(last) if span.lo <= last.hi + JOIN as f32 => {
                last.floor = last.floor.max(floor);
                // A floor flat on the ground counts as the building's.
                if span.hi > last.hi || last.owner == NONE && span.hi == last.hi {
                    last.owner = span.owner;
                }
                last.hi = last.hi.max(span.hi);
            }
            _ => blocks.push(Block {
                lo: span.lo,
                hi: span.hi,
                owner: span.owner,
                floor,
            }),
        }
    }

    let water = ground.depth(x, y);
    let water = water.map(|(depth, source)| (height + depth as f32, source.liquid));
    // Players climb over anything low that stands on a floor.
    let mut floor_below = f32::NEG_INFINITY;
    for (i, block) in blocks.iter().enumerate() {
        let top = blocks.get(i + 1).map_or(f32::INFINITY, |b| b.lo);
        let base = block.floor.max(floor_below);
        let floor = block.hi - base <= STEP as f32;
        floor_below = if floor { block.hi } else { f32::NEG_INFINITY };
        let mut node = Node {
            z: block.hi,
            base,
            top,
            column: column as u32,
            owner: block.owner,
            state: State::Free,
        };
        let mut stands = floor;
        if let Some((surface, liquid)) = water
            && (block.hi..top).contains(&surface)
        {
            if liquid == Liquid::Lava {
                node.state = State::Lava;
            } else if surface - SWIM as f32 > block.hi {
                node.state = State::Swim;
                node.z = surface - SWIM as f32;
                node.base = node.z;
                node.owner = NONE;
                stands = true;
            }
        }
        if stands && f64::from(top - node.z) >= HEAD {
            out.push(node);
        }
    }
}

/// Whether the ground runs between a floor and the ceiling above it, with room
/// to stand. The spans below and above it are sorted by their lowest point.
fn cuts_a_room(height: f32, under: &[&Span], over: &[&Span], filled: &[bool]) -> bool {
    let Some(top) = under.iter().max_by(|a, b| a.hi.total_cmp(&b.hi)) else {
        return false;
    };
    let floors = under.iter().filter(|s| s.floor).map(|s| s.hi);
    let floor = floors.fold(f32::NEG_INFINITY, f32::max);
    let ceiling = over.first().map_or(f32::INFINITY, |s| s.lo);
    top.hi < height
        && top.hi - floor <= STEP as f32
        && f64::from(ceiling - top.hi) >= HEAD
        && !filled.get(top.owner as usize).copied().unwrap_or(false)
}

impl Ground {
    /// The cell at some cells south and east of the corner of the world.
    fn cell_of(&self, [row, col]: [usize; 2]) -> Option<usize> {
        let tile = [col / SIDE, row / SIDE];
        let index = self.tiles.iter().position(|t| *t == tile)?;
        Some((index * SIDE + row % SIDE) * SIDE + col % SIDE)
    }

    /// Where a player's feet are on open ground, standing or swimming.
    pub(super) fn feet(&self, x: f64, y: f64) -> Option<f64> {
        tile_at(x, y)?;
        let depth = self.depth(x, y).map_or(0.0, |d| d.0);
        Some(self.height(x, y)? + (depth - SWIM).max(0.0))
    }
}
