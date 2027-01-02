//! Read-only access to a stock 3.3.5a client's MPQ archives.

use crate::{
    building::{Building, is_group},
    model::Model,
    refit::Files,
    shell::Shell,
    spec::asset_path,
};
use anyhow::{Context, Result, bail, ensure};
use std::{collections::HashSet, path::Path};
use wow_mpq::PatchChain;

/// Stock archives, lowest to highest priority, in the order that the client
/// uses. `{l}` is the locale. Custom archives (patch-A.MPQ and so on) are
/// deliberately not read.
const STOCK: &[&str] = &[
    "common.MPQ",
    "common-2.MPQ",
    "expansion.MPQ",
    "lichking.MPQ",
    "{l}/locale-{l}.MPQ",
    "{l}/expansion-locale-{l}.MPQ",
    "{l}/lichking-locale-{l}.MPQ",
    "{l}/patch-{l}.MPQ",
    "patch.MPQ",
    "{l}/patch-{l}-2.MPQ",
    "{l}/patch-{l}-3.MPQ",
    "patch-2.MPQ",
    "patch-3.MPQ",
];

/// The file with the shine of a ground texture. If it is missing, the client
/// draws the ground bright green, unless its specular setting is off.
fn shine(texture: &str) -> String {
    format!("{}_s.blp", texture.strip_suffix(".blp").unwrap_or(texture))
}

pub struct Client {
    chain: PatchChain,
}

impl Client {
    pub fn open(root: &Path, locale: &str) -> Result<Self> {
        let data = root.join("Data");
        if !data.is_dir() {
            bail!("{} has no Data folder", root.display());
        }
        let paths: Vec<_> = STOCK
            .iter()
            .map(|n| data.join(n.replace("{l}", locale)))
            .collect();
        // The library's own errors don't say which file is missing.
        for path in &paths {
            ensure!(path.is_file(), "{} is missing", path.display());
        }
        // All at once, because each spends most of its time waiting for the disk.
        let chain = PatchChain::from_archives_parallel(paths.into_iter().zip(0..).collect())
            .with_context(|| format!("opening the archives in {}", data.display()))?;
        Ok(Self { chain })
    }

    pub fn read(&mut self, name: &str) -> Result<Vec<u8>> {
        self.chain
            .read_file(name)
            .with_context(|| format!("reading {name} from the client"))
    }

    pub fn contains(&self, name: &str) -> bool {
        self.chain.contains_file(name)
    }

    /// Whether a ground texture has everything the client needs to draw it.
    pub fn has_shine(&self, texture: &str) -> bool {
        self.contains(&shine(texture))
    }

    pub fn model(&mut self, name: &str) -> Result<Model> {
        Model::parse(&self.read(name)?).with_context(|| format!("reading {name}"))
    }

    /// What is drawn of a model.
    pub fn shell(&mut self, name: &str) -> Result<Shell> {
        let stem = name.strip_suffix(".m2").unwrap_or(name);
        let skin = self.read(&format!("{stem}00.skin"))?;
        Shell::parse(&self.read(name)?, &skin).with_context(|| format!("reading {name}"))
    }

    pub fn building(&mut self, name: &str) -> Result<Building> {
        let root = self.read(name)?;
        let stem = name.strip_suffix(".wmo").unwrap_or(name);
        Building::read(&root, |i| self.read(&format!("{stem}_{i:03}.wmo")))
            .with_context(|| format!("reading {name}"))
    }

    /// The files of a building as they are.
    pub fn building_files(&mut self, name: &str) -> Result<Files> {
        let root = self.read(name)?;
        let stem = name.strip_suffix(".wmo").unwrap_or(name);
        // After the version, the header starts with the counts of textures and
        // groups.
        let count = root.get(24..28).context("the building is cut short")?;
        let count = u32::from_le_bytes(count.try_into().expect("4 bytes"));
        let groups = (0..count).map(|i| self.read(&format!("{stem}_{i:03}.wmo")));
        let groups = groups.collect::<Result<_>>()?;
        Ok(Files { root, groups })
    }

    /// Every whole building, in the spec's form.
    pub fn buildings(&mut self) -> Result<Vec<String>> {
        let mut names = self.assets()?;
        names.retain(|n| n.ends_with(".wmo"));
        Ok(names)
    }

    /// The files of every stock map tile.
    pub fn tiles(&mut self) -> Result<Vec<String>> {
        let files = self.chain.list().context("listing the client's files")?;
        let mut names: Vec<String> = files
            .iter()
            .map(|f| f.name.to_lowercase())
            .filter(|n| n.starts_with("world\\maps\\") && n.ends_with(".adt"))
            .collect();
        names.sort_unstable();
        names.dedup();
        Ok(names)
    }

    /// Every usable ground texture, world model and building in the client, in
    /// the spec's form.
    pub fn assets(&mut self) -> Result<Vec<String>> {
        let files = self.chain.list().context("listing the client's files")?;
        let all: HashSet<String> = files.iter().map(|f| asset_path(&f.name)).collect();
        let mut names: Vec<String> = all
            .iter()
            .filter(|n| {
                let texture = n.starts_with("tileset/") && n.ends_with(".blp");
                texture && !n.ends_with("_s.blp") && all.contains(&shine(n))
                    || n.starts_with("world/")
                        && (n.ends_with(".m2") || n.ends_with(".wmo") && !is_group(n))
            })
            .cloned()
            .collect();
        names.sort_unstable();
        names.dedup();
        Ok(names)
    }
}
