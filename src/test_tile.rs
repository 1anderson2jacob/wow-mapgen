//! The milestone 1 test tile: a hill, a ridge that cuts the tile in half, two
//! blended textures and one tree.
//!
//! Local coordinates are yards from the tile's north-west corner:
//! `s` grows south, `e` grows east.

use anyhow::Result;
use wow_adt::{
    AdtVersion,
    builder::AdtBuilder,
    chunks::{
        DoodadPlacement,
        mcnk::{
            McnkChunk,
            header::{McnkFlags, McnkHeader},
            mcal::McalChunk,
            mcly::{MclyChunk, MclyFlags, MclyLayer},
            mcnr::{McnrChunk, VertexNormal},
            mcrf::McrfChunk,
            mcse::McseChunk,
            mcvt::McvtChunk,
        },
    },
};

pub const TILE: f32 = 533.333_3;
const CHUNK: f32 = TILE / 16.0;
const UNIT: f32 = CHUNK / 8.0;

pub const TEXTURES: [&str; 2] = [
    "tileset/elwynn/elwynngrassbase.blp",
    "tileset/elwynn/elwynnrockbase.blp",
];
pub const TREE: &str = "world/azeroth/elwynn/passivedoodads/trees/elwynntreecanopy01.m2";
const TREE_AT: (f32, f32) = (250.0, 250.0);
const ELWYNN_FOREST: u32 = 12;
/// The alpha map uses all 64 rows and columns. Without this flag the client
/// overwrites the last row and column with copies of the ones before them.
const FULL_ALPHA_MAP: u32 = 0x8000;
const NO_GROUND_EFFECT: u32 = u32::MAX;

pub fn height(s: f32, e: f32) -> f32 {
    let hill = 60.0 * (-((s - 160.0).powi(2) + (e - 180.0).powi(2)) / 9000.0).exp();
    let ridge = 90.0 / (1.0 + ((s - 400.0) / 12.0).powi(2));
    hill + ridge + 3.0 * (e / 40.0).sin()
}

/// Height change per yard going south and going east.
fn gradient(s: f32, e: f32) -> (f32, f32) {
    (
        (height(s + 1.0, e) - height(s - 1.0, e)) / 2.0,
        (height(s, e + 1.0) - height(s, e - 1.0)) / 2.0,
    )
}

/// Builds the ADT for tile `Map_x_y`.
pub fn build(x: usize, y: usize) -> Result<Vec<u8>> {
    let mut adt = AdtBuilder::new()
        .with_version(AdtVersion::WotLK)
        .add_textures(TEXTURES)
        .add_model(TREE);
    for row in 0..16 {
        for col in 0..16 {
            adt = adt.add_mcnk_chunk(chunk(x, y, row, col));
        }
    }
    let (s, e) = TREE_AT;
    adt = adt.add_doodad_placement(DoodadPlacement {
        name_id: 0,
        unique_id: 1,
        position: [x as f32 * TILE + e, height(s, e), y as f32 * TILE + s],
        rotation: [0.0; 3],
        scale: 1024,
        flags: 0,
    });
    let mut bytes = adt.build()?.to_bytes()?;
    match_stock_files(&mut bytes);
    Ok(bytes)
}

fn chunk(x: usize, y: usize, row: usize, col: usize) -> McnkChunk {
    let (s0, e0) = (row as f32 * CHUNK, col as f32 * CHUNK);
    let base = height(s0, e0);

    // 17 rows alternating 9 outer and 8 inner vertices.
    let mut heights = Vec::with_capacity(145);
    let mut normals = Vec::with_capacity(145);
    for r in 0..17 {
        let inner = r % 2 == 1;
        for c in 0..if inner { 8 } else { 9 } {
            let s = s0 + r as f32 * UNIT / 2.0;
            let e = e0 + (c as f32 + if inner { 0.5 } else { 0.0 }) * UNIT;
            heights.push(height(s, e) - base);
            let (ds, de) = gradient(s, e);
            let len = (ds * ds + de * de + 1.0).sqrt();
            // The file wants (north, west, up). The library writes its second
            // argument last, so up goes in the middle here.
            normals.push(VertexNormal::from_normalized([
                ds / len,
                1.0 / len,
                de / len,
            ]));
        }
    }
    let normals = McnrChunk {
        normals,
        ..Default::default()
    };

    // Rock coverage follows steepness. 64x64 at 4 bits, low nibble first.
    let mut alpha = vec![0u8; 2048];
    for r in 0..64 {
        for c in 0..64 {
            let (ds, de) = gradient(s0 + r as f32 * CHUNK / 64.0, e0 + c as f32 * CHUNK / 64.0);
            let a = (ds.hypot(de) * 15.0).min(15.0) as u8;
            alpha[(r * 64 + c) / 2] |= a << (4 * (c % 2));
        }
    }

    // A placement must be listed in every chunk it touches. For now that is
    // only the chunk holding its origin; real code needs the bounding box.
    let has_tree = row == (TREE_AT.0 / CHUNK) as usize && col == (TREE_AT.1 / CHUNK) as usize;

    McnkChunk {
        header: McnkHeader {
            flags: McnkFlags {
                value: FULL_ALPHA_MAP,
            },
            index_x: col as u32,
            index_y: row as u32,
            n_layers: 2,
            n_doodad_refs: has_tree as u32,
            multipurpose_field: McnkHeader::multipurpose_from_offsets(0, 0),
            ofs_layer: 0,
            ofs_refs: 0,
            ofs_alpha: 0,
            size_alpha: 0,
            ofs_shadow: 0,
            size_shadow: 0,
            area_id: ELWYNN_FOREST,
            n_map_obj_refs: 0,
            holes_low_res: 0,
            unknown_but_used: 0,
            pred_tex: [0; 16],
            no_effect_doodad: [0; 8],
            ofs_snd_emitters: 0,
            n_snd_emitters: 0,
            ofs_liquid: 0,
            size_liquid: 0,
            position: [
                (32.0 - y as f32) * TILE - s0,
                (32.0 - x as f32) * TILE - e0,
                base,
            ],
            ofs_mccv: 0,
            ofs_mclv: 0,
            unused: 0,
        },
        heights: Some(McvtChunk { heights }),
        normals: Some(normals),
        layers: Some(MclyChunk {
            layers: vec![
                MclyLayer {
                    texture_id: 0,
                    flags: MclyFlags { value: 0 },
                    offset_in_mcal: 0,
                    effect_id: NO_GROUND_EFFECT,
                },
                MclyLayer {
                    texture_id: 1,
                    flags: MclyFlags { value: 0x100 }, // has an alpha map
                    offset_in_mcal: 0,
                    effect_id: NO_GROUND_EFFECT,
                },
            ],
        }),
        // Blizzard writes MCRF and MCSE in every chunk, even when empty.
        refs: Some(McrfChunk {
            references: if has_tree { vec![0] } else { vec![] },
        }),
        sound_emitters: Some(McseChunk::default()),
        alpha: Some(McalChunk::new(alpha)),
        materials: None,
        doodad_refs: None,
        wmo_refs: None,
        shadow: None,
        vertex_colors: None,
        vertex_lighting: None,
        liquid: None,
        doodad_disable: None,
        blend_batches: None,
        extra_subchunks: vec![],
        subchunk_order: vec![],
    }
}

/// Changes two things the library writes differently from Blizzard's files.
/// Neither moves any data.
///
/// - Asset paths get backslashes. The library only accepts forward slashes.
/// - Each alpha chunk (MCAL) declares its real size. The library writes 0 for
///   WotLK and leaves the size to the chunk header.
fn match_stock_files(adt: &mut [u8]) {
    let u32_at = |d: &[u8], at: usize| u32::from_le_bytes(d[at..at + 4].try_into().unwrap());
    let mut at = 0;
    while at + 8 <= adt.len() {
        let end = at + 8 + u32_at(adt, at + 4) as usize;
        // Chunk names are stored reversed.
        match &adt[at..at + 4] {
            b"XETM" | b"XDMM" | b"OMWM" => {
                for b in &mut adt[at + 8..end] {
                    if *b == b'/' {
                        *b = b'\\';
                    }
                }
            }
            b"KNCM" => {
                let header = at + 8;
                let alpha = at + u32_at(adt, header + 0x24) as usize;
                // The header's size includes the 8-byte chunk header.
                let size = u32_at(adt, header + 0x28) - 8;
                adt[alpha + 4..alpha + 8].copy_from_slice(&size.to_le_bytes());
            }
            _ => {}
        }
        at = end;
    }
}
