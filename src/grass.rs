//! Ground cover: the grass, flowers and pebbles the client scatters by itself.
//!
//! A map file only names a ground effect for each texture layer. The client
//! has no list of which effect belongs to which texture, so `grass.tsv` holds
//! the one Blizzard's own maps use most with each. `wow-mapgen survey` makes it.

use crate::{client::Client, dbc, spec::asset_path};
use anyhow::{Context, Result};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, HashMap},
    fmt::Write,
    path::Path,
    sync::atomic::{AtomicUsize, Ordering},
    thread,
};

const TABLE: &str = include_str!("grass.tsv");
const EFFECT_DBC: &str = "DBFilesClient\\GroundEffectTexture.dbc";
const DOODAD_DBC: &str = "DBFilesClient\\GroundEffectDoodad.dbc";
/// What a layer has instead of an effect id when nothing grows on it.
pub const NOTHING: u32 = u32::MAX;

/// What grows on each ground texture.
pub struct Grass {
    /// Effect id and the names of its models, by texture.
    textures: HashMap<&'static str, (u32, Vec<String>)>,
}

impl Grass {
    pub fn load(client: &mut Client) -> Result<Self> {
        let effects = dbc::ground_effects(&client.read(EFFECT_DBC)?, &client.read(DOODAD_DBC)?)?;
        let mut textures = HashMap::new();
        for line in TABLE.lines() {
            let (texture, id) = line.split_once('\t').context("grass.tsv is damaged")?;
            let id = id.parse().context("grass.tsv is damaged")?;
            let effect = effects
                .get(&id)
                .with_context(|| format!("the client has no ground effect {id}"))?;
            textures.insert(texture, (id, effect.models.clone()));
        }
        Ok(Self { textures })
    }

    /// The id to put in a texture layer. Effects without models still set the
    /// sound of footsteps.
    pub fn effect(&self, texture: &str) -> u32 {
        self.textures.get(texture).map_or(NOTHING, |t| t.0)
    }

    /// Names of the models that grow on a texture. Empty if nothing does.
    pub fn models(&self, texture: &str) -> &[String] {
        self.textures.get(texture).map_or(&[], |t| &t.1)
    }
}

/// How often each texture was seen with each effect, and the lowest id of that
/// effect. Many effects are copies of each other, so what they do is the key.
type Uses = BTreeMap<String, HashMap<dbc::GroundEffect, (usize, u32)>>;

/// Threads for the survey. It mostly waits for the disk.
const READERS: usize = 8;

/// Goes through every stock map and returns the contents of `grass.tsv`, plus
/// the most models any tile and any chunk holds.
pub fn survey(folder: &Path) -> Result<(String, usize, usize)> {
    let mut client = Client::open(folder, "enUS")?;
    let effects = dbc::ground_effects(&client.read(EFFECT_DBC)?, &client.read(DOODAD_DBC)?)?;
    let tiles = client.tiles()?;
    let next = AtomicUsize::new(0);
    let read_some = || -> Result<_> {
        let mut client = Client::open(folder, "enUS")?;
        let (mut uses, mut per_tile, mut per_chunk) = (Uses::new(), 0, 0);
        while let Some(name) = tiles.get(next.fetch_add(1, Ordering::Relaxed)) {
            let adt = client.read(name)?;
            let (tile, chunk) = count(&adt, &effects, &mut uses);
            (per_tile, per_chunk) = (per_tile.max(tile), per_chunk.max(chunk));
        }
        Ok((uses, per_tile, per_chunk))
    };
    let parts: Vec<_> = thread::scope(|scope| {
        let readers: Vec<_> = (0..READERS).map(|_| scope.spawn(read_some)).collect();
        let join = |r: thread::ScopedJoinHandle<_>| r.join().expect("a reader panicked");
        readers.into_iter().map(join).collect::<Result<_>>()
    })?;

    let (mut uses, mut per_tile, mut per_chunk) = (Uses::new(), 0, 0);
    for (part, tile, chunk) in parts {
        (per_tile, per_chunk) = (per_tile.max(tile), per_chunk.max(chunk));
        for (texture, effects) in part {
            let all = uses.entry(texture).or_default();
            for (effect, (count, id)) in effects {
                let sum = all.entry(effect).or_insert((0, id));
                *sum = (sum.0 + count, sum.1.min(id));
            }
        }
    }
    let mut table = String::new();
    for (texture, effects) in &uses {
        let (_, id) = effects
            .values()
            .max_by_key(|(count, id)| (*count, Reverse(*id)))
            .context("a texture without effects")?;
        writeln!(table, "{texture}\t{id}")?;
    }
    Ok((table, per_tile, per_chunk))
}

/// Adds one tile's texture layers to `uses`. Returns how many models the tile
/// has, and the most that one of its chunks lists.
fn count(adt: &[u8], effects: &HashMap<u32, dbc::GroundEffect>, uses: &mut Uses) -> (usize, usize) {
    let word = |at: usize| u32::from_le_bytes(adt[at..at + 4].try_into().expect("4 bytes"));
    let (mut at, mut textures) = (0, vec![]);
    let (mut per_tile, mut per_chunk) = (0, 0);
    while at + 8 <= adt.len() {
        let size = word(at + 4) as usize;
        // Chunk names are stored reversed.
        match &adt[at..at + 4] {
            b"XETM" => {
                let names = adt[at + 8..at + 8 + size].split(|b| *b == 0);
                textures = names
                    .map(|n| asset_path(&String::from_utf8_lossy(n)))
                    .collect();
            }
            b"FDDM" => per_tile = size / 36,
            b"KNCM" => {
                let header = at + 8;
                per_chunk = per_chunk.max(word(header + 0x10) as usize);
                let first = at + word(header + 0x1C) as usize + 8;
                for layer in (0..word(header + 0x0C) as usize).map(|i| first + 16 * i) {
                    let id = word(layer + 12);
                    let texture = textures.get(word(layer) as usize);
                    let (Some(effect), Some(texture)) = (effects.get(&id), texture) else {
                        continue;
                    };
                    let seen = uses.entry(texture.clone()).or_default();
                    let seen = seen.entry(effect.clone()).or_insert((0, id));
                    *seen = (seen.0 + 1, seen.1.min(id));
                }
            }
            _ => {}
        }
        at += 8 + size;
    }
    (per_tile, per_chunk)
}
