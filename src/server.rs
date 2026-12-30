//! The MCP server: lets an agent create, change, inspect and build maps.
//!
//! Everything goes over stdout, so nothing here may print.

use crate::{
    ground::{Barrier, RUN_SPEED, SWIM, SWIM_SPEED, WALKABLE, flat_distance, tile_at},
    history::Difference,
    project::{Project, World},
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
level, paint, water, object, building, scatter) on one or more tiles. Change the spec with these tools, check \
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

A building stands as high as Blizzard usually has it, on ground that has to be level: add a level \
at least as wide first. A warning says where the ground doesn't fit. Routes lead around buildings, \
because their insides aren't worked out yet.

Every change is kept as a revision, and calls in a row with the same label become one. So use one \
label for everything that belongs together, and a new one for the next thing. list_revisions, \
compare and restore show and undo changes.

Water, ocean and lava fill the ground that is lower than their surface. Players wade through water \
up to 1.5 yards deep, swim in deeper water and can't cross lava. The sea is always at height 0, so \
a map with a coast needs its land above that.";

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
    /// Up to 50 [x, y] points.
    points: Vec<[f64; 2]>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct FindRoute {
    map: String,
    /// [x, y] to start from.
    from: [f64; 2],
    /// [x, y] to reach.
    to: [f64; 2],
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
                       its id and its place in the order. Shows it before and after."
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
            spec.change(&p.id, p.set)?;
            let before = serde_json::to_string(&before)?;
            let after = serde_json::to_string(&spec.features[&p.id])?;
            Ok(format!(
                "Changed {}.\nbefore: {before}\nafter: {after}",
                p.id
            ))
        })
    }

    #[tool(
        description = "Remove features, or single things from a scatter. Either all are removed \
                       or none."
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
                       walk or swim there, textures, which features shaped the ground, and objects nearby.",
        annotations(read_only_hint = true)
    )]
    fn inspect(&self, Parameters(p): Parameters<Inspect>) -> Reply {
        self.run(|project| {
            ensure!((1..=50).contains(&p.points.len()), "give 1 to 50 points");
            let spec = project.load(&p.map)?;
            let world = project.world(&spec)?;
            Ok(p.points
                .iter()
                .map(|q| point_report(&world, *q))
                .collect::<Vec<_>>()
                .join("\n"))
        })
    }

    #[tool(
        description = "Find the quickest way between two points, on foot and, unless swim is \
                       false, swimming. If there is none, says where the best way through is \
                       blocked and by which features. Doesn't count on jumping or dropping down.",
        annotations(read_only_hint = true)
    )]
    fn find_route(&self, Parameters(p): Parameters<FindRoute>) -> Reply {
        self.run(|project| {
            let spec = project.load(&p.map)?;
            let world = project.world(&spec)?;
            route_report(&world, p.from, p.to, p.swim)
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
            view(&world, p.show, p.center, p.size)
        })
    }

    #[tool(
        description = "Search the game client for ground textures, models (with size and whether \
                       they are solid), buildings (with size and furniture sets) or maps to \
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
            let (lines, total) = project.find(kind, &p.words, limit)?;
            Ok(format!(
                "{} of {total} found\n{}",
                lines.len(),
                lines.join("\n")
            ))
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

fn point_report(world: &World, [x, y]: [f64; 2]) -> String {
    let (Some(z), Some((slope, down))) = (world.ground.height(x, y), world.ground.slope(x, y))
    else {
        return format!("{x}, {y}: not on the map\n");
    };
    let [a, b] = tile_at(x, y).unwrap_or_default();
    let mut out = format!("{x}, {y} (tile {a},{b}): ground at {z:.2} yd, ");
    out += &if slope < 0.5 {
        "level".to_string()
    } else {
        format!("slope {slope:.1} degrees down to the {down}")
    };
    let water = world.ground.depth(x, y);
    if let Some((depth, source)) = water {
        out += &format!(
            "\n  {} {depth:.2} yd deep, surface at {:.2} yd ({})",
            source.liquid.name(),
            z + depth,
            source.id
        );
    }
    out += &match world.ground.blocker(x, y) {
        Some(i) if world.ground.is_indoors(x, y) => format!(
            "\n  inside {}, where routes don't go yet",
            world.objects[i].id
        ),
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
    }
    if near.len() > 5 {
        out += &format!("\n  and {} more within 20 yd", near.len() - 5);
    }
    out + "\n"
}

fn route_report(world: &World, from: [f64; 2], to: [f64; 2], swim: bool) -> Result<String> {
    for [x, y] in [from, to] {
        ensure!(
            world.ground.region(x, y) != Some(0),
            "{x}, {y} is not a place where players can be, so start or end somewhere else:\n{}",
            point_report(world, [x, y])
        );
    }
    let route = world
        .ground
        .route(from, to, swim)
        .map_err(anyhow::Error::msg)?;
    let straight = flat_distance(from, to);
    if route.blocked.is_empty() {
        let points: Vec<String> = route
            .points
            .iter()
            .map(|[x, y]| {
                let z = world.ground.height(*x, *y).unwrap_or_default();
                match world.ground.depth(*x, *y) {
                    Some((depth, source)) if depth > SWIM => {
                        format!(
                            "  {x:.1}, {y:.1}, {:.1} swimming in {}",
                            z + depth,
                            source.id
                        )
                    }
                    _ => format!("  {x:.1}, {y:.1}, {z:.1}"),
                }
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

fn view(world: &World, show: Show, center: Option<[f64; 2]>, size: Option<f64>) -> Result<String> {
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
                Show::Walk => match (ground.region(x, y), ground.blocker(x, y)) {
                    (_, Some(_)) => 'o',
                    (Some(0), _) if ground.burns(x, y) => '!',
                    (Some(1..), _) if ground.depth(x, y).is_some_and(|d| d.0 > SWIM) => '~',
                    (Some(r @ 1..=9), _) => char::from(b'0' + r as u8),
                    (Some(0), _) => '#',
                    _ => '+',
                },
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
            "1-9 walkable region, + smaller region, ~ swimming, # too steep, ! lava, o blocked by \
             an object"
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
