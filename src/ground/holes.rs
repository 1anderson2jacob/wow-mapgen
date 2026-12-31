//! Holes in the ground, so that players get into cellars, mines and caves.
//!
//! The client can leave out squares of a fixed grid, four by four to a chunk. A
//! building needs those where the ground runs through a room that players would
//! get into without it. But a square is far wider than most stairs, and where it
//! sticks out beyond the building, players fall out of the world. Such a square
//! stays shut, and a warning says where the building would fit. Blizzard's maps
//! have the same holes: hardly any of them leaves a gap.

use super::{
    CELL, Ground, HEAD, Mesh, SIDE, corner, distance_to_shape, flat_distance,
    floors::{COLUMN, PARTS, STEP, State, details},
    sight::Scene,
};
use crate::{
    model::{Model, Placed, Point},
    spec::{CHUNK, TILE, Tile},
};
use std::{
    collections::{HashMap, HashSet},
    hash::{DefaultHasher, Hash, Hasher},
    sync::{Arc, LazyLock, Mutex},
    thread,
};

/// Side of a hole, in yards.
pub const HOLE: f64 = CHUNK / 4.0;
/// Walking cells along the side of a hole, and columns.
const CELLS: usize = SIDE / HOLES;
const ACROSS: usize = CELLS * PARTS;
/// Holes along the side of a tile.
const HOLES: usize = 64;

/// Ground this far above a floor shows in a room, in yards. Lower than a step, it
/// is in nobody's way.
const SHOWS: f64 = 0.1;
/// Square yards of underground room that are worth a hole.
const ROOM: f64 = 10.0;
/// Yards that players may step down where the ground was, outside of any room.
const PIT: f64 = 3.0;
/// How long the edge may be, in yards, where ground that stays shows beside the
/// open part of a room. More than this can be a sheet of grass over the stairs, or
/// a slope that fills half of a mouth.
const EDGE: f64 = 1.0;
/// The ground at a mouth is this much lower than the floor behind its lip, on
/// Blizzard's maps, in yards. The lip itself goes much deeper.
const SILL: f64 = 0.5;
/// Square yards of a hole where players may fall out of the world, see the void or
/// fall into a pit. Nearly all of Blizzard's have less. They hide some of the void
/// behind rocks, so theirs show more of it.
const LEAK: Flaws = Flaws {
    fall: 0.5,
    void: 1.0,
    pit: 8.0,
};
/// The same for the search for a better place, which only looks at the sum.
const ROUGH: f64 = 1.0;
/// Places to try, at least this many yards apart.
const TRIES: usize = 24;
/// Buildings with more places to stand than this take long, so they get fewer.
const HUGE: (usize, usize) = (300_000, 8);
const APART: f64 = 0.9;
/// Share of the underground rooms that may stay shut without a warning.
const NOOK: f64 = 0.1;
/// Square yards of ceiling with nothing above it that make a building a cave,
/// if they are also this share of its rooms. Mines, dens and tunnels have more
/// than 0.4 and ogre mounds 0.26, nearly all other buildings less than 0.2.
const CAVE: (f64, f64) = (40.0, 0.25);
/// How far a ceiling may stick out of the ground, in yards, and on how many
/// square yards.
const BARE: (f64, f64) = (0.3, 5.0);
/// How far the rock of a cave may end above the ground, in yards, and for how many
/// yards, looked at in steps of this many.
const RIM: (f64, f64, f64) = (0.3, 2.0, 0.5);
/// Cloth this little below a ceiling still hides it, in yards.
const DETAIL: f64 = 0.5;
/// Width of the rings around a mouth in which its floor is measured, in yards, and
/// how many there are.
const RING: f64 = 3.0;
const RINGS: usize = 14;
/// The least width of a mouth, in yards, and how far apart its parts may be.
const MOUTH: f64 = 2.0;
const BESIDE: f64 = 5.0;

/// How to take the ground while looking for holes.
#[derive(Default)]
pub enum Earth {
    /// As it is on the map.
    #[default]
    There,
    /// Gone wherever it runs through a room, except in the buildings that are
    /// marked here.
    OutOfRooms(Vec<bool>),
    /// Gone everywhere.
    Nowhere,
}

/// Square yards of a square that make it unfit to open.
#[derive(Clone, Copy, Default, PartialEq)]
struct Flaws {
    fall: f64,
    void: f64,
    pit: f64,
}

/// What would be wrong at one column.
#[derive(Clone, Copy, PartialEq)]
enum Flaw {
    None,
    Fall,
    Void,
    Pit,
}

impl Flaws {
    fn is_fit(&self) -> bool {
        self.fall <= LEAK.fall && self.void <= LEAK.void && self.pit <= LEAK.pit
    }
}

/// What digging for a group of buildings came to.
struct Dug {
    /// With the index of the building that each is for.
    holes: HashMap<usize, usize>,
    caves: HashSet<usize>,
    warnings: Vec<(usize, String)>,
}

/// Looking for places takes time, and most calls ask about the same buildings on
/// the same ground again.
static DUG: LazyLock<Mutex<HashMap<u64, Arc<Dug>>>> = LazyLock::new(Mutex::default);
const REMEMBERED: usize = 1000;

/// What opening the ground for some buildings comes to.
struct Opened {
    /// The squares to open, with a building that each is for.
    holes: HashMap<usize, usize>,
    /// For each building, square yards of its underground rooms that players
    /// reach if the ground is gone from all rooms, and with these holes.
    rooms: Vec<[f64; 2]>,
    /// Columns where the ground is in the way, by building, counted south and
    /// east from the corner of the world.
    needs: Vec<Vec<[i64; 2]>>,
    /// Columns that have something of a building to stand on, or hide the void.
    covered: HashSet<[i64; 2]>,
    /// For each building, the longest edge between ground that stays in the way in
    /// its rooms and what is open beside it.
    left: Vec<f64>,
    /// For each cave, how far the ground covers the open place before its rooms,
    /// and where most.
    yards: Vec<(f64, Point)>,
    /// For each building, the shut square with most ground in the way, and its
    /// middle.
    gaps: Vec<(Flaws, [f64; 2])>,
    /// The ceilings of each building that nothing covers.
    lids: Vec<Lid>,
    caves: Vec<bool>,
}

impl Opened {
    /// Whether players get into all rooms of a building, with no ground left in
    /// their way.
    fn is_done(&self, building: usize) -> bool {
        let [all, reached] = self.rooms[building];
        all - reached <= ROOM.max(NOOK * all) && self.left[building] <= EDGE
    }
}

/// A way out of a building, where its floor ends in the open.
pub struct Mouth {
    /// The middle of that edge, at the height that the ground should have there.
    pub at: Point,
    /// Yards from there to where the rooms have a roof. A hill can start there.
    pub roof: f64,
    pub width: f64,
    /// Which way it opens: 0 north, 1 south, 2 west or 3 east.
    pub side: usize,
}

/// The rooms of a building that players would find below the ground, in the
/// building's own axes.
pub struct Below {
    /// Its lowest floor.
    pub lowest: f64,
    /// If it has to be covered by a hill: its mouths, the widest first, and its
    /// highest ceiling that nothing covers.
    pub cave: Option<(Vec<Mouth>, f64)>,
}

/// What there is of a building below some height, going by its shape alone.
pub fn below(model: &Model, plane: f64) -> Option<Below> {
    // Its front faces north here, so west is its left.
    let [lo, hi] = model.bounds;
    // In the middle of nine tiles, well below their ground.
    let middle = [0, 1].map(|i| (lo[i] + hi[i]) / 2.0);
    let across = (0..2).map(|i| hi[i] - lo[i]).fold(0.0, f64::max);
    let around = if across < 0.9 * TILE {
        31..=31
    } else {
        30..=32
    };
    let tiles = around
        .clone()
        .flat_map(|a| around.clone().map(move |b| [a, b]));
    let tiles: Vec<Tile> = tiles.collect();
    let top = hi[2] + 10.0;
    let mut ground = Ground {
        meshes: vec![Mesh::level(top); tiles.len()],
        tiles,
        earth: Earth::Nowhere,
        ..Ground::default()
    };
    let at = middle.map(|m| TILE / 2.0 - m);
    let placed = Placed {
        id: String::new(),
        unique: 0,
        path: "",
        model,
        at: [at[0], at[1], 0.0],
        facing: 0.0,
        lean: [0.0; 2],
        scale: 1.0,
        building: Some(0),
        room: None,
    };
    let some = [placed];
    ground.finish(&some);
    let lid = &ground.lids(&some)[0];
    let rooms = ground.all_rooms(1)[0];
    let mut mouths = ground.mouths();
    for mouth in &mut mouths {
        mouth.at[0] -= at[0];
        mouth.at[1] -= at[1];
    }
    mouths.sort_by(|a, b| b.width.total_cmp(&a.width));
    let is_cave = lid.is_cave(rooms) && mouths.first().is_some_and(|m| m.at[2] < lid.top);
    // Hollow foundations don't count: players have to get there from above.
    let nodes = || {
        let nodes = ground.floors.nodes.iter().enumerate();
        let own = nodes.filter(|(_, n)| n.owner().is_some() && n.state == State::Free);
        own.map(|(i, n)| (ground.regions_at[ground.spot_of(i)], n))
    };
    let above = nodes().filter(|(_, n)| f64::from(n.z) > plane - STEP);
    let entered: HashSet<u32> = above.map(|(region, _)| region).collect();
    let mut deep: Vec<f64> = nodes()
        .filter(|(region, n)| n.is_roofed() && entered.contains(region))
        .map(|(_, n)| f64::from(n.z))
        .filter(|z| *z < plane - HEAD)
        .collect();
    let is_deep = deep.len() as f64 * COLUMN * COLUMN > ROOM;
    deep.sort_by(f64::total_cmp);
    (is_cave || is_deep).then(|| Below {
        lowest: deep.first().copied().unwrap_or(plane),
        cave: is_cave.then_some((mouths, lid.top)),
    })
}

impl Ground {
    /// The square of the grid that a cell is in, numbered like the cells.
    pub(super) fn hole_of(cell: usize) -> usize {
        cell / SIDE / CELLS * HOLES + cell % SIDE / CELLS
    }

    /// Whether the ground is left out at a point.
    pub fn is_open(&self, x: f64, y: f64) -> bool {
        let cell = self.cell_at(x, y);
        cell.is_some_and(|cell| self.holes.contains_key(&Self::hole_of(cell)))
    }

    /// The holes of a chunk as its header has them: 4x4 bits, the lowest for the
    /// north-west one, then east.
    pub fn holes(&self, tile: Tile, chunk: usize) -> u16 {
        let index = self.tiles.iter().position(|t| *t == tile);
        let index = index.expect("the tile is on the map");
        let (row, col) = (chunk / 16 * 4, chunk % 16 * 4);
        (0..16)
            .filter(|bit| {
                let hole = (index * HOLES + row + bit / 4) * HOLES + col + bit % 4;
                self.holes.contains_key(&hole)
            })
            .fold(0, |bits, bit| bits | 1 << bit)
    }

    /// How many holes there are for a building, by its index.
    pub fn holes_for(&self, building: usize) -> usize {
        self.holes.values().filter(|b| **b == building).count()
    }

    /// Opens the ground where it keeps players out of the rooms of buildings.
    /// Returns warnings where that can't be done, or where a cave doesn't fit the
    /// ground, each with the index of its building. `usual` is as for `settle`.
    pub(super) fn dig(
        &mut self,
        objects: &[Placed],
        usual: &[Option<f64>],
    ) -> Vec<(usize, String)> {
        let deep: Vec<usize> = (0..objects.len())
            .filter(|i| usual[*i].is_some() && objects[*i].building.is_some())
            .filter(|i| !self.filled.contains(&objects[*i].id))
            .filter(|i| self.goes_deep(&objects[*i]) || shows_ceilings(objects[*i].model))
            .collect();
        let mut groups: Vec<Vec<usize>> = vec![];
        let mut done: HashSet<usize> = HashSet::new();
        for &first in &deep {
            if done.contains(&first) {
                continue;
            }
            // Together with whatever is close enough to share a hole.
            let mut group = vec![first];
            let mut next = 0;
            while next < group.len() {
                let here = group[next];
                next += 1;
                if !deep.contains(&here) {
                    continue;
                }
                for (i, o) in objects.iter().enumerate() {
                    if o.building.is_some() && !group.contains(&i) && touch(&objects[here], o) {
                        group.push(i);
                    }
                }
            }
            done.extend(&group);
            groups.push(group);
        }

        let this = &*self;
        let work = |group: &Vec<usize>| {
            let some: Vec<Placed> = group.iter().map(|i| objects[*i].clone()).collect();
            let wanted: Vec<bool> = group.iter().map(|i| deep.contains(i)).collect();
            let planes = group
                .iter()
                .map(|i| objects[*i].at[2] - usual[*i].unwrap_or(0.0));
            let planes: Vec<f64> = planes.collect();
            let (mut part, tiles) = this.part(&some)?;
            let key = part.key(&some, &wanted, &planes);
            if let Some(dug) = DUG.lock().expect("nobody panicked").get(&key) {
                return Some((dug.clone(), tiles));
            }
            let warnings = part.dig_group(&some, &wanted, &planes);
            let dug = Arc::new(Dug {
                holes: part.holes,
                caves: part.caves,
                warnings,
            });
            let mut known = DUG.lock().expect("nobody panicked");
            if known.len() >= REMEMBERED {
                known.clear();
            }
            known.insert(key, dug.clone());
            Some((dug, tiles))
        };
        // A few at a time, because each is split over threads again.
        let mut dug = vec![];
        for some in groups.chunks(4) {
            dug.extend(thread::scope(|scope| {
                let threads: Vec<_> = some.iter().map(|g| scope.spawn(|| work(g))).collect();
                let join = |t: thread::ScopedJoinHandle<_>| t.join().expect("digging panicked");
                threads.into_iter().map(join).collect::<Vec<_>>()
            }));
        }
        let mut warnings = vec![];
        for (group, dug) in groups.iter().zip(dug) {
            let Some((dug, tiles)) = dug else {
                continue;
            };
            let said = dug.warnings.iter();
            warnings.extend(said.map(|(i, text)| (group[*i], text.clone())));
            self.caves.extend(dug.caves.iter().map(|i| group[*i]));
            for (hole, owner) in &dug.holes {
                // Back to the numbers of the whole map.
                let size = HOLES * HOLES;
                let hole = tiles[hole / size] * size + hole % size;
                self.holes.insert(hole, group[*owner]);
                let cells = Self::cells_of(hole).map(|cell| (cell, group[*owner]));
                self.buildings_at.extend(cells);
            }
        }
        warnings
    }

    /// Whether some of a building's floors are well below the ground. Quick, and
    /// says yes too often.
    pub(super) fn goes_deep(&self, object: &Placed) -> bool {
        object.solid().any(|[a, b, c]| {
            let up = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
            let middle = [0, 1, 2].map(|i| (a[i] + b[i] + c[i]) / 3.0);
            let ground = || self.height(middle[0], middle[1]);
            up > 0.1
                && [a, b, c, middle]
                    .iter()
                    .any(|p| ground().is_some_and(|ground| p[2] < ground - HEAD))
        })
    }

    /// The tiles around some buildings as a ground of their own, and the numbers
    /// that these tiles have on the whole map.
    fn part(&self, objects: &[Placed]) -> Option<(Self, Vec<usize>)> {
        let near = |tile: &Tile| {
            let [north, west] = corner(*tile);
            objects.iter().any(|o| {
                let [lo, hi] = o.extent();
                lo[0] - HOLE < north
                    && hi[0] + HOLE > north - TILE
                    && lo[1] - HOLE < west
                    && hi[1] + HOLE > west - TILE
            })
        };
        let tiles: Vec<usize> = (0..self.tiles.len())
            .filter(|i| near(&self.tiles[*i]))
            .collect();
        let part = Self {
            tiles: tiles.iter().map(|i| self.tiles[*i]).collect(),
            meshes: tiles.iter().map(|i| self.meshes[*i].clone()).collect(),
            water: self.water.part(&tiles),
            ..Self::default()
        };
        (!tiles.is_empty()).then_some((part, tiles))
    }

    /// A number for all that `dig_group` depends on.
    fn key(&self, some: &[Placed], wanted: &[bool], planes: &[f64]) -> u64 {
        let mut hash = DefaultHasher::new();
        let mut add = |v: f64| v.to_bits().hash(&mut hash);
        for mesh in &self.meshes {
            mesh.heights().for_each(&mut add);
        }
        for (o, plane) in some.iter().zip(planes) {
            o.at.into_iter().for_each(&mut add);
            o.lean.into_iter().for_each(&mut add);
            [o.facing, *plane].into_iter().for_each(&mut add);
        }
        self.water.hash_into(&mut hash);
        self.tiles.hash(&mut hash);
        wanted.hash(&mut hash);
        for o in some {
            (o.path, &o.id, o.building).hash(&mut hash);
            (o.model.solid.len(), o.model.drawn.len()).hash(&mut hash);
        }
        hash.finish()
    }

    /// `dig` for buildings that are close to each other, on a ground of their
    /// own. `wanted` says which may have holes.
    fn dig_group(
        &mut self,
        some: &[Placed],
        wanted: &[bool],
        plane: &[f64],
    ) -> Vec<(usize, String)> {
        let mut warnings = vec![];
        let mut opened = self.open(some, wanted, false);
        for i in (0..some.len()).filter(|i| wanted[*i]) {
            let all = opened.rooms[i][0];
            let lid = &opened.lids[i];
            let is_cave = opened.caves[i];
            if is_cave {
                self.caves.insert(i);
            }
            let id = &some[i].id;
            if !opened.is_done(i) {
                // Players would only get stuck in it.
                opened.holes.retain(|_, owner| *owner != i);
                // A house that the slope reaches into needs level ground, not a hole.
                self.finish(some);
                let meant = is_cave || self.has_cellar(i, plane[i]);
                let (by, [x, y, z]) = opened.yards[i];
                if meant && opened.gaps[i].0.is_fit() && by > STEP {
                    let text = format!(
                        "{id} can't be entered: the hill covers the open place in front of its \
                         rooms, by up to {by:.1} yd at {x:.0}, {y:.0}, where its floor is at \
                         {z:.1}. Let the hill start farther back, where the rock of the cave has \
                         a roof; find_assets says how far that is from its mouth"
                    );
                    warnings.push((i, text));
                } else if meant && !opened.gaps[i].0.is_fit() {
                    let fit = self.fitting(some, wanted, i, &opened);
                    let text = shut(&some[i], opened.gaps[i], is_cave, fit);
                    warnings.push((i, text));
                }
            } else if is_cave && all < ROOM {
                warnings.extend(self.buried(some, i).map(|text| (i, text)));
            }
            let rim = is_cave.then(|| self.rim(&some[i], some)).flatten();
            // The eaves of a crypt aren't meant to be in a hill.
            let in_hill = || {
                let below = below(some[i].model, plane[i] - some[i].at[2]);
                below.is_some_and(|b| b.cave.is_some())
            };
            let rim = rim.filter(|_| in_hill());
            if let Some((yards, by, [x, y, z])) = rim {
                let text = format!(
                    "{id} is a cave whose rock ends in the air, up to {by:.1} yd above the ground and \
                     over {yards:.0} yd: it looks like a thin sheet there. At {x:.0}, {y:.0} the \
                     ground has to be at {z:.1} or higher"
                );
                warnings.push((i, text));
            }
            if is_cave && lid.out > BARE.1 {
                let [x, y, z] = lid.worst;
                let text = format!(
                    "{id} is a cave, and its ceiling sticks out of the ground by up to {:.1} yd, on \
                     about {:.0} sq yd: from outside, players would see through it. At {x:.0}, {y:.0} \
                     the ground has to be at {:.1} or higher. inspect shows where the ground is too \
                     low",
                    lid.by,
                    lid.out,
                    z + BARE.0
                );
                warnings.push((i, text));
            }
        }
        self.holes = opened.holes;
        warnings
    }

    /// Finds the squares to open, and leaves the ground with these holes. `is_try`
    /// is quicker, but only says whether a place is good.
    fn open(&mut self, some: &[Placed], wanted: &[bool], is_try: bool) -> Opened {
        self.holes.clear();
        self.earth = Earth::OutOfRooms(wanted.iter().map(|w| !w).collect());
        self.finish(some);
        let before = self.deep_rooms(some.len());
        let (lids, all) = (self.lids(some), self.all_rooms(some.len()));
        let caves = lids.iter().zip(all).map(|(lid, all)| lid.is_cave(all));
        let caves: Vec<bool> = caves.collect();
        let nodes = &self.floors.nodes;

        // Which squares, and whether the ground there is really in the way.
        // With the square yards where it is.
        let mut squares: HashMap<usize, f64> = HashMap::new();
        let mut owners: HashMap<usize, HashSet<usize>> = HashMap::new();
        let mut needs = vec![vec![]; some.len()];
        let mut kept = vec![false; nodes.len()];
        let mut yards = vec![(0.0, [0.0; 3]); some.len()];
        for room in self.underground() {
            let mut here: Vec<usize> = room.iter().filter_map(|i| nodes[*i].owner()).collect();
            here.sort_unstable();
            here.dedup();
            let caves: &Vec<bool> = &caves;
            let is_cave = here.iter().any(|o| caves[*o]);
            for i in room {
                let above = self.above(i);
                // The rock around the mouth of a cave is meant to be in the hill.
                if is_cave && !nodes[i].is_roofed() {
                    if let Some(owner) = nodes[i].owner().filter(|o| above > yards[*o].0) {
                        let [x, y] = self.floors.position(self, i);
                        yards[owner] = (above, [x, y, f64::from(nodes[i].z)]);
                    }
                    continue;
                }
                kept[i] = true;
                if !nodes[i].is_under(above) {
                    continue;
                }
                let square = Self::hole_of(self.floors.cell(i));
                let blocks = above > STEP;
                *squares.entry(square).or_default() += if blocks { COLUMN * COLUMN } else { 0.0 };
                owners.entry(square).or_default().extend(&here);
                if blocks {
                    let place = column_at(self.floors.position(self, i));
                    here.iter().for_each(|o| needs[*o].push(place));
                }
            }
        }

        if squares.is_empty() {
            // Nothing to open, so there is nothing to try out either.
            self.earth = Earth::There;
            return Opened {
                holes: HashMap::new(),
                rooms: before.iter().map(|b| [*b; 2]).collect(),
                needs,
                covered: HashSet::new(),
                left: vec![0.0; some.len()],
                yards,
                gaps: vec![(Flaws::default(), [0.0; 2]); some.len()],
                lids,
                caves,
            };
        }
        let mut gap = self.gaps(&kept);
        let scene = Scene::new(some);
        self.look_through(&scene, squares.keys().copied(), is_try, &mut gap);
        let mut covered = HashSet::new();
        for (column, flaw) in gap.iter().enumerate() {
            if *flaw == Flaw::None {
                covered.insert(column_at(self.floors.middle(self, column)));
            }
        }
        let mut holes = HashMap::new();
        let mut gaps = vec![(Flaws::default(), [0.0; 2]); some.len()];
        let mut left = vec![0.0; some.len()];
        // The square with most ground in the way is the one that matters.
        let mut most = vec![0.0; some.len()];
        for (square, blocks) in squares {
            let flaws = self.gap_in(square, &gap);
            if flaws.is_fit() {
                let owner = owners[&square].iter().min();
                holes.insert(square, *owner.expect("a room has an owner"));
            } else if blocks > 0.0 {
                for owner in &owners[&square] {
                    if blocks > most[*owner] {
                        most[*owner] = blocks;
                        gaps[*owner] = (flaws, self.middle_of(square));
                    }
                }
            }
        }

        for (square, edge) in self.edges(&scene, &kept, &holes) {
            for owner in owners.get(&square).into_iter().flatten() {
                left[*owner] = edge.max(left[*owner]);
            }
        }

        self.earth = Earth::There;
        self.holes.clone_from(&holes);
        let after = if is_try && holes.is_empty() {
            vec![0.0; some.len()]
        } else {
            self.finish(some);
            self.deep_rooms(some.len())
        };
        let rooms = before.iter().zip(after);
        Opened {
            holes,
            rooms: rooms.map(|(before, after)| [*before, after]).collect(),
            needs,
            covered,
            left,
            yards,
            gaps,
            lids,
            caves,
        }
    }

    /// Yards from a node up to the ground.
    fn above(&self, node: usize) -> f64 {
        let [x, y] = self.floors.position(self, node);
        let ground = self.height(x, y).expect("nodes lie on tiles");
        ground - f64::from(self.floors.nodes[node].z)
    }

    fn is_node_reached(&self, node: usize) -> bool {
        let near = self.floors.with_room(self, node);
        self.is_reached(self.regions_at[self.spot_of(near)])
    }

    /// The nodes below the ground that players reach, by the rooms and stairs
    /// that they make up. Leaves out what holds no real room.
    fn underground(&self) -> Vec<Vec<usize>> {
        let nodes = &self.floors.nodes;
        let mut below: Vec<bool> = (0..nodes.len())
            .map(|i| nodes[i].state != State::Lava && self.above(i) > SHOWS)
            .collect();
        let mut out = vec![];
        for start in 0..nodes.len() {
            if !below[start] || !self.is_node_reached(start) {
                continue;
            }
            below[start] = false;
            let (mut room, mut next) = (vec![start], 0);
            while next < room.len() {
                let mut found = vec![];
                let visit = |node, _: Option<[usize; 2]>| found.push(node);
                self.floors.links(self, room[next], visit, |_| ());
                for node in found {
                    if std::mem::replace(&mut below[node], false) {
                        room.push(node);
                    }
                }
                next += 1;
            }
            let deep = room
                .iter()
                .filter(|i| nodes[**i].is_roofed() && self.above(**i) > HEAD);
            if deep.count() as f64 * COLUMN * COLUMN >= ROOM {
                out.push(room);
            }
        }
        out
    }

    /// Square yards of floor under a roof in each building.
    fn all_rooms(&self, count: usize) -> Vec<f64> {
        let mut out = vec![0.0; count];
        for node in self.floors.nodes.iter().filter(|n| n.is_roofed()) {
            if let Some(owner) = node.owner() {
                out[owner] += COLUMN * COLUMN;
            }
        }
        out
    }

    /// Square yards of each building's rooms well below the ground that players
    /// reach.
    fn deep_rooms(&self, count: usize) -> Vec<f64> {
        let mut out = vec![0.0; count];
        for (i, node) in self.floors.nodes.iter().enumerate() {
            let Some(owner) = node.owner().filter(|_| node.is_roofed()) else {
                continue;
            };
            let is_room = matches!(node.state, State::Free | State::Swim);
            let is_reached = || self.is_reached(self.regions_at[self.spot_of(i)]);
            if is_room && self.above(i) > HEAD && is_reached() {
                out[owner] += COLUMN * COLUMN;
            }
        }
        out
    }

    /// Whether a building has rooms that are meant to be below the ground.
    fn has_cellar(&self, building: usize, plane: f64) -> bool {
        let nodes = self.floors.nodes.iter().enumerate();
        let deep = nodes.filter(|(i, n)| {
            n.owner() == Some(building)
                && n.is_roofed()
                && f64::from(n.z) < plane - super::CELLAR
                && self.above(*i) > HEAD
        });
        deep.count() as f64 * COLUMN * COLUMN > ROOM
    }

    /// For each column, whether players would fall there if the ground were gone:
    /// out of the world, or into a pit that belongs to no room. `kept` marks the
    /// nodes of the rooms.
    fn gaps(&self, kept: &[bool]) -> Vec<Flaw> {
        let floors = &self.floors;
        let look = floors.look.as_ref().expect("looked around");
        let bare = |column: usize| look.under[column] == f32::NEG_INFINITY;
        let mut gap = vec![Flaw::None; look.under.len()];
        let mut open: Vec<usize> = vec![];
        let mut in_room = vec![false; gap.len()];
        for (i, node) in floors.nodes.iter().enumerate() {
            in_room[node.column()] |= kept[i];
            let is_ground = node.owner().is_none() && bare(node.column());
            if is_ground && gap[node.column()] == Flaw::None && self.is_node_reached(i) {
                gap[node.column()] = Flaw::Fall;
                open.push(node.column());
            }
        }
        for column in 0..gap.len() {
            let [x, y] = floors.middle(self, column);
            let ground = self.height(x, y).expect("columns lie on tiles");
            let is_pit = look.sky[column] && ground - f64::from(look.under[column]) > PIT;
            // Steep ground has no nodes. It counts if it isn't shut in by walls.
            let is_rim = bare(column) && floors.is_at_rim(column);
            if gap[column] != Flaw::None || in_room[column] {
                continue;
            }
            if is_rim {
                gap[column] = Flaw::Fall;
                open.push(column);
            } else if is_pit {
                // Without anything to land on, it is no pit.
                gap[column] = if bare(column) { Flaw::Fall } else { Flaw::Pit };
            }
        }
        while let Some(column) = open.pop() {
            floors.columns_beside(column, |next| {
                if bare(next) && gap[next] == Flaw::None {
                    gap[next] = Flaw::Fall;
                    open.push(next);
                }
            });
        }
        gap
    }

    /// Marks the columns where players would see the void if the ground were gone,
    /// in some squares and those around them.
    fn look_through(
        &self,
        scene: &Scene,
        squares: impl Iterator<Item = usize>,
        is_try: bool,
        gap: &mut [Flaw],
    ) {
        let mut near: HashSet<usize> = HashSet::new();
        for square in squares {
            if is_try {
                // Not if it is out of the question already.
                if self.gap_in(square, gap).is_fit() {
                    near.insert(square);
                }
                continue;
            }
            let cell = square / HOLES * CELLS * SIDE + square % HOLES * CELLS;
            for (down, right) in (-1..=1).flat_map(|i| (-1..=1).map(move |j| (i, j))) {
                let step = CELLS as isize;
                near.extend(
                    self.next_cell(cell, down * step, right * step)
                        .map(Self::hole_of),
                );
            }
        }
        // Every other column, and only where nothing is wrong yet.
        let mut spots: Vec<usize> = vec![];
        for square in near {
            for cell in Self::cells_of(square) {
                let columns = self.floors.columns_of(cell).into_iter().flatten();
                spots.extend(
                    columns.filter(|c| c % 2 == 0 && c / PARTS % 2 == 0 && gap[*c] == Flaw::None),
                );
            }
        }
        let part = spots.len().div_ceil(8).max(1);
        let seen: Vec<usize> = thread::scope(|scope| {
            let work = |some: &[usize]| {
                let shows = |c: &usize| {
                    let [x, y] = self.floors.middle(self, *c);
                    self.shows_void(scene, x, y)
                };
                some.iter().copied().filter(shows).collect::<Vec<_>>()
            };
            let threads: Vec<_> = spots
                .chunks(part)
                .map(|some| scope.spawn(move || work(some)))
                .collect();
            let join = |t: thread::ScopedJoinHandle<_>| t.join().expect("looking around panicked");
            threads.into_iter().flat_map(join).collect()
        });
        for column in seen {
            for next in [column, column + 1, column + PARTS, column + PARTS + 1] {
                if gap[next] == Flaw::None {
                    gap[next] = Flaw::Void;
                }
            }
        }
    }

    /// The cells of a square.
    fn cells_of(square: usize) -> impl Iterator<Item = usize> {
        let (row, col) = (square / HOLES * CELLS, square % HOLES * CELLS);
        (0..CELLS * CELLS).map(move |i| (row + i / CELLS) * SIDE + col + i % CELLS)
    }

    /// World `[x, y]` of the middle of a square.
    fn middle_of(&self, square: usize) -> [f64; 2] {
        let [north, west] = corner(self.tiles[square / (HOLES * HOLES)]);
        let (row, col) = (square / HOLES % HOLES, square % HOLES);
        [
            north - (row as f64 + 0.5) * HOLE,
            west - (col as f64 + 0.5) * HOLE,
        ]
    }

    /// What would be wrong with a square if it were open.
    fn gap_in(&self, square: usize, gap: &[Flaw]) -> Flaws {
        let mut sum = Flaws::default();
        for cell in Self::cells_of(square) {
            let Some(columns) = self.floors.columns_of(cell) else {
                sum.fall += CELL * CELL;
                continue;
            };
            for column in columns {
                match gap[column] {
                    Flaw::None => {}
                    Flaw::Fall => sum.fall += COLUMN * COLUMN,
                    Flaw::Void => sum.void += COLUMN * COLUMN,
                    Flaw::Pit => sum.pit += COLUMN * COLUMN,
                }
            }
        }
        sum
    }

    /// For shut squares, how long the edge is where their ground stays beside the
    /// open part of a room and shows there, even if it is only a thin strip along
    /// a wall.
    fn edges(
        &self,
        scene: &Scene,
        kept: &[bool],
        holes: &HashMap<usize, usize>,
    ) -> HashMap<usize, f64> {
        // Just beyond the line between two squares.
        const BEYOND: f64 = COLUMN / 2.0 + 0.03;
        const SIDES: [(f64, f64); 4] = [(1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)];
        let nodes = &self.floors.nodes;
        let mut found: HashMap<(usize, usize), f64> = HashMap::new();
        for i in (0..nodes.len()).filter(|i| kept[*i]) {
            let here = Self::hole_of(self.floors.cell(i));
            let above = self.above(i);
            if !holes.contains_key(&here) || above <= SHOWS || !nodes[i].is_under(above) {
                continue;
            }
            let [x, y] = self.floors.position(self, i);
            for (north, west) in SIDES {
                let (x, y) = (x + north * BEYOND, y + west * BEYOND);
                let Some(there) = self.cell_at(x, y).map(Self::hole_of) else {
                    continue;
                };
                if !holes.contains_key(&there) && self.is_seen(scene, x, y) {
                    *found.entry((here, there)).or_default() += COLUMN;
                }
            }
        }
        let mut out: HashMap<usize, f64> = HashMap::new();
        for ((_, there), edge) in found {
            let longest = out.entry(there).or_default();
            *longest = edge.max(*longest);
        }
        out
    }

    /// The nearest place and facing where a building's rooms can be opened. Each
    /// is tried out, because the ground may be different there.
    fn fitting(
        &mut self,
        some: &[Placed],
        wanted: &[bool],
        which: usize,
        opened: &Opened,
    ) -> Option<([f64; 2], f64)> {
        // Whatever isn't near it only takes time.
        let near: Vec<usize> = (0..some.len())
            .filter(|i| touch(&some[which], &some[*i]))
            .collect();
        let which = near.iter().position(|i| *i == which)?;
        let wanted: Vec<bool> = near.iter().map(|i| wanted[*i]).collect();
        let some: Vec<Placed> = near.iter().map(|i| some[*i].clone()).collect();
        let needs = &opened.needs[near[which]];
        // The grid looks the same from all four sides.
        let straight = (some[which].facing / 90.0).round() * 90.0;
        let mut facings = vec![some[which].facing];
        if (straight - facings[0]).abs() > 0.1 {
            facings.push(straight);
        }
        let is_huge = self.floors.nodes.len() > HUGE.0;
        let tries = if is_huge { HUGE.1 } else { TRIES };
        for facing in facings {
            let mut all = some.clone();
            all[which].facing = facing;
            let places = if facing == some[which].facing {
                shifts(needs, &opened.covered)
            } else {
                let turned = self.open(&all, &wanted, false);
                shifts(&turned.needs[which], &turned.covered)
            };
            let turned = all;
            for [south, east] in places.into_iter().take(tries) {
                let mut all = turned.clone();
                let [x, y, z] = all[which].at;
                // As it is shown, so that this very place is tried.
                let round = |v: f64| (v * 100.0).round() / 100.0;
                let (nx, ny) = (
                    round(x - south as f64 * COLUMN),
                    round(y - east as f64 * COLUMN),
                );
                let (Some(old), Some(new)) = (self.height(x, y), self.height(nx, ny)) else {
                    continue;
                };
                all[which].at = [nx, ny, z - old + new];
                let opened = self.open(&all, &wanted, true);
                if opened.rooms[which][0] >= ROOM && opened.is_done(which) {
                    return Some(([nx, ny], facing.rem_euclid(360.0)));
                }
            }
        }
        None
    }

    /// Says where the way into a building's rooms is, if it is in the ground or
    /// above it.
    fn buried(&mut self, some: &[Placed], which: usize) -> Option<String> {
        self.earth = Earth::Nowhere;
        self.finish(&some[which..=which]);
        let mouths = self.mouths();
        self.earth = Earth::There;
        let off = |m: &Mouth| Some(self.height(m.at[0], m.at[1])? - m.at[2]);
        let mouths = mouths.iter().filter_map(|m| Some((off(m)?, m.at)));
        let (off, [x, y, z]) = mouths.min_by(|a, b| a.0.abs().total_cmp(&b.0.abs()))?;
        if off.abs() <= STEP {
            return None;
        }
        let raise = off.abs();
        let (where_, how) = if off > 0.0 {
            ("below", "higher")
        } else {
            ("above", "lower")
        };
        Some(format!(
            "{} can't be entered: its mouth at {x:.0}, {y:.0} is {raise:.1} yd {where_} the ground. \
             Either the ground there has to be at {z:.1}, with the hill rising behind it, or the \
             building needs a raise that is {raise:.1} {how}",
            some[which].id
        ))
    }

    /// The mouths of the largest rooms of the only building, on a ground without
    /// any earth.
    fn mouths(&self) -> Vec<Mouth> {
        let nodes = &self.floors.nodes;
        let mut sizes: HashMap<u32, usize> = HashMap::new();
        for i in 0..nodes.len() {
            let region = self.regions_at[self.spot_of(i)];
            if region > 0 && nodes[i].is_roofed() && self.above(i) > HEAD {
                *sizes.entry(region).or_default() += 1;
            }
        }
        let largest = sizes.into_iter().max_by_key(|(r, size)| (*size, *r));
        let (Some((rooms, _)), Some(look)) = (largest, &self.floors.look) else {
            return vec![];
        };
        let mut left: Vec<(Point, usize)> = look
            .ledges
            .iter()
            .map(|(i, side)| (*i as usize, *side))
            .filter(|(i, _)| {
                let near = self.floors.with_room(self, *i);
                self.regions_at[self.spot_of(near)] == rooms
            })
            .map(|(i, side)| {
                let [x, y] = self.floors.position(self, i);
                ([x, y, f64::from(nodes[i].z)], side)
            })
            .collect();
        let mut out = vec![];
        while let Some(first) = left.pop() {
            let (mut edge, mut next) = (vec![first], 0);
            while next < edge.len() {
                let here = edge[next];
                let (here, _) = here;
                let near = |(p, _): &mut (Point, usize)| {
                    flat_distance([p[0], p[1]], [here[0], here[1]]) < BESIDE
                        && (p[2] - here[2]).abs() < STEP
                };
                edge.extend(left.extract_if(.., near));
                next += 1;
            }
            let range = |k: usize| {
                let values = edge.iter().map(|(p, _)| p[k]);
                let least = values.clone().fold(f64::INFINITY, f64::min);
                values.fold(f64::NEG_INFINITY, f64::max) - least
            };
            let width = range(0).hypot(range(1));
            if width < MOUTH {
                continue;
            }
            let mean = |k: usize| edge.iter().map(|(p, _)| p[k]).sum::<f64>() / edge.len() as f64;
            let count = |side: &usize| edge.iter().filter(|(_, s)| s == side).count();
            let (x, y) = (mean(0), mean(1));
            // The floor behind the lip, by the distance from it.
            let mut rings: Vec<Vec<(f64, bool)>> = vec![vec![]; RINGS];
            for (i, node) in nodes.iter().enumerate() {
                let ring = flat_distance(self.floors.position(self, i), [x, y]) / RING;
                if ring < RINGS as f64 && self.regions_at[self.spot_of(i)] == rooms {
                    rings[ring as usize].push((f64::from(node.z), node.is_roofed()));
                }
            }
            let middle = |ring: &mut Vec<(f64, bool)>| {
                ring.sort_by(|a, b| a.0.total_cmp(&b.0));
                ring.get(ring.len() / 2).map(|n| n.0)
            };
            let floor = rings[..2].iter_mut().filter_map(middle);
            let floor = floor.fold(mean(2), f64::max);
            let is_roofed = |ring: &Vec<(f64, bool)>| {
                !ring.is_empty() && 2 * ring.iter().filter(|n| n.1).count() > ring.len()
            };
            out.push(Mouth {
                at: [x, y, (floor - SILL).max(mean(2))],
                roof: rings.iter().position(is_roofed).unwrap_or(RINGS) as f64 * RING,
                width,
                side: (0..4).max_by_key(count).expect("there are four"),
            });
        }
        out
    }

    /// Where the rock of a cave simply ends above the ground, with nothing below
    /// it: how long that rim is, how far above the ground at most, and where.
    fn rim(&self, object: &Placed, some: &[Placed]) -> Option<(f64, f64, Point)> {
        let scene = Scene::new(some);
        let turn = object.turn();
        let (mut yards, mut worst) = (0.0, (0.0, [0.0; 3]));
        for [a, b] in rims(&object.model.drawn) {
            let [a, b] = [a, b].map(|p| object.to_world(turn, p));
            // All along it, because its ends may be much higher than its middle.
            let steps = (flat_distance([a[0], a[1]], [b[0], b[1]]) / RIM.2)
                .ceil()
                .max(1.0);
            for step in 0..=steps as usize {
                let [x, y, z] = [0, 1, 2].map(|i| a[i] + (b[i] - a[i]) * step as f64 / steps);
                let Some(ground) = self.height(x, y) else {
                    continue;
                };
                let by = z - ground;
                // Something may be right below it, such as the rock that a boulder is
                // on.
                if by > RIM.0 && !scene.is_above([x, y, z], RIM.0) && self.is_outside(x, y) {
                    yards += RIM.2;
                    if by > worst.0 {
                        worst = (by, [x, y, z]);
                    }
                }
            }
        }
        (yards > RIM.1).then_some((yards, worst.0, worst.1))
    }

    /// Whether players can be on the ground at a point or right beside it.
    fn is_outside(&self, x: f64, y: f64) -> bool {
        const BESIDE: [(f64, f64); 5] =
            [(0.0, 0.0), (0.7, 0.0), (-0.7, 0.0), (0.0, 0.7), (0.0, -0.7)];
        BESIDE.iter().any(|(north, west)| {
            let (x, y) = (x + north, y + west);
            match self.floors.at(self, x, y) {
                Some(mut nodes) => nodes.any(|i| {
                    let node = &self.floors.nodes[i];
                    node.owner().is_none() && self.is_reached(self.regions_at[self.spot_of(i)])
                }),
                None => self.region(x, y).is_some_and(|r| self.is_reached(r)),
            }
        })
    }

    /// For each building, its ceilings that nothing covers from above.
    fn lids(&self, some: &[Placed]) -> Vec<Lid> {
        let mut out = vec![Lid::default(); some.len()];
        let look = self.floors.look.as_ref().expect("looked around");
        // Cloth and leaves on top hide it as well.
        let mut lids = look.lids.clone();
        for o in some {
            let turn = o.turn();
            let world = o.model.details.iter();
            let world = world.map(|t| t.map(|p| o.to_world(turn, p)));
            // Seen from below, a cave often has a second skin just under the first.
            let world = world.filter(|[a, b, c]| {
                (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]) > 0.0
            });
            details(self, world, |column, z| {
                if z > f64::from(lids[column]) - DETAIL {
                    lids[column] = f32::NAN;
                }
            });
        }
        for (column, lid) in lids.iter().enumerate() {
            let Some(owner) = self.floors.owner_of_column(column) else {
                continue;
            };
            if !lid.is_finite() {
                continue;
            }
            let [x, y] = self.floors.middle(self, column);
            let z = f64::from(*lid);
            let ground = self.height(x, y).expect("columns lie on tiles");
            let sum = &mut out[owner];
            sum.area += COLUMN * COLUMN;
            sum.top = sum.top.max(z);
            if z > ground + BARE.0 {
                sum.out += COLUMN * COLUMN;
                if z - ground > sum.by {
                    (sum.by, sum.worst) = (z - ground, [x, y, z]);
                }
            }
        }
        out
    }
}

/// Ceilings that nothing covers.
#[derive(Clone)]
struct Lid {
    area: f64,
    /// The highest.
    top: f64,
    /// How much of that is above the ground, by how much, and where most.
    out: f64,
    by: f64,
    worst: [f64; 3],
}

impl Lid {
    /// Whether a building is a cave, with this many square yards of rooms.
    fn is_cave(&self, rooms: f64) -> bool {
        self.area > CAVE.0 && self.area > CAVE.1 * rooms
    }
}

impl Default for Lid {
    fn default() -> Self {
        Self {
            area: 0.0,
            top: f64::NEG_INFINITY,
            out: 0.0,
            by: 0.0,
            worst: [0.0; 3],
        }
    }
}

/// The edges that only one drawn triangle has, and that aren't upright.
fn rims(drawn: &[([Point; 3], bool)]) -> Vec<[Point; 2]> {
    let key = |p: Point| p.map(|v| (v / 0.05).round() as i64);
    let mut edges: HashMap<[[i64; 3]; 2], (usize, [Point; 2])> = HashMap::new();
    for (t, _) in drawn {
        for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
            let mut ends = [key(a), key(b)];
            ends.sort_unstable();
            edges.entry(ends).or_insert((0, [a, b])).0 += 1;
        }
    }
    let single = edges.into_values().filter(|(count, _)| *count == 1);
    let level = single
        .map(|(_, edge)| edge)
        .filter(|[a, b]| (a[2] - b[2]).abs() <= (a[0] - b[0]).hypot(a[1] - b[1]));
    level.collect()
}

/// Whether a building has ceilings that nothing covers from above. Quick, by the
/// middle of each triangle.
fn shows_ceilings(model: &Model) -> bool {
    let up = |[a, b, c]: &[Point; 3]| {
        let (u, v) = ([0, 1].map(|i| b[i] - a[i]), [0, 1].map(|i| c[i] - a[i]));
        (u[0] * v[1] - u[1] * v[0]) / 2.0
    };
    let square = |v: f64| v.floor() as i64;
    // The highest part that faces up, in squares of a yard.
    let mut highest: HashMap<[i64; 2], f64> = HashMap::new();
    for t in model.solid.iter().chain(&model.details) {
        if up(t) < 1e-6 {
            continue;
        }
        let range = |axis: usize| {
            let values = t.map(|p| p[axis]);
            let least = values.into_iter().fold(f64::INFINITY, f64::min);
            square(least)..=square(values.into_iter().fold(f64::NEG_INFINITY, f64::max))
        };
        let top = t.iter().map(|p| p[2]).fold(f64::NEG_INFINITY, f64::max);
        for i in range(0) {
            for j in range(1) {
                let middle = [i as f64 + 0.5, j as f64 + 0.5];
                if distance_to_shape(t, middle) < 0.75 {
                    let z = highest.entry([i, j]).or_insert(top);
                    *z = z.max(top);
                }
            }
        }
    }
    let ceilings = model.solid.iter().filter(|t| {
        let [x, y, z] = [0, 1, 2].map(|k| t.iter().map(|p| p[k]).sum::<f64>() / 3.0);
        let cover = highest.get(&[square(x), square(y)]);
        up(t) < -1e-6 && cover.is_none_or(|cover| *cover < z)
    });
    -ceilings.map(up).sum::<f64>() > CAVE.0
}

/// Whether two buildings are close enough to share a hole.
fn touch(a: &Placed, b: &Placed) -> bool {
    let ([alo, ahi], [blo, bhi]) = (a.extent(), b.extent());
    (0..2).all(|i| alo[i] - HOLE < bhi[i] && blo[i] - HOLE < ahi[i])
}

/// The number of a column, south and east from the corner of the world.
fn column_at([x, y]: [f64; 2]) -> [i64; 2] {
    [x, y].map(|v| ((32.0 * TILE - v) / COLUMN).floor() as i64)
}

/// How many columns south and east a building has to go so that no hole sticks
/// out, or as few as possible: a few places, the best first.
fn shifts(needs: &[[i64; 2]], covered: &HashSet<[i64; 2]>) -> Vec<[i64; 2]> {
    if needs.is_empty() {
        return vec![];
    }
    const SIZE: i64 = ACROSS as i64;
    // The hole should reach a bit beyond what it is for.
    let mut wide: HashSet<[i64; 2]> = HashSet::new();
    for [r, c] in needs {
        wide.extend((-1..=1).flat_map(|i| (-1..=1).map(move |j| [r + i, c + j])));
    }
    let needs: Vec<[i64; 2]> = wide.into_iter().collect();
    let least = |k: usize| needs.iter().map(|p| p[k]).min().unwrap_or(0);
    let most = |k: usize| needs.iter().map(|p| p[k]).max().unwrap_or(0);
    let from = [least(0) - 2 * SIZE, least(1) - 2 * SIZE];
    let size = [most(0), most(1)];
    let size = [0, 1].map(|k| (size[k] - from[k] + 2 * SIZE) as usize);
    // Sums over everything north-west of a corner, for counting quickly.
    let sums = |points: &mut dyn Iterator<Item = &[i64; 2]>| {
        let wide = size[1] + 1;
        let mut sum = vec![0i32; (size[0] + 1) * wide];
        for p in points {
            let [r, c] = [p[0] - from[0], p[1] - from[1]];
            if (0..size[0] as i64).contains(&r) && (0..size[1] as i64).contains(&c) {
                sum[(r as usize + 1) * wide + c as usize + 1] = 1;
            }
        }
        for r in 1..=size[0] {
            for c in 1..wide {
                sum[r * wide + c] += sum[r * wide + c - 1];
            }
            for c in 1..wide {
                sum[r * wide + c] += sum[(r - 1) * wide + c];
            }
        }
        sum
    };
    let (needed, solid) = (sums(&mut needs.iter()), sums(&mut covered.iter()));
    let count = |sum: &[i32], r: i64, c: i64| {
        let at = |r: i64, c: i64| {
            let r = r.clamp(0, size[0] as i64) as usize;
            sum[r * (size[1] + 1) + c.clamp(0, size[1] as i64) as usize]
        };
        at(r + SIZE, c + SIZE) - at(r, c + SIZE) - at(r + SIZE, c) + at(r, c)
    };
    let mut all: Vec<((i32, i64, i64), [i64; 2])> = vec![];
    for south in -SIZE / 2..=SIZE / 2 {
        for east in -SIZE / 2..=SIZE / 2 {
            // The first lines of the grid, seen from the building.
            let moved = [south, east];
            let first = [0, 1].map(|k| (-(from[k] + moved[k])).rem_euclid(SIZE));
            // What stays shut, and in steps of two square yards how much is missing.
            let (mut shut, mut missing) = (0, 0);
            for r in (first[0]..size[0] as i64).step_by(ACROSS) {
                for c in (first[1]..size[1] as i64).step_by(ACROSS) {
                    let here = count(&needed, r, c);
                    let gap = SIZE * SIZE - i64::from(count(&solid, r, c));
                    if here > 0 && gap as f64 * COLUMN * COLUMN > ROUGH {
                        shut += here;
                        missing += gap;
                    }
                }
            }
            let missing = (missing as f64 * COLUMN * COLUMN / 2.0) as i64;
            all.push(((shut, missing, south * south + east * east), [south, east]));
        }
    }
    all.sort_unstable();
    let mut out: Vec<[i64; 2]> = vec![];
    for (_, [south, east]) in all {
        let far = |p: &[i64; 2]| ((p[0] - south) as f64).hypot((p[1] - east) as f64) * COLUMN;
        if out.iter().all(|p| far(p) >= APART) {
            out.push([south, east]);
        }
        if out.len() == TRIES {
            break;
        }
    }
    out
}

/// Says why the ground stays shut, and what to do about it.
fn shut(
    o: &Placed,
    (flaws, [x, y]): (Flaws, [f64; 2]),
    is_cave: bool,
    fit: Option<([f64; 2], f64)>,
) -> String {
    let worst = flaws.fall.max(flaws.void).max(flaws.pit);
    let what = match worst {
        v if v == flaws.fall => "players fall out of the world",
        v if v == flaws.void => "players see the void",
        _ => "there would be a pit in the ground outside",
    };
    let why = format!(
        "{} has rooms below the ground that players can't get into well. A hole for them around \
         {x:.0}, {y:.0} would stick out beyond the building and leave a gap of {worst:.1} sq yd where \
         {what}, so the ground stays shut",
        o.id
    );
    match fit {
        Some(([x, y], facing)) => {
            let turn = if (facing - o.facing.rem_euclid(360.0)).abs() > 0.05 {
                format!(" and facing {facing}")
            } else {
                String::new()
            };
            format!(
                "{why}. With at [{x}, {y}]{turn} it fits. If its rooms should be full of earth, set \
                 filled instead"
            )
        }
        None if is_cave => format!(
            "{why}. No place within 4 yd would do on this ground. That is where the hill comes down \
             to the floor of the cave. A mountainside works best: a level that is flat up to where \
             find_assets says that the hill can start, and rises from there by 1.0 to 1.1 yd per yard \
             until it is well above the ceilings"
        ),
        None => format!(
            "{why}. No place close by would do on this ground: perhaps it is made to stand in a \
             hillside. If its rooms should be full of earth, set filled"
        ),
    }
}
