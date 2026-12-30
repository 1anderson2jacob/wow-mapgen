//! Read-only access to a stock 3.3.5a client's MPQ archives.

use crate::{
    building::{Building, is_group},
    model::Model,
    spec::asset_path,
};
use anyhow::{Context, Result, bail, ensure};
use std::{collections::HashSet, path::Path};
use wow_mpq::PatchChain;

/// Stock archives, lowest to highest priority. `{l}` is the locale.
/// Custom archives (patch-A.MPQ and so on) are deliberately not read.
const STOCK: &[&str] = &[
    "common.MPQ",
    "common-2.MPQ",
    "expansion.MPQ",
    "lichking.MPQ",
    "patch.MPQ",
    "patch-2.MPQ",
    "patch-3.MPQ",
];
const STOCK_LOCALE: &[&str] = &[
    "locale-{l}.MPQ",
    "expansion-locale-{l}.MPQ",
    "lichking-locale-{l}.MPQ",
    "patch-{l}.MPQ",
    "patch-{l}-2.MPQ",
    "patch-{l}-3.MPQ",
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
        let shared = STOCK.iter().map(|n| data.join(n));
        let localized = STOCK_LOCALE
            .iter()
            .map(|n| data.join(locale).join(n.replace("{l}", locale)));
        let paths: Vec<_> = shared.chain(localized).collect();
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

    pub fn building(&mut self, name: &str) -> Result<Building> {
        let root = self.read(name)?;
        let stem = name.strip_suffix(".wmo").unwrap_or(name);
        Building::read(&root, |i| self.read(&format!("{stem}_{i:03}.wmo")))
            .with_context(|| format!("reading {name}"))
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
