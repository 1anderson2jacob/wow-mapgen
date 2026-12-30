//! Writes the WDT, the file that lists which tiles a map has.

use crate::spec::Tile;
use anyhow::{Context, Result};
use wow_wdt::{WdtFile, WdtWriter, chunks::MwmoChunk, version::WowVersion};

/// The header flags stay 0, which tells the client that alpha maps are 4-bit.
pub fn build(tiles: &[Tile]) -> Result<Vec<u8>> {
    let mut wdt = WdtFile::new(WowVersion::WotLK);
    wdt.mwmo = Some(MwmoChunk::new());
    for &[x, y] in tiles {
        wdt.main
            .get_mut(x, y)
            .with_context(|| format!("tile {x},{y} is outside the 64x64 grid"))?
            .set_has_adt(true);
    }
    let mut out = Vec::new();
    WdtWriter::new(&mut out).write(&wdt)?;
    Ok(out)
}
