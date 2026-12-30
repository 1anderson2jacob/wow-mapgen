//! Writes the WDL, the low-detail terrain the client draws in the distance.
//!
//! Layout and rounding follow Blizzard's 3.3.5a files: corner heights are the
//! terrain height rounded down, and each inner height averages its chunk.

use crate::{ground::vertex, spec::Tile, terrain::Terrain};

const GRID: usize = 64;

pub fn build(tiles: &[Tile], terrain: &Terrain) -> Vec<u8> {
    let height = |tile, row, col| {
        let [x, y] = vertex(tile, row, col);
        terrain.height(x, y)
    };
    let mut out = Vec::new();
    chunk(&mut out, b"MVER", &18u32.to_le_bytes());
    for name in [b"MWMO", b"MWID", b"MODF"] {
        chunk(&mut out, name, &[]);
    }
    let offsets_at = out.len() + 8;
    chunk(&mut out, b"MAOF", &[0; GRID * GRID * 4]);

    for &tile in tiles {
        let entry = offsets_at + 4 * (tile[1] * GRID + tile[0]);
        let here = out.len() as u32;
        out[entry..entry + 4].copy_from_slice(&here.to_le_bytes());

        let mut heights = Vec::with_capacity(17 * 17 + 16 * 16);
        for row in 0..17 {
            for col in 0..17 {
                heights.push(height(tile, 16 * row, 16 * col));
            }
        }
        for row in 0..16 {
            for col in 0..16 {
                let mut sum = 0.0;
                for i in 0..64 {
                    let (r, c) = (2 * (i / 8) + 1, 2 * (i % 8) + 1);
                    sum += height(tile, 16 * row + r, 16 * col + c);
                }
                heights.push(sum / 64.0);
            }
        }
        let bytes: Vec<u8> = heights
            .iter()
            .flat_map(|h| (h.floor() as i16).to_le_bytes())
            .collect();
        chunk(&mut out, b"MARE", &bytes);
        chunk(&mut out, b"MAHO", &[0; 32]); // no holes
    }
    out
}

fn chunk(out: &mut Vec<u8>, name: &[u8; 4], data: &[u8]) {
    out.extend(name.iter().rev());
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(data);
}
