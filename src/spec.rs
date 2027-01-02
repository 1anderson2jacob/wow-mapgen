//! The map spec: a JSON file per map that lists everything the map is made of.
//! Game files are always generated from it, never edited.
//!
//! Positions are world coordinates in yards, as `.gps` shows them in game:
//! x grows north, y grows west, z is up.

use crate::{
    building::is_group,
    model::Turn,
    scatter,
    terrain::{along, beyond},
};
use anyhow::{Context, Result, bail, ensure};
use indexmap::IndexMap;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{
    Map, Value,
    ser::{Formatter, PrettyFormatter},
};
use std::{borrow::Cow, collections::HashSet, fs, io, path::Path, process};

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
    Water(Water),
    River(River),
    Object(Object),
    Building(Building),
    Scatter(Scatter),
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
/// `area`, `points` or `slope` narrow it down. The texture also decides what
/// grass grows there; find_assets lists it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Paint {
    /// Why it is here, for whoever reads the spec later.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Texture path in the client, starting with tileset/.
    pub texture: String,
    /// Corners of an area, three or more [x, y] points. Use this or `points`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area: Option<Vec<[f64; 2]>>,
    /// One [x, y] point for a disc, several for a strip such as a road.
    /// Scatters keep off strips.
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

/// A lake, sea or lava. For a river, use a river. It fills the ground that is
/// lower than its surface and leaves the rest dry, so make a hollow first: a hill
/// or ridge with negative height. Covers the whole map unless `area` or `points` narrow it down;
/// let those reach into the banks, because water that stops in the open looks
/// like a wall. Lies on the finished ground, whatever the order, but where two
/// overlap the later one wins. Scatters keep out of it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Water {
    /// Why it is here, for whoever reads the spec later.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "is_water")]
    pub liquid: Liquid,
    /// Height of the surface, in yards. Leave it out for an ocean, which is
    /// always at 0, and with `points`, which have their own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<f64>,
    /// Corners of an area, three or more [x, y] points. Use this or `points`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area: Option<Vec<[f64; 2]>>,
    /// A course instead of an area: two or more [x, y, z] points, z being the
    /// height of the surface. Only for water in a bed that is already there; a
    /// river makes its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub points: Option<Vec<[f64; 3]>>,
    /// Yards across the course, banks included. Only used with `points`.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub width: f64,
}

/// A river, stream or canal with all that it needs: it digs its bed, raises the
/// banks where the ground is too low to hold it, and fills it with water. Where it
/// runs into a lake, a sea or another river, it makes no banks, so it opens into
/// them. So add lakes and their hollows first, and let the course end well inside
/// the lake, in its water. Keep the course at the height of the lake's surface
/// until it is outside of the lake's outline. A level added later that crosses a
/// river dams it: use a bridge. Scatters keep out of its water. To paint the bed,
/// add a paint with the same points.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct River {
    /// Why it is here, for whoever reads the spec later.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Its course: two or more [x, y, z] points, z being the height of the
    /// surface. It runs evenly from point to point and can't go up again on its
    /// way. More points make softer bends.
    pub points: Vec<[f64; 3]>,
    /// Yards of water from side to side.
    pub width: f64,
    /// Yards of water in the middle. At most a quarter of the width, so that
    /// swimmers can climb out. Players swim from 1.5 yards.
    #[serde(default = "three", skip_serializing_if = "is_three")]
    pub depth: f64,
    /// Yards on each side, beyond a strip of 6 at the water, over which the banks
    /// blend into the ground. Wider where it cuts through hills.
    #[serde(default = "twenty", skip_serializing_if = "is_twenty")]
    pub edge: f64,
    /// Water or lava.
    #[serde(default, skip_serializing_if = "is_water")]
    pub liquid: Liquid,
}

/// Yards beside a river, from the water to the top of its bank. Every square that
/// touches the water ends within this, so none is wet on the far side of a bank.
const SHORE: f64 = 6.0;
/// Yards that the water's outline reaches into the banks, so that it takes in
/// every square that touches the water.
const LAP: f64 = 1.0;
/// Yards that a river may be above other water and still open into it.
pub const JOIN: f64 = 0.75;
/// Yards from a river's surface up to the top of its bank.
const BANK: f64 = 1.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Liquid {
    /// Lakes, rivers and swamps, at any height.
    #[default]
    Water,
    /// The sea. Always at height 0, so the land around it has to be higher.
    Ocean,
    /// Burns whoever touches it, so routes avoid it.
    Lava,
}

impl Liquid {
    pub fn name(self) -> &'static str {
        match self {
            Liquid::Water => "water",
            Liquid::Ocean => "ocean",
            Liquid::Lava => "lava",
        }
    }
}

/// A model standing on the ground or on a building's floor: a tree, rock,
/// barrel and so on. Only .m2 models; for a .wmo, use a building.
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
    /// The game hides things under a yard in size beyond 30 yards from the camera,
    /// so those of 0.9 yards and up are made a bit larger by themselves.
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub scale: f64,
    /// Id of the building that it stands on, instead of on the ground. It then
    /// moves and turns with that building.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
    /// Which floor of that building: the one nearest this many yards above the
    /// building's origin. inspect shows it for each floor. Only used with `on`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<f64>,
    /// Yards above the ground or floor. Negative sinks it in.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub raise: f64,
}

/// A house, tower, castle, ruin or other whole building (.wmo). It stands as
/// high above the ground as Blizzard usually has it, so give it level ground: a
/// level at least as wide, added first. A warning says where the ground doesn't
/// fit. Scatters keep off it. Routes lead through its doorways and up its
/// stairs. Objects and other buildings can stand on its floors. Buildings can't
/// be scaled. A bridge goes `between` two points on its banks and needs no level.
/// The ground opens by itself over cellars and at the mouths of caves, in squares
/// of 8.33 yards on a fixed grid. If one would stick out beyond the building, it
/// stays shut, and a warning says where the building fits.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Building {
    /// Why it is here, for whoever reads the spec later.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Building path in the client, ending in .wmo. find_assets lists them.
    pub model: String,
    /// [x, y] of the building's origin, which may not be in its middle. Needed,
    /// except for a bridge with `between`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<[f64; 2]>,
    /// For a bridge, instead of `at` and `facing`: a point [x, y] on each bank,
    /// where its two ends should be. The tool turns it that way, sets its ends
    /// on the ground there and tilts it by up to 5 degrees if one bank is
    /// higher. find_assets says how long each bridge is. If the points are
    /// farther apart or closer than that, it goes in the middle between them, and
    /// a warning lists bridges that fit. Swap the points to turn it round.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub between: Option<[[f64; 2]; 2]>,
    /// Where its front points, in degrees counterclockwise: 0 north, 90 west.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub facing: f64,
    /// Id of another building that it stands on, instead of on the ground, such
    /// as a giant tree. It then moves and turns with that building.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
    /// Which floor of that building: the one nearest this many yards above that
    /// building's origin. inspect shows it for each floor. Only used with `on`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<f64>,
    /// Yards above its usual height over the ground or floor, or for a bridge
    /// with `between`, above the ground at its ends. Negative sinks it in.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub raise: f64,
    /// Name of a furniture set to add to what is always there. find_assets
    /// lists them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub furniture: Option<String>,
    /// Degrees it leans to its front, or to its back if negative. For ruins
    /// and wrecks.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub lean_front: f64,
    /// Degrees it leans to its right, or to its left if negative.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub lean_right: f64,
    /// Whether its rooms below the ground stay full of earth. Without this, the
    /// tool opens the ground wherever it keeps players out of them. For ruins
    /// and wrecks that are half buried.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub filled: bool,
}

/// Fills an area with many models: a forest, bushes, loose rocks. Covers the
/// whole map unless `area` or `points` narrow it down. Keeps off steep slopes,
/// roads (levels, and paint strips of two or more points), water, buildings,
/// solid objects and the solid things of earlier scatters, so add large rocks before trees.
/// Each thing has its own id, such as scatter-7/8123.9044, which inspect shows
/// and which change_feature and remove_features accept. Changing one, or
/// anything around it, never moves the others.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Scatter {
    /// Why it is here, for whoever reads the spec later.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Models to choose from: several, so that it doesn't look copied. Use separate
    /// scatters for trees and for bushes, since they need different density and
    /// spacing. Avoid rocks that find_assets marks as open.
    pub models: Vec<Choice>,
    /// Corners of an area, three or more [x, y] points. Use this or `points`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area: Option<Vec<[f64; 2]>>,
    /// One [x, y] point for a disc, several for a strip.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub points: Option<Vec<[f64; 2]>>,
    /// Yards across the full part. Only used with `points`.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub width: f64,
    /// Yards beyond the area or strip over which it thins out.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub edge: f64,
    /// Things per 100 x 100 yards. Blizzard's Elwynn Forest has 7 to 9 trees
    /// and about as many bushes.
    pub density: f64,
    /// Least yards between two things of this scatter.
    #[serde(default = "four", skip_serializing_if = "is_four")]
    pub spacing: f64,
    /// 0 spreads things evenly, 1 makes thickets and clearings.
    #[serde(default = "half", skip_serializing_if = "is_half")]
    pub clumping: f64,
    /// Smallest and largest scale. Things of 0.9 to 1 yards are made a bit larger,
    /// as objects are.
    #[serde(default = "usual_scale", skip_serializing_if = "is_usual_scale")]
    pub scale: [f64; 2],
    /// Yards above the ground. Negative sinks things in. On slopes, solid
    /// things are sunk by themselves, so that no side floats.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub raise: f64,
    /// Steepest ground to stand on, in degrees.
    #[serde(default = "usual_slope", skip_serializing_if = "is_usual_slope")]
    pub max_slope: f64,
    /// Yards to leave free beside roads, buildings and solid objects.
    #[serde(default = "two", skip_serializing_if = "is_two")]
    pub clearance: f64,
    /// Ids of levels, paint strips and waters it may cover anyway.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_on: Vec<String>,
    /// Same seed, same arrangement. Chosen for you if left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<u32>,
    /// Things changed by hand, by the part of their id after the slash. Easier
    /// to set with change_feature on the thing's own id.
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub changes: IndexMap<String, Change>,
    /// Things removed by hand. Take one off the list to bring it back.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<String>,
}

/// One of the models in a scatter.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Choice {
    /// Model path in the client, ending in .m2.
    pub model: String,
    /// How common it is next to the others: 2 is twice as common as 1.
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub share: f64,
}

/// What was changed about one thing in a scatter. It stays where it is put,
/// even on a road or a steep slope.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Change {
    /// Why, for whoever reads the spec later.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<[f64; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub facing: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raise: Option<f64>,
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

fn is_water(v: &Liquid) -> bool {
    *v == Liquid::Water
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
fn two() -> f64 {
    2.0
}
fn is_two(v: &f64) -> bool {
    *v == 2.0
}
fn three() -> f64 {
    3.0
}
fn is_three(v: &f64) -> bool {
    *v == three()
}
fn twenty() -> f64 {
    20.0
}
fn is_twenty(v: &f64) -> bool {
    *v == twenty()
}
fn four() -> f64 {
    4.0
}
fn is_four(v: &f64) -> bool {
    *v == 4.0
}
fn half() -> f64 {
    0.5
}
fn is_half(v: &f64) -> bool {
    *v == 0.5
}
fn usual_scale() -> [f64; 2] {
    [0.8, 1.2]
}
fn is_usual_scale(v: &[f64; 2]) -> bool {
    *v == usual_scale()
}
fn usual_slope() -> f64 {
    35.0
}
fn is_usual_slope(v: &f64) -> bool {
    *v == usual_slope()
}

/// Indented, but with every list on one line: they are all coordinates.
pub fn to_json(value: &impl Serialize) -> Result<String> {
    let mut out = Vec::new();
    let mut writer = serde_json::Serializer::with_formatter(&mut out, Layout::default());
    value.serialize(&mut writer)?;
    Ok(String::from_utf8(out)?)
}

/// Writes a new file and moves it into place, so a crash can't leave half of one.
pub fn write_whole(path: &Path, text: &str) -> Result<()> {
    // Several servers may work on one project, so each has its own new file.
    let new = path.with_extension(format!("{}.new", process::id()));
    fs::write(&new, text).with_context(|| format!("writing {}", new.display()))?;
    fs::rename(&new, path).with_context(|| format!("writing {}", path.display()))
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

    pub fn save(&self, path: &Path) -> Result<()> {
        write_whole(path, &(to_json(self)? + "\n"))
    }

    /// Whether two specs make the same map. Unlike `==`, this minds the order
    /// of the features.
    pub fn same(&self, other: &Self) -> bool {
        self == other && self.features.keys().eq(other.features.keys())
    }

    /// Every texture, model and building the map uses.
    pub fn assets(&self) -> Vec<&str> {
        let mut out = vec![self.base_texture.as_str()];
        for feature in self.features.values() {
            match feature {
                Feature::Paint(p) => out.push(&p.texture),
                Feature::Object(o) => out.push(&o.model),
                Feature::Building(b) => out.push(&b.model),
                Feature::Scatter(s) => {
                    out.extend(s.models.iter().map(|m| m.model.as_str()));
                    out.extend(s.changes.values().filter_map(|c| c.model.as_deref()));
                }
                _ => {}
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    /// All water and lava. Lakes and seas come after the rivers, because a river
    /// that meets one takes its height.
    pub fn waters(&self) -> Vec<(&str, Cow<'_, Water>)> {
        let all = || self.features.iter().map(|(id, f)| (id.as_str(), f));
        let rivers = all().filter_map(|(id, f)| match f {
            Feature::River(r) => Some((id, Cow::Owned(r.water()))),
            _ => None,
        });
        let others = all().filter_map(|(id, f)| match f {
            Feature::Water(w) => Some((id, Cow::Borrowed(w))),
            _ => None,
        });
        rivers.chain(others).collect()
    }

    /// Adds a feature at the end and returns its permanent id.
    pub fn add(&mut self, mut feature: Feature) -> String {
        self.last_feature += 1;
        if let Some(seed) = feature.seed() {
            seed.get_or_insert(self.last_feature);
        }
        feature.tidy();
        let id = format!("{}-{}", feature.kind(), self.last_feature);
        self.features.insert(id.clone(), feature);
        id
    }

    /// The scatter that a thing's id names, and the thing's own part of the id.
    fn scatter_of<'a>(&mut self, id: &'a str) -> Result<Option<(&mut Scatter, &'a str)>> {
        let Some((scatter, key)) = id.split_once('/') else {
            return Ok(None);
        };
        match self.features.get_mut(scatter) {
            Some(Feature::Scatter(s)) => Ok(Some((s, key))),
            _ => bail!("there is no scatter {scatter}"),
        }
    }

    /// Removes a feature, or one thing from a scatter.
    pub fn remove(&mut self, id: &str) -> Result<()> {
        if let Some((scatter, key)) = self.scatter_of(id)? {
            scatter.changes.shift_remove(key);
            scatter.removed.push(key.to_string());
            return Ok(());
        }
        self.features
            .shift_remove(id)
            .map(|_| ())
            .with_context(|| format!("there is no feature {id}"))
    }

    /// Ids of what stands on a building, without what stands on that in turn.
    pub fn standing_on(&self, building: &str) -> Vec<String> {
        let all = self.features.iter();
        all.filter(|(_, f)| f.on().is_some_and(|(on, _)| on == building))
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// The features in their order, except that a building always comes before
    /// what stands on it.
    pub fn bottom_up(&self) -> Vec<(&str, &Feature)> {
        let (mut out, mut done) = (vec![], HashSet::new());
        for id in self.features.keys() {
            let (mut stack, mut next) = (vec![], Some(id.as_str()));
            while let Some(id) = next.filter(|id| done.insert(*id)) {
                let feature = &self.features[id];
                stack.push((id, feature));
                next = feature.on().map(|(on, _)| on);
            }
            out.extend(stack.into_iter().rev());
        }
        out
    }

    /// Checks that whatever stands on something stands on a building, and
    /// nothing on itself.
    fn check_standing(&self) -> Result<()> {
        for id in self.features.keys() {
            let mut stack = vec![id.as_str()];
            while let Some((on, _)) = self.features[stack[stack.len() - 1]].on() {
                let above = stack[stack.len() - 1];
                match self.features.get(on) {
                    Some(Feature::Building(_)) => {}
                    Some(_) => bail!("{above} can't stand on {on}, only on a building"),
                    None => bail!("{above} stands on {on}, which isn't on the map"),
                }
                ensure!(!stack.contains(&on), "{on} can't stand on itself");
                stack.push(on);
            }
        }
        Ok(())
    }

    /// Moves and turns what stands on a building along with it, given how the
    /// building was before. Adds the ids to `moved`.
    fn carry(&mut self, id: &str, old: &Building, moved: &mut Vec<String>) {
        let Some(Feature::Building(new)) = self.features.get(id) else {
            return;
        };
        let place = |b: &Building| Some((b.middle()?, b.way(), [b.lean_front, b.lean_right]));
        let (Some(from), Some(to)) = (place(old), place(new)) else {
            return;
        };
        if from == to {
            return;
        }
        let turn = |(_, facing, lean)| Turn::new(facing, lean);
        // A thousandth of a yard, so that no long fractions end up in the file.
        let round = |v: f64| (v * 1000.0).round() / 1000.0;
        for id in self.standing_on(id) {
            let feature = &mut self.features[&id];
            let before = feature.clone();
            let (at, facing, height) = match feature {
                Feature::Object(o) => (&mut o.at, &mut o.facing, &mut o.height),
                Feature::Building(Building {
                    at: Some(at),
                    facing,
                    height,
                    ..
                }) => (at, facing, height),
                _ => continue,
            };
            let up = height.unwrap_or(0.0);
            let p = [at[0] - from.0[0], at[1] - from.0[1], up];
            let p = turn(to).apply(turn(from).undo(p));
            *at = [round(to.0[0] + p[0]), round(to.0[1] + p[1])];
            *height = Some(round(p[2]));
            if to.1 != from.1 {
                *facing = round((*facing + to.1 - from.1).rem_euclid(360.0));
            }
            moved.push(id.clone());
            if let Feature::Building(before) = before {
                self.carry(&id, &before, moved);
            }
        }
    }

    /// Replaces the given fields of a feature, or of one thing in a scatter. A
    /// null puts a field back to its default. Returns the ids of what moved
    /// along, because it stands on the feature.
    pub fn change(&mut self, id: &str, set: Map<String, Value>) -> Result<Vec<String>> {
        if let Some((scatter, key)) = self.scatter_of(id)? {
            let old = scatter.changes.get(key).cloned().unwrap_or_default();
            let mut new: Change = merge(&old, set).with_context(|| format!("changing {id}"))?;
            new.model = new.model.map(|m| asset_path(&m));
            if new == Change::default() {
                scatter.changes.shift_remove(key);
            } else {
                scatter.changes.insert(key.to_string(), new);
            }
            return Ok(vec![]);
        }
        let feature = self
            .features
            .get_mut(id)
            .with_context(|| format!("there is no feature {id}"))?;
        ensure!(
            !set.contains_key("kind"),
            "a feature's kind can't change: remove it and add a new one"
        );
        let mut changed: Feature =
            merge(&*feature, set).with_context(|| format!("changing {id}"))?;
        if let (Some(new), Some(old)) = (changed.seed(), feature.seed()) {
            *new = new.or(*old);
        }
        changed.tidy();
        let old = std::mem::replace(feature, changed);
        // Going from one to the next would never end if they stood in a circle.
        self.check_standing()?;
        let mut moved = vec![];
        if let (Feature::Building(old), Feature::Building(new)) = (&old, &self.features[id]) {
            // Only the ground tells where a bridge's origin ends up.
            let left = self.standing_on(id);
            ensure!(
                old.between.is_some() == new.between.is_some() || left.is_empty(),
                "{id} can't go from at to between or back while {} on it, because that wouldn't \
                 move along; remove it first and add it again after",
                match &left[..] {
                    [one] => format!("{one} stands"),
                    more => format!("{} stand", more.join(", ")),
                }
            );
        }
        if let Feature::Building(old) = old {
            self.carry(id, &old, &mut moved);
        }
        Ok(moved)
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
        self.check_standing()
    }
}

/// `old` with some of its fields replaced. A null takes a field out.
fn merge<T: Serialize + DeserializeOwned>(old: &T, set: Map<String, Value>) -> Result<T> {
    let Value::Object(mut fields) = serde_json::to_value(old)? else {
        bail!("only things with fields can change");
    };
    for (key, value) in set {
        if value.is_null() {
            fields.remove(&key);
        } else {
            fields.insert(key, value);
        }
    }
    Ok(serde_json::from_value(Value::Object(fields))?)
}

/// The number in a validated feature id.
pub fn number(id: &str) -> u32 {
    id.rsplit('-')
        .next()
        .and_then(|n| n.parse().ok())
        .expect("feature ids are validated")
}

fn check_model(path: &str) -> Result<()> {
    ensure!(
        !path.ends_with(".wmo"),
        "{path:?} is a building: add it as a feature of kind building"
    );
    ensure!(
        path.starts_with("world/") && path.ends_with(".m2"),
        "{path:?} is not a world model: expected world/....m2"
    );
    Ok(())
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
            Feature::Water(_) => "water",
            Feature::River(_) => "river",
            Feature::Object(_) => "object",
            Feature::Building(_) => "building",
            Feature::Scatter(_) => "scatter",
        }
    }

    /// The id of the building that it stands on, and the height of the floor
    /// above that building's origin. None if it stands on the ground.
    pub fn on(&self) -> Option<(&str, f64)> {
        let (on, height) = match self {
            Feature::Object(o) => (&o.on, o.height),
            Feature::Building(b) => (&b.on, b.height),
            _ => return None,
        };
        Some((on.as_deref()?, height?))
    }

    /// The seed, for features that have one.
    fn seed(&mut self) -> Option<&mut Option<u32>> {
        match self {
            Feature::Noise(n) => Some(&mut n.seed),
            Feature::Scatter(s) => Some(&mut s.seed),
            _ => None,
        }
    }

    fn tidy(&mut self) {
        match self {
            Feature::Paint(p) => p.texture = asset_path(&p.texture),
            Feature::Object(o) => o.model = asset_path(&o.model),
            Feature::Building(b) => b.model = asset_path(&b.model),
            Feature::Scatter(s) => {
                let changed = s.changes.values_mut().filter_map(|c| c.model.as_mut());
                for model in s.models.iter_mut().map(|m| &mut m.model).chain(changed) {
                    *model = asset_path(model);
                }
            }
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
                numbers.extend(outline(&p.area, &p.points, p.width, p.edge)?);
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
            Feature::Water(w) => {
                numbers.extend(w.height);
                numbers.extend(w.area.iter().flatten().flatten());
                numbers.extend(w.points.iter().flatten().flatten());
                w.validate()?;
            }
            Feature::River(r) => {
                numbers.extend(r.points.iter().flatten());
                r.validate()?;
            }
            Feature::Object(o) => {
                numbers.extend(o.at);
                numbers.extend([o.facing, o.raise]);
                numbers.extend(o.height);
                check_floor(&o.on, o.height)?;
                check_model(&o.model)?;
                check_scale(o.scale)?;
            }
            Feature::Building(b) => {
                numbers.extend(b.at.into_iter().flatten());
                numbers.extend(b.between.into_iter().flatten().flatten());
                numbers.extend([b.facing, b.raise]);
                b.check_place()?;
                numbers.extend(b.height);
                check_floor(&b.on, b.height)?;
                ensure!(
                    b.model.starts_with("world/") && b.model.ends_with(".wmo"),
                    "{:?} is not a building: expected world/....wmo",
                    b.model
                );
                ensure!(
                    !is_group(&b.model),
                    "{:?} is only a part of a building: leave out the number at the end",
                    b.model
                );
                ensure!(
                    b.lean_front.abs() <= 90.0 && b.lean_right.abs() <= 180.0,
                    "lean_front can be at most 90 degrees, and lean_right 180"
                );
            }
            Feature::Scatter(s) => {
                numbers.extend(outline(&s.area, &s.points, s.width, s.edge)?);
                numbers.push(s.raise);
                s.validate()?;
                for change in s.changes.values() {
                    numbers.extend(change.at.into_iter().flatten());
                    numbers.extend(change.facing.into_iter().chain(change.raise));
                }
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

impl Building {
    /// Where it is: its origin, or the middle between the banks of a bridge.
    pub fn middle(&self) -> Option<[f64; 2]> {
        match self.between {
            Some([a, b]) => Some([0, 1].map(|i| (a[i] + b[i]) / 2.0)),
            None => self.at,
        }
    }

    /// Which way it faces, or the way from bank to bank.
    fn way(&self) -> f64 {
        match self.between {
            Some([a, b]) => (b[1] - a[1]).atan2(b[0] - a[0]).to_degrees(),
            None => self.facing,
        }
    }

    fn check_place(&self) -> Result<()> {
        let Some([a, b]) = self.between else {
            ensure!(
                self.at.is_some(),
                "a building needs at, its [x, y], or between, two points on the banks of a bridge"
            );
            return Ok(());
        };
        let mut others = vec![];
        for (name, is_set) in [
            ("at", self.at.is_some()),
            ("facing", self.facing != 0.0),
            ("on", self.on.is_some()),
            ("height", self.height.is_some()),
            ("lean_front", self.lean_front != 0.0),
            ("lean_right", self.lean_right != 0.0),
        ] {
            if is_set {
                others.push(name);
            }
        }
        ensure!(
            others.is_empty(),
            "between sets where a bridge is and how it is turned, so leave out {}; \
             change_feature does that with null",
            others.join(", ")
        );
        ensure!(
            (b[0] - a[0]).hypot(b[1] - a[1]) >= 5.0,
            "the points of between are where the two ends of a bridge should be, so they must be \
             at least 5 yards apart"
        );
        Ok(())
    }
}

impl River {
    /// Yards from the middle of the river to where its banks no longer change the
    /// ground.
    pub fn reach(&self) -> f64 {
        self.width / 2.0 + SHORE + self.edge
    }

    /// Height of the bed or the bank, `distance` yards from the middle of a river
    /// with its surface at `z`.
    pub fn profile(&self, distance: f64, z: f64) -> f64 {
        let half = self.width / 2.0;
        if distance < half {
            z - self.depth * (1.0 - (distance / half).powi(2))
        } else {
            z + BANK * ((distance - half) / SHORE).min(1.0)
        }
    }

    /// Yards from the middle of the river up to which the ground follows its
    /// profile.
    pub fn firm(&self) -> f64 {
        self.width / 2.0 + SHORE
    }

    /// Its water, without the ground.
    fn water(&self) -> Water {
        Water {
            note: None,
            liquid: self.liquid,
            height: None,
            area: None,
            points: Some(self.points.clone()),
            width: self.width + 2.0 * LAP,
        }
    }

    /// Checks everything but the coordinates.
    fn validate(&self) -> Result<()> {
        ensure!(self.points.len() >= 2, "a river needs at least 2 points");
        ensure!(
            self.liquid != Liquid::Ocean,
            "an ocean is always at height 0, so a river is of water; let it run into the ocean"
        );
        strip(self.width, self.edge)?;
        ensure!(self.depth >= 1.0, "depth must be at least 1 yard");
        ensure!(
            self.width >= 4.0 * self.depth,
            "a river of {} yards can be at most {} deep, or its sides are too steep to climb out",
            self.width,
            self.width / 4.0
        );
        let (mut up, mut down) = (false, false);
        for pair in self.points.windows(2) {
            up |= pair[1][2] > pair[0][2];
            down |= pair[1][2] < pair[0][2];
        }
        ensure!(
            !(up && down),
            "a river can't run down and up again: let the z of its points only fall, or only rise, \
             from the first to the last"
        );
        Ok(())
    }
}

impl Water {
    /// Height of the surface at a point, as if it reached everywhere.
    pub fn surface(&self, x: f64, y: f64) -> f64 {
        match &self.points {
            Some(points) => along(points, x, y).1,
            None => self.height.unwrap_or(0.0),
        }
    }

    /// Yards from a point to its outline, less than 0 within a course and 0 within
    /// an area.
    pub fn beyond(&self, x: f64, y: f64) -> f64 {
        match &self.points {
            Some(points) => along(points, x, y).0 - self.width / 2.0,
            None => beyond(&self.area, &None, 0.0, x, y),
        }
    }

    /// Checks everything but the coordinates.
    fn validate(&self) -> Result<()> {
        ensure!(
            self.area.is_none() || self.points.is_none(),
            "use area or points, not both"
        );
        if let Some(points) = &self.points {
            ensure!(
                self.liquid != Liquid::Ocean,
                "an ocean is always at height 0, so it can't follow points; use area"
            );
            ensure!(points.len() >= 2, "a river needs at least 2 points");
            ensure!(
                self.height.is_none(),
                "use the z of the points instead of height"
            );
            return strip(self.width, 0.0);
        }
        ensure!(self.width == 0.0, "width only works together with points");
        let corners = self.area.as_ref().map_or(3, Vec::len);
        ensure!(corners >= 3, "an area needs at least 3 corners");
        match self.liquid {
            Liquid::Ocean => ensure!(
                self.height.unwrap_or(0.0) == 0.0,
                "an ocean is always at height 0, because the client has no other; use liquid \
                 water, or move the ground instead"
            ),
            _ => ensure!(
                self.height.is_some(),
                "water needs the height of its surface, or points"
            ),
        }
        Ok(())
    }
}

impl Scatter {
    /// Checks everything but the coordinates.
    fn validate(&self) -> Result<()> {
        ensure!(!self.models.is_empty(), "a scatter needs at least 1 model");
        for (i, choice) in self.models.iter().enumerate() {
            check_model(&choice.model)?;
            ensure!(
                choice.share > 0.0 && choice.share <= 1000.0,
                "share must be above 0 and at most 1000"
            );
            ensure!(
                self.models[..i].iter().all(|m| m.model != choice.model),
                "{} is listed twice; use share to make it more common",
                choice.model
            );
        }
        let [small, large] = self.scale;
        ensure!(small <= large, "scale must be [smallest, largest]");
        check_scale(small)?;
        check_scale(large)?;
        ensure!(
            (1.0..=50.0).contains(&self.spacing),
            "spacing must be 1 to 50 yards"
        );
        ensure!(self.density > 0.0, "density must be above 0");
        let most = scatter::most(self.spacing);
        ensure!(
            self.density <= most,
            "with {} yards of spacing there is room for a density of {most:.0} at most",
            self.spacing
        );
        ensure!(
            (0.0..=1.0).contains(&self.clumping),
            "clumping must be 0 to 1"
        );
        ensure!(
            (0.0..=90.0).contains(&self.max_slope),
            "max_slope must be 0 to 90 degrees"
        );
        ensure!(
            (0.0..=100.0).contains(&self.clearance),
            "clearance must be 0 to 100 yards"
        );
        for key in self.changes.keys().chain(&self.removed) {
            ensure!(
                scatter::Spot::parse(key).is_some(),
                "{key:?} is not the id of a thing in a scatter; they look like 8123.9044"
            );
        }
        for change in self.changes.values() {
            if let Some(model) = &change.model {
                check_model(model)?;
            }
            if let Some(scale) = change.scale {
                check_scale(scale)?;
            }
        }
        Ok(())
    }
}

fn check_floor(on: &Option<String>, height: Option<f64>) -> Result<()> {
    ensure!(
        on.is_some() == height.is_some(),
        "on and height go together: the id of a building, and the height of one of its floors \
         above its origin, which inspect shows"
    );
    Ok(())
}

fn check_scale(scale: f64) -> Result<()> {
    ensure!((0.05..=20.0).contains(&scale), "scale must be 0.05 to 20");
    Ok(())
}

/// Checks what limits a feature to a part of the map. Returns the coordinates.
fn outline(
    area: &Option<Vec<[f64; 2]>>,
    points: &Option<Vec<[f64; 2]>>,
    width: f64,
    edge: f64,
) -> Result<Vec<f64>> {
    let points = match (area, points) {
        (Some(_), Some(_)) => bail!("use area or points, not both"),
        (Some(area), None) => {
            ensure!(area.len() >= 3, "an area needs at least 3 corners");
            ensure!(width == 0.0, "width only works together with points");
            ensure!(
                (0.0..=64.0 * TILE).contains(&edge),
                "edge can't be negative"
            );
            area
        }
        (None, Some(points)) => {
            ensure!(!points.is_empty(), "points is empty");
            strip(width, edge)?;
            points
        }
        (None, None) => {
            ensure!(
                width == 0.0 && edge == 0.0,
                "width and edge only work together with points or area"
            );
            return Ok(vec![]);
        }
    };
    Ok(points.iter().flatten().copied().collect())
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
            json!({"kind": "object", "model": "world/a.wmo", "at": [0, 0]}),
            json!({"kind": "building", "model": "world/a.m2", "at": [0, 0]}),
            json!({"kind": "building", "model": "world/a_001.wmo", "at": [0, 0]}),
            json!({"kind": "building", "model": "world/a.wmo", "at": [0, 0], "lean_front": 99}),
            json!({"kind": "object", "model": "world/a.m2", "at": [0, 0], "height": 3}),
            json!({"kind": "object", "model": "world/a.m2", "at": [0, 0], "on": "building-9"}),
            json!({"kind": "object", "model": "world/a.m2", "at": [0, 0], "on": "building-9",
                "height": 3}),
            json!({"kind": "water"}),
            json!({"kind": "water", "height": 5, "width": 9}),
            json!({"kind": "water", "height": 5, "area": [[0, 0], [9, 9]]}),
            json!({"kind": "water", "liquid": "ocean", "height": 5}),
            json!({"kind": "water", "points": [[0, 0, 5]], "width": 9}),
            json!({"kind": "water", "points": [[0, 0, 5], [9, 0, 4]], "width": 9, "height": 5}),
            json!({"kind": "water", "points": [[0, 0, 5], [9, 0, 4]]}),
            json!({"kind": "river", "points": [[0, 0, 5]], "width": 20}),
            json!({"kind": "river", "points": [[0, 0, 5], [99, 0, 4]], "width": 10}),
            json!({"kind": "river", "points": [[0, 0, 5], [50, 0, 4], [99, 0, 5]], "width": 20}),
            json!({"kind": "river", "points": [[0, 0, 0], [99, 0, 0]], "width": 20,
                "liquid": "ocean"}),
            json!({"kind": "scatter", "models": [], "density": 5}),
            json!({"kind": "scatter", "models": [{"model": "world/a.m2"}], "density": 500}),
            json!({"kind": "scatter", "models": [{"model": "world/a.m2"}], "density": 5,
                "area": [[0, 0], [9, 9]]}),
            json!({"kind": "scatter", "models": [{"model": "world/a.m2"}], "density": 5,
                "removed": ["01.2"]}),
        ] {
            let mut s = spec();
            s.add(feature(bad.clone()).unwrap());
            assert!(s.validate().is_err(), "{bad}");
        }
    }

    /// A tree with a hut on it, a barrel in the hut, and one on the ground.
    fn tree() -> MapSpec {
        let mut s = spec();
        for f in [
            json!({"kind": "building", "model": "world/tree.wmo", "at": [100, 200]}),
            json!({"kind": "building", "model": "world/hut.wmo", "at": [110, 200], "facing": 350,
                "on": "building-1", "height": 30}),
            json!({"kind": "object", "model": "world/barrel.m2", "at": [110, 203],
                "on": "building-2", "height": 1.5}),
            json!({"kind": "object", "model": "world/barrel.m2", "at": [110, 203]}),
        ] {
            s.add(feature(f).unwrap());
        }
        s.validate().unwrap();
        s
    }

    fn set(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn what_stands_on_a_building_moves_and_turns_with_it() {
        let place = |s: &MapSpec, id: &str| match &s.features[id] {
            Feature::Object(o) => (o.at, o.facing, o.height),
            Feature::Building(b) => (b.at.unwrap(), b.facing, b.height),
            _ => unreachable!(),
        };
        let mut s = tree();
        let before = s.clone();
        let moved = s
            .change("building-1", set(json!({"at": [0, 0], "facing": 90})))
            .unwrap();
        assert_eq!(moved, ["building-2", "object-3"]);
        assert_eq!(place(&s, "building-2"), ([0.0, 10.0], 80.0, Some(30.0)));
        assert_eq!(place(&s, "object-3"), ([-3.0, 10.0], 90.0, Some(1.5)));
        assert_eq!(s.features["object-4"], before.features["object-4"]);
        // The hut alone takes only the barrel.
        let moved = s.change("building-2", set(json!({"at": [5, 10]}))).unwrap();
        assert_eq!(moved, ["object-3"]);
        assert_eq!(place(&s, "object-3").0, [2.0, 10.0]);
        // Leaning to the front, which is west now, lowers what is there.
        s.change("building-1", set(json!({"lean_front": 90})))
            .unwrap();
        assert_eq!(place(&s, "building-2"), ([5.0, 30.0], 80.0, Some(-10.0)));
        // Nothing moves when a building only changes otherwise.
        let moved = s.change("building-1", set(json!({"raise": 3}))).unwrap();
        assert!(moved.is_empty());
        s.validate().unwrap();
    }

    #[test]
    fn what_stands_on_a_bridge_moves_and_turns_with_it() {
        let mut s = spec();
        for f in [
            json!({"kind": "building", "model": "world/bridge.wmo",
                "between": [[0, 0], [40, 0]]}),
            json!({"kind": "object", "model": "world/lamp.m2", "at": [30, 3], "facing": 10,
                "on": "building-1", "height": 2}),
        ] {
            s.add(feature(f).unwrap());
        }
        s.validate().unwrap();
        // To the west, 100 yards farther north.
        let to = json!({"between": [[100, 0], [100, 40]]});
        assert_eq!(s.change("building-1", set(to)).unwrap(), ["object-2"]);
        let Feature::Object(lamp) = &s.features["object-2"] else {
            unreachable!()
        };
        assert_eq!(
            (lamp.at, lamp.facing, lamp.height),
            ([97.0, 30.0], 100.0, Some(2.0))
        );
        // Its origin is only known on the ground, so this can't take it along.
        let to = json!({"between": null, "at": [100, 20]});
        let e = s.clone().change("building-1", set(to)).unwrap_err();
        assert!(e.to_string().contains("object-2 stands on it"), "{e}");
    }

    #[test]
    fn a_bridge_has_two_points_and_nothing_else_to_place_it() {
        let bridge = |more: Value| {
            let mut all = json!({"kind": "building", "model": "world/bridge.wmo"});
            all.as_object_mut().unwrap().extend(set(more));
            let mut s = spec();
            s.add(feature(all).unwrap());
            s.validate().map_err(|e| format!("{e:#}"))
        };
        bridge(json!({"between": [[0, 0], [30, 0]], "raise": 0.5})).unwrap();
        let e = bridge(json!({"between": [[0, 0], [30, 0]], "at": [15, 0], "facing": 90}));
        assert!(e.unwrap_err().contains("leave out at, facing"));
        for bad in [json!({}), json!({"between": [[0, 0], [3, 0]]})] {
            assert!(bridge(bad.clone()).is_err(), "{bad}");
        }
    }

    #[test]
    fn things_stand_on_buildings_and_not_in_circles() {
        let mut s = tree();
        assert_eq!(s.standing_on("building-1"), ["building-2"]);
        let circle = json!({"on": "building-2", "height": 1, "at": [0, 0]});
        assert!(s.clone().change("building-1", set(circle)).is_err());
        let own = json!({"on": "building-1", "height": 1});
        assert!(s.clone().change("building-1", set(own)).is_err());
        let barrel = json!({"on": "object-4", "height": 1});
        assert!(s.clone().change("object-3", set(barrel)).is_err());
        // Ids don't depend on the order, so a later building can be below.
        let late = json!({"kind": "building", "model": "world/rock.wmo", "at": [0, 0]});
        s.add(feature(late).unwrap());
        s.change("building-1", set(json!({"on": "building-5", "height": 1})))
            .unwrap();
        let order: Vec<&str> = s.bottom_up().iter().map(|(id, _)| *id).collect();
        let want = [
            "building-5",
            "building-1",
            "building-2",
            "object-3",
            "object-4",
        ];
        assert_eq!(order, want);
        s.remove("building-2").unwrap();
        let e = s.validate().unwrap_err().to_string();
        assert!(e.contains("object-3 stands on building-2"), "{e}");
    }

    #[test]
    fn one_thing_in_a_scatter_can_change_and_go() {
        let mut s = spec();
        let trees = json!({"kind": "scatter", "models": [{"model": "world/a.m2"}], "density": 5});
        let id = s.add(feature(trees).unwrap());
        let before = s.clone();
        let tree = format!("{id}/8000.9000");
        s.change(&tree, set(json!({"at": [1, 2], "model": "World\\B.mdx"})))
            .unwrap();
        s.change(&tree, set(json!({"scale": 2}))).unwrap();
        s.validate().unwrap();
        assert_eq!(s.assets(), ["tileset/a.blp", "world/a.m2", "world/b.m2"]);
        assert!(s.change(&tree, set(json!({"hieght": 2}))).is_err());
        s.change(
            &tree,
            set(json!({"scale": null, "at": null, "model": null})),
        )
        .unwrap();
        assert_eq!(s, before);
        s.change(&tree, set(json!({"scale": 2}))).unwrap();
        s.remove(&tree).unwrap();
        let Feature::Scatter(left) = &s.features[&id] else {
            unreachable!()
        };
        assert!(left.changes.is_empty() && left.removed == ["8000.9000"]);
        assert!(s.remove("hill-9/1.1").is_err());
    }

    #[test]
    fn asset_paths_get_one_form() {
        assert_eq!(asset_path("World\\Trees\\Oak.MDX"), "world/trees/oak.m2");
    }
}
