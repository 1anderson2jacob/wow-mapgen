//! Writes the ADT, the file with one tile's ground, textures and objects.

use crate::{
    grass::Grass,
    ground::{corner, vertex},
    model::Placed,
    spec::{CHUNK, MapSpec, TILE, Tile},
    terrain::Terrain,
};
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

/// The alpha map uses all 64 rows and columns. Without this flag the client
/// overwrites the last row and column with copies of the ones before them.
const FULL_ALPHA_MAP: u32 = 0x8000;
/// Texels along one side of a chunk's alpha map.
const TEXELS: usize = 64;
/// Cells along one side of a chunk. Each grows the grass of one texture.
const GRASS_CELLS: usize = 8;
/// Bytes per layer, at 4 bits per texel.
const ALPHA_SIZE: usize = TEXELS * TEXELS / 2;
/// Textures a chunk can hold on top of its base texture.
const MAX_LAYERS: usize = 3;
/// Shares below this round to nothing in 4 bits.
const VISIBLE: f64 = 0.5 / 15.0;

pub struct Adt {
    pub bytes: Vec<u8>,
    /// Textures left out because a chunk had too many, with the number of
    /// chunks each is missing from.
    pub dropped: Vec<(String, usize)>,
}

/// One chunk's textures above the base, and their packed alpha maps.
struct Layers<'a> {
    textures: Vec<&'a str>,
    alpha: Vec<u8>,
    /// The layer that shows most in each grass cell, two bits per cell.
    grass: [u8; 2 * GRASS_CELLS],
    dropped: Vec<&'a str>,
}

pub fn build(spec: &MapSpec, objects: &[Placed], grass: &Grass, tile: Tile) -> Result<Adt> {
    let whole = Terrain::new(spec);
    let areas: Vec<Terrain> = (0..256)
        .map(|i| {
            // Middle of the chunk. The radius reaches its corners plus the
            // extra yard that slopes are measured over.
            let [x, y] = vertex(tile, i / 16 * 16 + 8, i % 16 * 16 + 8);
            whole.near(x, y, CHUNK * 0.75 + 1.0)
        })
        .collect();
    let layers: Vec<Layers> = (0..256)
        .map(|i| paint(&areas[i], chunk_corner(tile, i)))
        .collect();

    let mut textures = vec![spec.base_texture.as_str()];
    let mut dropped: Vec<(String, usize)> = vec![];
    for layer in &layers {
        for texture in &layer.textures {
            if !textures.contains(texture) {
                textures.push(texture);
            }
        }
        for texture in &layer.dropped {
            match dropped.iter_mut().find(|(t, _)| t == texture) {
                Some((_, count)) => *count += 1,
                None => dropped.push((texture.to_string(), 1)),
            }
        }
    }

    // A tile lists every object that reaches into it, also from outside.
    let here: Vec<(&Placed, [[f64; 2]; 2])> = objects
        .iter()
        .map(|o| (o, reach(o, tile)))
        .filter(|(_, [lo, hi])| hi.iter().all(|v| *v >= 0.0) && lo.iter().all(|v| *v < 16.0))
        .collect();
    let mut models: Vec<&str> = vec![];
    for (o, _) in &here {
        if !models.contains(&o.path) {
            models.push(o.path);
        }
    }

    let mut adt = AdtBuilder::new()
        .with_version(AdtVersion::WotLK)
        .add_textures(textures.iter().copied());
    for model in &models {
        adt = adt.add_model(*model);
    }
    for (i, (area, layers)) in areas.iter().zip(&layers).enumerate() {
        let (row, col) = ((i / 16) as f64, (i % 16) as f64);
        let touches = |[lo, hi]: &[[f64; 2]; 2]| {
            lo[0].floor() <= row && row <= hi[0] && lo[1].floor() <= col && col <= hi[1]
        };
        let refs = (0u32..)
            .zip(&here)
            .filter(|(_, (_, reach))| touches(reach))
            .map(|(n, _)| n)
            .collect();
        let ids = [spec.base_texture.as_str()]
            .iter()
            .chain(&layers.textures)
            .map(|t| {
                let id = textures.iter().position(|u| u == t).expect("listed above");
                (id as u32, grass.effect(t))
            })
            .collect();
        adt = adt.add_mcnk_chunk(chunk(area, tile, i, spec.area_id, ids, layers, refs));
    }
    for (o, _) in &here {
        let middle = 32.0 * TILE;
        adt = adt.add_doodad_placement(DoodadPlacement {
            name_id: models
                .iter()
                .position(|m| *m == o.path)
                .expect("listed above") as u32,
            unique_id: o.unique,
            // East, up and south of the world's north-west corner.
            position: [
                (middle - o.at[1]) as f32,
                o.at[2] as f32,
                (middle - o.at[0]) as f32,
            ],
            // The file counts from south, the spec from north.
            rotation: [0.0, (o.facing + 180.0).rem_euclid(360.0) as f32, 0.0],
            scale: (o.scale * 1024.0).round() as u16,
            flags: 0,
        });
    }
    let mut bytes = adt.build()?.to_bytes()?;
    match_stock_files(&mut bytes);
    Ok(Adt { bytes, dropped })
}

fn chunk_corner(tile: Tile, index: usize) -> [f64; 2] {
    vertex(tile, index / 16 * 16, index % 16 * 16)
}

/// Lowest and highest `[south, east]` an object covers, in chunks from the
/// tile's north-west corner.
fn reach(object: &Placed, tile: Tile) -> [[f64; 2]; 2] {
    let [north, west] = corner(tile);
    let [lo, hi] = object.footprint();
    [
        [(north - hi[0]) / CHUNK, (west - hi[1]) / CHUNK],
        [(north - lo[0]) / CHUNK, (west - lo[1]) / CHUNK],
    ]
}

/// Works out a chunk's texture layers. The client draws each layer over the
/// ones below, so a layer's alpha is its share of what is left at its level.
fn paint<'a>(area: &Terrain<'a>, [north, west]: [f64; 2]) -> Layers<'a> {
    let mut shares: Vec<(&str, Vec<f64>)> = vec![];
    let mut here = vec![];
    for i in 0..TEXELS * TEXELS {
        let step = CHUNK / TEXELS as f64;
        let x = north - (i / TEXELS) as f64 * step;
        let y = west - (i % TEXELS) as f64 * step;
        // The base is whatever the others leave uncovered.
        area.textures_into(x, y, &mut here);
        for &(texture, share) in here.iter().skip(1) {
            let at = shares.iter().position(|(t, _)| *t == texture);
            let at = at.unwrap_or_else(|| {
                shares.push((texture, vec![0.0; TEXELS * TEXELS]));
                shares.len() - 1
            });
            shares[at].1[i] = share;
        }
    }
    shares.retain(|(_, s)| s.iter().any(|v| *v >= VISIBLE));

    // Too many: the ones covering least go, and the base shows in their place.
    let mut dropped = vec![];
    while shares.len() > MAX_LAYERS {
        let total = |s: &[f64]| s.iter().sum::<f64>();
        let least = (0..shares.len())
            .min_by(|a, b| total(&shares[*a].1).total_cmp(&total(&shares[*b].1)))
            .expect("not empty");
        dropped.push(shares.remove(least).0);
    }

    let mut grass = [0u8; 2 * GRASS_CELLS];
    for cell in 0..GRASS_CELLS * GRASS_CELLS {
        let (row, col) = (cell / GRASS_CELLS, cell % GRASS_CELLS);
        let size = TEXELS / GRASS_CELLS;
        let texels = (0..size * size)
            .map(|i| (row * size + i / size) * TEXELS + col * size + i % size)
            .collect::<Vec<_>>();
        let cover = |s: &[f64]| texels.iter().map(|t| s[*t]).sum::<f64>();
        let mut most = (0, texels.len() as f64);
        for (_, share) in &shares {
            most.1 -= cover(share);
        }
        for (layer, (_, share)) in shares.iter().enumerate() {
            if cover(share) > most.1 {
                most = (layer + 1, cover(share));
            }
        }
        grass[row * 2 + col / 4] |= (most.0 as u8) << (2 * (col % 4));
    }

    let mut alpha = vec![0u8; shares.len() * ALPHA_SIZE];
    for i in 0..TEXELS * TEXELS {
        let mut left = 1.0;
        for (layer, (_, share)) in shares.iter().enumerate().rev() {
            let cover = if left > 1e-6 {
                (share[i] / left).min(1.0)
            } else {
                0.0
            };
            left -= share[i];
            // Low nibble first.
            alpha[layer * ALPHA_SIZE + i / 2] |= ((cover * 15.0).round() as u8) << (4 * (i % 2));
        }
    }
    Layers {
        textures: shares.into_iter().map(|(t, _)| t).collect(),
        alpha,
        grass,
        dropped,
    }
}

/// `textures` are the texture and ground effect of each layer, base first.
fn chunk(
    area: &Terrain,
    tile: Tile,
    index: usize,
    area_id: u32,
    textures: Vec<(u32, u32)>,
    painted: &Layers,
    refs: Vec<u32>,
) -> McnkChunk {
    let (row, col) = (index / 16, index % 16);
    let [north, west] = chunk_corner(tile, index);
    let base = area.height(north, west);

    // 17 rows alternating 9 outer and 8 inner vertices.
    let mut heights = Vec::with_capacity(145);
    let mut normals = Vec::with_capacity(145);
    for r in 0..17 {
        let inner = r % 2;
        for c in 0..9 - inner {
            let [x, y] = vertex(tile, row * 16 + r, col * 16 + 2 * c + inner);
            heights.push((area.height(x, y) - base) as f32);
            let (dn, dw) = area.gradient(x, y);
            let len = (dn * dn + dw * dw + 1.0).sqrt();
            // The file wants (north, west, up). The library writes its second
            // argument last, so up goes in the middle here.
            normals.push(VertexNormal::from_normalized(
                [-dn / len, 1.0 / len, -dw / len].map(|v| v as f32),
            ));
        }
    }

    let layers: Vec<MclyLayer> = textures
        .iter()
        .enumerate()
        .map(|(i, (texture_id, effect_id))| MclyLayer {
            texture_id: *texture_id,
            // Every layer but the base has an alpha map.
            flags: MclyFlags {
                value: if i > 0 { 0x100 } else { 0 },
            },
            offset_in_mcal: (i.saturating_sub(1) * ALPHA_SIZE) as u32,
            effect_id: *effect_id,
        })
        .collect();

    McnkChunk {
        header: McnkHeader {
            flags: McnkFlags {
                value: FULL_ALPHA_MAP,
            },
            index_x: col as u32,
            index_y: row as u32,
            n_layers: layers.len() as u32,
            n_doodad_refs: refs.len() as u32,
            multipurpose_field: McnkHeader::multipurpose_from_offsets(0, 0),
            ofs_layer: 0,
            ofs_refs: 0,
            ofs_alpha: 0,
            size_alpha: 0,
            ofs_shadow: 0,
            size_shadow: 0,
            area_id,
            n_map_obj_refs: 0,
            holes_low_res: 0,
            unknown_but_used: 0,
            pred_tex: painted.grass,
            no_effect_doodad: [0; 8],
            ofs_snd_emitters: 0,
            n_snd_emitters: 0,
            ofs_liquid: 0,
            size_liquid: 0,
            position: [north as f32, west as f32, base as f32],
            ofs_mccv: 0,
            ofs_mclv: 0,
            unused: 0,
        },
        heights: Some(McvtChunk { heights }),
        normals: Some(McnrChunk {
            normals,
            ..Default::default()
        }),
        layers: Some(MclyChunk { layers }),
        // Blizzard writes MCRF and MCSE in every chunk, even when empty.
        refs: Some(McrfChunk { references: refs }),
        sound_emitters: Some(McseChunk::default()),
        alpha: Some(McalChunk::new(painted.alpha.clone())),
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
