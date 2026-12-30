//! Fills areas with models: forests, bushes, loose rocks.
//!
//! The world is divided into small squares, each with one possible spot for a
//! thing. Everything about a spot (where exactly, which model, how it is turned,
//! and its rank) comes from the seed and the square alone. A spot is used if its
//! rank is low enough for the density there, and no spot within the spacing has
//! a lower rank, used or not. So no thing depends on another: moving one, adding
//! a road or changing the density only adds or removes things, and those that
//! stay keep their place and id.

use crate::{
    ground::{Ground, tile_at},
    model::{Model, Placed},
    spec::{Change, Feature, MapSpec, Scatter, TILE},
    terrain::{along, beyond, falloff, mix, noise},
};
use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
    f64::consts::PI,
};

/// Yards along one side of a square.
const STEP: f64 = 2.0;
/// The densities in a spec are per 100 x 100 yards.
const DENSITY_AREA: f64 = 10_000.0;
/// Typical distance between thickets, in yards.
const CLUMP_SIZE: f64 = 60.0;
/// Makes the bumps of `noise` about as strong as the clumping in Elwynn Forest
/// at `clumping` 0.5.
const CLUMP_STRENGTH: f64 = 4.0;
/// How much of the room that the spacing leaves can be filled.
const FULL: f64 = 0.95;

/// A square, counted south and east from the north-west corner of the world.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Spot {
    row: i64,
    col: i64,
}

/// What comes from the seed for one spot.
#[derive(Clone, Copy)]
enum Roll {
    Rank,
    South,
    East,
    Facing,
    Scale,
    Model,
}

/// What became of one scatter.
pub struct Outcome {
    pub id: String,
    /// How many of each model, most common first.
    pub models: Vec<(String, usize)>,
    /// Spots left empty because the ground is too steep.
    pub steep: usize,
    /// Spots left empty for each road, water, object or earlier scatter, by its id.
    /// Most first.
    pub kept_off: Vec<(String, usize)>,
}

impl Outcome {
    pub fn count(&self) -> usize {
        self.models.iter().map(|(_, n)| n).sum()
    }
}

/// The largest density that fits with a given spacing.
pub fn most(spacing: f64) -> f64 {
    let room = FULL / (PI * spacing * spacing);
    let squares = kept(1.0 / (STEP * STEP), spacing);
    room.min(squares) * DENSITY_AREA
}

/// Things per square yard that are left of `tries` random ones, if only those
/// with no lower rank within the spacing stay.
fn kept(tries: f64, spacing: f64) -> f64 {
    let circle = PI * spacing * spacing;
    (1.0 - (-tries * circle).exp()) / circle
}

/// The opposite of `kept`.
fn tries(kept: f64, spacing: f64) -> f64 {
    let circle = PI * spacing * spacing;
    -(1.0 - (kept * circle).min(FULL)).ln() / circle
}

impl Spot {
    pub fn parse(key: &str) -> Option<Self> {
        let (row, col) = key.split_once('.')?;
        let spot = Self {
            row: row.parse().ok()?,
            col: col.parse().ok()?,
        };
        let world = 0..=(64.0 * TILE / STEP) as i64;
        let fits = world.contains(&spot.row) && world.contains(&spot.col);
        // Only one way to write each.
        (fits && spot.key() == key).then_some(spot)
    }

    fn key(self) -> String {
        format!("{}.{}", self.row, self.col)
    }

    fn hash(self, seed: u32, roll: Roll) -> u64 {
        let start = mix(u64::from(seed) << 8 | roll as u64);
        mix(mix(start ^ self.row as u64) ^ self.col as u64)
    }

    /// Evenly spread from 0 up to 1.
    fn roll(self, seed: u32, roll: Roll) -> f64 {
        unit(self.hash(seed, roll))
    }

    fn at(self, seed: u32) -> [f64; 2] {
        let along = |n: i64, roll| 32.0 * TILE - (n as f64 + self.roll(seed, roll)) * STEP;
        [along(self.row, Roll::South), along(self.col, Roll::East)]
    }

    /// Whether another spot within the spacing has a lower rank.
    fn is_crowded(self, seed: u32, spacing: f64) -> bool {
        let (rank, [x, y]) = (self.roll(seed, Roll::Rank), self.at(seed));
        let reach = (spacing / STEP).ceil() as i64;
        (-reach..=reach).any(|down| {
            (-reach..=reach).any(|right| {
                let other = Self {
                    row: self.row + down,
                    col: self.col + right,
                };
                other != self && other.roll(seed, Roll::Rank) < rank && {
                    let [ox, oy] = other.at(seed);
                    (ox - x).hypot(oy - y) < spacing
                }
            })
        })
    }

    /// Picks a model so that adding one to the list leaves most spots alone.
    fn model(self, seed: u32, scatter: &Scatter) -> &str {
        let score = |model: &str, share: f64| {
            let name = model
                .bytes()
                .fold(self.hash(seed, Roll::Model), |h, b| mix(h ^ u64::from(b)));
            -unit(name).max(f64::MIN_POSITIVE).ln() / share
        };
        let best = scatter
            .models
            .iter()
            .min_by(|a, b| score(&a.model, a.share).total_cmp(&score(&b.model, b.share)));
        &best.expect("a scatter has models").model
    }
}

fn unit(hash: u64) -> f64 {
    (hash >> 11) as f64 / (1u64 << 53) as f64
}

/// How likely a spot is to be used, before looking at its neighbours.
fn chance(scatter: &Scatter, seed: u32, [x, y]: [f64; 2]) -> f64 {
    let inside = beyond(&scatter.area, &scatter.points, scatter.width, x, y);
    let mut density = scatter.density / DENSITY_AREA * falloff(inside, 0.0, scatter.edge);
    if density > 0.0 && scatter.clumping > 0.0 {
        let bumps = noise(x / CLUMP_SIZE, y / CLUMP_SIZE, seed);
        density *= (1.0 + CLUMP_STRENGTH * scatter.clumping * bumps).max(0.0);
    }
    tries(density, scatter.spacing) * STEP * STEP
}

/// The most that `chance` can be anywhere. Most spots rank above it, and never
/// need the slow look at where they are.
fn best_chance(scatter: &Scatter) -> f64 {
    let thickest = 1.0 + CLUMP_STRENGTH * scatter.clumping;
    tries(scatter.density / DENSITY_AREA * thickest, scatter.spacing) * STEP * STEP
}

/// A strip a scatter keeps off: its id, its line and its width.
type Road<'a> = (&'a str, Vec<[f64; 2]>, f64);

fn roads<'a>(spec: &'a MapSpec, scatter: &Scatter) -> Vec<Road<'a>> {
    let strips = spec.features.iter().filter_map(|(id, f)| match f {
        Feature::Level(l) => {
            let line = l.points.iter().map(|p| [p[0], p[1]]).collect();
            Some((id.as_str(), line, l.width))
        }
        Feature::Paint(p) => {
            let points = p.points.as_ref().filter(|p| p.len() > 1)?;
            Some((id.as_str(), points.clone(), p.width))
        }
        _ => None,
    });
    strips
        .filter(|(id, ..)| !scatter.allowed_on.iter().any(|a| a == id))
        .collect()
}

/// Finds what stands near a point without going through everything on the map.
struct Nearby<'a, 'b> {
    /// Indices into `things`, by the squares each reaches into.
    squares: HashMap<[i64; 2], Vec<usize>>,
    things: &'b [Placed<'a>],
}

impl<'a, 'b> Nearby<'a, 'b> {
    const SIZE: f64 = 32.0;

    /// Only finds things whose solid parts are less than `reach` yards away.
    fn new(things: &'b [Placed<'a>], reach: f64) -> Self {
        let mut squares: HashMap<_, Vec<usize>> = HashMap::new();
        // Buildings are too big to be a box: `Ground` knows their outline.
        let small = things.iter().enumerate();
        for (i, thing) in small.filter(|(_, t)| t.building.is_none()) {
            // The corner of the solid part's box can be this far out.
            let far = thing.model.radius() * thing.scale * std::f64::consts::SQRT_2 + reach;
            let range = |v: f64| Self::square(v - far)..=Self::square(v + far);
            for x in range(thing.at[0]) {
                for y in range(thing.at[1]) {
                    squares.entry([x, y]).or_default().push(i);
                }
            }
        }
        Self { squares, things }
    }

    fn square(v: f64) -> i64 {
        (v / Self::SIZE).floor() as i64
    }

    fn at(&self, [x, y]: [f64; 2]) -> impl Iterator<Item = &'b Placed<'a>> {
        let near = self.squares.get(&[Self::square(x), Self::square(y)]);
        near.into_iter().flatten().map(|i| &self.things[*i])
    }
}

/// Everything on the map so far, while the scatters are placed one by one.
#[derive(Default)]
pub struct Things<'a> {
    pub placed: Vec<Placed<'a>>,
    /// What the later scatters keep off: the objects, and what the scatters
    /// grew before anything was changed by hand. That way, moving one thing
    /// doesn't affect the scatters after it.
    pub grown: Vec<Placed<'a>>,
}

/// Places the things of one scatter. The first of `things` are the ones that
/// `ground` was settled with. Adds to `warnings` what is allowed but
/// probably not intended.
pub fn place<'a>(
    spec: &'a MapSpec,
    id: &str,
    scatter: &'a Scatter,
    ground: &Ground,
    models: &'a HashMap<String, Model>,
    things: &mut Things<'a>,
    warnings: &mut Vec<String>,
) -> Outcome {
    let seed = scatter.seed.unwrap_or(0);
    let roads = roads(spec, scatter);
    for allowed in &scatter.allowed_on {
        if !spec.features.contains_key(allowed) {
            warnings.push(format!(
                "{id} is allowed on {allowed}, which isn't on the map"
            ));
        }
    }
    let radii = scatter.models.iter().map(|m| models[&m.model].radius());
    let widest = radii.fold(0.0, f64::max) * scatter.scale[1];
    let nearby = Nearby::new(&things.grown, widest + scatter.clearance);

    // A spot's thing, with any changes made by hand. None if it is off the map.
    let thing = |spot: Spot, change: &'a Change| {
        let [x, y] = change.at.unwrap_or_else(|| spot.at(seed));
        let path = change.model.as_deref();
        let path = path.unwrap_or_else(|| spot.model(seed, scatter));
        let model = &models[path];
        let [small, large] = scatter.scale;
        let scale = change
            .scale
            .unwrap_or_else(|| small + (large - small) * spot.roll(seed, Roll::Scale));
        let scale = model.seen_scale(scale);
        let (slope, _) = ground.slope(x, y)?;
        let sink = model.sink(slope) * scale;
        let raise = change.raise.unwrap_or(scatter.raise);
        let placed = Placed {
            id: format!("{id}/{}", spot.key()),
            unique: 0,
            path,
            model,
            at: [x, y, ground.height(x, y)? - sink + raise],
            facing: change
                .facing
                .unwrap_or_else(|| 360.0 * spot.roll(seed, Roll::Facing)),
            lean: [0.0; 2],
            scale,
            building: None,
            room: None,
        };
        Some((placed, slope))
    };

    let mut outcome = Outcome {
        id: id.to_string(),
        models: vec![],
        steep: 0,
        kept_off: vec![],
    };
    let mut grown = vec![];
    for spot in spots(spec, scatter, seed) {
        let Some((thing, slope)) = thing(spot, &UNCHANGED) else {
            continue;
        };
        if slope > scatter.max_slope {
            outcome.steep += 1;
            continue;
        }
        let at = [thing.at[0], thing.at[1]];
        let radius = thing.model.radius() * thing.scale;
        let on_road = roads.iter().find(|(_, line, width)| {
            along(line, at[0], at[1]).0 - width / 2.0 < radius + scatter.clearance
        });
        let in_water = ground.depth(at[0], at[1]).map(|(_, source)| &*source.id);
        let in_water = in_water.filter(|id| !scatter.allowed_on.iter().any(|a| a == id));
        let on_road = on_road.map(|(id, ..)| *id).or(in_water);
        let blocker = on_road.or_else(|| {
            nearby.at(at).find_map(|o| {
                // Scattered things may touch, but not grow through each other.
                let scatter_id = o.id.split_once('/').map(|(id, _)| id);
                let clearance = scatter_id.map_or(scatter.clearance, |_| 0.0);
                (o.distance(at[0], at[1])? <= radius + clearance)
                    .then_some(scatter_id.unwrap_or(&o.id))
            })
        });
        let blocker = blocker.or_else(|| {
            let building = ground.building_near(at[0], at[1], radius + scatter.clearance)?;
            Some(&*things.placed[building].id)
        });
        match blocker {
            Some(blocker) => count(&mut outcome.kept_off, blocker),
            None => grown.push((spot, thing)),
        }
    }

    let by_hand = |keys: &mut dyn Iterator<Item = &String>| -> HashSet<Spot> {
        keys.filter_map(|k| Spot::parse(k)).collect()
    };
    let gone = by_hand(&mut scatter.removed.iter().chain(scatter.changes.keys()));
    let kept = grown.iter().filter(|(spot, _)| !gone.contains(spot));
    let mut placed: Vec<Placed> = kept.map(|(_, thing)| thing.clone()).collect();
    for (key, change) in &scatter.changes {
        let Some(spot) = Spot::parse(key).filter(|_| !scatter.removed.contains(key)) else {
            continue;
        };
        // What was changed by hand stays where it was put, whatever is there.
        match thing(spot, change) {
            Some((thing, _)) => placed.push(thing),
            None => warnings.push(format!("{id}/{key} is off the map, so it won't appear")),
        }
    }
    for thing in &placed {
        count(&mut outcome.models, thing.path);
    }
    outcome.models.sort_by_key(|(_, n)| Reverse(*n));
    outcome.kept_off.sort_by_key(|(_, n)| Reverse(*n));
    if placed.is_empty() {
        warnings.push(format!("{id} places nothing"));
    }
    things.placed.extend(placed);
    things
        .grown
        .extend(grown.into_iter().map(|(_, thing)| thing));
    outcome
}

static UNCHANGED: Change = Change {
    note: None,
    model: None,
    at: None,
    facing: None,
    scale: None,
    raise: None,
};

/// The spots a scatter would use if the map were level and empty.
fn spots(spec: &MapSpec, scatter: &Scatter, seed: u32) -> Vec<Spot> {
    let first = |n: usize| (n as f64 * TILE / STEP).floor() as i64;
    let best = best_chance(scatter);
    let mut out = vec![];
    for tile in &spec.tiles {
        for row in first(tile[1])..=first(tile[1] + 1) {
            for col in first(tile[0])..=first(tile[0] + 1) {
                let spot = Spot { row, col };
                let rank = spot.roll(seed, Roll::Rank);
                if rank >= best {
                    continue;
                }
                let at = spot.at(seed);
                // Squares on an edge belong to the tile their spot is on.
                if rank < chance(scatter, seed, at)
                    && tile_at(at[0], at[1]) == Some(*tile)
                    && !spot.is_crowded(seed, scatter.spacing)
                {
                    out.push(spot);
                }
            }
        }
    }
    out
}

fn count(counts: &mut Vec<(String, usize)>, name: &str) {
    match counts.iter_mut().find(|(n, _)| n == name) {
        Some((_, count)) => *count += 1,
        None => counts.push((name.to_string(), 1)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::collections::BTreeMap;

    /// Two tiles side by side, joined at y 0.
    fn spec(features: Value) -> MapSpec {
        let mut spec: MapSpec = serde_json::from_value(json!({
            "id": 900, "name": "Test", "tiles": [[31, 32], [32, 32]],
            "base_texture": "tileset/a.blp"
        }))
        .unwrap();
        for f in features.as_array().unwrap() {
            spec.add(serde_json::from_value(f.clone()).unwrap());
        }
        spec.validate().unwrap();
        spec
    }

    fn trees(more: Value) -> Value {
        let mut v = json!({"kind": "scatter", "density": 20, "seed": 7,
            "models": [{"model": "world/a.m2"}, {"model": "world/b.m2", "share": 3}]});
        for (key, value) in more.as_object().unwrap() {
            v[key] = value.clone();
        }
        v
    }

    type Things = BTreeMap<String, (String, [f64; 3], f64, f64)>;

    /// Everything the last feature places, by the key of its spot.
    fn grow(spec: &MapSpec) -> (Things, Vec<String>) {
        let model = |solid| Model::new([[-1.0; 3], [1.0; 3]], solid);
        let wall = vec![[[-3.0, -3.0, 0.0], [3.0, 3.0, 0.0], [0.0, 0.0, 9.0]]];
        let models = [
            ("world/a.m2".to_string(), model(vec![])),
            ("world/b.m2".to_string(), model(vec![])),
            ("world/c.m2".to_string(), model(vec![])),
            ("world/rock.m2".to_string(), model(wall)),
        ];
        let models = models.into();
        let mut warnings = vec![];
        let ground = Ground::new(spec);
        let mut all = super::Things::default();
        for (id, f) in &spec.features {
            if let Feature::Scatter(s) = f {
                all.placed.clear();
                let outcome = place(spec, id, s, &ground, &models, &mut all, &mut warnings);
                assert_eq!(all.placed.len(), outcome.count());
            }
        }
        let things = all.placed;
        let count = things.len();
        let things: Things = things
            .into_iter()
            .map(|t| {
                let key = t.id.split_once('/').unwrap().1.to_string();
                (key, (t.path.to_string(), t.at, t.facing, t.scale))
            })
            .collect();
        assert_eq!(things.len(), count, "two things share an id");
        (things, warnings)
    }

    /// How many are only in `a`, only in `b`, and whether the rest are equal.
    fn compare(a: &Things, b: &Things) -> (usize, usize, bool) {
        let only = |a: &Things, b: &Things| a.keys().filter(|k| !b.contains_key(*k)).count();
        let same = a.iter().all(|(k, v)| b.get(k).is_none_or(|w| v == w));
        (only(a, b), only(b, a), same)
    }

    #[test]
    fn density_spacing_and_shares_are_kept() {
        for (density, spacing) in [(20.0, 4.0), (20.0, 10.0), (200.0, 3.0), (5.0, 1.0)] {
            for clumping in [0.0, 0.5] {
                let (all, _) = grow(&spec(json!([trees(json!({
                    "density": density, "spacing": spacing, "clumping": clumping}))])));
                let want = density / DENSITY_AREA * 2.0 * TILE * TILE;
                let off = all.len() as f64 / want - 1.0;
                assert!(off.abs() < 0.15, "{density} {spacing} {clumping}: {off}");
                let at: Vec<_> = all.values().map(|t| t.1).collect();
                for (i, a) in at.iter().enumerate() {
                    for b in &at[..i] {
                        assert!((a[0] - b[0]).hypot(a[1] - b[1]) >= spacing);
                    }
                }
                let common = all.values().filter(|t| t.0 == "world/b.m2").count();
                let share = common as f64 / all.len() as f64;
                assert!((share - 0.75).abs() < 0.08, "{share}");
            }
        }
    }

    #[test]
    fn changing_one_leaves_the_rest() {
        let mut s = spec(json!([trees(json!({}))]));
        let (before, _) = grow(&s);
        let mut keys = before.keys().cloned();
        let (moved, gone) = (keys.nth(50).unwrap(), keys.nth(50).unwrap());
        let set = json!({"at": [-100, 100], "scale": 3});
        s.change(
            &format!("scatter-1/{moved}"),
            set.as_object().unwrap().clone(),
        )
        .unwrap();
        s.remove(&format!("scatter-1/{gone}")).unwrap();
        let (mut after, warnings) = grow(&s);
        assert!(warnings.is_empty());
        let tree = after.insert(moved.clone(), before[&moved].clone()).unwrap();
        // What wasn't changed about it stays as well.
        assert_eq!((tree.1, tree.3), ([-100.0, 100.0, 0.0], 3.0));
        assert_eq!((&tree.0, tree.2), (&before[&moved].0, before[&moved].2));
        assert_eq!(compare(&before, &after), (1, 0, true));
        assert!(!after.contains_key(&gone));
    }

    #[test]
    fn other_changes_only_add_or_remove() {
        let area = json!([[-450, 300], [-50, 300], [-50, 0], [-450, 0]]);
        let (whole, _) = grow(&spec(json!([trees(json!({}))])));
        let (part, _) = grow(&spec(json!([trees(json!({"area": area}))])));
        let (thin, _) = grow(&spec(json!([trees(json!({"density": 10}))])));
        assert!(matches!(compare(&part, &whole), (0, 1.., true)));
        assert!(matches!(compare(&thin, &whole), (0, 1.., true)));
        assert!(part.len() > 100);
        assert!(part.values().all(|t| t.1[0] <= -50.0 && t.1[1] >= 0.0));
        // A new model takes over some spots and leaves the others.
        let (mixed, _) = grow(&spec(json!([trees(json!({"models": [
            {"model": "world/a.m2"}, {"model": "world/c.m2"},
            {"model": "world/b.m2", "share": 3}]}))])));
        assert_eq!(mixed.len(), whole.len());
        assert!(whole.iter().all(|(k, t)| mixed[k].1 == t.1));
        let kept = |t: &&(String, _, _, _)| t.0 != "world/c.m2";
        assert!(mixed.values().any(|t| !kept(&t)));
        assert!(
            whole
                .iter()
                .all(|(k, t)| !kept(&&mixed[k]) || mixed[k].0 == t.0)
        );
    }

    #[test]
    fn roads_and_steep_ground_stay_clear() {
        let road = json!({"kind": "paint", "texture": "tileset/b.blp", "width": 8,
            "points": [[-100, 600], [-100, -600]]});
        let hill = json!({"kind": "hill", "at": [-350, 200], "height": 60, "radius": 60});
        let (free, _) = grow(&spec(json!([trees(json!({}))])));
        let s = spec(json!([road, hill, trees(json!({}))]));
        let (all, _) = grow(&s);
        let (removed, added, _) = compare(&free, &all);
        assert!(removed > 10 && added == 0);
        let ground = Ground::new(&s);
        for (_, [x, y, _], ..) in all.values() {
            assert!((x + 100.0).abs() >= 6.0);
            assert!(ground.slope(*x, *y).unwrap().0 <= 35.0);
        }
        let allowed = trees(json!({"allowed_on": ["paint-1", "level-9"]}));
        let (more, warnings) = grow(&spec(json!([road, hill, allowed])));
        assert!(more.values().any(|t| (t.1[0] + 100.0).abs() < 4.0));
        assert!(warnings.len() == 1 && warnings[0].contains("level-9"));
    }

    #[test]
    fn water_stays_clear_unless_allowed() {
        let hollow = json!({"kind": "hill", "at": [-250, 0], "height": -9, "radius": 150});
        let lake = json!({"kind": "water", "height": -3});
        let (free, _) = grow(&spec(json!([hollow, trees(json!({}))])));
        let s = spec(json!([hollow, lake, trees(json!({}))]));
        let (all, _) = grow(&s);
        // The same seed, so only the trees in the water differ.
        assert!(matches!(compare(&free, &all), (10.., 0, true)));
        let ground = Ground::new(&s);
        assert!(all.values().all(|t| ground.depth(t.1[0], t.1[1]).is_none()));
        let swamp = trees(json!({"allowed_on": ["water-2"]}));
        let (wet, warnings) = grow(&spec(json!([hollow, lake, swamp])));
        assert_eq!(compare(&free, &wet), (0, 0, true));
        assert!(warnings.is_empty());
    }

    #[test]
    fn scatters_keep_off_each_other_but_not_after_a_move() {
        let rocks = trees(json!({"models": [{"model": "world/rock.m2"}], "spacing": 10}));
        let bushes = trees(json!({"density": 90, "seed": 8}));
        let (free, _) = grow(&spec(json!([bushes])));
        let mut s = spec(json!([rocks, bushes]));
        let (before, _) = grow(&s);
        let (hidden, added, same) = compare(&free, &before);
        assert!(hidden > 50 && added == 0 && same);
        let (rocks, _) = grow(&spec(json!([rocks])));
        let (first, second) = (rocks.keys().next().unwrap(), rocks.keys().nth(1).unwrap());
        for [x, y, _] in before.values().map(|t| t.1) {
            assert!(
                rocks
                    .values()
                    .all(|(_, r, ..)| (r[0] - x).hypot(r[1] - y) > 2.4)
            );
        }
        let set = json!({"at": [-100, 100]});
        s.change(
            &format!("scatter-1/{first}"),
            set.as_object().unwrap().clone(),
        )
        .unwrap();
        s.remove(&format!("scatter-1/{second}")).unwrap();
        assert_eq!(compare(&before, &grow(&s).0), (0, 0, true));
    }

    #[test]
    fn a_solid_thing_sinks_on_a_slope() {
        let ramp = json!({"kind": "level", "points": [[-500, 0, 0], [0, 0, 250]],
            "width": 2000, "edge": 1});
        let s = spec(json!([ramp, trees(json!({"allowed_on": ["level-1"]}))]));
        let wall = |x: f64| [[x, -1.0, -0.2], [x, 1.0, -0.2], [x, 0.0, 9.0]];
        let models = ["world/a.m2", "world/b.m2"].map(|m| {
            let solid = vec![wall(-1.0), wall(1.0)];
            (m.to_string(), Model::new([[-1.0; 3], [1.0; 3]], solid))
        });
        let (id, Feature::Scatter(f)) = s.features.last().unwrap() else {
            unreachable!()
        };
        let (ground, models) = (Ground::new(&s), models.into());
        let mut things = super::Things::default();
        place(&s, id, f, &ground, &models, &mut things, &mut vec![]);
        let t = things
            .placed
            .iter()
            .find(|t| t.at[0] > -400.0 && t.at[0] < -100.0)
            .unwrap();
        let sunk = ground.height(t.at[0], t.at[1]).unwrap() - t.at[2];
        assert!((sunk - t.scale * 0.3).abs() < 0.01, "{sunk}");
    }
}
