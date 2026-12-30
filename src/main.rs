mod client;
mod dbc;
mod test_tile;
mod wdl;
mod wdt;

use anyhow::{Context, Result, bail, ensure};
use client::Client;
use std::{fs, path::Path};
use wow_mpq::ArchiveBuilder;

const MAP: &str = "MapgenTest";
const MAP_ID: u32 = 900;
/// Off the diagonal on purpose, so that swapping x and y shows up as a fault.
const TILE: (usize, usize) = (31, 33);

/// One above the last stock locale patch. `Map.dbc` only exists in the locale
/// archives, so ours has to outrank `patch-enUS-3.MPQ`.
const PATCH: &str = "patch-enUS-4.MPQ";
/// Sector size is 512 << 3 = 4096 bytes, as in the stock archives.
const PATCH_BLOCK_SIZE: u16 = 3;

const USAGE: &str = "usage:
  wow-mapgen build <client folder> <output folder>
  wow-mapgen extract <client folder> <output folder> <file in client>...";

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["build", client, out] => build(Path::new(client), Path::new(out)),
        ["extract", client, out, files @ ..] if !files.is_empty() => {
            let mut client = Client::open(Path::new(client), "enUS")?;
            for name in files {
                write(Path::new(out), name, &client.read(name)?)?;
            }
            Ok(())
        }
        _ => bail!(USAGE),
    }
}

/// Writes the test map twice: as loose files, laid out as a Noggit project
/// folder, and packed into a patch archive for the client.
fn build(client: &Path, out: &Path) -> Result<()> {
    let mut client = Client::open(client, "enUS")?;
    for asset in test_tile::TEXTURES.iter().chain([&test_tile::TREE]) {
        ensure!(client.contains(asset), "the client has no {asset}");
    }
    let map = client.read("DBFilesClient\\Map.dbc")?;
    let light = client.read("DBFilesClient\\Light.dbc")?;
    let (x, y) = TILE;
    let base = format!("World\\Maps\\{MAP}\\{MAP}");
    let files = [
        (
            "DBFilesClient\\Map.dbc".to_string(),
            dbc::add_map(&map, MAP_ID, MAP, "Mapgen Test")?,
        ),
        (
            "DBFilesClient\\Light.dbc".to_string(),
            dbc::add_light(&light, MAP_ID)?,
        ),
        (format!("{base}.wdt"), wdt::build(&[TILE])?),
        (
            format!("{base}.wdl"),
            wdl::build(&[TILE], |_, _, s, e| test_tile::height(s, e)),
        ),
        (format!("{base}_{x}_{y}.adt"), test_tile::build(x, y)?),
    ];
    let mut patch = ArchiveBuilder::new().block_size(PATCH_BLOCK_SIZE);
    for (name, data) in files {
        write(out, &name, &data)?;
        patch = patch.add_file_data(data, &name);
    }
    let path = out.join(PATCH);
    patch
        .build(&path)
        .with_context(|| format!("writing {}", path.display()))?;
    println!("{} ({} bytes)", path.display(), fs::metadata(&path)?.len());
    Ok(())
}

fn write(out: &Path, name: &str, data: &[u8]) -> Result<()> {
    let path = out.join(name.replace('\\', "/"));
    let folder = path.parent().context("output path has no folder")?;
    fs::create_dir_all(folder)?;
    fs::write(&path, data).with_context(|| format!("writing {}", path.display()))?;
    println!("{} ({} bytes)", path.display(), data.len());
    Ok(())
}
