//! The map spec: a JSON file per map that lists everything the map is made of.
//! Game files are always generated from it, never edited.
//!
//! Positions are world coordinates in yards, as `.gps` shows them in game:
//! x grows north, y grows west, z is up.

use anyhow::{Context, Result, bail, ensure};
use indexmap::IndexMap;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{
    Map, Value,
    ser::{Formatter, PrettyFormatter},
};
use std::{fs, io, path::Path};

pub const TILE: f64 = 1600.0 / 3.0;
pub const CHUNK: f64 = TILE / 16.0;
/// Every query and build computes the whole map, so size is capped for now.
const MAX_TILES: usize = 16;

/// `[x, y]` as in `Map_x_y.adt`: x counts east, y counts south, both 0-63.
pub type Tile = [usize; 2];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MapSpec {
    pub id: u32,
    /// Name shown in game.
    pub name: String,
    pub tiles: Vec<Tile>,
    #[serde(default)]
    pub base_height: f64,
    pub base_texture: String,
    #[serde(default)]
    pub light_from_map: u32,
    #[serde(default = "elwynn_forest")]
    pub area_id: u32,
    /// Number of the newest feature. Only goes up, so ids are never reused.
    #[serde(default)]
    pub last_feature: u32,
    /// Applied in this order.
    #[serde(default)]
    pub features: IndexMap<String, Feature>,
}

pub fn elwynn_forest() -> u32 {
    12
}

/// One thing on the map. Features apply in order, so later ones act on the
/// ground the earlier ones left.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Feature {
    Hill(Hill),
    Ridge(Ridge),
    Noise(Noise),
    Level(Level),
    Paint(Paint),
    Object(Object),
}

/// Round hill added to the ground, or a basin if `height` is negative. Its
/// steepest slope is 1.5 * height / (radius - flat_radius); players can walk
/// slopes up to 50 degrees, a ratio of 1.19.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Hill {
    /// Why it is here, for whoever reads the spec later.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Centre, [x, y].
    pub at: [f64; 2],
    /// Yards above the ground at the centre.
    pub height: f64,
    /// Yards from the centre to the foot.
    pub radius: f64,
    /// Radius of a level top.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub flat_radius: f64,
}

/// Ridge along a line, or a valley if `height` is negative. Its steepest slope
/// is 3 * height / (width - flat_width). Ends are rounded, so run the line past
/// the edge of the map to leave no way around.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Ridge {
    /// Why it is here, for whoever reads the spec later.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Two or more [x, y] points along the crest.
    pub points: Vec<[f64; 2]>,
    /// Yards above the ground at the crest.
    pub height: f64,
    /// Yards across, from foot to foot.
    pub width: f64,
    /// Width of a level crest.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub flat_width: f64,
}

/// Natural unevenness over the whole map.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Noise {
    /// Why it is here, for whoever reads the spec later.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Most it can raise or lower the ground, in yards.
    pub height: f64,
    /// Typical size of the bumps, in yards.
    pub scale: f64,
    /// Same seed, same bumps. Chosen for you if left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<u32>,
}

/// Sets the ground to a given height, replacing what was there: a building pad
/// from one point, or a road, ramp or pass from several. Height runs evenly
/// from point to point.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Level {
    /// Why it is here, for whoever reads the spec later.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// One or more [x, y, z] points.
    pub points: Vec<[f64; 3]>,
    /// Yards across the levelled part.
    pub width: f64,
    /// Yards beyond that, on each side, over which it blends into the ground.
    pub edge: f64,
}

/// Paints a ground texture over what is there. Covers the whole map unless
/// `points` or `slope` narrow it down.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Paint {
    /// Why it is here, for whoever reads the spec later.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Texture path in the client, starting with tileset/.
    pub texture: String,
    /// One [x, y] point for a disc, several for a strip.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub points: Option<Vec<[f64; 2]>>,
    /// Yards across the fully painted part. Only used with `points`.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub width: f64,
    /// Yards beyond that, on each side, over which it fades out.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub edge: f64,
    /// [from, to] in degrees: no paint on slopes below `from`, full above `to`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slope: Option<[f64; 2]>,
    /// 1 covers what is underneath completely.
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub strength: f64,
}

/// A model standing on the ground: a tree, rock, fence and so on. Only .m2
/// models; whole buildings (.wmo) aren't supported yet.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Object {
    /// Why it is here, for whoever reads the spec later.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Model path in the client, ending in .m2.
    pub model: String,
    /// [x, y] of the model's origin.
    pub at: [f64; 2],
    /// Where its front points, in degrees counterclockwise: 0 north, 90 west.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub facing: f64,
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub scale: f64,
    /// Yards above the ground. Negative sinks it in.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub raise: f64,
}

#[derive(Default)]
struct Layout(PrettyFormatter<'static>);

impl Formatter for Layout {
    fn begin_array_value<W: ?Sized + io::Write>(
        &mut self,
        w: &mut W,
        first: bool,
    ) -> io::Result<()> {
        w.write_all(if first { b"" } else { b", " })
    }
    fn begin_object<W: ?Sized + io::Write>(&mut self, w: &mut W) -> io::Result<()> {
        self.0.begin_object(w)
    }
    fn end_object<W: ?Sized + io::Write>(&mut self, w: &mut W) -> io::Result<()> {
        self.0.end_object(w)
    }
    fn begin_object_key<W: ?Sized + io::Write>(
        &mut self,
        w: &mut W,
        first: bool,
    ) -> io::Result<()> {
        self.0.begin_object_key(w, first)
    }
    fn begin_object_value<W: ?Sized + io::Write>(&mut self, w: &mut W) -> io::Result<()> {
        self.0.begin_object_value(w)
    }
    fn end_object_value<W: ?Sized + io::Write>(&mut self, w: &mut W) -> io::Result<()> {
        self.0.end_object_value(w)
    }
}

fn is_zero(v: &f64) -> bool {
    *v == 0.0
}
fn one() -> f64 {
    1.0
}
fn is_one(v: &f64) -> bool {
    *v == 1.0
}

/// The client accepts any case and both slashes, but the spec sticks to one
/// form so that equal paths compare equal. Old `.mdx` names mean `.m2` files.
pub fn asset_path(path: &str) -> String {
    let path = path.replace('\\', "/").to_lowercase();
    match path.strip_suffix(".mdx") {
        Some(stem) => format!("{stem}.m2"),
        None => path,
    }
}

/// Folder and file names inside the client are built from this.
pub fn check_folder(folder: &str) -> Result<()> {
    ensure!(
        (1..=32).contains(&folder.len()) && folder.bytes().all(|b| b.is_ascii_alphanumeric()),
        "{folder:?} can't be a map folder: use 1 to 32 letters and digits"
    );
    Ok(())
}

impl MapSpec {
    pub fn load(path: &Path) -> Result<Self> {
        let text =
            fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let spec: Self =
            serde_json::from_str(&text).with_context(|| format!("reading {}", path.display()))?;
        spec.validate()
            .with_context(|| format!("in {}", path.display()))?;
        Ok(spec)
    }

    /// Indented, but with every list on one line: they are all coordinates.
    pub fn to_json(&self) -> Result<String> {
        let mut out = Vec::new();
        let mut writer = serde_json::Serializer::with_formatter(&mut out, Layout::default());
        self.serialize(&mut writer)?;
        Ok(String::from_utf8(out)?)
    }

    /// Writes a new file and moves it into place, so a crash can't leave half a spec.
    pub fn save(&self, path: &Path) -> Result<()> {
        let text = self.to_json()? + "\n";
        let new = path.with_extension("json.new");
        fs::write(&new, text).with_context(|| format!("writing {}", new.display()))?;
        fs::rename(&new, path).with_context(|| format!("writing {}", path.display()))
    }

    /// Every texture and model the map uses.
    pub fn assets(&self) -> Vec<&str> {
        let mut out = vec![self.base_texture.as_str()];
        out.extend(self.features.values().filter_map(|f| match f {
            Feature::Paint(p) => Some(p.texture.as_str()),
            Feature::Object(o) => Some(o.model.as_str()),
            _ => None,
        }));
        out.sort_unstable();
        out.dedup();
        out
    }

    /// Adds a feature at the end and returns its permanent id.
    pub fn add(&mut self, mut feature: Feature) -> String {
        self.last_feature += 1;
        if let Feature::Noise(n) = &mut feature {
            n.seed.get_or_insert(self.last_feature);
        }
        feature.tidy();
        let id = format!("{}-{}", feature.kind(), self.last_feature);
        self.features.insert(id.clone(), feature);
        id
    }

    /// Replaces the given fields of a feature. A null puts a field back to its
    /// default.
    pub fn change(&mut self, id: &str, set: Map<String, Value>) -> Result<()> {
        let feature = self
            .features
            .get_mut(id)
            .with_context(|| format!("there is no feature {id}"))?;
        ensure!(
            !set.contains_key("kind"),
            "a feature's kind can't change: remove it and add a new one"
        );
        let Value::Object(mut fields) = serde_json::to_value(&*feature)? else {
            bail!("feature {id} is not an object");
        };
        for (key, value) in set {
            if value.is_null() {
                fields.remove(&key);
            } else {
                fields.insert(key, value);
            }
        }
        let mut changed: Feature = serde_json::from_value(Value::Object(fields))
            .with_context(|| format!("changing {id}"))?;
        if let (Feature::Noise(new), Feature::Noise(old)) = (&mut changed, &*feature) {
            new.seed = new.seed.or(old.seed);
        }
        changed.tidy();
        *feature = changed;
        Ok(())
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(!self.name.trim().is_empty(), "the map needs a name");
        ensure!(
            !self.name.contains('\0'),
            "the name contains a null character"
        );
        ensure!(self.id > 0, "map id 0 is Eastern Kingdoms");
        ensure!(self.base_height.is_finite(), "base_height is not a number");
        ensure!(
            (1..=MAX_TILES).contains(&self.tiles.len()),
            "a map can have 1 to {MAX_TILES} tiles for now, not {}",
            self.tiles.len()
        );
        for (i, tile) in self.tiles.iter().enumerate() {
            ensure!(
                tile.iter().all(|v| *v < 64),
                "tile {tile:?} is outside the 64x64 grid"
            );
            ensure!(
                !self.tiles[..i].contains(tile),
                "tile {tile:?} is listed twice"
            );
        }
        check_texture(&self.base_texture).context("base_texture")?;
        for (id, feature) in &self.features {
            feature.validate().with_context(|| id.clone())?;
            let number = id
                .strip_prefix(feature.kind())
                .and_then(|rest| rest.strip_prefix('-'))
                .and_then(|n| n.parse::<u32>().ok())
                .with_context(|| {
                    format!("feature id {id:?} should look like {}-1", feature.kind())
                })?;
            ensure!(
                (1..=self.last_feature).contains(&number),
                "feature {id} has a number above last_feature ({})",
                self.last_feature
            );
            // The number also becomes the object's unique id in the game files.
            let clash = self
                .features
                .keys()
                .find(|k| *k != id && k.rsplit('-').next() == Some(&number.to_string()));
            if let Some(other) = clash {
                bail!("{id} and {other} have the same number");
            }
        }
        Ok(())
    }
}

/// The number in a validated feature id.
pub fn number(id: &str) -> u32 {
    id.rsplit('-')
        .next()
        .and_then(|n| n.parse().ok())
        .expect("feature ids are validated")
}

fn check_texture(path: &str) -> Result<()> {
    ensure!(
        path.starts_with("tileset/") && path.ends_with(".blp"),
        "{path:?} is not a ground texture: expected tileset/....blp"
    );
    Ok(())
}

impl Feature {
    pub fn kind(&self) -> &'static str {
        match self {
            Feature::Hill(_) => "hill",
            Feature::Ridge(_) => "ridge",
            Feature::Noise(_) => "noise",
            Feature::Level(_) => "level",
            Feature::Paint(_) => "paint",
            Feature::Object(_) => "object",
        }
    }

    fn tidy(&mut self) {
        match self {
            Feature::Paint(p) => p.texture = asset_path(&p.texture),
            Feature::Object(o) => o.model = asset_path(&o.model),
            _ => {}
        }
    }

    fn validate(&self) -> Result<()> {
        let flat = |points: &[[f64; 2]]| points.iter().flatten().copied().collect::<Vec<_>>();
        // Everything that must be a real number within the world.
        let mut numbers = Vec::new();
        match self {
            Feature::Hill(h) => {
                numbers.extend(h.at);
                numbers.push(h.height);
                sizes(h.flat_radius, h.radius, "flat_radius", "radius")?;
            }
            Feature::Ridge(r) => {
                numbers.extend(flat(&r.points));
                numbers.push(r.height);
                ensure!(r.points.len() >= 2, "a ridge needs at least 2 points");
                sizes(r.flat_width, r.width, "flat_width", "width")?;
            }
            Feature::Noise(n) => {
                numbers.push(n.height);
                ensure!(
                    n.scale >= 10.0 && n.scale <= 10_000.0,
                    "scale must be 10 to 10000 yards"
                );
            }
            Feature::Level(l) => {
                numbers.extend(l.points.iter().flatten());
                ensure!(!l.points.is_empty(), "level needs at least 1 point");
                strip(l.width, l.edge)?;
            }
            Feature::Paint(p) => {
                check_texture(&p.texture)?;
                match &p.points {
                    Some(points) => {
                        ensure!(!points.is_empty(), "points is empty");
                        numbers.extend(flat(points));
                        strip(p.width, p.edge)?;
                    }
                    None => ensure!(
                        p.width == 0.0 && p.edge == 0.0,
                        "width and edge only work together with points"
                    ),
                }
                if let Some([from, to]) = p.slope {
                    ensure!(
                        0.0 <= from && from <= to && to <= 90.0,
                        "slope must be [from, to] in degrees, 0 to 90"
                    );
                }
                ensure!(
                    p.strength > 0.0 && p.strength <= 1.0,
                    "strength must be above 0 and at most 1"
                );
            }
            Feature::Object(o) => {
                numbers.extend(o.at);
                numbers.extend([o.facing, o.raise]);
                ensure!(
                    o.model.starts_with("world/") && o.model.ends_with(".m2"),
                    "{:?} is not a world model: expected world/....m2",
                    o.model
                );
                ensure!((0.05..=20.0).contains(&o.scale), "scale must be 0.05 to 20");
            }
        }
        for v in numbers {
            ensure!(
                v.abs() <= 32.0 * TILE,
                "{v} is outside the world, which ends at 17066 yards"
            );
        }
        Ok(())
    }
}

fn sizes(inner: f64, outer: f64, inner_name: &str, outer_name: &str) -> Result<()> {
    ensure!(
        0.0 <= inner && inner < outer && outer <= 64.0 * TILE,
        "{outer_name} must be above {inner_name}, and {inner_name} can't be negative"
    );
    Ok(())
}

fn strip(width: f64, edge: f64) -> Result<()> {
    ensure!(
        width >= 0.0 && edge >= 0.0 && width + edge > 0.0 && width + edge <= 64.0 * TILE,
        "width and edge can't be negative or both 0"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn spec() -> MapSpec {
        serde_json::from_value(json!({
            "id": 900, "name": "Test", "tiles": [[31, 33]],
            "base_texture": "tileset/a.blp"
        }))
        .unwrap()
    }

    fn feature(v: Value) -> Result<Feature, serde_json::Error> {
        serde_json::from_value(v)
    }

    #[test]
    fn ids_are_never_reused() {
        let mut s = spec();
        let hill = feature(json!({"kind": "hill", "at": [0, 0], "height": 5, "radius": 50}));
        let first = s.add(hill.unwrap());
        let noise = s.add(feature(json!({"kind": "noise", "height": 1, "scale": 40})).unwrap());
        assert_eq!((first.as_str(), noise.as_str()), ("hill-1", "noise-2"));
        s.features.shift_remove("noise-2");
        let next = s.add(feature(json!({"kind": "noise", "height": 1, "scale": 40})).unwrap());
        assert_eq!(next, "noise-3");
        s.validate().unwrap();
    }

    #[test]
    fn misspelled_fields_are_rejected() {
        let e = feature(json!({"kind": "hill", "at": [0, 0], "height": 5, "raduis": 50}));
        assert!(e.unwrap_err().to_string().contains("raduis"));
    }

    #[test]
    fn change_replaces_only_the_given_fields() {
        let mut s = spec();
        let hill =
            json!({"kind": "hill", "at": [1, 2], "height": 5, "radius": 50, "flat_radius": 9});
        let id = s.add(feature(hill).unwrap());
        let Value::Object(set) = json!({"height": 8, "flat_radius": null}) else {
            unreachable!()
        };
        s.change(&id, set).unwrap();
        let want = json!({"kind": "hill", "at": [1, 2], "height": 8, "radius": 50});
        assert_eq!(s.features[&id], feature(want).unwrap());
        let Value::Object(bad) = json!({"hieght": 8}) else {
            unreachable!()
        };
        assert!(s.change(&id, bad).is_err());
    }

    #[test]
    fn bad_values_are_rejected() {
        for bad in [
            json!({"kind": "hill", "at": [0, 0], "height": 5, "radius": 0}),
            json!({"kind": "ridge", "points": [[0, 0]], "height": 5, "width": 9}),
            json!({"kind": "hill", "at": [99999, 0], "height": 5, "radius": 9}),
            json!({"kind": "paint", "texture": "tileset/a.blp", "width": 5}),
            json!({"kind": "object", "model": "world/../a.exe", "at": [0, 0]}),
        ] {
            let mut s = spec();
            s.add(feature(bad.clone()).unwrap());
            assert!(s.validate().is_err(), "{bad}");
        }
    }

    #[test]
    fn asset_paths_get_one_form() {
        assert_eq!(asset_path("World\\Trees\\Oak.MDX"), "world/trees/oak.m2");
    }
}
