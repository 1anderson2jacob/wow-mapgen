//! Buildings (WMO files): how big they are, which parts are solid, what
//! furniture they hold, and how high Blizzard places them.
//!
//! A building is a root file and one file per group of rooms or walls. Its
//! origin can be anywhere: at the floor, at the bottom of the foundation, or
//! halfway up. So `buildings.tsv` holds how far above the ground Blizzard's own
//! maps have it. `wow-mapgen survey-buildings` makes that table.

use crate::{
    bridge::{Deck, is_bridge},
    client::Client,
    feet::{Foot, Part, feet},
    model::{Model, Placed, Point},
    spec::{CHUNK, TILE, asset_path},
};
use anyhow::{Context, Result, bail};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fmt::Write,
    io::Cursor,
    path::Path,
    sync::atomic::{AtomicUsize, Ordering},
    thread,
};
use wow_wmo::{ParsedWmo, parse_wmo};

const TABLE: &str = include_str!("buildings.tsv");
/// Stock heights that differ by more than this say little about a building.
const STEADY: f64 = 1.0;

pub struct Building {
    /// Lowest and highest corner, in the building's own axes (front, left, up).
    pub bounds: [Point; 2],
    walls: Vec<[Point; 3]>,
    /// The number of the indoor room that each of those is in.
    rooms: Vec<Option<u32>>,
    /// Triangles that players don't collide with, and both sides of those that
    /// are drawn from both.
    details: Vec<[Point; 3]>,
    /// All that is drawn, and whether from both sides.
    drawn: Vec<([Point; 3], bool)>,
    pub feet: Vec<Foot>,
    /// The first set is always there. A placement can add one of the others.
    pub sets: Vec<Set>,
    /// Whether there is water or another liquid inside.
    pub wet: bool,
}

/// One way to furnish a building.
pub struct Set {
    pub name: String,
    pub things: Vec<Thing>,
}

/// A piece of furniture, placed in the building's own axes.
pub struct Thing {
    pub model: String,
    at: Point,
    /// Its rotation as a quaternion, x, y, z, w.
    turn: [f64; 4],
    scale: f64,
    /// The number of the indoor room that it stands in.
    room: Option<u32>,
}

impl Building {
    /// Reads the root file, and the groups it asks for by number.
    pub fn read(root: &[u8], mut group: impl FnMut(u32) -> Result<Vec<u8>>) -> Result<Self> {
        let ParsedWmo::Root(root) = parse_wmo(&mut Cursor::new(root))? else {
            bail!("this is one group of a building, not a whole one");
        };
        let (mut walls, mut wet, mut used) = (vec![], false, HashMap::new());
        let (mut rooms, mut all, mut parts) = (vec![], vec![], vec![]);
        let (mut details, mut drawn) = (vec![], vec![]);
        for i in 0..root.n_groups {
            let ParsedWmo::Group(g) = parse_wmo(&mut Cursor::new(group(i)?))? else {
                bail!("group {i} is not a group of a building");
            };
            wet |= g.liquid_header.is_some();
            let inside = g.flags & INDOOR != 0;
            let room = inside.then_some(i);
            for thing in &g.doodad_refs {
                let known: &mut Option<u32> = used.entry(usize::from(*thing)).or_default();
                *known = known.or(room);
            }
            for (material, corners) in g.material_info.iter().zip(g.vertex_indices.chunks(3)) {
                let mut triangle = [[0.0; 3]; 3];
                for (corner, i) in triangle.iter_mut().zip(corners) {
                    let p = g.vertex_positions.get(usize::from(*i));
                    let p = p.context("bad vertex in a building")?;
                    *corner = [p.x, p.y, p.z].map(f64::from);
                }
                all.push(triangle);
                let solid = is_solid(material.flags, material.material_id);
                // Seen from both sides, a roof of one layer hides what is below it.
                let look = root.materials.get(usize::from(material.material_id));
                let both = look.is_some_and(|m| m.flags & TWO_SIDED != 0);
                if look.is_some() {
                    drawn.push((triangle, both));
                }
                if solid && both {
                    let [a, b, c] = triangle;
                    details.extend([triangle, [a, c, b]]);
                }
                parts.push(match (solid, inside) {
                    (false, _) => Part::Detail,
                    (true, false) => Part::Solid,
                    (true, true) => Part::Indoor,
                });
                if solid {
                    walls.push(triangle);
                    rooms.push(room);
                }
            }
        }
        let names: HashMap<u32, &String> = root
            .doodad_name_offsets
            .iter()
            .copied()
            .zip(&root.doodad_names)
            .collect();
        let sets = root.doodad_sets.iter().map(|set| {
            let first = set.start_index as usize;
            // Things that no group lists are never shown.
            let things = (first..first + set.count as usize).filter_map(|i| {
                let room = *used.get(&i)?;
                let d = root.doodad_defs.get(i)?;
                Some(Thing {
                    model: furniture_path(names.get(&d.name_index())?),
                    at: d.position.map(f64::from),
                    turn: d.orientation.map(f64::from),
                    scale: f64::from(d.scale),
                    room,
                })
            });
            let name = set.name.iter().take_while(|b| **b != 0);
            Set {
                name: name.map(|b| char::from(*b)).collect(),
                things: things.collect(),
            }
        });
        Ok(Self {
            bounds: [root.bounding_box_min, root.bounding_box_max].map(|p| p.map(f64::from)),
            sets: sets.collect(),
            walls,
            rooms,
            feet: feet(&all, &parts),
            details: {
                let all = all.into_iter().zip(&parts);
                let all = all.filter(|(_, part)| **part == Part::Detail);
                details.extend(all.map(|(triangle, _)| triangle));
                details
            },
            drawn,
            wet,
        })
    }

    /// The number of a set, by its name. None is the basic one.
    pub fn set(&self, name: Option<&str>) -> Result<usize> {
        let Some(name) = name else { return Ok(0) };
        let found = self
            .sets
            .iter()
            .position(|s| s.name.eq_ignore_ascii_case(name));
        found.with_context(|| {
            let names: Vec<&str> = self.sets.iter().map(|s| &*s.name).collect();
            format!(
                "it has no furniture set {name:?}, only {}",
                names.join(", ")
            )
        })
    }

    /// What stands in the building with a given set: that and the basic one.
    pub fn furniture(&self, set: usize) -> impl Iterator<Item = &Thing> {
        let chosen = (set > 0).then(|| self.sets.get(set)).flatten();
        self.sets
            .first()
            .into_iter()
            .chain(chosen)
            .flat_map(|s| &s.things)
    }

    /// The building with its furniture. Models that are missing are left out,
    /// as the game does.
    pub fn furnish(&self, set: usize, models: &HashMap<String, Model>) -> Model {
        let (mut solid, mut rooms) = (self.walls.clone(), self.rooms.clone());
        for thing in self.furniture(set) {
            let Some(model) = models.get(&thing.model) else {
                continue;
            };
            solid.extend(model.solid.iter().map(|t| t.map(|p| thing.place(p))));
            rooms.resize(solid.len(), thing.room);
        }
        let mut model = Model::new(self.bounds, solid);
        model.walls = self.walls.len();
        model.rooms = rooms;
        model.feet = self.feet.clone();
        model.details = self.details.clone();
        model.drawn = self.drawn.clone();
        model
    }

    /// The way over it, if it is a bridge or something like one.
    pub fn deck(&self) -> Option<Deck> {
        Deck::find(&self.walls)
    }

    pub fn is_solid(&self) -> bool {
        !self.walls.is_empty()
    }
}

impl Thing {
    fn place(&self, p: Point) -> Point {
        let [x, y, z, w] = self.turn;
        let cross = |a: Point, b: Point| {
            [
                a[1] * b[2] - a[2] * b[1],
                a[2] * b[0] - a[0] * b[2],
                a[0] * b[1] - a[1] * b[0],
            ]
        };
        let t = cross([x, y, z], p).map(|v| 2.0 * v);
        let u = cross([x, y, z], t);
        [0, 1, 2].map(|i| self.at[i] + self.scale * (p[i] + w * t[i] + u[i]))
    }
}

/// Marks a material that is drawn from both sides.
const TWO_SIDED: u32 = 0x04;

/// Marks a group of a building as an indoor room.
const INDOOR: u32 = 0x2000;

/// Whether players collide with a triangle, decided as AzerothCore does: it is
/// marked as such, or drawn and not just a detail, or has no material.
fn is_solid(flags: u8, material: u8) -> bool {
    const DETAIL: u8 = 0x04;
    const COLLISION: u8 = 0x08;
    const DRAWN: u8 = 0x20;
    flags & COLLISION != 0 || flags & (DRAWN | DETAIL) == DRAWN || material == 0xFF
}

fn furniture_path(name: &str) -> String {
    let path = asset_path(name);
    match path.strip_suffix(".mdl") {
        Some(stem) => format!("{stem}.m2"),
        None => path,
    }
}

/// Whether a file is one group of a building: those end in _000.wmo and so on.
pub fn is_group(path: &str) -> bool {
    let stem = path.strip_suffix(".wmo").unwrap_or(path);
    stem.len() > 4
        && stem.as_bytes()[stem.len() - 4] == b'_'
        && stem.bytes().rev().take(3).all(|b| b.is_ascii_digit())
}

/// How Blizzard's maps place a building.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Usual {
    /// Yards from the ground up to the building's origin. The middle value.
    pub height: f64,
    pub places: usize,
    /// How far from that the others typically are.
    pub spread: f64,
}

impl Usual {
    /// Whether the height can be relied on.
    pub fn is_steady(&self) -> bool {
        self.spread <= STEADY
    }
}

/// Usual heights by path.
pub struct Heights(HashMap<&'static str, Usual>);

impl Heights {
    pub fn load() -> Result<Self> {
        let mut all = HashMap::new();
        for line in TABLE.lines() {
            let mut parts = line.split('\t');
            let mut next = || parts.next().context("buildings.tsv is damaged");
            let path = next()?;
            let usual = Usual {
                height: next()?.parse()?,
                places: next()?.parse()?,
                spread: next()?.parse()?,
            };
            all.insert(path, usual);
        }
        Ok(Self(all))
    }

    /// None if no stock map has the building on the ground.
    pub fn get(&self, path: &str) -> Option<Usual> {
        self.0.get(path).copied()
    }
}

/// A building in a stock map tile.
struct Stock {
    path: String,
    id: u32,
    at: Point,
    facing: f64,
    lean: [f64; 2],
    /// The box around it in the file: least and most east, up and south.
    extent: [Point; 2],
    /// Chunks that list it, by row and column.
    chunks: BTreeSet<[usize; 2]>,
}

/// Threads for the survey. It mostly waits for the disk.
const READERS: usize = 12;

/// What `survey` finds out.
pub struct Survey {
    /// The contents of `buildings.tsv` and of `bridges.tsv`.
    pub heights: String,
    pub bridges: String,
    /// How well our boxes, chunk lists and heights match Blizzard's.
    pub report: String,
}

/// Goes through every stock building and map.
pub fn survey(folder: &Path) -> Result<Survey> {
    // Opening the archives is slow, so each reader keeps its own.
    let mut clients = side_by_side(vec![(); READERS], |()| Client::open(folder, "enUS"))?;
    let tiles = clients[0].tiles()?;
    let names = clients[0].buildings()?;
    // Reading every building shows that all of them can be placed.
    let next = AtomicUsize::new(0);
    let parts = side_by_side(clients, |mut client| {
        let (mut out, mut decks, mut failed) = (vec![], vec![], vec![]);
        while let Some(name) = names.get(next.fetch_add(1, Ordering::Relaxed)) {
            match client.building(name) {
                Ok(b) => {
                    if is_bridge(name)
                        && let Some(deck) = b.deck()
                    {
                        decks.push((name.clone(), deck));
                    }
                    let mut model = Model::new(b.bounds, vec![]);
                    model.feet = b.feet;
                    out.push((name.clone(), model));
                }
                Err(e) => failed.push(format!("{name}: {e:#}")),
            }
        }
        Ok((client, out, decks, failed))
    })?;
    let (mut clients, mut models, mut failed) = (vec![], HashMap::new(), vec![]);
    let mut decks = BTreeMap::new();
    for (client, some, bridges, bad) in parts {
        clients.push(client);
        decks.extend(bridges);
        models.extend(some);
        failed.extend(bad);
    }

    let next = AtomicUsize::new(0);
    let parts = side_by_side(clients, |mut client| {
        let (mut heights, mut counts) = (vec![], BTreeMap::new());
        while let Some(name) = tiles.get(next.fetch_add(1, Ordering::Relaxed)) {
            let adt = client.read(name)?;
            measure(name, &adt, &models, &decks, &mut heights, &mut counts);
        }
        Ok((heights, counts))
    })?;
    let (mut heights, mut counts) = (vec![], BTreeMap::new());
    for (some, part) in parts {
        heights.extend(some);
        for (what, count) in part {
            *counts.entry(what).or_insert(0) += count;
        }
    }

    let mut by_path: BTreeMap<String, BTreeMap<_, _>> = BTreeMap::new();
    for h in heights {
        // The same building can be listed by several tiles of a map.
        by_path
            .entry(h.path)
            .or_default()
            .insert(h.key, (h.origin, h.around, h.leans));
    }
    let (mut table, mut steady, mut around) = (String::new(), 0, vec![]);
    let (mut often, mut by_origin, mut by_sides) = (0, 0, 0);
    for (path, places) in &by_path {
        // A leaning one says less about how the building usually stands.
        let upright = places.values().any(|p| !p.2);
        let all: Vec<_> = places.values().filter(|p| !(upright && p.2)).collect();
        let origins: Vec<f64> = all.iter().map(|p| p.0).collect();
        let height = median(&origins);
        let off: Vec<f64> = origins.iter().map(|v| (v - height).abs()).collect();
        let usual = Usual {
            height,
            places: all.len(),
            spread: median(&off),
        };
        steady += usize::from(usual.is_steady());
        if all.len() > 2 {
            let sides: Vec<f64> = all.iter().filter_map(|p| p.1).collect();
            often += 1;
            by_origin += usize::from(usual.is_steady());
            if !sides.is_empty() {
                let middle = median(&sides);
                let off: Vec<f64> = sides.iter().map(|v| (v - middle).abs()).collect();
                by_sides += usize::from(median(&off) <= STEADY);
            }
            if usual.is_steady() {
                // The ground at its sides, next to what its usual height says.
                around.extend(sides.iter().map(|a| (a - height).abs()));
            }
        }
        writeln!(
            table,
            "{path}\t{height:.2}\t{}\t{:.2}",
            usual.places, usual.spread
        )?;
    }
    let mut report = format!("{} buildings read, {} failed\n", models.len(), failed.len());
    for line in &failed {
        writeln!(report, "  {line}")?;
    }
    for (what, count) in counts {
        writeln!(report, "{count:>7} {what}")?;
    }
    writeln!(
        report,
        "{} buildings have a usual height, {steady} a steady one",
        by_path.len()
    )?;
    writeln!(
        report,
        "of {often} used 3 times or more, {by_origin} are steady by the ground at the origin and \
         {by_sides} by the ground at their sides"
    )?;
    around.sort_by(f64::total_cmp);
    if !around.is_empty() {
        let at = |share: f64| around[(around.len() as f64 * share) as usize];
        writeln!(
            report,
            "steady ones used 3 times or more: the ground around {} of them is off by {:.2} yd \
             (half), {:.2} (three in four), {:.2} (nine in ten)",
            around.len(),
            at(0.5),
            at(0.75),
            at(0.9)
        )?;
    }
    let mut bridges = String::new();
    for (path, deck) in &decks {
        writeln!(
            bridges,
            "{path}\t{:.1}\t{:.1}\t{}\t{}",
            deck.length(),
            deck.width,
            if deck.whole { "whole" } else { "broken" },
            deck.drop().map_or(String::new(), |d| format!("{d:.1}"))
        )?;
    }
    Ok(Survey {
        heights: table,
        bridges,
        report,
    })
}

/// Does some work on each item in a thread of its own.
fn side_by_side<A: Send, B: Send>(
    items: Vec<A>,
    work: impl Fn(A) -> Result<B> + Sync,
) -> Result<Vec<B>> {
    let work = &work;
    thread::scope(|scope| {
        let threads: Vec<_> = items
            .into_iter()
            .map(|item| scope.spawn(move || work(item)))
            .collect();
        threads
            .into_iter()
            .map(|t| t.join().expect("a reader panicked"))
            .collect()
    })
}

fn median(values: &[f64]) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    sorted[sorted.len() / 2]
}

/// How high one stock building stands.
struct Height {
    path: String,
    /// Map folder and unique id.
    key: (String, u32),
    /// Yards from the ground at the origin up to the origin.
    origin: f64,
    /// The same, from the middle value of the ground around the building.
    around: Option<f64>,
    leans: bool,
}

/// Compares a stock tile's buildings with what we would write for them.
fn measure(
    tile: &str,
    adt: &[u8],
    models: &HashMap<String, Model>,
    decks: &BTreeMap<String, Deck>,
    heights: &mut Vec<Height>,
    counts: &mut BTreeMap<String, usize>,
) {
    let mut parts = tile.trim_end_matches(".adt").rsplit('_');
    let mut number = || parts.next().and_then(|v| v.parse::<usize>().ok());
    let (Some(south), Some(east)) = (number(), number()) else {
        return;
    };
    let Some((all, ground)) = read_tile(adt) else {
        return;
    };
    let map = tile.rsplit('\\').nth(1).unwrap_or_default().to_string();
    for b in all {
        let Some(model) = models.get(&b.path) else {
            *counts
                .entry("placements of files that aren't there".into())
                .or_default() += 1;
            continue;
        };
        let leans = b.lean.iter().any(|v| v.abs() > 0.01);
        let placed = Placed {
            id: String::new(),
            unique: b.id,
            path: &b.path,
            model,
            at: b.at,
            facing: b.facing,
            lean: b.lean,
            scale: 1.0,
            building: Some(0),
            room: None,
        };
        let [lo, hi] = placed.extent();
        let same = |a: Point, b: Point| (0..3).all(|i| (a[i] - b[i]).abs() < 0.2);
        let ours = [
            [32.0 * TILE - hi[1], lo[2], 32.0 * TILE - hi[0]],
            [32.0 * TILE - lo[1], hi[2], 32.0 * TILE - lo[0]],
        ];
        let how = if leans { "leaning" } else { "upright" };
        let mut count = |what: &str| *counts.entry(format!("{how}: {what}")).or_default() += 1;
        count("placements");
        if same(ours[0], b.extent[0]) && same(ours[1], b.extent[1]) {
            count("placements, box the same");
            let corner = crate::ground::corner([east, south]);
            let chunks: BTreeSet<[usize; 2]> = (0..256)
                .map(|i| [i / 16, i % 16])
                .filter(|[row, col]| {
                    let north = corner[0] - *row as f64 * CHUNK;
                    let west = corner[1] - *col as f64 * CHUNK;
                    placed.touches([north - CHUNK, west - CHUNK], [north, west])
                })
                .collect();
            if chunks == b.chunks {
                count("placements, box and chunk list the same");
            }
        }
        let corner = crate::ground::corner([east, south]);
        let here = |x: f64, y: f64| ground.at(corner[0] - x, corner[1] - y);
        // Whether the ground reaches the feet that `feet` finds.
        for foot in model.feet.iter().filter(|_| !leans) {
            let world = foot.edges.iter();
            let world = world.map(|p| placed.to_world(placed.turn(), *p));
            let gaps: Vec<f64> = world
                .filter_map(|p| Some(p[2] - here(p[0], p[1])?))
                .collect();
            if gaps.len() == foot.edges.len() {
                count("feet of walls");
                if median(&gaps) < 0.5 {
                    count("feet of walls, in the ground");
                }
            }
        }
        // How the ends of a bridge meet the ground. Some are on another tile.
        if let Some(deck) = decks.get(&b.path) {
            for pier in &deck.piers {
                let off = |p| {
                    let [x, y, z] = placed.to_world(placed.turn(), p);
                    Some(z - here(x, y)?)
                };
                if let Some(gap) = pier.gap(off) {
                    count("piers of bridges");
                    if gap < 0.5 {
                        count("piers of bridges, in the ground");
                    }
                }
            }
            let world = deck.ends.map(|p| placed.to_world(placed.turn(), p));
            if let [Some(a), Some(b)] = world.map(|p| Some(p[2] - here(p[0], p[1])?)) {
                for gap in [a, b] {
                    count("ends of bridges");
                    if gap.abs() < 1.5 {
                        count("ends of bridges, within 1.5 yd of the ground");
                    }
                    if gap.abs() < 0.5 {
                        count("ends of bridges, within half a yard of the ground");
                    }
                }
            }
        }
        if let Some(z) = here(b.at[0], b.at[1]) {
            // The corners of the box and the middles of its sides.
            let [low, high] = model.bounds;
            let steps = [0.0, 0.5, 1.0];
            let around: Vec<f64> = (0..9)
                .filter(|i| *i != 4)
                .filter_map(|i| {
                    let along = |axis: usize, t: f64| low[axis] + t * (high[axis] - low[axis]);
                    let p = [along(0, steps[i / 3]), along(1, steps[i % 3]), 0.0];
                    let p = placed.turn().apply(p);
                    here(b.at[0] + p[0], b.at[1] + p[1])
                })
                .collect();
            heights.push(Height {
                path: b.path.clone(),
                key: (map.clone(), b.id),
                origin: b.at[2] - z,
                around: (around.len() > 4).then(|| b.at[2] - median(&around)),
                leans,
            });
        }
    }
}

/// The corner heights of a tile's chunks.
struct Corners(HashMap<[usize; 2], [f64; 81]>);

impl Corners {
    /// Height at yards south and east of the tile's north-west corner.
    fn at(&self, south: f64, east: f64) -> Option<f64> {
        if !(0.0..TILE).contains(&south) || !(0.0..TILE).contains(&east) {
            return None;
        }
        let (row, col) = ((south / CHUNK) as usize, (east / CHUNK) as usize);
        let h = self.0.get(&[row.min(15), col.min(15)])?;
        let step = |v: f64, chunk: usize| (v / CHUNK - chunk as f64) * 8.0;
        let (s, e) = (step(south, row), step(east, col));
        let (r, c) = ((s as usize).min(7), (e as usize).min(7));
        let (v, u) = (s - r as f64, e - c as f64);
        let of = |r: usize, c: usize| h[9 * r + c];
        let top = of(r, c) * (1.0 - u) + of(r, c + 1) * u;
        let bottom = of(r + 1, c) * (1.0 - u) + of(r + 1, c + 1) * u;
        Some(top * (1.0 - v) + bottom * v)
    }
}

/// The buildings and ground of a stock tile. None if it has no buildings.
fn read_tile(adt: &[u8]) -> Option<(Vec<Stock>, Corners)> {
    let word = |at: usize| {
        let b = adt.get(at..at + 4).unwrap_or(&[0; 4]);
        u32::from_le_bytes(b.try_into().expect("4 bytes"))
    };
    let float = |at: usize| f64::from(f32::from_bits(word(at)));
    let (mut at, mut found, mut chunks) = (0, HashMap::new(), vec![]);
    while at + 8 <= adt.len() {
        let size = word(at + 4) as usize;
        // Chunk names are stored reversed.
        if &adt[at..at + 4] == b"KNCM" {
            chunks.push(at);
        } else {
            found.entry(&adt[at..at + 4]).or_insert((at + 8, size));
        }
        at += 8 + size;
    }
    let (names, _) = *found.get(&b"OMWM"[..])?;
    let (ids, _) = *found.get(&b"DIWM"[..])?;
    let (first, size) = *found.get(&b"FDOM"[..])?;
    let mut all: Vec<Stock> = (0..size / 64)
        .map(|i| {
            let p = first + 64 * i;
            let name = names + word(ids + 4 * word(p) as usize) as usize;
            let name = adt[name..].split(|b| *b == 0).next().unwrap_or_default();
            let three = |at: usize| [float(at), float(at + 4), float(at + 8)];
            let ([east, up, south], turn) = (three(p + 8), three(p + 20));
            Stock {
                path: asset_path(&String::from_utf8_lossy(name)),
                id: word(p + 4),
                at: [32.0 * TILE - south, 32.0 * TILE - east, up],
                facing: turn[1] - 180.0,
                lean: [turn[0], turn[2]],
                extent: [three(p + 32), three(p + 44)],
                chunks: BTreeSet::new(),
            }
        })
        .collect();
    if all.is_empty() {
        return None;
    }
    let mut ground = HashMap::new();
    for at in chunks {
        let header = at + 8;
        let place = [word(header + 8) as usize, word(header + 4) as usize];
        let (models, buildings) = (word(header + 0x10) as usize, word(header + 0x38) as usize);
        let refs = at + word(header + 0x20) as usize + 8 + 4 * models;
        for i in 0..buildings {
            if let Some(b) = all.get_mut(word(refs + 4 * i) as usize) {
                b.chunks.insert(place);
            }
        }
        let heights = at + word(header + 0x14) as usize + 8;
        let base = float(header + 0x70);
        let of = |i: usize| base + float(heights + 4 * (i / 9 * 17 + i % 9));
        ground.insert(place, std::array::from_fn(of));
    }
    Some((all, Corners(ground)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn thing(turn: [f64; 4]) -> Thing {
        Thing {
            model: "world/chair.m2".into(),
            at: [10.0, 0.0, 1.0],
            turn,
            scale: 2.0,
            room: Some(3),
        }
    }

    #[test]
    fn furniture_stands_where_the_building_has_it() {
        let half = std::f64::consts::FRAC_1_SQRT_2;
        // A quarter turn to the left.
        let p = thing([0.0, 0.0, half, half]).place([1.0, 0.0, 3.0]);
        for (a, b) in p.iter().zip([10.0, 2.0, 7.0]) {
            assert!((a - b).abs() < 1e-9, "{p:?}");
        }
    }

    #[test]
    fn a_piece_in_a_copy_is_turned_as_on_the_map() {
        use crate::model::Turn;
        // What the building is turned by, and what the thing in it.
        for (house, facing) in [
            (Turn::new(0.0, [0.0; 2]), 0.0),
            (Turn::new(180.0, [0.0; 2]), 0.0),
            (Turn::new(33.0, [0.0; 2]), 250.0),
            (Turn::new(200.0, [12.0, -25.0]), 90.0),
            (Turn::new(10.0, [80.0, 170.0]), -20.0),
        ] {
            let upright = Turn::new(facing, [0.0; 2]);
            let mut piece = thing(house.to(&upright));
            (piece.at, piece.scale) = ([0.0; 3], 1.0);
            let p = [1.0, 2.0, 3.0];
            let (a, b) = (house.apply(piece.place(p)), upright.apply(p));
            assert!((0..3).all(|i| (a[i] - b[i]).abs() < 1e-9), "{a:?} {b:?}");
        }
    }

    #[test]
    fn a_set_comes_on_top_of_the_basic_one() {
        let set = |name: &str, count: usize| Set {
            name: name.into(),
            things: (0..count).map(|_| thing([0.0, 0.0, 0.0, 1.0])).collect(),
        };
        let house = Building {
            bounds: [[0.0; 3]; 2],
            walls: vec![[[0.0; 3]; 3]],
            rooms: vec![None],
            feet: vec![],
            details: vec![],
            drawn: vec![],
            sets: vec![set("Set_$DefaultGlobal", 2), set("Set_A", 3)],
            wet: false,
        };
        assert_eq!(house.set(None).unwrap(), 0);
        assert_eq!(house.set(Some("set_a")).unwrap(), 1);
        assert!(house.set(Some("Set_B")).is_err());
        assert_eq!(house.furniture(0).count(), 2);
        assert_eq!(house.furniture(1).count(), 5);
        let chair = Model::new([[0.0; 3]; 2], vec![[[0.0; 3]; 3]]);
        let models = [("world/chair.m2".to_string(), chair)].into();
        let full = house.furnish(1, &models);
        assert_eq!(full.solid.len(), 6);
        let there = Some(3);
        assert_eq!(full.rooms, [None, there, there, there, there, there]);
        assert_eq!(house.furnish(1, &HashMap::new()).solid.len(), 1);
    }

    #[test]
    fn groups_are_told_from_whole_buildings() {
        assert!(is_group("world/wmo/inn/inn_004.wmo"));
        assert!(!is_group("world/wmo/inn/inn.wmo"));
        assert!(!is_group("world/wmo/ruin/ruin06.wmo"));
    }

    #[test]
    fn the_table_can_be_read() {
        Heights::load().unwrap();
    }
}
