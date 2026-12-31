//! Writes the ADT, the file with one tile's ground, textures and objects.

use crate::{
    grass::Grass,
    ground::{Ground, corner, vertex},
    model::Placed,
    project::Copy,
    spec::{CHUNK, Liquid, MapSpec, TILE, Tile},
    terrain::Terrain,
    water::{ChunkWater, SIDE},
};
use anyhow::Result;
use wow_adt::{
    AdtVersion,
    builder::AdtBuilder,
    chunks::{
        DoodadPlacement, WmoPlacement,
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
        mh2o::{
            DepthOnlyVertex, HeightDepthVertex, HeightUvVertex, Mh2oAttributes, Mh2oChunk,
            Mh2oEntry, Mh2oInstance, UvMapEntry, VertexDataArray,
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

/// Units of depth per yard, in the byte that makes water darker. Measured on
/// Blizzard's maps, like the other numbers for water.
const OCEAN_DEPTH: f64 = 1.722;
const WATER_DEPTH: f64 = 8.971;
/// Players can fish where water is this deep at all four corners of a square.
const FISHABLE: f64 = 1.0;
/// How far lava's texture moves on per square. Repeats every tile exactly.
const LAVA_STEP: f64 = 128.0 / 3.0;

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
    /// Cells where nothing grows: a byte per row, a bit per cell from the west.
    bare: [u8; GRASS_CELLS],
    dropped: Vec<&'a str>,
}

pub fn build(
    spec: &MapSpec,
    ground: &Ground,
    objects: &[Placed],
    copies: &[Copy],
    grass: &Grass,
    tile: Tile,
) -> Result<Adt> {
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
        .map(|i| Layers {
            bare: bare(ground, chunk_corner(tile, i)),
            ..paint(&areas[i], chunk_corner(tile, i))
        })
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
    let [north, west] = corner(tile);
    let (buildings, here): (Vec<&Placed>, Vec<&Placed>) = objects
        .iter()
        .filter(|o| !o.is_in_copy())
        .filter(|o| o.touches([north - TILE, west - TILE], [north, west]))
        .partition(|o| o.building.is_some());
    let models = paths(&here);
    let copy_of = |o: &Placed| copies.iter().find(|c| c.id == o.id);
    let mut building_files: Vec<&str> = vec![];
    for o in &buildings {
        let file = copy_of(o).map_or(o.path, |c| &c.path);
        if !building_files.contains(&file) {
            building_files.push(file);
        }
    }

    let mut adt = AdtBuilder::new()
        .with_version(AdtVersion::WotLK)
        .add_textures(textures.iter().copied());
    for model in &models {
        adt = adt.add_model(*model);
    }
    for file in &building_files {
        adt = adt.add_wmo(*file);
    }
    for (i, (area, layers)) in areas.iter().zip(&layers).enumerate() {
        let [north, west] = chunk_corner(tile, i);
        let listed = |all: &[&Placed]| -> Vec<u32> {
            let touches = |o: &Placed| o.touches([north - CHUNK, west - CHUNK], [north, west]);
            let all = (0u32..).zip(all);
            all.filter(|(_, o)| touches(o)).map(|(n, _)| n).collect()
        };
        let refs = [listed(&here), listed(&buildings)];
        let ids = [spec.base_texture.as_str()]
            .iter()
            .chain(&layers.textures)
            .map(|t| {
                let id = textures.iter().position(|u| u == t).expect("listed above");
                (id as u32, grass.effect(t))
            })
            .collect();
        let mut chunk = chunk(area, tile, i, spec.area_id, ids, layers, refs);
        chunk.header.holes_low_res = ground.holes(tile, i);
        adt = adt.add_mcnk_chunk(chunk);
    }
    let middle = 32.0 * TILE;
    for o in &here {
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
    for o in &buildings {
        let [lo, hi] = o.extent();
        let copy = copy_of(o);
        let path = copy.map_or(o.path, |c| &c.path);
        let file = building_files.iter().position(|f| *f == path);
        // East, up and south, as for models.
        let place = |x: f64, y: f64, z: f64| [middle - y, z, middle - x].map(|v| v as f32);
        adt = adt.add_wmo_placement(WmoPlacement {
            name_id: file.expect("listed above") as u32,
            unique_id: o.unique,
            position: place(o.at[0], o.at[1], o.at[2]),
            rotation: [
                o.lean[0] as f32,
                (o.facing + 180.0).rem_euclid(360.0) as f32,
                o.lean[1] as f32,
            ],
            extents_min: place(hi[0], hi[1], lo[2]),
            extents_max: place(lo[0], lo[1], hi[2]),
            flags: 0,
            doodad_set: copy.map_or(o.building.unwrap_or(0), |c| c.set),
            name_set: 0,
            // Blizzard's files always have 0: buildings can't be scaled.
            scale: 0,
        });
    }
    let water: Vec<Option<ChunkWater>> = (0..256).map(|i| ground.water.chunk(tile, i)).collect();
    if water.iter().any(Option::is_some) {
        let entries = water
            .iter()
            .enumerate()
            .map(|(i, w)| {
                w.as_ref()
                    .map_or_else(Mh2oEntry::default, |w| fill(w, ground, tile, i))
            })
            .collect();
        adt = adt.add_water_data(Mh2oChunk { entries });
    }
    let mut bytes = adt.build()?.to_bytes()?;
    match_stock_files(&mut bytes);
    Ok(Adt { bytes, dropped })
}

fn chunk_corner(tile: Tile, index: usize) -> [f64; 2] {
    vertex(tile, index / 16 * 16, index % 16 * 16)
}

/// The files of some objects, each once.
fn paths<'a>(objects: &[&Placed<'a>]) -> Vec<&'a str> {
    let mut out = vec![];
    for o in objects {
        if !out.contains(&o.path) {
            out.push(o.path);
        }
    }
    out
}

/// Writes a chunk's water the way Blizzard's files have it: the smallest
/// rectangle that holds all wet squares, and which of those are wet.
fn fill(water: &ChunkWater, ground: &Ground, tile: Tile, index: usize) -> Mh2oEntry {
    const CORNERS: usize = SIDE + 1;
    let wet = || (0..SIDE * SIDE).filter(|i| water.wet[*i]);
    let range = |of: fn(usize) -> usize| {
        let (lo, hi) = wet().fold((SIDE, 0), |(lo, hi), i| (lo.min(of(i)), hi.max(of(i))));
        (lo, hi + 1 - lo)
    };
    let ((top, height), (left, width)) = (range(|i| i / SIDE), range(|i| i % SIDE));
    let known = water.levels.iter().copied().filter(|l| !l.is_nan());
    let lowest = known.clone().fold(f64::INFINITY, f64::min);
    let highest = known.fold(f64::NEG_INFINITY, f64::max);

    // Corners that no wet square touches are never drawn, but need some height.
    let level = |i: usize| {
        if water.levels[i].is_nan() {
            lowest
        } else {
            water.levels[i]
        }
    };
    let depth = |i: usize| level(i) - ground.corner(tile, index, i / CORNERS, i % CORNERS);
    let shade = |i: usize, per_yard: f64| (depth(i) * per_yard).round().clamp(0.0, 255.0) as u8;
    let vertices = match water.liquid {
        Liquid::Ocean => VertexDataArray::DepthOnly(Box::new(std::array::from_fn(|i| {
            let depth = shade(i, OCEAN_DEPTH);
            Some(DepthOnlyVertex { depth })
        }))),
        Liquid::Water => VertexDataArray::HeightDepth(Box::new(std::array::from_fn(|i| {
            let (height, depth) = (level(i) as f32, shade(i, WATER_DEPTH));
            Some(HeightDepthVertex { height, depth })
        }))),
        Liquid::Lava => VertexDataArray::HeightUv(Box::new(std::array::from_fn(|i| {
            let along = |chunk: usize, corner: usize| {
                ((chunk * SIDE + corner) as f64 * LAVA_STEP).round() as u16
            };
            let (u, v) = (
                along(index % 16, i % CORNERS),
                along(index / 16, i / CORNERS),
            );
            let height = level(i) as f32;
            Some(HeightUvVertex {
                height,
                uv: UvMapEntry { u, v },
            })
        }))),
    };
    let (liquid_type, format) = match water.liquid {
        Liquid::Water => (5, 0),
        Liquid::Ocean => (2, 2),
        Liquid::Lava => (7, 1),
    };
    let bitmap = (0..width * height)
        .filter(|i| water.wet[(top + i / width) * SIDE + left + i % width])
        .fold(0u64, |bits, i| bits | 1 << i);
    let fishable = wet()
        .filter(|i| {
            let first = i / SIDE * CORNERS + i % SIDE;
            let corners = [first, first + 1, first + CORNERS, first + CORNERS + 1];
            match water.liquid {
                Liquid::Water => corners.iter().all(|c| depth(*c) >= FISHABLE),
                Liquid::Ocean => true,
                Liquid::Lava => false,
            }
        })
        .fold(0u64, |bits, i| bits | 1 << i);
    Mh2oEntry {
        instances: vec![Mh2oInstance {
            liquid_type,
            liquid_object_or_lvf: format,
            min_height_level: lowest as f32,
            max_height_level: highest as f32,
            x_offset: left as u8,
            y_offset: top as u8,
            width: width as u8,
            height: height as u8,
            // The library fills in where things are.
            offset_exists_bitmap: 0,
            offset_vertex_data: 0,
        }],
        vertex_data: vec![Some(vertices)],
        exists_bitmaps: vec![(bitmap.count_ones() as usize != width * height).then_some(bitmap)],
        // Leaving this out would make the whole chunk deep sea, where
        // swimmers tire and drown.
        attributes: Some(Mh2oAttributes { fishable, deep: 0 }),
        ..Default::default()
    }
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
        bare: [0; GRASS_CELLS],
        dropped,
    }
}

/// The cells of a chunk whose grass would show inside a building.
fn bare(ground: &Ground, [north, west]: [f64; 2]) -> [u8; GRASS_CELLS] {
    let middle = |i: usize| (i as f64 + 0.5) * CHUNK / GRASS_CELLS as f64;
    std::array::from_fn(|row| {
        let floored = |col: &usize| ground.is_floored(north - middle(row), west - middle(*col));
        (0..GRASS_CELLS).filter(floored).map(|col| 1 << col).sum()
    })
}

/// `textures` are the texture and ground effect of each layer, base first, and
/// `refs` the models and the buildings that reach into the chunk.
fn chunk(
    area: &Terrain,
    tile: Tile,
    index: usize,
    area_id: u32,
    textures: Vec<(u32, u32)>,
    painted: &Layers,
    refs: [Vec<u32>; 2],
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
            n_doodad_refs: refs[0].len() as u32,
            multipurpose_field: McnkHeader::multipurpose_from_offsets(0, 0),
            ofs_layer: 0,
            ofs_refs: 0,
            ofs_alpha: 0,
            size_alpha: 0,
            ofs_shadow: 0,
            size_shadow: 0,
            area_id,
            n_map_obj_refs: refs[1].len() as u32,
            holes_low_res: 0,
            unknown_but_used: 0,
            pred_tex: painted.grass,
            no_effect_doodad: painted.bare,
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
        refs: Some(McrfChunk {
            references: refs.concat(),
        }),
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
