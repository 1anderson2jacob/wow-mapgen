//! Read-only access to a stock 3.3.5a client's MPQ archives.

use crate::{model::Model, spec::asset_path};
use anyhow::{Context, Result, bail};
use std::path::Path;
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
        let mut chain = PatchChain::new();
        for (priority, path) in shared.chain(localized).enumerate() {
            chain
                .add_archive(&path, priority as i32)
                .with_context(|| format!("opening {}", path.display()))?;
        }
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

    pub fn model(&mut self, name: &str) -> Result<Model> {
        Model::parse(&self.read(name)?).with_context(|| format!("reading {name}"))
    }

    /// Every ground texture and world model in the client, in the spec's form.
    pub fn assets(&mut self) -> Result<Vec<String>> {
        let files = self.chain.list().context("listing the client's files")?;
        let mut names: Vec<String> = files
            .iter()
            .map(|f| asset_path(&f.name))
            .filter(|n| {
                // `_s` files hold the shine of the texture they are named after.
                let texture = n.starts_with("tileset/") && n.ends_with(".blp");
                texture && !n.ends_with("_s.blp") || n.starts_with("world/") && n.ends_with(".m2")
            })
            .collect();
        names.sort_unstable();
        names.dedup();
        Ok(names)
    }
}
