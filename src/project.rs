//! A project folder: specs in `maps/`, generated game files in `out/`.

use crate::{
    adt,
    client::Client,
    dbc,
    ground::{Ground, SMALL, WALKABLE},
    model::{Model, Placed},
    spec::{Feature, MapSpec, check_folder, number},
    terrain::Terrain,
    wdl, wdt,
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::HashMap,
    fmt::Write,
    fs,
    path::{Path, PathBuf},
    process::Command,
};
use wow_mpq::ArchiveBuilder;

/// One above the last stock locale patch. `Map.dbc` only exists in the locale
/// archives, so ours has to outrank `patch-enUS-3.MPQ`.
const PATCH: &str = "patch-enUS-4.MPQ";
/// Sector size is 512 << 3 = 4096 bytes, as in the stock archives.
const PATCH_BLOCK_SIZE: u16 = 3;
const MAP_DBC: &str = "DBFilesClient\\Map.dbc";
const LIGHT_DBC: &str = "DBFilesClient\\Light.dbc";

pub struct Project {
    root: PathBuf,
    client: Client,
    models: HashMap<String, Model>,
    assets: Vec<String>,
}

/// A spec worked out into ground and placed objects.
pub struct World<'a> {
    pub spec: &'a MapSpec,
    pub terrain: Terrain<'a>,
    pub ground: Ground,
    pub objects: Vec<Placed<'a>>,
    /// Things that are allowed but probably not intended.
    pub warnings: Vec<String>,
}

impl Project {
    pub fn open(client: &Path, root: &Path) -> Result<Self> {
        ensure!(root.is_dir(), "{} is not a folder", root.display());
        Ok(Self {
            root: root.to_path_buf(),
            client: Client::open(client, "enUS")?,
            models: HashMap::new(),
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

    pub fn load(&self, map: &str) -> Result<MapSpec> {
        let path = self.spec_path(map)?;
        if !path.exists() {
            bail!("there is no map {map}; maps: {}", self.maps()?.join(", "));
        }
        MapSpec::load(&path)
    }

    pub fn create(&mut self, map: &str, spec: &MapSpec) -> Result<()> {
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
        fs::create_dir_all(path.parent().context("the spec has no folder")?)?;
        spec.save(&path)
    }

    /// Saves a changed spec, or leaves the old one alone if anything is wrong.
    pub fn save(&mut self, map: &str, spec: &MapSpec) -> Result<()> {
        self.check(map, spec)?;
        spec.save(&self.spec_path(map)?)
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
            }
        }
        let stock = dbc::maps(&self.client.read(MAP_DBC)?)?;
        if let Some((id, name)) = stock.iter().find(|(id, _)| *id == spec.id) {
            bail!("map id {id} belongs to {name}");
        }
        for other in self.maps()? {
            ensure!(
                other == map || self.load(&other)?.id != spec.id,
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

    pub fn world<'a>(&'a mut self, spec: &'a MapSpec) -> Result<World<'a>> {
        for asset in spec.assets() {
            if asset.ends_with(".m2") {
                self.load_model(asset)?;
            }
        }
        let mut ground = Ground::new(spec);
        let mut objects = vec![];
        let mut warnings = vec![];
        for (id, feature) in &spec.features {
            let Feature::Object(o) = feature else {
                continue;
            };
            let [x, y] = o.at;
            let (Some(z), Some((slope, _))) = (ground.height(x, y), ground.slope(x, y)) else {
                warnings.push(format!("{id} is off the map, so it won't appear"));
                continue;
            };
            if slope > 35.0 {
                warnings.push(format!(
                    "{id} stands on a {slope:.0} degree slope, so one side may float"
                ));
            }
            objects.push(Placed {
                id,
                path: &o.model,
                model: &self.models[&o.model],
                at: [x, y, z + o.raise],
                facing: o.facing,
                scale: o.scale,
            });
        }
        ground.finish(&objects);
        Ok(World {
            spec,
            terrain: Terrain::new(spec),
            ground,
            objects,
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
        let mut warnings = world.warnings;
        for &[x, y] in &spec.tiles {
            let adt = adt::build(&spec, &world.objects, [x, y])?;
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
            "  {PATCH} (all of the above, for Data/enUS in the client)"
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

    /// Assets whose path contains every word, and how many there are in total.
    pub fn find(&mut self, kind: &str, words: &str, limit: usize) -> Result<(Vec<String>, usize)> {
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
            let total = found.len();
            return Ok((found.into_iter().take(limit).collect(), total));
        }
        if self.assets.is_empty() {
            self.assets = self.client.assets()?;
        }
        let ending = if kind == "texture" { ".blp" } else { ".m2" };
        let found: Vec<String> = self
            .assets
            .iter()
            .filter(|n| n.ends_with(ending) && matches(n))
            .cloned()
            .collect();
        let total = found.len();
        let mut lines = vec![];
        for name in found.into_iter().take(limit) {
            if kind == "texture" {
                lines.push(name);
                continue;
            }
            // Some old models can't be read; still list them, but say so.
            let about = match self.load_model(&name) {
                Ok(m) => {
                    let size = |i: usize| m.bounds[1][i] - m.bounds[0][i];
                    let solid = if m.solid.is_empty() {
                        "not solid"
                    } else {
                        "solid"
                    };
                    format!(
                        "{:.1} x {:.1} yd, {:.1} yd high, {solid}",
                        size(0),
                        size(1),
                        size(2)
                    )
                }
                Err(e) => format!("unusable: {e:#}"),
            };
            lines.push(format!("{name} ({about})"));
        }
        Ok((lines, total))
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

impl World<'_> {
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
        let walkable: f64 = regions.iter().map(|r| r.square_yards).sum();
        out += &format!(
            "{:.1}% of the map is walkable (up to {WALKABLE:.0} degrees and not inside something solid)\n",
            100.0 * walkable / map_area
        );
        // Slivers on steep ground are common and nobody needs to hear of them.
        let large = |r: &&crate::ground::Region| r.square_yards >= SMALL;
        for (i, r) in regions
            .iter()
            .enumerate()
            .filter(|(_, r)| large(r))
            .take(10)
        {
            out += &format!(
                "region {}: {:.0} sq yd ({:.1}% of the map), around {:.1}, {:.1}\n",
                i + 1,
                r.square_yards,
                100.0 * r.square_yards / map_area,
                r.inside[0],
                r.inside[1]
            );
        }
        let total = regions.iter().filter(large).count();
        if total > 1 {
            out += &format!(
                "Players can't walk between these {total} regions; find_route shows what is in the way.\n"
            );
        }
        if regions.len() > total {
            out += &format!(
                "{} more patch(es) under {SMALL} sq yd are cut off\n",
                regions.len() - total
            );
        }
        for warning in &self.warnings {
            out += &format!("WARNING {warning}\n");
        }
        out
    }

    /// Objects within `radius` of a point, nearest first, with their distance.
    pub fn objects_near(&self, x: f64, y: f64, radius: f64) -> Vec<(&Placed<'_>, f64)> {
        let mut out: Vec<_> = self
            .objects
            .iter()
            .map(|o| (o, (o.at[0] - x).hypot(o.at[1] - y)))
            .filter(|(_, d)| *d <= radius)
            .collect();
        out.sort_by(|a, b| {
            a.1.total_cmp(&b.1)
                .then(number(a.0.id).cmp(&number(b.0.id)))
        });
        out
    }
}

fn write(out: &Path, name: &str, data: &[u8]) -> Result<()> {
    let path = out.join(name.replace('\\', "/"));
    let folder = path.parent().context("output path has no folder")?;
    fs::create_dir_all(folder)?;
    fs::write(&path, data).with_context(|| format!("writing {}", path.display()))
}
