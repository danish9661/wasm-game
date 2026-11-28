//! Terrain heightfield for the 3D vertical slice.
//!
//! Reads the *same* procedural world state the 2.5D path uses (`WorldGen`,
//! `ChunkCache`, `TileEdits`) and emits a flat-shaded XZ grid with per-biome
//! vertex colours plus short side skirts where a tile sits above a neighbour.
//! Output uses `model::MODEL_VERTEX_FLOATS` (pos/normal/colour) so it can be
//! uploaded through `model::upload_geometry()` and drawn by `pipeline3d`.
//!
//! Biome colour is sampled on the *grid corners* rather than per tile: every
//! tile face reads the four shared corner colours, so neighbouring faces agree
//! along their common edge and biome boundaries become soft gradients instead
//! of a hard checkerboard. This is the 3D counterpart of `render.rs`'s
//! `push_quad_blended`. A tiny deterministic amount of height shading, cliff
//! tinting and ground speckle is baked into the same vertex stream — no extra
//! meshes or draw calls.

use crate::model::ParsedGeometry;
use game::render::tile_height_at;
use game::world::{edited_tile, ChunkCache, TileEdits, TileKind, WorldGen};

/// World units of vertical relief per terrain height level. `1 tile = 1 unit`
/// in XZ; keeping hills modest keeps props readable at the isometric angle.
pub const HEIGHT_SCALE: f32 = 0.22;

fn height_at(world: &WorldGen, chunks: &mut ChunkCache, tx: i32, ty: i32) -> f32 {
    tile_height_at(world, chunks, tx, ty) as f32 * HEIGHT_SCALE
}

fn is_water(kind: TileKind) -> bool {
    matches!(
        kind,
        TileKind::DeepWater | TileKind::Water | TileKind::ShallowWater
    )
}

/// Stable 0..1 pseudo-random value for a tile (or grid corner) plus a salt.
fn hash01(tx: i32, ty: i32, salt: u32) -> f32 {
    let h = (tx.wrapping_mul(73856093) as u32)
        ^ (ty.wrapping_mul(19349663) as u32)
        ^ salt.wrapping_mul(83492791);
    (h % 65536) as f32 / 65535.0
}

/// A tile's own colour: palette base with a *very* small deterministic
/// lightness wobble, plus the depth tint the 2.5D renderer uses for water.
fn tile_sample(
    world: &WorldGen,
    chunks: &mut ChunkCache,
    edits: &TileEdits,
    tx: i32,
    ty: i32,
) -> (TileKind, [f32; 3]) {
    let kind = edited_tile(edits, world, chunks, tx, ty);
    let base = kind.color();
    // +/-1.5% instead of the old +/-6%: enough to break up a flat wash without
    // turning every tile into a visibly different square.
    let v = 0.985 + hash01(tx, ty, 1) * 0.03;
    let mut col = [base[0] * v, base[1] * v, base[2] * v];
    if is_water(kind) {
        // Deeper basins read darker and a touch more teal, like the 2.5D path.
        let depth = tile_height_at(world, chunks, tx, ty);
        let f = match depth {
            -2 => 0.72,
            -1 => 0.86,
            _ => 1.0,
        };
        for c in &mut col {
            *c *= f;
        }
        col[0] *= 0.94;
        col[2] = (col[2] * 1.03).min(1.0);
    }
    (kind, col)
}

/// Colour shared by the four tiles meeting at integer corner `(vx, vz)`.
///
/// Averaging the neighbours turns sharp biome seams into gradients: both tiles
/// on either side of an edge use this same value at their shared corner, so no
/// seam or hard square remains. Height at the corner also feeds a gentle
/// "higher ground catches more light" term, and water/land corners get a small
/// pale shoreline lift.
fn corner_colour(
    world: &WorldGen,
    chunks: &mut ChunkCache,
    edits: &TileEdits,
    vx: i32,
    vz: i32,
) -> [f32; 3] {
    let mut sum = [0.0f32; 3];
    let mut wsum = 0.0f32;
    let mut hsum = 0.0f32;
    let mut hmin = f32::MAX;
    let mut hmax = f32::MIN;
    let mut water = 0.0f32;
    let mut land = 0.0f32;
    // Blur over a 4x4 tile window instead of only the four tiles that touch the
    // corner. The touching tiles still carry most of the weight, but the outer
    // ring softens the residual alternating bands that interleaved biomes left
    // with a plain 2x2 average. Both faces sharing this corner read the exact
    // same value, so seams stay continuous.
    for dz in -2..=1 {
        for dx in -2..=1 {
            let touching = (-1..=0).contains(&dx) && (-1..=0).contains(&dz);
            let w = if touching { 3.0 } else { 1.0 };
            let (kind, tile_col) = tile_sample(world, chunks, edits, vx + dx, vz + dz);
            for i in 0..3 {
                sum[i] += tile_col[i] * w;
            }
            wsum += w;
            let h = height_at(world, chunks, vx + dx, vz + dz);
            hsum += h * w;
            hmin = hmin.min(h);
            hmax = hmax.max(h);
            if is_water(kind) {
                water += w;
            } else {
                land += w;
            }
        }
    }
    // Defensive fallback: a corner must never inherit an uninitialised /
    // zeroed palette entry (that would show up as a black tile). No palette
    // colour is actually near-black, so this only fires on corrupt data.
    if wsum <= 0.0 || sum.iter().any(|c| !c.is_finite()) || sum.iter().all(|c| *c < 0.005) {
        return tile_sample(world, chunks, edits, vx, vz).1;
    }
    let mut col = [sum[0] / wsum, sum[1] / wsum, sum[2] / wsum];
    let h_avg = hsum / wsum;
    // Relief lighting: hilltops lift, hollows settle. Rough corners lose a
    // little light, suggesting crevices without dark, per-tile squares.
    let light = 1.0 + h_avg.clamp(-0.5, 3.6) * 0.018 - (hmax - hmin) * 0.012;
    // World-corner mottling (not tile jitter) keeps adjacent faces consistent.
    let mottle = 0.985 + hash01(vx, vz, 7) * 0.03;
    for c in &mut col {
        *c = (*c * light * mottle).clamp(0.0, 1.0);
    }
    if water > 0.0 && land > 0.0 {
        // Foam-ish pale crest at shoreline corners.
        for c in &mut col {
            *c = (*c + (1.0 - *c) * 0.10).clamp(0.0, 1.0);
        }
    }
    col
}

/// Emit one or two tiny deterministic ground details (grass blades or dirt /
/// grain speckles) just above a tile's top face. They share the terrain mesh
/// and use palette-derived colours, so the cost is a handful of triangles.
fn push_details(
    vertices: &mut Vec<f32>,
    indices: &mut Vec<u32>,
    tx: i32,
    ty: i32,
    h: f32,
    kind: TileKind,
) {
    if is_water(kind) {
        return;
    }
    let (accent, count, blades) = match kind {
        TileKind::Grass | TileKind::Forest | TileKind::Jungle | TileKind::Swamp => {
            let g = TileKind::Forest.color();
            ([g[0] * 0.72, g[1] * 0.78, g[2] * 0.68], 2, true)
        }
        TileKind::Sand | TileKind::Desert => {
            let s = TileKind::Sand.color();
            ([s[0] * 0.72, s[1] * 0.70, s[2] * 0.62], 1, false)
        }
        TileKind::Snow | TileKind::Tundra => {
            let s = TileKind::Snow.color();
            ([s[0] * 0.80, s[1] * 0.82, s[2] * 0.84], 1, false)
        }
        TileKind::Stone | TileKind::Volcanic => ([0.42, 0.26, 0.18], 1, false),
        TileKind::Dug | TileKind::Built => {
            let d = TileKind::Dug.color();
            ([d[0] * 1.10, d[1] * 1.10, d[2] * 1.10], 1, false)
        }
        _ => return,
    };

    for i in 0..count {
        let rx = hash01(tx, ty, 11 + i * 3);
        let rz = hash01(tx, ty, 12 + i * 3);
        let rs = hash01(tx, ty, 13 + i * 3);
        let x = tx as f32 + 0.16 + rx * 0.68;
        let z = ty as f32 + 0.16 + rz * 0.68;
        let s = 0.045 + rs * 0.035;
        let base = (vertices.len() / crate::model::MODEL_VERTEX_FLOATS) as u32;
        if blades {
            // A slanted grass blade: two grounded corners and a lighter tip.
            let tip = [
                (accent[0] * 1.24).min(1.0),
                (accent[1] * 1.24).min(1.0),
                (accent[2] * 1.20).min(1.0),
            ];
            for (px, py, pz, col) in [
                (x - s, h + 0.012, z, accent),
                (x + s, h + 0.012, z, accent),
                (
                    x + (rx - 0.5) * 0.07,
                    h + 0.05 + rs * 0.07,
                    z + (rz - 0.5) * 0.07,
                    tip,
                ),
            ] {
                vertices.extend_from_slice(&[
                    px, py, pz, // position
                    0.0, 1.0, 0.0, // up normal (flat-shaded low-poly)
                    col[0], col[1], col[2], // palette-derived accent
                ]);
            }
            indices.extend_from_slice(&[base, base + 1, base + 2]);
        } else {
            // A flat speckle a hair above the surface.
            for (px, pz) in [
                (x - s, z - s * 0.5),
                (x + s, z - s * 0.4),
                (x + s * 0.2, z + s * 0.9),
            ] {
                vertices.extend_from_slice(&[
                    px, h + 0.012, pz, // position
                    0.0, 1.0, 0.0, // up normal
                    accent[0], accent[1], accent[2],
                ]);
            }
            indices.extend_from_slice(&[base, base + 1, base + 2]);
        }
    }
}

/// Build a square heightfield centred on `(cx, cy)` in tile coordinates.
/// `radius` is the half-extent in tiles (e.g. 14 -> a 29x29 patch).
pub fn build_terrain(
    world: &WorldGen,
    chunks: &mut ChunkCache,
    edits: &TileEdits,
    (cx, cy): (i32, i32),
    radius: i32,
) -> ParsedGeometry {
    let mut vertices: Vec<f32> = Vec::new();
    let mut indices: Vec<u32> = Vec::new();
    let mut base_colours: Vec<[f32; 3]> = Vec::new();
    let r = radius.max(1);

    // One colour per integer grid corner, sampled once and reused by every
    // tile that touches it. This is what makes biome edges continuous.
    let cn = 2 * r + 2;
    let x0 = cx - r;
    let z0 = cy - r;
    let mut corners: Vec<[f32; 3]> = Vec::with_capacity((cn * cn) as usize);
    for vz in z0..=z0 + cn as i32 - 1 {
        for vx in x0..=x0 + cn as i32 - 1 {
            corners.push(corner_colour(world, chunks, edits, vx, vz));
        }
    }
    let corner = |vx: i32, vz: i32| corners[((vz - z0) * cn as i32 + (vx - x0)) as usize];

    for ty in cy - r..=cy + r {
        for tx in cx - r..=cx + r {
            let (kind, own_colour) = tile_sample(world, chunks, edits, tx, ty);
            base_colours.push(own_colour);
            let h = height_at(world, chunks, tx, ty);

            // Shared corner colours: (tx,ty), (tx+1,ty), (tx+1,ty+1), (tx,ty+1).
            let c00 = corner(tx, ty);
            let c10 = corner(tx + 1, ty);
            let c11 = corner(tx + 1, ty + 1);
            let c01 = corner(tx, ty + 1);

            // Flat top face. Y-up: tile (tx, ty) spans [tx, tx+1] x [ty, ty+1].
            let base_index = (vertices.len() / crate::model::MODEL_VERTEX_FLOATS) as u32;
            for ((x, z), col) in [
                ((tx as f32, ty as f32), c00),
                ((tx as f32 + 1.0, ty as f32), c10),
                ((tx as f32 + 1.0, ty as f32 + 1.0), c11),
                ((tx as f32, ty as f32 + 1.0), c01),
            ] {
                vertices.extend_from_slice(&[
                    x, h, z, // position
                    0.0, 1.0, 0.0, // up normal
                    col[0], col[1], col[2], // blended biome colour
                ]);
            }
            indices.extend_from_slice(&[
                base_index,
                base_index + 1,
                base_index + 2,
                base_index,
                base_index + 2,
                base_index + 3,
            ]);

            // Front-facing skirts so a raised tile reads as solid ground, not
            // a floating card. Only emit where the neighbour is lower. The top
            // edge reuses the face's corner colours; the bottom edge sinks into
            // shade, deeper drops tinting a little more.
            let h_east = height_at(world, chunks, tx + 1, ty);
            if h > h_east + 0.001 {
                let drop = ((h - h_east) / HEIGHT_SCALE).min(6.0);
                let top_shade = 0.94 - drop * 0.012;
                let bot_shade = top_shade * 0.70;
                let s = (vertices.len() / crate::model::MODEL_VERTEX_FLOATS) as u32;
                for (x, z, y, col, k) in [
                    (tx as f32 + 1.0, ty as f32, h, c10, top_shade),
                    (tx as f32 + 1.0, ty as f32 + 1.0, h, c11, top_shade),
                    (tx as f32 + 1.0, ty as f32 + 1.0, h_east, c11, bot_shade),
                    (tx as f32 + 1.0, ty as f32, h_east, c10, bot_shade),
                ] {
                    vertices.extend_from_slice(&[
                        x, y, z, // position
                        1.0, 0.0, 0.0, // east normal
                        (col[0] * k).clamp(0.0, 1.0),
                        (col[1] * k).clamp(0.0, 1.0),
                        (col[2] * k).clamp(0.0, 1.0),
                    ]);
                }
                indices.extend_from_slice(&[s, s + 1, s + 2, s, s + 2, s + 3]);
            }
            let h_south = height_at(world, chunks, tx, ty + 1);
            if h > h_south + 0.001 {
                let drop = ((h - h_south) / HEIGHT_SCALE).min(6.0);
                let top_shade = 0.94 - drop * 0.012;
                let bot_shade = top_shade * 0.70;
                let s = (vertices.len() / crate::model::MODEL_VERTEX_FLOATS) as u32;
                for (x, z, y, col, k) in [
                    (tx as f32, ty as f32 + 1.0, h, c01, top_shade),
                    (tx as f32 + 1.0, ty as f32 + 1.0, h, c11, top_shade),
                    (tx as f32 + 1.0, ty as f32 + 1.0, h_south, c11, bot_shade),
                    (tx as f32, ty as f32 + 1.0, h_south, c01, bot_shade),
                ] {
                    vertices.extend_from_slice(&[
                        x, y, z, // position
                        0.0, 0.0, 1.0, // south normal
                        (col[0] * k).clamp(0.0, 1.0),
                        (col[1] * k).clamp(0.0, 1.0),
                        (col[2] * k).clamp(0.0, 1.0),
                    ]);
                }
                indices.extend_from_slice(&[s, s + 1, s + 2, s, s + 2, s + 3]);
            }

            // A few cheap ground details; water stays clean and readable.
            push_details(&mut vertices, &mut indices, tx, ty, h, kind);
        }
    }

    ParsedGeometry {
        name: "terrain".to_string(),
        vertices,
        indices,
        base_colours,
    }
}
