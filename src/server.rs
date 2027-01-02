//! The MCP server: lets an agent create, change, inspect and build maps.
//!
//! Everything goes over stdout, so nothing here may print.

use crate::{
    ground::{
        Barrier, Floor, Ground, RUN_SPEED, SWIM, SWIM_SPEED, State, WALKABLE, flat_distance,
        tile_at,
    },
    history::Difference,
    project::{Project, World, height_on},
    spec::{CHUNK, Feature, Liquid, MapSpec, Tile, asset_path, elwynn_forest, to_json},
};
use anyhow::{Context, Result, ensure};
use indexmap::IndexMap;
use rmcp::{
    ServerHandler, ServiceExt,
    handler::server::wrapper::Parameters,
    model::{Implementation, ServerCapabilities, ServerConfig},
    tool, tool_handler, tool_router,
    transport::stdio,
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Map, Value};
use std::{fmt::Write, path::Path, sync::Mutex};

const INSTRUCTIONS: &str = "\
Builds World of Warcraft 3.3.5a maps. A map is a spec: a list of features (hill, ridge, noise, \
level, paint, water, river, object, building, scatter) on one or more tiles. Change the spec with these tools, check \
the result with inspect, find_route and view_map, then turn it into game files with build_map. No \
screenshots are needed: the answers are computed from the same ground the files get.

Positions are world coordinates in yards, as .gps shows them in game. x grows NORTH, y grows \
WEST, z is up. So east is smaller y, and south is smaller x.

A tile is 533.33 yards square. Tile [a, b] is file Map_a_b.adt: a counts east, b counts south. It \
covers x from (31-b)*533.33 to (32-b)*533.33 and y from (31-a)*533.33 to (32-a)*533.33. Tiles \
around [32, 32] are at the middle of the world.

Features apply in the order they were added: a level flattens the hills before it, but a hill \
added later sits on top of it. Every feature has a permanent id such as hill-3, which is never \
reused. Ground nothing touches is flat at base_height and shows base_texture. Players can walk up \
slopes of up to 50 degrees.

A scatter is a forest or other group of models from one feature. Each thing in it has its own id, \
such as scatter-7/8123.9044, that inspect shows and change_feature and remove_features accept. \
Grass grows by itself on textures that have it; find_assets shows which do.

Vary what you scatter: mix at least three or four kinds of rock, as of trees and plants, in different \
sizes. If a zone has few, take some from zones that look alike, such as Un'Goro and Sholazar Basin \
for a jungle. Many rocks, cliff rocks above all, are open on a side, and players see through them \
there. find_assets marks them as open: set that side into a steep slope, and use closed rocks on open \
ground. A warning says which ones show it.

A building stands as high as Blizzard usually has it, on ground that has to be level: add a level \
at least as wide first. A warning says where the ground doesn't fit. Routes lead through doorways \
and up stairs.

The ground opens by itself where it keeps players out of the rooms of a building, such as over the \
stairs to a cellar or at the mouth of a mine. It opens in squares of 8.33 yards on a fixed grid. A \
square that would stick out beyond the building stays shut, because players would fall out of the \
world there. A warning then says at which position nearby, and with which facing, it fits: use that. \
Facing 0, 90, 180 or 270 fits most often. Set `filled` on a wreck or ruin that should stay full of \
earth. A cave or mine has to be covered by a hill that leaves its mouth free, and nothing makes that \
hill for you: find_assets says where its mouth is and how much higher the ground at its origin has to \
be. So first make a mountainside, as Blizzard does: a wide level with two points or more, flat at the \
height of the mouth up to where find_assets says that the hill can start, and from there rising \
steadily by 1.0 to 1.1 yards per yard until it is well above the ceilings, and then going on level. A \
flat hill with a steep front leaves the rocks standing free, with gaps behind them. Then place the \
cave, with a raise if the ground at its origin isn't as high as it needs, and then follow the warnings.

A bridge is a building too, but give it `between`, a point on each bank, instead of `at` and \
`facing`, and no level. Its ends then stand on the ground there, and it is tilted by up to 5 degrees \
if one bank is higher. It can't be stretched: find_assets says how long each is, and a warning lists \
those that fit better. Put the points on firm ground, a few yards back from the edge of a gorge. Many \
stand on piers: then the ground below may only be as deep as find_assets says, or they hang in the \
air. Rope bridges and most small ones have none. The \
summary of a map says whether players can walk across. Things can stand on it like on any building.

At a building, one spot can have several floors above each other. So a point is [x, y] for ground \
level, which inside a building is its ground floor, or [x, y, z] for the floor nearest height z. \
inspect lists the floors at a point, and the summary of a map says how much of each building can be \
reached.

An object or building can stand on a building's floor instead of the ground: a barrel in a tower, or \
a hut in a giant tree. Objects can also stand in indoor rooms: build_map then writes a copy of the building with them \
in it. A building can't stand in an indoor room of another; a warning says so. Give it `on`, the id of the building, and `height`, the height of the floor \
above that building's origin, which inspect shows beside each floor. What stands on a building moves \
and turns with it, and has to go before it can be removed, or in the same call. A warning says \
when an object stands partly in a wall.

Every change is kept as a revision, and calls in a row with the same label become one. So use one \
label for everything that belongs together, and a new one for the next thing. list_revisions, \
compare and restore show and undo changes.

Water, ocean and lava fill the ground that is lower than their surface. Players wade through water \
up to 1.5 yards deep, swim in deeper water and can't cross lava. The sea is always at height 0, so \
a map with a coast needs its land above that.

A river is one feature that makes its own bed, banks and water, so don't build one from levels. Add \
the lakes first. Let each end of its course lie well inside the lake, sea or river that it meets, at the \
height of that surface, and only let it fall outside of that outline. Roads cross it on a bridge: a \
level across it is a dam. A warning says where a river is cut off.";

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct MapName {
    /// The map's folder name.
    map: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CreateMap {
    /// Folder name inside the client: letters and digits only. Can't change later.
    map: String,
    /// What this is for, in a few words, such as "add village". Calls in a row
    /// with the same label become one revision, so one restore undoes them all.
    label: String,
    /// Map id. Must not be used by the client; 900 and up are free.
    id: u32,
    /// Name shown in game.
    name: String,
    /// Tiles as [east, south], each 0-63.
    tiles: Vec<Tile>,
    /// Ground texture where nothing else is painted. find_assets lists them.
    base_texture: String,
    /// Height of untouched ground, in yards. Default 0.
    #[serde(default)]
    base_height: f64,
    /// Id of a stock map whose sky, fog and light colours to copy. Default 0,
    /// Eastern Kingdoms. find_assets with kind light lists them.
    #[serde(default)]
    light_from_map: u32,
    /// Stock zone that sets the zone name and music. Default 12, Elwynn Forest.
    #[serde(default = "elwynn_forest")]
    area_id: u32,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ChangeMap {
    map: String,
    /// What this is for, in a few words, such as "add village". Calls in a row
    /// with the same label become one revision, so one restore undoes them all.
    label: String,
    id: Option<u32>,
    name: Option<String>,
    /// Replaces the whole list.
    tiles: Option<Vec<Tile>>,
    base_texture: Option<String>,
    base_height: Option<f64>,
    light_from_map: Option<u32>,
    area_id: Option<u32>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AddFeatures {
    map: String,
    /// What this is for, in a few words, such as "add village". Calls in a row
    /// with the same label become one revision, so one restore undoes them all.
    label: String,
    /// Added in this order, after what is already there.
    features: Vec<Feature>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ChangeFeature {
    map: String,
    /// What this is for, in a few words, such as "add village". Calls in a row
    /// with the same label become one revision, so one restore undoes them all.
    label: String,
    /// The feature's id, such as hill-3, or the id of one thing in a scatter,
    /// such as scatter-7/8123.9044.
    id: String,
    /// The fields to replace, with the same names as in add_features. Lists are
    /// replaced whole. null puts a field back to its default. One thing in a
    /// scatter has the fields at, model, facing, scale, raise and note.
    set: Map<String, Value>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RemoveFeatures {
    map: String,
    /// What this is for, in a few words, such as "add village". Calls in a row
    /// with the same label become one revision, so one restore undoes them all.
    label: String,
    /// Ids of features, or of single things in a scatter.
    ids: Vec<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListRevisions {
    map: String,
    /// Most revisions to list. Default 20.
    limit: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Compare {
    map: String,
    /// Number of the revision to start from.
    from: u32,
    /// Number of the revision to compare it with. The map as it is now if left
    /// out.
    to: Option<u32>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Restore {
    map: String,
    /// Number of the revision to go back to.
    revision: u32,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Inspect {
    map: String,
    /// Up to 50 points: [x, y] for ground level, or [x, y, z] for the floor
    /// nearest height z.
    #[schemars(inner(length(min = 2, max = 3)))]
    points: Vec<Vec<f64>>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct FindRoute {
    map: String,
    /// Point to start from: [x, y] for ground level, or [x, y, z] for the floor
    /// nearest height z.
    #[schemars(length(min = 2, max = 3))]
    from: Vec<f64>,
    /// Point to reach, given the same way.
    #[schemars(length(min = 2, max = 3))]
    to: Vec<f64>,
    /// Whether the way may lead through water too deep to stand in. Default
    /// true; false asks for a way on foot.
    #[serde(default = "yes")]
    swim: bool,
}

fn yes() -> bool {
    true
}

#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum Show {
    /// 0 to 9, from the lowest to the highest ground in view.
    Height,
    /// Which separate region each spot belongs to, where players swim, and
    /// what blocks the rest.
    Walk,
    /// How deep the water is, and where lava is.
    Water,
    /// The texture that shows most at each spot.
    Texture,
    /// What stands where, including everything the scatters place.
    Objects,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ViewMap {
    map: String,
    show: Show,
    /// Middle of the view, [x, y]. The whole map if left out.
    center: Option<[f64; 2]>,
    /// Yards across the view. Default 200, or everything without a center.
    size: Option<f64>,
    /// Only for walk: show the floors near this height instead of ground level.
    level: Option<f64>,
}

/// A point from the agent, with the height of a floor if it gave one.
#[derive(Clone, Copy)]
struct Point {
    x: f64,
    y: f64,
    z: Option<f64>,
}

impl Point {
    fn new(values: &[f64]) -> Result<Self> {
        match *values {
            [x, y] => Ok(Self { x, y, z: None }),
            [x, y, z] => Ok(Self { x, y, z: Some(z) }),
            _ => anyhow::bail!("a point is [x, y] or [x, y, z], not {values:?}"),
        }
    }
}

impl std::fmt::Display for Point {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{}, {}", self.x, self.y)?;
        self.z.map_or(Ok(()), |z| write!(f, ", {z}"))
    }
}

#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum AssetKind {
    /// Ground textures, for base_texture and paint.
    Texture,
    /// Models, for objects and scatters.
    Model,
    /// Whole buildings, with their furniture sets.
    Building,
    /// Stock maps whose light can be copied, for light_from_map.
    Light,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct FindAssets {
    kind: AssetKind,
    /// Words that must all appear in the path or name, such as "elwynn tree".
    /// Everything if left out.
    #[serde(default)]
    words: String,
    /// Most results to list. Default 40, at most 200.
    limit: Option<usize>,
}

pub struct Server {
    project: Mutex<Project>,
}

/// Errors go to the agent as text, with every cause.
type Reply = Result<String, String>;

impl Server {
    fn run(&self, work: impl FnOnce(&mut Project) -> Result<String>) -> Reply {
        // A panic elsewhere can't leave the project half changed: specs are
        // saved whole, and the rest is only a cache.
        let mut project = self.project.lock().unwrap_or_else(|e| e.into_inner());
        work(&mut project).map_err(|e| format!("{e:#}"))
    }

    /// Loads a spec, changes it and saves it, all or nothing. The reply is
    /// what `change` returns plus a summary of the new map.
    fn edit(
        &self,
        map: &str,
        label: &str,
        change: impl FnOnce(&mut MapSpec) -> Result<String>,
    ) -> Reply {
        self.run(|project| {
            let mut spec = project.load(map)?;
            let done = change(&mut spec)?;
            let revision = project.save(map, &spec, label)?;
            let summary = project.world(&spec)?.summary();
            Ok(format!("{done}\nThis is revision {revision}.\n\n{summary}"))
        })
    }
}

#[tool_router]
impl Server {
    #[tool(
        description = "List the maps in this project.",
        annotations(read_only_hint = true)
    )]
    fn list_maps(&self) -> Reply {
        self.run(|project| {
            let mut out = String::new();
            for map in project.maps()? {
                match project.read(&map) {
                    Ok(s) => writeln!(
                        out,
                        "{map}: {:?}, id {}, {} tile(s), {} feature(s)",
                        s.name,
                        s.id,
                        s.tiles.len(),
                        s.features.len()
                    )?,
                    Err(e) => writeln!(out, "{map}: can't be read: {e:#}")?,
                }
            }
            Ok(if out.is_empty() {
                "No maps yet.".into()
            } else {
                out
            })
        })
    }

    #[tool(description = "Create a new, flat map. Add features to give it shape.")]
    fn create_map(&self, Parameters(p): Parameters<CreateMap>) -> Reply {
        self.run(|project| {
            let mut spec = MapSpec {
                id: p.id,
                name: p.name,
                tiles: p.tiles,
                base_height: p.base_height,
                base_texture: asset_path(&p.base_texture),
                light_from_map: p.light_from_map,
                area_id: p.area_id,
                last_feature: 0,
                features: IndexMap::new(),
            };
            let revision = project.create(&p.map, &mut spec, &p.label)?;
            let summary = project.world(&spec)?.summary();
            Ok(format!(
                "Created {}.\nThis is revision {revision}.\n\n{summary}",
                p.map
            ))
        })
    }

    #[tool(
        description = "Show a map's whole spec, with every feature and its id, and a summary of \
                       the ground it makes: heights, walkable regions and warnings.",
        annotations(read_only_hint = true)
    )]
    fn get_map(&self, Parameters(p): Parameters<MapName>) -> Reply {
        self.run(|project| {
            let spec = project.load(&p.map)?;
            let text = to_json(&spec)?;
            Ok(format!("{text}\n\n{}", project.world(&spec)?.summary()))
        })
    }

    #[tool(description = "Change a map's settings. Fields left out stay as they are.")]
    fn change_map(&self, Parameters(p): Parameters<ChangeMap>) -> Reply {
        self.edit(&p.map, &p.label, |spec| {
            fn set<T>(field: &mut T, value: Option<T>) {
                if let Some(value) = value {
                    *field = value;
                }
            }
            set(&mut spec.id, p.id);
            set(&mut spec.name, p.name);
            set(&mut spec.tiles, p.tiles);
            set(
                &mut spec.base_texture,
                p.base_texture.map(|t| asset_path(&t)),
            );
            set(&mut spec.base_height, p.base_height);
            set(&mut spec.light_from_map, p.light_from_map);
            set(&mut spec.area_id, p.area_id);
            Ok("Changed the map's settings.".into())
        })
    }

    #[tool(
        description = "Add features to a map. Either all are added or none. Returns their permanent \
                       ids and a summary of the new ground."
    )]
    fn add_features(&self, Parameters(p): Parameters<AddFeatures>) -> Reply {
        self.edit(&p.map, &p.label, |spec| {
            ensure!(!p.features.is_empty(), "no features given");
            let ids: Vec<String> = p.features.into_iter().map(|f| spec.add(f)).collect();
            Ok(format!("Added {}.", ids.join(", ")))
        })
    }

    #[tool(
        description = "Change some fields of one feature, or of one thing in a scatter. It keeps \
                       its id and its place in the order. Moving or turning a building takes \
                       along what stands on it. Shows it before and after."
    )]
    fn change_feature(&self, Parameters(p): Parameters<ChangeFeature>) -> Reply {
        if p.id.contains('/') {
            return self.run(|project| {
                let mut spec = project.load(&p.map)?;
                let before = project.things(&spec, &[&p.id])?.remove(0);
                spec.change(&p.id, p.set)?;
                spec.validate()?;
                // Its id only works while it is on the map, so it has to stay there.
                let after = project.things(&spec, &[&p.id]);
                let after = after
                    .context("with that change it is no longer there")?
                    .remove(0);
                let revision = project.save(&p.map, &spec, &p.label)?;
                let world = project.world(&spec)?.summary();
                Ok(format!(
                    "Changed {}.\nbefore: {before}\nafter: {after}\nThis is revision \
                     {revision}.\n\n{world}",
                    p.id
                ))
            });
        }
        self.edit(&p.map, &p.label, |spec| {
            let before = spec.features.get(&p.id).cloned();
            let moved = spec.change(&p.id, p.set)?;
            let before = serde_json::to_string(&before)?;
            let after = serde_json::to_string(&spec.features[&p.id])?;
            let along = match &moved[..] {
                [] => String::new(),
                ids => format!("\nmoved with it: {}", ids.join(", ")),
            };
            Ok(format!(
                "Changed {}.\nbefore: {before}\nafter: {after}{along}",
                p.id
            ))
        })
    }

    #[tool(
        description = "Remove features, or single things from a scatter. Either all are removed \
                       or none. A building can only go together with what stands on it."
    )]
    fn remove_features(&self, Parameters(p): Parameters<RemoveFeatures>) -> Reply {
        self.run(|project| {
            ensure!(!p.ids.is_empty(), "no ids given");
            let mut spec = project.load(&p.map)?;
            let ids = p.ids.iter().map(String::as_str);
            let scattered: Vec<&str> = ids.filter(|id| id.contains('/')).collect();
            // Only when needed, because it works out the whole map.
            let mut things = vec![];
            if !scattered.is_empty() {
                things = project.things(&spec, &scattered)?;
            }
            let mut things = things.into_iter();
            let mut out = String::from("Removed:");
            for (i, id) in p.ids.iter().enumerate() {
                ensure!(!p.ids[..i].contains(id), "{id} is listed twice");
                let gone = match spec.features.get(id) {
                    Some(feature) => serde_json::to_string(feature)?,
                    None => things.next().unwrap_or_default(),
                };
                spec.remove(id)?;
                write!(out, "\n{id}: {gone}")?;
            }
            for id in &p.ids {
                let left = spec.standing_on(id);
                ensure!(
                    left.is_empty(),
                    "{id} can't be removed while {} on it; remove that in the same call, or move \
                     it elsewhere first",
                    match &left[..] {
                        [one] => format!("{one} stands"),
                        more => format!("{} stand", more.join(", ")),
                    }
                );
            }
            let revision = project.save(&p.map, &spec, &p.label)?;
            let summary = project.world(&spec)?.summary();
            Ok(format!("{out}\nThis is revision {revision}.\n\n{summary}"))
        })
    }

    #[tool(
        description = "List a map's revisions, newest first: number, time, label and what each \
                       one changed.",
        annotations(read_only_hint = true)
    )]
    fn list_revisions(&self, Parameters(p): Parameters<ListRevisions>) -> Reply {
        self.run(|project| {
            // Direct edits to the file belong in the list too.
            project.load(&p.map)?;
            let history = project.history(&p.map)?;
            let numbers = history.numbers()?;
            let count = p.limit.unwrap_or(20).clamp(1, numbers.len().max(1));
            let mut out = String::new();
            for i in (numbers.len() - count..numbers.len()).rev() {
                let number = numbers[i];
                let about = history.get(number).and_then(|revision| {
                    let before = match i.checked_sub(1) {
                        Some(before) => history.get(numbers[before])?,
                        None => return Ok(format!("{}: the oldest", revision.title(number))),
                    };
                    let changes = Difference::between(&before.spec, &revision.spec)?;
                    Ok(format!("{}: {}", revision.title(number), changes.brief()))
                });
                match about {
                    Ok(about) => writeln!(out, "{about}")?,
                    Err(e) => writeln!(out, "revision {number}: can't be compared: {e:#}")?,
                }
            }
            let older = numbers.len() - count;
            if older > 0 {
                writeln!(out, "and {older} older; raise limit to see them")?;
            }
            Ok(out)
        })
    }

    #[tool(
        description = "Show what is different between two revisions of a map, or between one and \
                       the map as it is now: settings, and features added, removed, changed or \
                       put in another order, with their values.",
        annotations(read_only_hint = true)
    )]
    fn compare(&self, Parameters(p): Parameters<Compare>) -> Reply {
        self.run(|project| {
            // After this, the newest revision is the map as it is now.
            project.load(&p.map)?;
            let history = project.history(&p.map)?;
            let from = history.get(p.from)?;
            let (number, to) = match p.to {
                Some(to) => (to, history.get(to)?),
                None => history.latest()?.context("the map has no revisions")?,
            };
            Ok(format!(
                "From {} to {}:\n{}",
                from.title(p.from),
                to.title(number),
                Difference::between(&from.spec, &to.spec)?.full()?
            ))
        })
    }

    #[tool(
        description = "Put a map back to an earlier revision. That becomes a new revision and \
                       nothing is lost, so this can be undone the same way. To undo the last \
                       change, restore the revision before it."
    )]
    fn restore(&self, Parameters(p): Parameters<Restore>) -> Reply {
        self.run(|project| {
            let (spec, new, difference) = project.restore(&p.map, p.revision)?;
            Ok(format!(
                "Restored revision {}. This is revision {new}.\n{}\n\n{}",
                p.revision,
                difference.full()?,
                project.world(&spec)?.summary()
            ))
        })
    }

    #[tool(
        description = "Report what is at given points: height, slope, water, whether players can \
                       walk or swim there, the floors of a building, textures, which features shaped \
                       the ground, and objects nearby.",
        annotations(read_only_hint = true)
    )]
    fn inspect(&self, Parameters(p): Parameters<Inspect>) -> Reply {
        self.run(|project| {
            ensure!((1..=50).contains(&p.points.len()), "give 1 to 50 points");
            let spec = project.load(&p.map)?;
            let world = project.world(&spec)?;
            let reports: Result<Vec<String>> = p
                .points
                .iter()
                .map(|q| Ok(point_report(&world, Point::new(q)?)))
                .collect();
            Ok(reports?.join("\n"))
        })
    }

    #[tool(
        description = "Find the quickest way between two points, on foot and, unless swim is \
                       false, swimming. It goes into buildings and up stairs. If there is none, says where the best way through is \
                       blocked and by which features. Doesn't count on jumping or dropping down.",
        annotations(read_only_hint = true)
    )]
    fn find_route(&self, Parameters(p): Parameters<FindRoute>) -> Reply {
        self.run(|project| {
            let spec = project.load(&p.map)?;
            let world = project.world(&spec)?;
            route_report(&world, Point::new(&p.from)?, Point::new(&p.to)?, p.swim)
        })
    }

    #[tool(
        description = "Draw the map, or part of it, as text, with north at the top. For seeing the \
                       overall layout; use inspect for exact values.",
        annotations(read_only_hint = true)
    )]
    fn view_map(&self, Parameters(p): Parameters<ViewMap>) -> Reply {
        self.run(|project| {
            let spec = project.load(&p.map)?;
            let world = project.world(&spec)?;
            view(&world, p.show, p.center, p.size, p.level)
        })
    }

    #[tool(
        description = "Search the game client for ground textures, models (with size, whether \
                       they are solid and whether a side is open), buildings (with size, furniture sets and the \
                       length of bridges) or maps to \
                       copy light from.",
        annotations(read_only_hint = true)
    )]
    fn find_assets(&self, Parameters(p): Parameters<FindAssets>) -> Reply {
        self.run(|project| {
            let kind = match p.kind {
                AssetKind::Texture => "texture",
                AssetKind::Model => "model",
                AssetKind::Building => "building",
                AssetKind::Light => "light",
            };
            let limit = p.limit.unwrap_or(40).clamp(1, 200);
            let found = project.find(kind, &p.words, limit)?;
            let (listed, total) = (found.listed, found.total);
            Ok(format!("{listed} of {total} found\n{}", found.text))
        })
    }

    #[tool(
        description = "Generate the game files from the spec, replacing the previous build, and \
                       run the independent checkers on them. Fails if a check does."
    )]
    fn build_map(&self, Parameters(p): Parameters<MapName>) -> Reply {
        let mut passed = false;
        let report = self.run(|project| {
            let (report, ok) = project.build(&p.map)?;
            passed = ok;
            Ok(report)
        })?;
        if passed { Ok(report) } else { Err(report) }
    }
}

#[tool_handler]
impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("wow-mapgen", env!("CARGO_PKG_VERSION")))
            .with_instructions(INSTRUCTIONS)
    }
}

fn point_report(world: &World, point: Point) -> String {
    let Point { x, y, .. } = point;
    let (Some(z), Some((slope, down))) = (world.ground.height(x, y), world.ground.slope(x, y))
    else {
        return format!("{point}: not on the map\n");
    };
    let [a, b] = tile_at(x, y).unwrap_or_default();
    let mut out = format!("{point} (tile {a},{b}): ground at {z:.2} yd, ");
    out += &if slope < 0.5 {
        "level".to_string()
    } else {
        format!("slope {slope:.1} degrees down to the {down}")
    };
    if world.ground.is_open(x, y) {
        out += "\n  the ground is open here, for a way into a building";
    }
    let water = world.ground.depth(x, y);
    if let Some((depth, source)) = water {
        out += &format!(
            "\n  {} {depth:.2} yd deep, surface at {:.2} yd ({})",
            source.liquid.name(),
            z + depth,
            source.id
        );
    }
    out += &match world.ground.floors_at(x, y) {
        Some(floors) => floors_report(world, point, &floors),
        None => ground_report(world, point, slope),
    };
    let textures: Vec<String> = world
        .terrain
        .textures(x, y)
        .iter()
        .filter(|(_, share)| *share >= 0.005)
        .map(|(t, share)| {
            let grass = if world.grass.models(t).is_empty() {
                ""
            } else if world.ground.is_floored(x, y) {
                " (no grass, because of a building's floor)"
            } else {
                " (grass)"
            };
            format!("{t} {:.0}%{grass}", share * 100.0)
        })
        .collect();
    out += &format!("\n  textures: {}", textures.join(", "));
    let effects: Vec<String> = world
        .terrain
        .effects(x, y)
        .iter()
        .filter(|(_, change)| change.abs() >= 0.005)
        .map(|(id, change)| format!("{id} {change:+.2}"))
        .collect();
    if !effects.is_empty() {
        out += &format!(
            "\n  height: base {:+.2}, then {}",
            world.spec.base_height,
            effects.join(", ")
        );
    }
    let near = world.objects_near(x, y, 20.0);
    for (o, d) in near.iter().take(5) {
        out += &format!("\n  {:.1} yd from {} ({})", d, o.id, o.path);
        // It may be on another floor than the point.
        let on = world.spec.features.get(&o.id).and_then(Feature::on);
        if let Some((on, _)) = on {
            out += &format!(", on {on} at {:.1} yd", o.at[2]);
        }
    }
    if near.len() > 5 {
        out += &format!("\n  and {} more within 20 yd", near.len() - 5);
    }
    out + "\n"
}

/// Whether players can be on open ground.
fn ground_report(world: &World, Point { x, y, z }: Point, slope: f64) -> String {
    let water = world.ground.depth(x, y);
    let mut out = match world.ground.blocker(x, y) {
        Some(i) => format!("\n  not walkable: {} is in the way", world.objects[i].id),
        None => match world.ground.region(x, y) {
            Some(r) if r > 0 => match water {
                Some((depth, _)) if depth > SWIM => format!("\n  players swim here, region {r}"),
                _ => format!("\n  walkable, region {r}"),
            },
            _ if world.ground.burns(x, y) => match water {
                Some(_) => "\n  not walkable: lava".to_string(),
                None => "\n  not walkable: within a yard of lava".to_string(),
            },
            _ if slope >= WALKABLE => {
                format!("\n  not walkable: steeper than {WALKABLE:.0} degrees")
            }
            _ => format!(
                "\n  not walkable: within a yard of ground steeper than {WALKABLE:.0} degrees"
            ),
        },
    };
    if let Err(why) = world.ground.spot(x, y, z) {
        out += &format!("\n  {why}");
    }
    out
}

/// Every place to stand at a point near a building.
fn floors_report(world: &World, point: Point, floors: &[Floor]) -> String {
    let mut out = String::new();
    if floors.is_empty() {
        out += "\n  not walkable";
        if let Some(i) = world.ground.blocker(point.x, point.y) {
            out += &format!(": {} is in the way", world.objects[i].id);
        }
        return out;
    }
    for floor in floors {
        out += &match floor.owner {
            Some(i) => {
                let o = &world.objects[i];
                let mut line = format!("\n  floor of {} at {:.2} yd", o.id, floor.z);
                if o.building.is_some() {
                    let height = height_on(world.spec, o, [point.x, point.y, floor.z]);
                    line += &format!(" (height {height:.2})");
                }
                line
            }
            None => format!("\n  ground level at {:.2} yd", floor.z),
        };
        if floor.roofed {
            out += ", under a roof";
        }
        out += &match floor.state {
            State::Lava => ": not walkable, lava".to_string(),
            _ if floor.region == 0 => ": no room to stand".to_string(),
            _ if !floor.reached => ": players can't get there".to_string(),
            State::Swim => format!(": players swim here, region {}", floor.region),
            State::Tight => format!(
                ": walkable, region {}, close to a wall or an edge",
                floor.region
            ),
            State::Free => format!(": walkable, region {}", floor.region),
        };
    }
    if let Some(z) = point.z
        && let Err(why) = world.ground.spot(point.x, point.y, Some(z))
    {
        out += &format!("\n  {why}");
    }
    out
}

fn route_report(world: &World, from: Point, to: Point, swim: bool) -> Result<String> {
    let spot = |point: Point| {
        let spot = world.ground.spot(point.x, point.y, point.z);
        let spot = spot.map_err(anyhow::Error::msg)?;
        ensure!(
            world.ground.region_of(spot) != 0,
            "{point} is not a place where players can be, so start or end somewhere else:\n{}",
            point_report(world, point)
        );
        Ok(spot)
    };
    let route = world
        .ground
        .route(spot(from)?, spot(to)?, swim)
        .map_err(anyhow::Error::msg)?;
    let straight = flat_distance([from.x, from.y], [to.x, to.y]);
    if route.blocked.is_empty() {
        let points: Vec<String> = route
            .points
            .iter()
            .map(|stop| {
                let [x, y, z] = stop.at;
                let mut line = format!("  {x:.1}, {y:.1}, {z:.1}");
                if stop.swims {
                    let source = world.ground.depth(x, y).map_or("water", |d| &d.1.id);
                    line += &format!(" swimming in {source}");
                } else if let Some(i) = stop.on {
                    line += &format!(" on a floor of {}", world.objects[i].id);
                }
                line
            })
            .collect();
        let walked = route.yards - route.swum;
        let swum = if route.swum > 0.0 {
            format!(" and {:.0} yd swimming", route.swum)
        } else {
            String::new()
        };
        return Ok(format!(
            "Yes: {walked:.0} yd on foot{swum}, about {:.0} s ({straight:.0} yd in a straight line).\n{}",
            walked / RUN_SPEED + route.swum / SWIM_SPEED,
            points.join("\n")
        ));
    }
    let how = if swim { "walk or swim" } else { "walk" };
    let mut out = format!(
        "No: players can't {how} there. The way with the least blocked ground is blocked in {} place(s):\n",
        route.blocked.len()
    );
    for b in &route.blocked {
        out += &barrier_report(world, b);
    }
    Ok(out)
}

fn barrier_report(world: &World, b: &Barrier) -> String {
    let [fx, fy] = b.from;
    let [tx, ty] = b.to;
    let mut out = format!(
        "  from {fx:.1}, {fy:.1} to {tx:.1}, {ty:.1}: {:.0} yd",
        flat_distance(b.from, b.to) + crate::ground::CELL
    );
    if let Some([before, after]) = b.heights {
        out += &format!(", from height {before:.1} to {after:.1}");
    }
    if b.steepest >= WALKABLE {
        out += &format!(", up to {:.0} degrees steep", b.steepest);
        let ids: Vec<&str> = world
            .terrain
            .effects((fx + tx) / 2.0, (fy + ty) / 2.0)
            .iter()
            .filter(|(_, change)| change.abs() >= 0.5)
            .map(|(id, _)| *id)
            .collect();
        out += &format!(", shaped by {}", ids.join(", "));
    }
    if !b.water.is_empty() {
        out += &format!(", through {}", b.water.join(", "));
    }
    let objects: Vec<&str> = b.objects.iter().map(|i| &*world.objects[*i].id).collect();
    if !objects.is_empty() {
        out += &format!(", blocked by {}", objects.join(", "));
    }
    out + "\n"
}

/// Characters across a view. For a single tile, four of them make a chunk.
const COLUMNS: usize = 64;

/// What the walk view shows at a point.
fn walk_mark(ground: &Ground, x: f64, y: f64, level: Option<f64>) -> char {
    let region = match level {
        Some(_) => match ground.spot(x, y, level) {
            Ok(spot) => ground.region_of(spot),
            Err(_) => return '.',
        },
        None => ground.region(x, y).unwrap_or(0),
    };
    match region {
        0 if ground.blocker(x, y).is_some() => 'o',
        0 if ground.burns(x, y) => '!',
        0 if ground.floors_at(x, y).is_some() => 'o',
        0 => '#',
        r if !ground.regions[r as usize - 1].outside => 'x',
        _ if level.is_none() && ground.depth(x, y).is_some_and(|d| d.0 > SWIM) => '~',
        r @ 1..=9 => char::from(b'0' + r as u8),
        _ => '+',
    }
}

fn view(
    world: &World,
    show: Show,
    center: Option<[f64; 2]>,
    size: Option<f64>,
    level: Option<f64>,
) -> Result<String> {
    ensure!(
        level.is_none() || matches!(show, Show::Walk),
        "level only goes with walk"
    );
    // The box around all tiles: lowest and highest x and y.
    let (mut lo, mut hi) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
    for tile in &world.spec.tiles {
        let top = crate::ground::corner(*tile);
        for axis in 0..2 {
            lo[axis] = lo[axis].min(top[axis] - crate::spec::TILE);
            hi[axis] = hi[axis].max(top[axis]);
        }
    }
    let middle = center.unwrap_or([(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0]);
    let size = size.unwrap_or(match center {
        Some(_) => 200.0,
        None => (hi[0] - lo[0]).max(hi[1] - lo[1]),
    });
    ensure!(
        (CHUNK / 4.0..=64.0 * crate::spec::TILE).contains(&size),
        "size must be at least 9 yards"
    );
    let step = size / COLUMNS as f64;
    let spot = |row: usize, col: usize| {
        [
            middle[0] + size / 2.0 - (row as f64 + 0.5) * step,
            middle[1] + size / 2.0 - (col as f64 + 0.5) * step,
        ]
    };
    let ground = &world.ground;
    let seen: Vec<f64> = (0..COLUMNS * COLUMNS)
        .filter_map(|i| {
            let [x, y] = spot(i / COLUMNS, i % COLUMNS);
            ground.height(x, y)
        })
        .collect();
    ensure!(!seen.is_empty(), "that view is outside the map");
    let low = seen.iter().copied().fold(f64::INFINITY, f64::min);
    let high = seen.iter().copied().fold(f64::NEG_INFINITY, f64::max);

    let mut textures: Vec<&str> = vec![];
    let mut grid = vec![vec![' '; COLUMNS]; COLUMNS];
    for (row, line) in grid.iter_mut().enumerate() {
        for (col, mark) in line.iter_mut().enumerate() {
            let [x, y] = spot(row, col);
            let Some(h) = ground.height(x, y) else {
                continue;
            };
            *mark = match show {
                Show::Height => {
                    let share = (h - low) / (high - low).max(0.01);
                    char::from(b'0' + (share * 10.0).min(9.0) as u8)
                }
                Show::Water => match ground.depth(x, y) {
                    None => '.',
                    Some((_, source)) if source.liquid == Liquid::Lava => '!',
                    Some((depth, _)) => char::from(b'0' + depth.min(9.0) as u8),
                },
                Show::Walk => walk_mark(ground, x, y, level),
                Show::Texture => {
                    let shares = world.terrain.textures(x, y);
                    let (top, _) = shares
                        .iter()
                        .copied()
                        .max_by(|a, b| a.1.total_cmp(&b.1))
                        .expect("there is always the base texture");
                    let at = textures.iter().position(|t| *t == top).unwrap_or_else(|| {
                        textures.push(top);
                        textures.len() - 1
                    });
                    char::from(b'a' + (at % 26) as u8)
                }
                Show::Objects if ground.building_near(x, y, 0.0).is_some() => 'B',
                Show::Objects => '.',
            };
        }
    }
    // Objects are smaller than a character, so they get a mark of their own.
    // Scattered things would hide everything else, so only one view has them.
    let mut marked = vec![];
    let mut scattered = vec![0; world.scatters.len()];
    let letter = |i: usize| char::from(b'a' + (i % 26) as u8);
    // Backwards, so that objects end up on top.
    for o in world.objects.iter().rev() {
        let row = (middle[0] + size / 2.0 - o.at[0]) / step;
        let col = (middle[1] + size / 2.0 - o.at[1]) / step;
        let inside = 0.0..COLUMNS as f64;
        if inside.contains(&row) && inside.contains(&col) {
            let scatter = world
                .scatters
                .iter()
                .position(|s| o.id.split_once('/').is_some_and(|(id, _)| id == s.id));
            if let Some(i) = scatter {
                scattered[i] += 1;
                if matches!(show, Show::Objects) {
                    grid[row as usize][col as usize] = letter(i);
                }
                continue;
            }
            grid[row as usize][col as usize] = '*';
            marked.push(o.id.as_str());
        }
    }
    marked.reverse();

    let mut out = format!(
        "North is up, west is left. Each character is {step:.1} yd.\n\
         Top left corner: {:.1}, {:.1}. The number after each line is its x.\n",
        middle[0] + size / 2.0,
        middle[1] + size / 2.0
    );
    match show {
        Show::Height => writeln!(
            out,
            "0 is {low:.1} yd, 9 is {high:.1} yd, {:.1} yd per step",
            (high - low) / 10.0
        )?,
        Show::Walk => writeln!(
            out,
            "{}1-9 walkable region, + smaller region, ~ swimming, # too steep, ! lava, o blocked by \
             an object, x floor that players can't get to{}",
            level.map_or(String::new(), |z| format!(
                "Floors and ground near height {z}: "
            )),
            if level.is_some() {
                ", . nothing at that height"
            } else {
                ""
            }
        )?,
        Show::Water => writeln!(
            out,
            "0-9 whole yards of depth, 9 is 9 or more, ! lava, . dry. Players swim from {SWIM:.1} yd"
        )?,
        Show::Texture => {
            for (i, t) in textures.iter().enumerate() {
                writeln!(out, "{} {t}", char::from(b'a' + (i % 26) as u8))?;
            }
        }
        Show::Objects => {
            writeln!(out, "B building, including what hangs over")?;
            for (i, s) in world.scatters.iter().enumerate() {
                writeln!(out, "{} {}: {} in view", letter(i), s.id, scattered[i])?;
            }
        }
    }
    let hidden: usize = scattered.iter().sum();
    if hidden > 0 && !matches!(show, Show::Objects) {
        writeln!(
            out,
            "{hidden} scattered things aren't marked; show objects does"
        )?;
    }
    if !marked.is_empty() {
        let more = marked.len().saturating_sub(20);
        marked.truncate(20);
        write!(out, "* object: {}", marked.join(", "))?;
        writeln!(
            out,
            "{}",
            if more > 0 {
                format!(" and {more} more")
            } else {
                String::new()
            }
        )?;
    }
    for (row, line) in grid.iter().enumerate() {
        // Rows without any map say nothing.
        if line.iter().any(|c| *c != ' ') {
            let text: String = line.iter().collect();
            writeln!(out, "{text} {:.0}", spot(row, 0)[0])?;
        }
    }
    Ok(out)
}

pub fn serve(client: &Path, root: &Path) -> Result<()> {
    let server = Server {
        project: Mutex::new(Project::open(client, root)?),
    };
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            server.serve(stdio()).await?.waiting().await?;
            Ok(())
        })
}
