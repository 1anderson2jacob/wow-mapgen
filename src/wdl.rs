//! Writes the WDL, the low-detail terrain the client draws in the distance.
//!
//! Layout and rounding follow Blizzard's 3.3.5a files: corner heights are the
//! terrain height rounded down, and each inner height averages its chunk.

const GRID: usize = 64;
const TILE: f32 = crate::test_tile::TILE;
const CHUNK: f32 = TILE / 16.0;

/// `height(x, y, s, e)` is the terrain height in tile `x, y`, at `s` yards
/// south and `e` yards east of its north-west corner.
pub fn build(tiles: &[(usize, usize)], height: impl Fn(usize, usize, f32, f32) -> f32) -> Vec<u8> {
    let mut out = Vec::new();
    chunk(&mut out, b"MVER", &18u32.to_le_bytes());
    for name in [b"MWMO", b"MWID", b"MODF"] {
        chunk(&mut out, name, &[]);
    }
    let offsets_at = out.len() + 8;
    chunk(&mut out, b"MAOF", &[0; GRID * GRID * 4]);

    for &(x, y) in tiles {
        let entry = offsets_at + 4 * (y * GRID + x);
        let here = out.len() as u32;
        out[entry..entry + 4].copy_from_slice(&here.to_le_bytes());

        let mut heights = Vec::with_capacity(17 * 17 + 16 * 16);
        for row in 0..17 {
            for col in 0..17 {
                heights.push(height(x, y, row as f32 * CHUNK, col as f32 * CHUNK));
            }
        }
        for row in 0..16 {
            for col in 0..16 {
                let mut sum = 0.0;
                for i in 0..64 {
                    let s = (row as f32 + ((i / 8) as f32 + 0.5) / 8.0) * CHUNK;
                    let e = (col as f32 + ((i % 8) as f32 + 0.5) / 8.0) * CHUNK;
                    sum += height(x, y, s, e);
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
