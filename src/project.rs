//! A project folder: specs in `maps/`, their revisions in `history/`, generated
//! game files in `out/`.

use crate::{
    adt,
    bridge::{Bridges, Deck, TILT, is_bridge},
    building::{Building, Heights},
    client::Client,
    dbc,
    grass::Grass,
    ground::{Below, Ground, REACH, SMALL, SMALL_FLOOR, WALKABLE, below, tile_at},
    history::{Difference, History, Revision, check_label},
    model::{Model, Placed, Point, Surface},
    refit::{self, Files, Piece},
    scatter::{self, Outcome, Things},
    shell::{Opening, Shell},
    spec::{Feature, Liquid, MapSpec, Tile, check_folder, number},
    terrain::Terrain,
    walls::stuck,
    wdl, wdt,
};
use anyhow::{Context, Result, bail, ensure};
use indexmap::IndexMap;
use std::{
    collections::HashMap,
    fmt::Write,
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    thread,
};
use wow_mpq::ArchiveBuilder;

/// One above the last stock patch. The client sorts patches by their path, and
/// those in `Data` outrank all in `Data/enUS`. `Map.dbc` is only in the latter,
/// but the list of minimaps only in the former.
const PATCH: &str = "patch-4.MPQ";
/// Sector size is 512 << 3 = 4096 bytes, as in the stock archives.
const PATCH_BLOCK_SIZE: u16 = 3;
/// Models and buildings on the fullest tiles in Blizzard's own maps.
const STOCK_MOST: usize = 3576;
const STOCK_MOST_BUILDINGS: usize = 63;
/// Buildings that a summary has room for.
const MOST_LISTED: usize = 30;
const MAP_DBC: &str = "DBFilesClient\\Map.dbc";
/// Which pictures the client shows on the minimap.
const MINIMAPS: &str = "textures\\Minimap\\md5translate.trs";
const LIGHT_DBC: &str = "DBFilesClient\\Light.dbc";

pub struct Project {
    root: PathBuf,
    client: Client,
    models: HashMap<String, Model>,
    shells: Shells,
    buildings: HashMap<String, Building>,
    /// What `find` says about buildings. Working it out takes long.
    described: HashMap<String, String>,
    /// Buildings with a set of furniture in them.
    furnished: HashMap<(String, usize), Model>,
    heights: Heights,
    bridges: Bridges,
    /// The ways over bridges. None if a building has no way across.
    decks: HashMap<String, Option<Deck>>,
    grass: Grass,
    assets: Vec<String>,
}

/// What is drawn of models, and how open each is on level ground. None for those
/// that players walk through, or that can't be read.
type Shells = HashMap<String, Option<(Shell, Opening)>>;

/// Assets that `find` found, as it lists them.
pub struct Found {
    pub listed: usize,
    pub total: usize,
    pub text: String,
}

/// What the short words in a list of assets mean, for those that are in it.
const NOTES: [(&str, &str); 10] = [
    (
        " x ",
        "Sizes are front to back x left to right x height, in yards.",
    ),
    (
        "tiny",
        "tiny N: under a yard in size, so the game only shows it within 30 yd of the camera, \
         unless its scale is N or more.",
    ),
    (
        "open ",
        "open SIDE N: made to be set into a slope or wall with that side. In the open, players see \
         through N sq yd of it. Use others on open ground.",
    ),
    (
        "middle ",
        "middle: where the middle of the building is from its origin.",
    ),
    (
        "on stock maps 0x",
        "on stock maps 0x: on the ground in none, so its height is a guess: the origin goes on the \
         ground.",
    ),
    (
        "heights vary",
        "heights vary: it stands at very different heights on stock maps, so check how it stands.",
    ),
    (
        "bridge",
        "bridge: place it with between. piers N: it stands on piers, so the ground under it can be at \
         most N yd below its ends, or less if it is tilted.",
    ),
    (
        "cave:",
        "cave: has to be covered by a hill. For each mouth: where it is from the origin, the side that \
         it opens to, how much higher (+) or lower (-) the ground there has to be than at the origin, \
         and how many yards behind it the hill can start. ceilings: how far they reach above (+) or \
         below (-) the ground at the origin.",
    ),
    (
        "rooms down",
        "rooms down N: that far below the ground, which opens for them where the holes fit: most likely \
         with facing 0, 90, 180 or 270.",
    ),
    (
        "has liquid",
        "has liquid: water or another one inside, which routes don't know of.",
    ),
];

/// A spec worked out into ground and placed objects.
pub struct World<'a> {
    pub spec: &'a MapSpec,
    pub terrain: Terrain<'a>,
    pub ground: Ground,
    /// Objects first, then what the scatters place.
    pub objects: Vec<Placed<'a>>,
    pub scatters: Vec<Outcome>,
    pub crossings: Vec<Crossing>,
    /// How far buildings were lifted to clear their floors of the ground, by id.
    lifts: HashMap<String, f64>,
    pub grass: &'a Grass,
    shells: &'a Shells,
    /// Things that are allowed but probably not intended.
    pub warnings: Vec<String>,
}

/// A bridge between two banks.
pub struct Crossing {
    /// Index of the building among the objects.
    object: usize,
    /// The ends of its deck on the map.
    ends: [Point; 2],
    /// A place to stand halfway.
    middle: Point,
    /// In degrees.
    tilt: f64,
}

impl Project {
    pub fn open(client: &Path, root: &Path) -> Result<Self> {
        ensure!(root.is_dir(), "{} is not a folder", root.display());
        let mut client = Client::open(client, "enUS")?;
        Ok(Self {
            root: root.to_path_buf(),
            grass: Grass::load(&mut client)?,
            client,
            models: HashMap::new(),
            shells: HashMap::new(),
            buildings: HashMap::new(),
            described: HashMap::new(),
            furnished: HashMap::new(),
            heights: Heights::load()?,
            bridges: Bridges::load()?,
            decks: HashMap::new(),
            assets: vec![],
        })
    }

    fn spec_path(&self, map: &str) -> Result<PathBuf> {
        check_folder(map)?;
        Ok(self.root.join("maps").join(format!("{map}.json")))
    }

    pub fn maps(&self) -> Result<Vec<String>> {
        let Ok(entries) = fs::read_dir(self.root.join("maps")) else {
            return Ok(vec![]);
        };
        let mut names = vec![];
        for entry in entries {
            let path = entry?.path();
            if path.extension().is_some_and(|e| e == "json")
                && let Some(name) = path.file_stem().and_then(|n| n.to_str())
            {
                names.push(name.to_string());
            }
        }
        names.sort_unstable();
        Ok(names)
    }

    pub fn history(&self, map: &str) -> Result<History> {
        check_folder(map)?;
        Ok(History::new(self.root.join("history").join(map)))
    }

    /// Opens a map to work on it. If its file isn't as the tools left it, the
    /// history gets that as a revision first.
    pub fn load(&self, map: &str) -> Result<MapSpec> {
        let mut spec = self.read(map)?;
        let history = self.history(map)?;
        let label = match history.latest()? {
            Some((_, latest)) => {
                // An older file, such as one from git, has an older number, and
                // its next features would get ids that are taken.
                spec.last_feature = spec.last_feature.max(latest.spec.last_feature);
                if spec.same(&latest.spec) {
                    return Ok(spec);
                }
                "the map file was edited directly"
            }
            None => "the map when its history began",
        };
        history.add(&Revision::new(label, false, &spec))?;
        Ok(spec)
    }

    /// Reads a map as it is, without looking at its history.
    pub fn read(&self, map: &str) -> Result<MapSpec> {
        let path = self.spec_path(map)?;
        if !path.exists() {
            bail!("there is no map {map}; maps: {}", self.maps()?.join(", "));
        }
        MapSpec::load(&path)
    }

    /// Saves a new map and returns the number of its revision.
    pub fn create(&mut self, map: &str, spec: &mut MapSpec, label: &str) -> Result<u32> {
        let label = check_label(label)?;
        let path = self.spec_path(map)?;
        // The client ignores case, so Foo and foo would be the same map.
        let taken = self
            .maps()?
            .into_iter()
            .find(|m| m.eq_ignore_ascii_case(map));
        if let Some(taken) = taken {
            bail!("there already is a map {taken}");
        }
        self.check(map, spec)?;
        // There may have been one before, whose file was deleted.
        let history = self.history(map)?;
        if let Some((_, latest)) = history.latest()? {
            spec.last_feature = latest.spec.last_feature;
        }
        fs::create_dir_all(path.parent().context("the spec has no folder")?)?;
        let number = history.add(&Revision::new(label, true, spec))?;
        spec.save(&path)?;
        Ok(number)
    }

    /// Saves a changed spec and returns the number of its revision, or leaves
    /// the old one alone if anything is wrong.
    pub fn save(&mut self, map: &str, spec: &MapSpec, label: &str) -> Result<u32> {
        let label = check_label(label)?;
        self.check(map, spec)?;
        let history = self.history(map)?;
        if let Some((number, latest)) = history.latest()?
            && latest.spec.same(spec)
        {
            bail!("that changes nothing; the map is still at revision {number}");
        }
        let number = history.add_or_join(&Revision::new(label, true, spec))?;
        spec.save(&self.spec_path(map)?)?;
        Ok(number)
    }

    /// Puts a map back to an earlier revision, as a new one. Returns the map,
    /// the new number and what changed.
    pub fn restore(&mut self, map: &str, number: u32) -> Result<(MapSpec, u32, Difference)> {
        let current = self.load(map)?;
        let history = self.history(map)?;
        let mut spec = history.get(number)?.spec;
        // Ids given out since then stay taken.
        spec.last_feature = current.last_feature;
        ensure!(
            !spec.same(&current),
            "the map is already the same as revision {number}"
        );
        self.check(map, &spec)?;
        let label = format!("restored revision {number}");
        let new = history.add(&Revision::new(&label, false, &spec))?;
        spec.save(&self.spec_path(map)?)?;
        let difference = Difference::between(&current, &spec)?;
        Ok((spec, new, difference))
    }

    fn check(&mut self, map: &str, spec: &MapSpec) -> Result<()> {
        spec.validate()?;
        for asset in spec.assets() {
            ensure!(
                self.client.contains(asset),
                "the client has no {asset}; find_assets lists what there is"
            );
            if asset.ends_with(".m2") {
                self.load_model(asset)?;
            } else if asset.ends_with(".blp") {
                ensure!(
                    self.client.has_shine(asset),
                    "{asset} would show as bright green in the game, because the client has no _s \
                     file with its shine; find_assets lists the textures that work"
                );
            }
        }
        for (id, feature) in &spec.features {
            if let Feature::Building(b) = feature {
                self.furnish(&b.model, b.furniture.as_deref())
                    .with_context(|| format!("{id}: {}", b.model))?;
                ensure!(
                    b.between.is_none() || self.load_deck(&b.model)?.is_some(),
                    "{id}: there is no way from one end of {} to the other, so it can't go between \
                     two points; use at",
                    b.model
                );
            }
        }
        let stock = dbc::maps(&self.client.read(MAP_DBC)?)?;
        if let Some((id, name)) = stock.iter().find(|(id, _)| *id == spec.id) {
            bail!("map id {id} belongs to {name}");
        }
        for other in self.maps()? {
            ensure!(
                other == map || self.read(&other)?.id != spec.id,
                "map id {} belongs to {other}",
                spec.id
            );
        }
        ensure!(
            dbc::lit_maps(&self.client.read(LIGHT_DBC)?)?.contains(&spec.light_from_map),
            "map {} has no map-wide light to copy; find_assets with kind light lists the ones that do",
            spec.light_from_map
        );
        Ok(())
    }

    fn load_model(&mut self, path: &str) -> Result<&Model> {
        if !self.models.contains_key(path) {
            let model = self.client.model(path)?;
            self.models.insert(path.to_string(), model);
        }
        Ok(&self.models[path])
    }

    /// Reads what is drawn of some models, unless it is known.
    fn load_shells(&mut self, paths: &[&str]) {
        let mut new = vec![];
        for path in paths {
            if self.shells.contains_key(*path) {
                continue;
            }
            let solid = self.load_model(path).is_ok_and(|m| !m.solid.is_empty());
            let shell = solid.then(|| self.client.shell(path).ok()).flatten();
            new.push((path.to_string(), shell));
        }
        let openings = spread(&new, |(_, shell)| shell.as_ref().map(Shell::opening));
        for ((path, shell), opening) in new.into_iter().zip(openings) {
            self.shells.insert(path, shell.zip(opening));
        }
    }

    fn load_building(&mut self, path: &str) -> Result<&Building> {
        if !self.buildings.contains_key(path) {
            let building = self.client.building(path)?;
            self.buildings.insert(path.to_string(), building);
        }
        Ok(&self.buildings[path])
    }

    fn load_deck(&mut self, path: &str) -> Result<Option<&Deck>> {
        if !self.decks.contains_key(path) {
            let deck = self.load_building(path)?.deck();
            self.decks.insert(path.to_string(), deck);
        }
        Ok(self.decks[path].as_ref())
    }

    /// Gets a building ready with one of its furniture sets, and returns the
    /// number of that set.
    fn furnish(&mut self, path: &str, set: Option<&str>) -> Result<usize> {
        let set = self.load_building(path)?.set(set)?;
        let key = (path.to_string(), set);
        if self.furnished.contains_key(&key) {
            return Ok(set);
        }
        let furniture = self.buildings[path].furniture(set);
        let mut furniture: Vec<String> = furniture.map(|t| t.model.clone()).collect();
        furniture.sort_unstable();
        furniture.dedup();
        for model in furniture {
            // The client leaves out what it can't read, so nothing is wrong.
            if self.client.contains(&model) {
                let _ = self.load_model(&model);
            }
        }
        let model = self.buildings[path].furnish(set, &self.models);
        self.furnished.insert(key, model);
        Ok(set)
    }

    pub fn world<'a>(&'a mut self, spec: &'a MapSpec) -> Result<World<'a>> {
        let mut world = self.place(spec)?;
        world.ground.finish(&world.objects);
        Ok(world)
    }

    /// Describes things on the map, objects or scattered, by their ids.
    pub fn things(&mut self, spec: &MapSpec, ids: &[&str]) -> Result<Vec<String>> {
        let world = self.place(spec)?;
        ids.iter()
            .map(|id| {
                let found = world.objects.iter().find(|o| o.id == *id);
                let o = found.with_context(|| {
                    format!("there is no {id} on the map; inspect shows the ids of what is")
                })?;
                Ok(format!(
                    "{} at {:.1}, {:.1}, {:.1}, facing {:.0}, scale {:.2}",
                    o.path, o.at[0], o.at[1], o.at[2], o.facing, o.scale
                ))
            })
            .collect()
    }

    /// The ground and everything on it, without where players can walk.
    fn place<'a>(&'a mut self, spec: &'a MapSpec) -> Result<World<'a>> {
        let models = spec.assets().into_iter().filter(|a| a.ends_with(".m2"));
        let models: Vec<&str> = models.collect();
        for model in &models {
            self.load_model(model)?;
        }
        self.load_shells(&models);
        let mut sets = HashMap::new();
        for (id, feature) in &spec.features {
            if let Feature::Building(b) = feature {
                let set = self.furnish(&b.model, b.furniture.as_deref())?;
                sets.insert(id.as_str(), set);
                if b.between.is_some() || is_bridge(&b.model) {
                    self.load_deck(&b.model)?;
                }
            }
        }
        let mut ground = Ground::new(spec);
        let mut objects = vec![];
        let mut crossings = vec![];
        let mut lifts = HashMap::new();
        // How far above the ground each is meant to have its origin, if on it.
        let mut usual = vec![];
        // Buildings that the game won't show, by the one they are in.
        let mut hidden: IndexMap<&str, Vec<&str>> = IndexMap::new();
        let mut warnings = ground.water.warnings.clone();
        for (id, feature) in spec.bottom_up() {
            let at = match feature {
                Feature::Object(o) => o.at,
                Feature::Building(b) => {
                    if let (Some(points), Some(Some(deck))) = (b.between, self.decks.get(&b.model))
                    {
                        let [Some(from), Some(to)] =
                            points.map(|[x, y]| Some([x, y, ground.height(x, y)?]))
                        else {
                            warnings.push(format!(
                                "{id} won't appear, because one of its points is off the map"
                            ));
                            continue;
                        };
                        let lie = deck.lay([from, to]);
                        let set = sets[id];
                        let mut placed = Placed {
                            id: id.to_string(),
                            unique: number(id),
                            path: &b.model,
                            model: &self.furnished[&(b.model.clone(), set)],
                            at: lie.at,
                            facing: lie.facing,
                            lean: lie.lean,
                            scale: 1.0,
                            building: Some(set as u16),
                            room: None,
                        };
                        placed.at[2] += lift(&ground, deck, &placed) + b.raise;
                        warnings.extend(misfits(
                            &ground,
                            &self.bridges,
                            deck,
                            &placed,
                            [from, to],
                            b.raise,
                            lie.wanted,
                        ));
                        let turn = placed.turn();
                        crossings.push(Crossing {
                            object: objects.len(),
                            ends: deck.ends.map(|p| placed.to_world(turn, p)),
                            middle: placed.to_world(turn, deck.middle()),
                            tilt: lie.tilt,
                        });
                        usual.push(None);
                        objects.push(placed);
                        continue;
                    }
                    match b.at {
                        Some(at) => at,
                        None => continue,
                    }
                }
                _ => continue,
            };
            let [x, y] = at;
            let (Some(z), Some((slope, _))) = (ground.height(x, y), ground.slope(x, y)) else {
                warnings.push(format!("{id} is off the map, so it won't appear"));
                continue;
            };
            let (z, slope, room) = match feature.on() {
                None => (z, slope, None),
                Some((on, height)) => {
                    let Some(below) = objects.iter().find(|o: &&Placed| o.id == on) else {
                        warnings.push(format!(
                            "{id} won't appear, because {on}, which it stands on, doesn't"
                        ));
                        continue;
                    };
                    let floor = floor_near(spec, id, below, at, height, &mut warnings);
                    if floor.room.is_some() && matches!(feature, Feature::Building(_)) {
                        hidden.entry(on).or_default().push(id);
                    }
                    (floor.z, floor.slope, floor.room)
                }
            };
            let grounded = feature.on().is_none();
            let o = match feature {
                Feature::Object(o) => o,
                Feature::Building(b) => {
                    let set = sets[id];
                    let height = self.heights.get(&b.model).map_or(0.0, |u| u.height);
                    usual.push(grounded.then_some(height));
                    let mut placed = Placed {
                        id: id.to_string(),
                        unique: number(id),
                        path: &b.model,
                        model: &self.furnished[&(b.model.clone(), set)],
                        at: [x, y, z + height + b.raise],
                        facing: b.facing,
                        lean: [b.lean_front, b.lean_right],
                        scale: 1.0,
                        building: Some(set as u16),
                        room: None,
                    };
                    if grounded && !b.filled {
                        placed.at[2] -= b.raise;
                        let lift = ground.clear_floors(&placed);
                        placed.at[2] += lift + b.raise;
                        if lift > 0.0 {
                            lifts.insert(id.to_string(), lift);
                        }
                    }
                    objects.push(placed);
                    continue;
                }
                _ => continue,
            };
            usual.push(grounded.then_some(0.0));
            if slope > 35.0 {
                warnings.push(format!(
                    "{id} stands on a {slope:.0} degree slope, so one side may float"
                ));
            }
            objects.push(Placed {
                id: id.to_string(),
                unique: number(id),
                path: &o.model,
                model: &self.models[&o.model],
                at: [x, y, z + o.raise],
                facing: o.facing,
                lean: [0.0; 2],
                scale: self.models[&o.model].seen_scale(o.scale),
                building: None,
                room,
            });
        }
        for o in objects.iter().filter(|o| o.building.is_some()) {
            let Some(Feature::Building(b)) = spec.features.get(&o.id) else {
                continue;
            };
            let deck = self.decks.get(&b.model).and_then(Option::as_ref);
            if let Some(deck) = deck.filter(|_| b.between.is_none() && b.on.is_none())
                && let [Some(p), Some(q)] = deck
                    .ends
                    .map(|p| off_ground(&ground, o.to_world(o.turn(), p)))
                && p.abs().max(q.abs()) > ASTRAY
            {
                warnings.push(format!(
                    "{} is a bridge whose ends are {} and {} the ground; with between instead of \
                     at and facing, the tool sets its ends on two points",
                    o.id,
                    above(p),
                    above(q)
                ));
            }
        }
        for (o, building) in objects.iter().flat_map(|o| {
            let near = objects.iter().filter(|b| b.building.is_some());
            near.filter(|_| o.building.is_none()).map(move |b| (o, b))
        }) {
            let Some(stuck) = stuck(o, building) else {
                continue;
            };
            warnings.push(format!(
                "{} is partly in a wall of {}: its {} goes {:.1} yd into it; {}",
                o.id,
                building.id,
                stuck.side,
                stuck.yards,
                match stuck.free {
                    Some([x, y]) => format!("at [{x}, {y}] it would be free of the walls"),
                    None => "turn it, or find it another place".to_string(),
                }
            ));
        }
        for (building, things) in hidden {
            warnings.push(format!(
                "{building} has indoor rooms, and the game doesn't show other buildings in \
                 them: {}. Only objects can stand there",
                things.join(", ")
            ));
        }
        warnings.extend(ground.settle(&objects, &usual));
        for o in objects.iter().filter(|o| o.building.is_none()) {
            let on = spec.features.get(&o.id).and_then(Feature::on);
            if on.is_none() && ground.is_open(o.at[0], o.at[1]) {
                warnings.push(format!(
                    "{} stands where the ground is open for a way into a building, so it hangs in \
                     the air; give it on and height, or another place",
                    o.id
                ));
            }
        }
        let mut scatters = vec![];
        let by_hand = objects.len();
        let mut things = Things {
            grown: objects.clone(),
            placed: objects,
        };
        for (id, feature) in &spec.features {
            let Feature::Scatter(s) = feature else {
                continue;
            };
            let outcome = scatter::place(
                spec,
                id,
                s,
                &ground,
                &self.models,
                &mut things,
                &mut warnings,
            );
            scatters.push(outcome);
        }
        let mut objects = things.placed;
        // The numbers of features are taken, so the rest count on from there.
        for (thing, unique) in objects[by_hand..].iter_mut().zip(spec.last_feature + 1..) {
            thing.unique = unique;
        }
        let mut per_tile: HashMap<(Tile, bool), usize> = HashMap::new();
        for o in &objects {
            if let Some(tile) = tile_at(o.at[0], o.at[1]) {
                *per_tile.entry((tile, o.building.is_some())).or_default() += 1;
            }
        }
        for tile in &spec.tiles {
            for (buildings, what, most) in [
                (false, "models", STOCK_MOST),
                (true, "buildings", STOCK_MOST_BUILDINGS),
            ] {
                let count = per_tile.get(&(*tile, buildings)).copied().unwrap_or(0);
                if count > most {
                    warnings.push(format!(
                        "tile {},{} has {count} {what}, more than any tile in Blizzard's own maps \
                         ({most}), so the game may run slowly there",
                        tile[0], tile[1]
                    ));
                }
            }
        }
        Ok(World {
            spec,
            terrain: Terrain::new(spec),
            ground,
            objects,
            scatters,
            crossings,
            lifts,
            grass: &self.grass,
            shells: &self.shells,
            warnings,
        })
    }

    /// Generates the game files, writes them, and runs the independent
    /// checkers on them. Returns the report and whether everything passed.
    ///
    /// The files are written twice: loose, laid out as a Noggit project
    /// folder, and packed into a patch archive for the client.
    pub fn build(&mut self, map: &str) -> Result<(String, bool)> {
        let spec = self.load(map)?;
        self.check(map, &spec)?;
        let map_dbc = self.client.read(MAP_DBC)?;
        let light_dbc = self.client.read(LIGHT_DBC)?;
        // Those that may need a copy. Only the finished world tells which do.
        let mut originals = HashMap::new();
        for (id, feature) in &spec.features {
            if let Feature::Building(b) = feature
                && !spec.standing_on(id).is_empty()
            {
                originals.insert(id.as_str(), self.client.building_files(&b.model)?);
            }
        }
        let minimaps = match originals.is_empty() {
            true => vec![],
            false => self.client.read(MINIMAPS)?,
        };
        let world = self.world(&spec)?;
        let base = format!("World\\Maps\\{map}\\{map}");
        let mut files = vec![
            (
                MAP_DBC.to_string(),
                dbc::add_map(&map_dbc, spec.id, map, &spec.name)?,
            ),
            (
                LIGHT_DBC.to_string(),
                dbc::add_light(&light_dbc, spec.id, spec.light_from_map)?,
            ),
            (format!("{base}.wdt"), wdt::build(&spec.tiles)?),
            (
                format!("{base}.wdl"),
                wdl::build(&spec.tiles, &world.terrain),
            ),
        ];
        let copies = copies(map, &world, &originals)?;
        for copy in &copies {
            // The other loose files are in a folder World, too.
            let stem = copy.path.trim_end_matches(".wmo").replace('/', "\\");
            let stem = stem.replacen("world", "World", 1);
            files.push((format!("{stem}.wmo"), copy.files.root.clone()));
            for (i, group) in copy.files.groups.iter().enumerate() {
                files.push((format!("{stem}_{i:03}.wmo"), group.clone()));
            }
        }
        let names: Vec<_> = copies.iter().map(|c| (c.original, &*c.path)).collect();
        if let Some(list) = refit::minimaps(&minimaps, &names) {
            files.push((MINIMAPS.to_string(), list));
        }
        let mut warnings = world.warnings.clone();
        warnings.extend(world.open_sides());
        let adts: Vec<Result<adt::Adt>> = thread::scope(|scope| {
            let build = |tile| {
                adt::build(
                    &spec,
                    &world.ground,
                    &world.objects,
                    &copies,
                    world.grass,
                    tile,
                )
            };
            let work: Vec<_> = spec
                .tiles
                .iter()
                .map(|tile| scope.spawn(move || build(*tile)))
                .collect();
            work.into_iter()
                .map(|w| w.join().expect("building a tile panicked"))
                .collect()
        });
        for (&[x, y], adt) in spec.tiles.iter().zip(adts) {
            let adt = adt?;
            for (texture, chunks) in adt.dropped {
                warnings.push(format!(
                    "tile {x},{y}: {texture} is left out of {chunks} chunk(s), because a chunk \
                     holds only 4 textures"
                ));
            }
            files.push((format!("{base}_{x}_{y}.adt"), adt.bytes));
        }

        // Everything worked, so the previous build can go. Without this, tiles
        // removed from the spec would stay behind.
        let out = self.root.join("out").join(map);
        if out.exists() {
            fs::remove_dir_all(&out).with_context(|| format!("clearing {}", out.display()))?;
        }
        let mut report = format!("Built {map} in {}\n", out.display());
        let mut patch = ArchiveBuilder::new().block_size(PATCH_BLOCK_SIZE);
        for (name, data) in files {
            write(&out, &name, &data)?;
            writeln!(
                report,
                "  {} ({} bytes)",
                name.replace('\\', "/"),
                data.len()
            )?;
            patch = patch.add_file_data(data, &name);
        }
        let archive = out.join(PATCH);
        patch
            .build(&archive)
            .with_context(|| format!("writing {}", archive.display()))?;
        writeln!(
            report,
            "  {PATCH} (all of the above, for the client's Data folder)"
        )?;
        for warning in warnings {
            writeln!(report, "WARNING {warning}")?;
        }

        let tools = self.root.join("tools");
        let mut passed = true;
        for (script, args) in [
            ("check.py", [out.as_os_str(), map.as_ref()]),
            ("check_mpq.py", [archive.as_os_str(), out.as_os_str()]),
        ] {
            let result = Command::new("python3")
                .arg(tools.join(script))
                .args(args)
                .output()
                .with_context(|| format!("running {script}"))?;
            passed &= result.status.success();
            writeln!(
                report,
                "\n{script}:\n{}{}",
                String::from_utf8_lossy(&result.stdout),
                String::from_utf8_lossy(&result.stderr)
            )?;
        }
        Ok((report, passed))
    }

    /// Assets whose path contains every word.
    pub fn find(&mut self, kind: &str, words: &str, limit: usize) -> Result<Found> {
        let words = words.to_lowercase().replace('\\', "/");
        let words: Vec<&str> = words.split_whitespace().collect();
        let matches = |name: &str| words.iter().all(|w| name.contains(w));
        if kind == "light" {
            let names = dbc::maps(&self.client.read(MAP_DBC)?)?;
            let lit = dbc::lit_maps(&self.client.read(LIGHT_DBC)?)?;
            let found: Vec<String> = names
                .into_iter()
                .filter(|(id, name)| lit.contains(id) && matches(&name.to_lowercase()))
                .map(|(id, name)| format!("{id} {name}"))
                .collect();
            return Ok(Found {
                listed: found.len().min(limit),
                total: found.len(),
                text: found[..found.len().min(limit)].join("\n"),
            });
        }
        if self.assets.is_empty() {
            self.assets = self.client.assets()?;
        }
        let ending = match kind {
            "texture" => ".blp",
            "building" => ".wmo",
            _ => ".m2",
        };
        let found = self.assets.iter();
        let found = found.filter(|n| n.ends_with(ending) && matches(n));
        let mut found: Vec<String> = found.cloned().collect();
        let total = found.len();
        found.truncate(limit);
        let names: Vec<&str> = found.iter().map(String::as_str).collect();
        match kind {
            "texture" => {}
            "building" => self.describe_buildings(&names),
            _ => self.load_shells(&names),
        }
        let about = names.iter().map(|name| match kind {
            "texture" => match self.grass.models(name) {
                [] => "no grass".to_string(),
                models => format!("grows {}", models.join(", ")),
            },
            "building" => self.described[*name].clone(),
            _ => self.describe_model(name),
        });
        let about: Vec<String> = about.collect();
        Ok(Found {
            listed: names.len(),
            total,
            text: list(&names, &about),
        })
    }

    /// Needs the model's shell to be loaded, which also loads the model.
    fn describe_model(&self, name: &str) -> String {
        // Some old models can't be read; still list them, but say so.
        let Some(m) = self.models.get(name) else {
            return "unusable: it can't be read".to_string();
        };
        let size = [0, 1, 2].map(|i| m.bounds[1][i] - m.bounds[0][i]);
        let mut about = format!("{:.1} x {:.1} x {:.1}", size[0], size[1], size[2]);
        about += if m.solid.is_empty() {
            ", not solid"
        } else {
            ", solid"
        };
        if m.longest() > 0.0 && m.is_tiny(1.0) {
            // Rounded up, so that it is surely enough.
            let scale = (20.0 / m.longest() + 0.1).ceil() / 20.0;
            about += &format!(", tiny {scale:.2}");
        }
        if let Some(Some((_, opening))) = self.shells.get(name)
            && opening.is_open()
        {
            about += &format!(", open {} {:.0}", opening.name(), opening.area);
        }
        about
    }

    /// Works out what to say about some buildings, unless it is known. Some are
    /// huge, so this keeps none of them, and has only a few in memory at a time.
    fn describe_buildings(&mut self, names: &[&str]) {
        const WORKERS: usize = 4;
        let (client, heights, bridges) = (&mut self.client, &self.heights, &self.bridges);
        let new = names.iter().filter(|n| !self.described.contains_key(**n));
        let new: Vec<&str> = new.copied().collect();
        let (give, take) = mpsc::sync_channel::<(&str, Building)>(1);
        let take = Mutex::new(take);
        let done = Mutex::new(vec![]);
        let add = |name: &str, about| {
            let mut done = done.lock().expect("no worker panicked");
            done.push((name.to_string(), about));
        };
        thread::scope(|scope| {
            for _ in 0..WORKERS {
                scope.spawn(|| {
                    while let Ok((name, building)) = {
                        let take = take.lock().expect("no worker panicked");
                        take.recv()
                    } {
                        add(name, describe_building(heights, bridges, name, &building));
                    }
                });
            }
            for name in new {
                match client.building(name) {
                    Ok(building) => give.send((name, building)).expect("the workers wait"),
                    Err(e) => add(name, format!("unusable: {e:#}")),
                }
            }
            drop(give);
        });
        self.described
            .extend(done.into_inner().expect("no worker panicked"));
    }

    /// Copies files out of the client, as they are.
    pub fn extract(client: &Path, out: &Path, files: &[&str]) -> Result<()> {
        let mut client = Client::open(client, "enUS")?;
        for name in files {
            let data = client.read(name)?;
            write(out, name, &data)?;
            println!("{name} ({} bytes)", data.len());
        }
        Ok(())
    }
}

/// What `find` says about a building.
fn describe_building(heights: &Heights, bridges: &Bridges, name: &str, b: &Building) -> String {
    let usual = heights.get(name);
    let bridge = bridges.get(name).copied();
    let size = [0, 1, 2].map(|i| b.bounds[1][i] - b.bounds[0][i]);
    let mut about = format!("{:.0} x {:.0} x {:.0}", size[0], size[1], size[2]);
    // Far from the origin, `at` isn't where the building ends up.
    let middle = [0, 1].map(|i| (b.bounds[0][i] + b.bounds[1][i]) / 2.0);
    if middle[0].hypot(middle[1]) > 5.0 {
        about += &format!("; middle {}", beside(middle[0], middle[1]));
    }
    about += &format!("; on stock maps {}x", usual.map_or(0, |u| u.places));
    if usual.is_some_and(|u| !u.is_steady()) && bridge.is_none() {
        about += ", heights vary";
    }
    if let Some(bridge) = bridge {
        about += &format!(
            "; {}bridge {:.1} long, way {:.0} wide",
            if bridge.whole { "" } else { "broken " },
            bridge.length,
            bridge.width
        );
        if let Some(drop) = bridge.drop {
            about += &format!(", piers {drop:.0}");
        }
    }
    if b.sets.len() > 1 {
        let sets = b.sets[1..].iter();
        let sets = sets.map(|s| format!("{} ({} things)", s.name, s.things.len()));
        about += &format!("; furniture {}", sets.collect::<Vec<_>>().join(", "));
    }
    let model = b.furnish(0, &HashMap::new());
    let height = usual.map_or(0.0, |u| u.height);
    if let Some(below) = below(&model, -height) {
        about += &describe_rooms(&below, height);
    }
    if b.wet {
        about += "; has liquid";
    }
    if !b.is_solid() {
        about += "; players walk through it";
    }
    if name.contains("/transports/") {
        about += "; probably a ship or lift that the server moves";
    }
    about
}

/// Does some work on many things, several at a time. Results are in order.
fn spread<T: Sync, R: Send>(all: &[T], work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let done = Mutex::new(vec![]);
    let workers = thread::available_parallelism().map_or(1, |n| n.get().min(8));
    thread::scope(|scope| {
        for _ in 0..workers.min(all.len()) {
            scope.spawn(|| {
                // One at a time, because a few take much longer than the rest.
                while let Some((i, one)) = {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    all.get(i).map(|one| (i, one))
                } {
                    let result = work(one);
                    done.lock().expect("no worker panicked").push((i, result));
                }
            });
        }
    });
    let mut done = done.into_inner().expect("no worker panicked");
    done.sort_unstable_by_key(|(i, _)| *i);
    done.into_iter().map(|(_, result)| result).collect()
}

/// Lists assets by folder, so that no long path is there twice, after what the
/// words in the list mean.
fn list(names: &[&str], about: &[String]) -> String {
    let mut out = String::new();
    for (word, note) in NOTES {
        if about.iter().any(|a| a.contains(word)) {
            out += &format!("{note}\n");
        }
    }
    let split = |name: &str| name.rfind('/').map_or(0, |i| i + 1);
    let all: Vec<_> = names.iter().zip(about).collect();
    let mut body = String::new();
    let mut grouped = false;
    for group in all.chunk_by(|(a, _), (b, _)| a[..split(a)] == b[..split(b)]) {
        if let [(name, about)] = group {
            body += &format!("{name}: {about}\n");
            continue;
        }
        grouped = true;
        body += &format!("{}\n", &group[0].0[..split(group[0].0)]);
        for (name, about) in group {
            body += &format!("  {}: {about}\n", &name[split(name)..]);
        }
    }
    if grouped {
        out += "A path is the folder with the name right after it.\n";
    }
    out + body.trim_end()
}

/// Where something is from the origin of a building.
fn beside(front: f64, left: f64) -> String {
    let side = |v: f64, plus: &str, minus: &str| {
        format!("{} {:.0}", if v > 0.0 { plus } else { minus }, v.abs())
    };
    format!(
        "{} {}",
        side(front, "front", "back"),
        side(left, "left", "right")
    )
}

/// What the ground has to be like for a building with rooms below it. `usual` is
/// how high above the ground its origin will be.
fn describe_rooms(below: &Below, usual: f64) -> String {
    let Some((mouths, top)) = &below.cave else {
        return format!("; rooms down {:.1}", -(below.lowest + usual));
    };
    let mouths = mouths.iter().take(3).map(|mouth| {
        let [front, left, up] = mouth.at;
        format!(
            "mouth {}, opens {}, ground {:+.1}, hill {:.0} behind",
            beside(front, left),
            ["front", "back", "left", "right"][mouth.side],
            up + usual,
            mouth.roof
        )
    });
    let mouths: Vec<String> = mouths.collect();
    let top = format!("ceilings {:+.1}", top + usual);
    format!("; cave: {}", [mouths, vec![top]].concat().join("; "))
}

/// A copy of a building with what was put in its indoor rooms.
pub struct Copy<'a> {
    /// The id of the building.
    pub id: &'a str,
    pub original: &'a str,
    pub path: String,
    pub files: Files,
    /// The furniture set that has the new pieces.
    pub set: u16,
}

fn copies<'a>(
    map: &str,
    world: &'a World,
    originals: &HashMap<&str, Files>,
) -> Result<Vec<Copy<'a>>> {
    let mut out = vec![];
    for building in world.objects.iter().filter(|o| o.building.is_some()) {
        let turn = building.turn();
        let is_here = |o: &&Placed| {
            let on = world.spec.features.get(&o.id).and_then(Feature::on);
            o.is_in_copy() && on.is_some_and(|(on, _)| on == building.id)
        };
        let pieces: Vec<Piece> = world
            .objects
            .iter()
            .filter(is_here)
            .map(|o| Piece {
                model: o.path,
                at: turn.undo([0, 1, 2].map(|i| o.at[i] - building.at[i])),
                turn: turn.to(&o.turn()),
                scale: o.scale,
                room: o.room.expect("it is in a room"),
            })
            .collect();
        if pieces.is_empty() {
            continue;
        }
        let original = originals
            .get(&*building.id)
            .context("a building wasn't read")?;
        let set = usize::from(building.building.unwrap_or(0));
        let (files, set) = refit::refit(original, set, &pieces)
            .with_context(|| format!("copying {} for {}", building.path, building.id))?;
        out.push(Copy {
            id: &building.id,
            original: building.path,
            // The server's collision files have no folders, so the name alone
            // has to be different on every map.
            path: format!("world/wmo/mapgen/{map}-{}.wmo", building.id).to_lowercase(),
            files,
            set,
        });
    }
    Ok(out)
}

/// Yards that an end of a bridge may be off a point it was meant for, or off
/// the ground if it was placed by its origin.
const ASTRAY: f64 = 2.0;
/// Yards that an end of a bridge may be above or below the ground. Players can
/// just step up 0.9.
const STEP: f64 = 0.75;
/// Ground that comes this far through a deck, in yards, on this many spots of
/// half a yard square.
const THROUGH: (f64, usize) = (0.5, 10);
/// Yards that the first planks are above the ground, as the typical end of a stock
/// bridge is, and how far a bridge is lifted for that. A bank that rises behind
/// the end takes more, and gets a warning.
const CLEAR: f64 = 0.1;
const MOST_LIFT: f64 = 0.3;
/// Yards that the base of a pier may be above the ground.
const PIER: f64 = 0.5;
/// Bridges that a warning suggests.
const SUGGESTED: usize = 5;

/// How far a point is above the ground, or below it if negative.
fn off_ground(ground: &Ground, [x, y, z]: Point) -> Option<f64> {
    Some(z - ground.height(x, y)?)
}

fn above(yards: f64) -> String {
    match yards {
        y if y.abs() < 0.25 => "level with".to_string(),
        y if y > 0.0 => format!("{y:.1} yd above"),
        y => format!("{:.1} yd below", -y),
    }
}

/// How much higher a bridge has to be, so that no ground shows between the first
/// planks of its deck. Few decks are quite level across. No end gets too high to
/// step onto.
fn lift(ground: &Ground, deck: &Deck, placed: &Placed) -> f64 {
    let turn = placed.turn();
    let gap = |p: &Point| off_ground(ground, placed.to_world(turn, *p));
    let lowest = deck.tips().filter_map(gap).fold(CLEAR, f64::min);
    let highest = deck.ends.iter().filter_map(gap).fold(0.0, f64::max);
    let most = (STEP - highest).clamp(0.0, MOST_LIFT);
    (CLEAR - lowest).min(most)
}

/// What is wrong with a bridge between two points on its banks.
fn misfits(
    ground: &Ground,
    bridges: &Bridges,
    deck: &Deck,
    placed: &Placed,
    banks: [Point; 2],
    raise: f64,
    wanted: f64,
) -> Vec<String> {
    let (mut out, id, turn) = (vec![], &placed.id, placed.turn());
    let flat = |[a, b]: [Point; 2]| (b[0] - a[0]).hypot(b[1] - a[1]);
    let ends = deck.ends.map(|p| placed.to_world(turn, p));
    let (length, distance) = (flat(ends), flat(banks));
    let gaps = ends.map(|p| off_ground(ground, p).map(|gap| gap - raise));
    let is_off = |gap: &Option<f64>| gap.is_none_or(|gap| gap.abs() > STEP);
    let short = (distance - length) / 2.0;
    let steep = wanted.abs() > TILT + 0.1;
    if steep {
        // Banks that need a bit less than the most it may tilt.
        let own = deck.ends;
        let slope = (own[1][2] - own[0][2]).atan2(deck.length()).to_degrees();
        let whole = deck.length().hypot(own[1][2] - own[0][2]);
        let rise = whole * (slope + wanted.signum() * 0.9 * TILT).to_radians().sin();
        let (z0, z1) = (banks[1][2] - rise, banks[0][2] + rise);
        let [(low, up), (high, down)] = match banks[0][2] < banks[1][2] {
            true => [(banks[0], z0), (banks[1], z1)],
            false => [(banks[1], z1), (banks[0], z0)],
        };
        out.push(format!(
            "{id} would need a tilt of {:.1} degrees to meet both banks, and gets {TILT:.0}, so its \
             ends don't meet the ground. A level after the others with width {:.0} would help: with \
             points [[{}, {}, {up:.1}]] to raise the lower bank, or [[{}, {}, {down:.1}]] to lower \
             the higher one",
            wanted.abs(),
            (deck.width + 4.0).ceil(),
            low[0],
            low[1],
            high[0],
            high[1]
        ));
    }
    if short.abs() > ASTRAY || (!steep && gaps.iter().any(is_off)) {
        let end = |i: usize| {
            let [x, y, _] = ends[i];
            let how = match gaps[i] {
                Some(gap) => format!("{} the ground", above(gap)),
                None => "off the map".to_string(),
            };
            format!("[{x:.1}, {y:.1}], {how}")
        };
        let mut text = format!(
            "{id} is {length:.1} yd long and its points are {distance:.1} yd apart, so it {}; its \
             ends are at {}, and at {}",
            match short {
                s if s > 0.1 => format!("is {s:.1} yd short at each end"),
                s if s < -0.1 => format!("goes {:.1} yd past each point", -s),
                _ => "fits between them".to_string(),
            },
            end(0),
            end(1)
        );
        if short.abs() > ASTRAY {
            let fitting = bridges.fitting(distance);
            let some = fitting.iter().filter(|b| b.path != placed.path);
            let some: Vec<String> = some
                .take(SUGGESTED)
                .map(|b| match b.drop {
                    Some(drop) => format!(
                        "{} ({:.1} yd, on piers for ground up to {drop:.0} yd below)",
                        b.path, b.length
                    ),
                    None => format!("{} ({:.1} yd)", b.path, b.length),
                })
                .collect();
            text += &match some.is_empty() {
                true => format!("; no bridge is about {distance:.0} yd long"),
                false => format!("; bridges that fit better: {}", some.join(", ")),
            };
        }
        out.push(text);
    }
    // The lowest that the ground may be for the piers that don't reach it.
    let hanging = deck.piers.iter().filter_map(|pier| {
        let world = |p| placed.to_world(turn, p);
        let gap = pier.gap(|p| off_ground(ground, world(p)))?;
        let [x, y, _] = world(pier.base[pier.base.len() / 2]);
        let bottom = pier.base.iter().map(|p| world(*p)[2]);
        let bottom = bottom.fold(f64::INFINITY, f64::min);
        (gap > PIER).then_some((gap, [x, y, bottom]))
    });
    let hanging: Vec<(f64, Point)> = hanging.collect();
    if let Some((gap, [x, y, _])) = hanging.iter().max_by(|a, b| a.0.total_cmp(&b.0)) {
        let needed = hanging.iter().map(|(_, p)| p[2] + PIER);
        out.push(format!(
            "{id} has piers that should stand in the ground, but end up to {gap:.1} yd above it, \
             around {x:.0}, {y:.0}. Make the ground under them {:.1} yd high or a bit more, or use a \
             bridge without piers; find_assets says which have them",
            needed.fold(f64::NEG_INFINITY, f64::max)
        ));
    }
    let through = deck.spots.iter().filter_map(|p| {
        let p = placed.to_world(turn, *p);
        let depth = -off_ground(ground, p)?;
        (depth > THROUGH.0).then_some((depth, p))
    });
    let through: Vec<(f64, Point)> = through.collect();
    if through.len() >= THROUGH.1
        && !gaps.iter().any(is_off)
        && let Some((depth, [x, y, _])) = through.iter().max_by(|a, b| a.0.total_cmp(&b.0))
    {
        out.push(format!(
            "{id} has ground coming through its deck by up to {depth:.1} yd at {x:.0}, {y:.0}; make \
             the ground lower there, or raise the bridge"
        ));
    }
    out
}

/// How far a point is above a building's origin, as `height` counts it. For a
/// bridge between two points, that is as if it weren't tilted, because its tilt
/// changes with the ground.
pub fn height_on(spec: &MapSpec, building: &Placed, p: Point) -> f64 {
    let from = [0, 1, 2].map(|i| p[i] - building.at[i]);
    match spec.features.get(&building.id) {
        Some(Feature::Building(b)) if b.between.is_some() => building.turn().undo(from)[2],
        _ => from[2],
    }
}

/// The floor of a building that a feature stands on: the one nearest `height`
/// above the building's origin. If there is none, it hangs at that height, with a
/// warning.
fn floor_near(
    spec: &MapSpec,
    id: &str,
    building: &Placed,
    [x, y]: [f64; 2],
    height: f64,
    warnings: &mut Vec<String>,
) -> Surface {
    let floors = building.floors(x, y);
    let height_of = |floor: &Surface| height_on(spec, building, [x, y, floor.z]);
    let off = |floor: &Surface| (height_of(floor) - height).abs();
    let nearest = floors.iter().min_by(|a, b| off(a).total_cmp(&off(b)));
    if let Some(floor) = nearest.filter(|f| off(f) <= REACH) {
        return *floor;
    }
    let mut heights: Vec<String> = floors
        .iter()
        .map(|f| format!("{:.1}", height_of(f)))
        .collect();
    heights.dedup();
    warnings.push(format!(
        "{id} hangs in the air: {} has no floor near height {height:.1} at {x:.1}, {y:.1}, {}",
        building.id,
        if heights.is_empty() {
            "nor any other there".to_string()
        } else {
            format!("only at {}", heights.join(", "))
        }
    ));
    Surface {
        z: building.at[2] + height,
        slope: 0.0,
        room: None,
    }
}

/// Yards beyond the ends of a bridge where the way over it starts.
const BANK: f64 = 2.0;
/// A way this many times longer than a bridge doesn't lead over it.
const DETOUR: f64 = 1.3;

impl World<'_> {
    /// Warns of models whose open side shows, such as rocks made for a cliff.
    fn open_sides(&self) -> Vec<String> {
        let open = self.objects.iter().filter_map(|o| {
            let (shell, level) = self.shells.get(o.path)?.as_ref()?;
            // What is around it in a building isn't known.
            let on = self.spec.features.get(&o.id).and_then(Feature::on);
            (o.building.is_none() && on.is_none() && level.is_open()).then_some((o, shell, level))
        });
        let open: Vec<_> = open.collect();
        let found = spread(&open, |(o, shell, _)| {
            let turn = o.turn();
            shell.opening_at(|p| o.to_world(turn, p), |x, y| self.ground.height(x, y))
        });
        // How many there are of each kind in each feature, and those that show.
        let mut kinds: IndexMap<(&str, &str), (usize, Vec<_>)> = IndexMap::new();
        for ((o, _, level), opening) in open.iter().zip(found) {
            let feature = o.id.split('/').next().unwrap_or(&o.id);
            let (count, shown) = kinds.entry((feature, o.path)).or_default();
            *count += 1;
            if opening.shows() {
                shown.push((opening.area, *o, level.name()));
            }
        }
        let mut out = vec![];
        for ((feature, path), (count, shown)) in kinds {
            let most = shown.iter().max_by(|a, b| a.0.total_cmp(&b.0));
            let Some((area, worst, side)) = most else {
                continue;
            };
            let name = path.rsplit('/').next().unwrap_or(path);
            let which = if worst.id == feature {
                format!("{feature} ({name}) shows its open side")
            } else {
                let many = shown.len();
                format!("{feature}: {many} of {count} {name} show their open side")
            };
            out.push(format!(
                "{which}, and players see through up to {area:.0} sq yd of it, most at {:.0}, {:.0}. \
                 It is made to be set into a slope or wall with its {side}. On open ground, use \
                 models that find_assets doesn't mark as open",
                worst.at[0], worst.at[1]
            ));
        }
        out
    }

    /// A short account of the whole map, for whoever has to know what they built.
    pub fn summary(&self) -> String {
        let mut out = String::new();
        let (lo, hi) = self.ground.range();
        let count = self.spec.tiles.len();
        out += &format!("{count} tile(s), ground from {lo:.1} to {hi:.1} yd\n");
        for &tile in &self.spec.tiles {
            let [north, west] = crate::ground::corner(tile);
            let size = crate::spec::TILE;
            out += &format!(
                "tile {},{}: x {:.1} (south edge) to {north:.1} (north edge), y {:.1} (east edge) to {west:.1} (west edge)\n",
                tile[0],
                tile[1],
                north - size,
                west - size
            );
        }
        let map_area = count as f64 * crate::spec::TILE.powi(2);
        let regions = &self.ground.regions;
        let swimming: f64 = regions.iter().map(|r| r.swimming).sum();
        let walkable = self.ground.walkable();
        out += &format!(
            "{:.1}% of the map is walkable (up to {WALKABLE:.0} degrees and not inside something solid)\n",
            100.0 * walkable / map_area
        );
        if swimming > 0.0 {
            out += &format!(
                "{:.1}% is water deep enough to swim in\n",
                100.0 * swimming / map_area
            );
        }
        let lava = self.ground.lava();
        if lava > 0.0 {
            out += &format!("{:.1}% is lava, which players can't cross\n", 100.0 * lava);
        }
        // With the floors above each other, that can be more than the map.
        let all: f64 = regions
            .iter()
            .filter(|r| r.outside)
            .map(|r| r.square_yards)
            .sum();
        // Slivers on steep ground are common and nobody needs to hear of them.
        let large = |r: &&crate::ground::Region| r.outside && r.square_yards >= SMALL;
        for (i, r) in regions
            .iter()
            .enumerate()
            .filter(|(_, r)| large(r))
            .take(10)
        {
            out += &format!(
                "region {}: {:.0} sq yd ({:.1}% of all{}), around {:.1}, {:.1}\n",
                i + 1,
                r.square_yards,
                100.0 * r.square_yards / all,
                match 100.0 * r.swimming / r.square_yards {
                    share if share >= 0.1 => format!(", {share:.1}% of it swimming"),
                    _ => String::new(),
                },
                r.inside[0],
                r.inside[1]
            );
        }
        let total = regions.iter().filter(large).count();
        if total > 1 {
            out += &format!(
                "Players can't walk or swim between these {total} regions; find_route shows what is in the way.\n"
            );
        }
        let outside = regions.iter().filter(|r| r.outside).count();
        if outside > total {
            out += &format!(
                "{} more patch(es) under {SMALL} sq yd are cut off\n",
                outside - total
            );
        }
        out += &self.floors();
        for w in self.ground.water.sources.iter().filter(|w| w.area > 0.0) {
            let [lo, hi] = w.level;
            let level = if hi - lo < 0.05 {
                format!("at {lo:.1} yd")
            } else {
                format!("from {lo:.1} to {hi:.1} yd")
            };
            out += &format!(
                "{} ({}): surface {level}, about {:.0} sq yd, up to {:.1} yd deep",
                w.id,
                w.liquid.name(),
                w.area,
                w.deepest
            );
            if w.liquid != Liquid::Lava {
                out += &format!(", {:.0}% deep enough to swim in", 100.0 * w.deep / w.area);
            }
            out += "\n";
        }
        for s in &self.scatters {
            let file = |path: &str| path.rsplit('/').next().unwrap_or(path).to_string();
            let models: Vec<String> = s
                .models
                .iter()
                .map(|(m, n)| format!("{n} {}", file(m)))
                .collect();
            out += &format!("{}: {} things ({})", s.id, s.count(), models.join(", "));
            let mut empty = vec![];
            if s.steep > 0 {
                empty.push(format!("{} on steep ground", s.steep));
            }
            let (main, rest) = s.kept_off.split_at(s.kept_off.len().min(5));
            empty.extend(main.iter().map(|(id, n)| format!("{n} by {id}")));
            if !rest.is_empty() {
                let sum: usize = rest.iter().map(|(_, n)| n).sum();
                empty.push(format!("{sum} by {} others", rest.len()));
            }
            if !empty.is_empty() {
                out += &format!("; spots left empty: {}", empty.join(", "));
            }
            out += "\n";
        }
        for warning in self.warnings.iter().chain(&self.open_sides()) {
            out += &format!("WARNING {warning}\n");
        }
        out
    }

    /// How much of each building players can get into or onto.
    fn floors(&self) -> String {
        let mut out = String::new();
        let sums = self.ground.floor_sums(self.objects.len());
        let all = self.objects.iter().zip(sums);
        let buildings = all.enumerate().filter(|(_, (o, _))| o.building.is_some());
        for (listed, (i, (o, sum))) in buildings.enumerate() {
            if listed == MOST_LISTED {
                out += "and more buildings; inspect shows the floors at a point\n";
                break;
            }
            out += &format!("{}: ", o.id);
            if let Some(crossing) = self.crossings.iter().find(|c| c.object == i) {
                out += &self.crossing(crossing);
                continue;
            }
            out += &if sum.reached < SMALL_FLOOR {
                "players can't get into it or onto it".to_string()
            } else {
                let [lowest, highest] = [sum.lowest, sum.highest];
                format!(
                    "players can reach {:.0} sq yd of floor, from {lowest:.1} to {highest:.1} yd",
                    sum.reached
                )
            };
            if sum.missed >= SMALL_FLOOR {
                out += &format!(", but not {:.0} sq yd under its roof", sum.missed);
            }
            if let Some(lift) = self.lifts.get(&o.id) {
                out += &format!(
                    "; stands {lift:.2} yd higher than usual, so that no ground shows on its floor"
                );
            }
            match self.ground.holes_for(i) {
                0 => {}
                1 => out += "; a hole in the ground leads into it",
                n => out += &format!("; {n} holes in the ground lead into it"),
            }
            out += "\n";
        }
        out
    }

    /// Whether players can get over a bridge, from bank to bank.
    fn crossing(&self, bridge: &Crossing) -> String {
        let ([a, b], tilt) = (bridge.ends, bridge.tilt);
        let length = (b[0] - a[0]).hypot(b[1] - a[1]);
        let mut out = format!("a bridge {length:.1} yd long");
        if tilt.abs() >= 0.05 {
            out += &format!(", tilted by {:.1} degrees", tilt.abs());
        }
        let at = |[x, y, z]: Point| format!("{x:.1}, {y:.1}, {z:.1}");
        out += &format!(", from {} to {}; ", at(a), at(b));
        // A bit before and behind it, on the ground.
        let bank = |from: Point, to: Point| {
            let [x, y] = [0, 1].map(|i| to[i] + BANK * (to[i] - from[i]) / length);
            [x, y, self.ground.height(x, y).unwrap_or(to[2])]
        };
        let (from, to) = (bank(b, a), bank(a, b));
        let spot = |[x, y, z]: Point| self.ground.spot(x, y, Some(z)).ok();
        let route = spot(from)
            .zip(spot(to))
            .and_then(|(from, to)| self.ground.route(from, to, false).ok())
            .filter(|route| route.blocked.is_empty());
        out += &match route {
            Some(route) if route.yards < DETOUR * (length + 2.0 * BANK) => {
                "players can walk across it\n".to_string()
            }
            Some(_) => format!(
                "players can't walk across it from {} to {}, only around it; find_route from both to \
                 its middle at {} shows what is in the way\n",
                at(from),
                at(to),
                at(bridge.middle)
            ),
            None => format!(
                "players can't walk across it; find_route from {} to {} shows what is in the way\n",
                at(from),
                at(to)
            ),
        };
        out
    }

    /// Objects within `radius` of a point, nearest first, with their distance.
    /// For a building, that is to the box around it.
    pub fn objects_near(&self, x: f64, y: f64, radius: f64) -> Vec<(&Placed<'_>, f64)> {
        let mut out: Vec<_> = self
            .objects
            .iter()
            .map(|o| {
                let distance = match o.building {
                    Some(_) => o.distance_to_bounds(x, y),
                    None => (o.at[0] - x).hypot(o.at[1] - y),
                };
                (o, distance)
            })
            .filter(|(_, d)| *d <= radius)
            .collect();
        out.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.unique.cmp(&b.0.unique)));
        out
    }
}

fn write(out: &Path, name: &str, data: &[u8]) -> Result<()> {
    let path = out.join(name.replace('\\', "/"));
    let folder = path.parent().context("output path has no folder")?;
    fs::create_dir_all(folder)?;
    fs::write(&path, data).with_context(|| format!("writing {}", path.display()))
}
