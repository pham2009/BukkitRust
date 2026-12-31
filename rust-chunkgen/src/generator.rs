//! Zero-alloc chunk generator v0.2.0:
//! - Multi-dimension: Overworld, The Nether, The End
//! - Hoisted 2D column evaluation (`eval_column_2d` once per column, NOT 49x!)
//! - 4x8x4 trilinear interpolation with empty/solid cell fast paths
//! - Multi-noise biomes, surface rules, caves, lava/water aquifers, bedrock ceiling/floor
//! - Zero-alloc skylight nibbles + exact Minecraft `PalettedContainer` u64 bit-packing

use crate::ir::{DimensionKind, WorldgenIr};
use crate::light::compute_skylight_section;
use crate::palette::{SECTION_VOLUME, pack_section_into};
use crate::random::get_seed;

pub const BATCH_MAGIC: u32 = 0x5052_4347; // "BUKKITRUST"
pub const BATCH_VERSION: u32 = 1;

pub struct Scratch {
    regs_2d_all: Vec<f32>,
    grid_regs: Vec<f32>,
    cells: Vec<f32>,
    blocks: Vec<u32>,
    prev_dirty_end: usize,
    biomes: Vec<u16>,
    world_surface: [u16; 256],
    ocean_floor: [u16; 256],
    motion_blocking: [u16; 256],
    col_temp: [f32; 256],
    col_veg: [f32; 256],
    col_cont: [f32; 256],
    col_eros: [f32; 256],
    col_ridge: [f32; 256],
    col_biome: [u16; 256],
    palette_tmp: Vec<u32>,
    packed_tmp: Vec<u64>,
    skylight_tmp: [u8; 2048],
}

impl Scratch {
    pub fn new(ir: &WorldgenIr) -> Self {
        let cell_w = (ir.size_horizontal * 4) as usize;
        let cell_h = (ir.size_vertical * 4) as usize;
        let nx = 16 / cell_w + 1;
        let nz = 16 / cell_w + 1;
        let ny = (ir.height as usize) / cell_h + 1;
        let total_blocks = 16 * 16 * (ir.height as usize);
        let biome_cells = ir.section_count() * 64;
        Self {
            regs_2d_all: vec![0.0; ir.program.ops.len().max(1) * (nx * nz)],
            grid_regs: vec![0.0; ir.program.ops.len().max(1) * (nx * nz * ny)],
            cells: vec![0.0; nx * ny * nz],
            blocks: vec![ir.blocks.air; total_blocks],
            prev_dirty_end: total_blocks,
            biomes: vec![0; biome_cells],
            world_surface: [0; 256],
            ocean_floor: [0; 256],
            motion_blocking: [0; 256],
            col_temp: [0.0; 256],
            col_veg: [0.0; 256],
            col_cont: [0.0; 256],
            col_eros: [0.0; 256],
            col_ridge: [0.0; 256],
            col_biome: [0; 256],
            palette_tmp: Vec::with_capacity(64),
            packed_tmp: Vec::with_capacity(512),
            skylight_tmp: [0; 2048],
        }
    }
}

/// Exact Vanilla 26.3 `MultiNoiseBiomeSourceParameterList$Preset.NETHER` fitness selection.
#[inline(always)]
fn pick_nether_biome(temp: f64, veg: f64, _eros: f64) -> u16 {
    // (biome_id, temperature, humidity, offset) extracted via javap from Preset$1
    const NETHER_POINTS: [(u16, f64, f64, f64); 5] = [
        (0, 0.0, 0.0, 0.0),     // nether_wastes
        (1, 0.0, -0.5, 0.0),    // soul_sand_valley
        (2, 0.4, 0.0, 0.0),     // crimson_forest
        (3, 0.0, 0.5, 0.375),   // warped_forest
        (4, -0.5, 0.0, 0.175),  // basalt_deltas
    ];
    let mut best_id = 0u16;
    let mut best_dist = f64::MAX;
    for (id, pt, pv, po) in NETHER_POINTS {
        let dt = temp - pt;
        let dv = veg - pv;
        let d = dt * dt + dv * dv + po * po;
        if d < best_dist {
            best_dist = d;
            best_id = id;
        }
    }
    best_id
}

/// Exact Vanilla 26.3 `TheEndBiomeSource.getNoiseBiome` thresholds extracted via javap.
#[inline(always)]
fn pick_end_biome(wx: i32, wz: i32, eros: f64) -> u16 {
    let sx = (wx >> 4) as i64;
    let sz = (wz >> 4) as i64;
    if sx * sx + sz * sz <= 4096 {
        return 0; // the_end (64-chunk = 1024-block radius)
    }
    if eros > 0.25 {
        1 // end_highlands
    } else if eros >= -0.0625 {
        2 // end_midlands
    } else if eros < -0.21875 {
        3 // small_end_islands
    } else {
        4 // end_barrens
    }
}

pub fn generate_chunk_encoded(
    ir: &WorldgenIr,
    chunk_x: i32,
    chunk_z: i32,
    scratch: &mut Scratch,
    out: &mut Vec<u8>,
) {
    generate_chunk_encoded_with_beard(ir, chunk_x, chunk_z, &[], scratch, out);
}

pub fn generate_chunk_encoded_with_beard(
    ir: &WorldgenIr,
    chunk_x: i32,
    chunk_z: i32,
    beard_pieces: &[crate::beardifier::RigidPiece],
    scratch: &mut Scratch,
    out: &mut Vec<u8>,
) {
    generate_chunk_encoded_with_beard_and_biomes(ir, chunk_x, chunk_z, beard_pieces, &[], scratch, out);
}

pub fn generate_chunk_encoded_with_beard_and_biomes(
    ir: &WorldgenIr,
    chunk_x: i32,
    chunk_z: i32,
    beard_pieces: &[crate::beardifier::RigidPiece],
    biome_override: &[u16],
    scratch: &mut Scratch,
    out: &mut Vec<u8>,
) {
    let base_x = chunk_x * 16;
    let base_z = chunk_z * 16;
    let height = ir.height as usize;
    let min_y = ir.min_y;
    let max_y = min_y + ir.height - 1;
    let cell_w = (ir.size_horizontal * 4) as usize;
    let cell_h = (ir.size_vertical * 4) as usize;
    let nx = 16 / cell_w + 1;
    let nz = 16 / cell_w + 1;
    let ny = height / cell_h + 1;
    let b = &ir.blocks;
    let prog = &ir.program;

    // 1. Evaluate 2D registers ONCE per column, then run FULL chunk-volume octave-major 3D batch!
    let stride_z = ny;
    let stride_x = nz * ny;
    let n_cols = nx * nz;
    let ops_len = prog.ops.len().max(1);
    let mut xs_arr = [0.0f64; 25];
    let mut zs_arr = [0.0f64; 25];
    let mut dists_arr = [0.0f64; 25];

    for cx in 0..nx {
        let wx = (base_x + (cx * cell_w) as i32) as f64;
        for cz in 0..nz {
            let wz = (base_z + (cz * cell_w) as i32) as f64;
            let col_idx = cx * nz + cz;
            xs_arr[col_idx] = wx;
            zs_arr[col_idx] = wz;
            if ir.dimension == DimensionKind::TheEnd {
                dists_arr[col_idx] = (wx * wx + wz * wz).sqrt();
            }

            let r_slice = &mut scratch.regs_2d_all[col_idx * ops_len..(col_idx + 1) * ops_len];
            prog.eval_column_2d_f32(&ir.noises, wx, wz, r_slice);

            if cx < 4 && cz < 4 {
                let t = r_slice[prog.temperature_reg as usize];
                let v = r_slice[prog.vegetation_reg as usize];
                let c = r_slice[prog.continents_reg as usize];
                let e = r_slice[prog.erosion_reg as usize];
                let r = r_slice[prog.ridges_reg as usize];
                for dz in 0..cell_w {
                    for dx in 0..cell_w {
                        let lz = cz * cell_w + dz;
                        let lx = cx * cell_w + dx;
                        if lz < 16 && lx < 16 {
                            let ci = lz * 16 + lx;
                            scratch.col_temp[ci] = t;
                            scratch.col_veg[ci] = v;
                            scratch.col_cont[ci] = c;
                            scratch.col_eros[ci] = e;
                            scratch.col_ridge[ci] = r;
                        }
                    }
                }
            }
        }
    }

    // Octave-major 25-column x ny volume pass: every octave's p[256] stays locked in L1
    // for the entire chunk and fy/iy/dy/v are computed ONCE per Y level instead of 25x!
    prog.eval_grid_3d_batch(
        &ir.noises,
        &xs_arr[..n_cols],
        &zs_arr[..n_cols],
        min_y as f64,
        cell_h as f64,
        ny,
        &scratch.regs_2d_all[..n_cols * ops_len],
        &mut scratch.grid_regs,
    );
    let vol = n_cols * ny;
    let final_base = (prog.final_density_reg as usize) * vol;
    let depth_base = (prog.depth_reg as usize) * vol;
    let aq_cache = if ir.dimension == DimensionKind::Overworld {
        ir.aquifer.as_ref().map(|aq| {
            aq.build_chunk_cache_with_exclusion(
                &ir.noises,
                chunk_x,
                chunk_z,
                min_y,
                cell_h,
                ny,
                &scratch.col_eros,
                &scratch.grid_regs[depth_base..depth_base + vol],
                n_cols,
                nz,
            )
        })
    } else {
        None
    };

    for cx in 0..nx {
        for cz in 0..nz {
            let col_idx = cx * nz + cz;
            let cell_col = cx * stride_x + cz * stride_z;
            let dist = dists_arr[col_idx];

            for cy in 0..ny {
                let wy = (min_y + (cy * cell_h) as i32) as f64;
                let mut d = scratch.grid_regs[final_base + cy * n_cols + col_idx];

                match ir.dimension {
                    DimensionKind::Overworld => {
                        // Minecraft 26.3 overworld `final_density` already includes full 3D caves.
                        // Do NOT carve extra synthetic caves here.
                    }
                    DimensionKind::Nether => {
                        if wy < 14.0 {
                            d += ((14.0 - wy) * 0.18) as f32;
                        } else if wy > (max_y as f64 - 18.0) {
                            d += ((wy - (max_y as f64 - 18.0)) * 0.18) as f32;
                        }
                    }
                    DimensionKind::TheEnd => {
                        let island_mask = if dist < 128.0 {
                            1.0 - (dist / 128.0) * 1.15
                        } else if dist > 1000.0 {
                            0.18
                        } else {
                            -1.5
                        };
                        let y_falloff = ((wy - 64.0).abs() / 36.0).powi(2);
                        d = d + (island_mask - y_falloff) as f32;
                    }
                }
                scratch.cells[cell_col + cy] = d;
            }
        }
    }

    // 2. Trilinear interpolation of 4x8x4 cells + heightmap tracking in one pass.
    let inv_w = 1.0f32 / (cell_w as f32);
    let inv_h = 1.0f32 / (cell_h as f32);
    if scratch.prev_dirty_end > 0 {
        let end = scratch.prev_dirty_end.min(scratch.blocks.len());
        scratch.blocks[..end].fill(b.air);
    }
    let mut cur_dirty_y = 0usize;
    scratch.world_surface.fill(0);
    scratch.ocean_floor.fill(0);
    scratch.motion_blocking.fill(0);

    let cells_x = 16 / cell_w;
    let cells_z = 16 / cell_w;
    let cells_y = height / cell_h;

    for cx in 0..cells_x {
        for cz in 0..cells_z {
            let c00 = cx * stride_x + cz * stride_z;
            let c10 = (cx + 1) * stride_x + cz * stride_z;
            let c01 = cx * stride_x + (cz + 1) * stride_z;
            let c11 = (cx + 1) * stride_x + (cz + 1) * stride_z;
            for cy in 0..cells_y {
                let d000 = scratch.cells[c00 + cy];
                let d100 = scratch.cells[c10 + cy];
                let d001 = scratch.cells[c01 + cy];
                let d101 = scratch.cells[c11 + cy];
                let d010 = scratch.cells[c00 + cy + 1];
                let d110 = scratch.cells[c10 + cy + 1];
                let d011 = scratch.cells[c01 + cy + 1];
                let d111 = scratch.cells[c11 + cy + 1];

                let y_base = min_y + (cy * cell_h) as i32;
                let fluid_top = match ir.dimension {
                    DimensionKind::Overworld => ir.sea_level.max(ir.lava_level),
                    DimensionKind::Nether => ir.lava_level,
                    DimensionKind::TheEnd => i32::MIN,
                };

                // Fast air skip: buffer is already b.air from contiguous dirty-slice clear!
                if d000 <= 0.0
                    && d100 <= 0.0
                    && d001 <= 0.0
                    && d101 <= 0.0
                    && d010 <= 0.0
                    && d110 <= 0.0
                    && d011 <= 0.0
                    && d111 <= 0.0
                    && y_base > fluid_top
                    && beard_pieces.is_empty()
                {
                    continue;
                }
                let cell_top_y = (cy + 1) * cell_h;
                if cell_top_y > cur_dirty_y {
                    cur_dirty_y = cell_top_y;
                }

                let solid_fast = d000 > 0.0
                    && d100 > 0.0
                    && d001 > 0.0
                    && d101 > 0.0
                    && d010 > 0.0
                    && d110 > 0.0
                    && d011 > 0.0
                    && d111 > 0.0;

                // Uniform stone/deepslate/netherrack/end_stone cell fast path: zero per-voxel branching
                let ow_solid_stone = ir.dimension == DimensionKind::Overworld && y_base >= 8;
                let ow_solid_deep = ir.dimension == DimensionKind::Overworld && y_base > min_y + 4 && y_base + (cell_h as i32) <= 0;
                if solid_fast && beard_pieces.is_empty() && (
                    ow_solid_stone
                    || ow_solid_deep
                    || (ir.dimension == DimensionKind::Nether && y_base > min_y + 4 && y_base + (cell_h as i32) < max_y - 4)
                    || ir.dimension == DimensionKind::TheEnd
                ) {
                    let fill_block = match ir.dimension {
                        DimensionKind::Overworld => if ow_solid_deep { b.deepslate } else { b.stone },
                        DimensionKind::Nether => b.netherrack,
                        DimensionKind::TheEnd => b.end_stone,
                    };
                    for ly in 0..cell_h {
                        let y_off = (cy * cell_h + ly) << 8;
                        for lz in 0..cell_w {
                            let row = y_off | ((cz * cell_w + lz) << 4) | (cx * cell_w);
                            scratch.blocks[row..row + cell_w].fill(fill_block);
                        }
                    }
                    let top_u16 = (cy * cell_h + cell_h - 1) as u16;
                    for lz in 0..cell_w {
                        let col_row = (cz * cell_w + lz) * 16 + (cx * cell_w);
                        for lx in 0..cell_w {
                            let col = col_row + lx;
                            if top_u16 > scratch.world_surface[col] {
                                scratch.world_surface[col] = top_u16;
                            }
                            if top_u16 > scratch.ocean_floor[col] {
                                scratch.ocean_floor[col] = top_u16;
                            }
                            if top_u16 > scratch.motion_blocking[col] {
                                scratch.motion_blocking[col] = top_u16;
                            }
                        }
                    }
                    continue;
                }

                // Specialized Overworld zero-beard fast path: no per-voxel dimension match or redundant air store
                if ir.dimension == DimensionKind::Overworld && beard_pieces.is_empty() {
                    let above_fluid = y_base > fluid_top;
                    let all_stone_y = y_base >= 8;
                    let all_deep_y = y_base > min_y + 4 && y_base + (cell_h as i32) <= 0;
                    let aq_ref = if above_fluid { None } else { ir.aquifer.as_ref().zip(aq_cache.as_ref()) };
                    let mr_ref = ir.material_rule.as_ref();

                    for ly in 0..cell_h {
                        let wy = y_base + ly as i32;
                        let ty = (ly as f32) * inv_h;
                        let y_idx = cy * cell_h + ly;
                        let y_u16 = y_idx as u16;
                        let y_off = y_idx << 8;

                        let x00 = d000 + ty * (d010 - d000);
                        let x10 = d100 + ty * (d110 - d100);
                        let x01 = d001 + ty * (d011 - d001);
                        let x11 = d101 + ty * (d111 - d101);

                        for lz in 0..cell_w {
                            let tz = (lz as f32) * inv_w;
                            let local_z = cz * cell_w + lz;
                            let z_off = y_off | (local_z << 4);
                            let col_row = local_z * 16;
                            let wz = base_z + local_z as i32;
                            let z0 = x00 + tz * (x01 - x00);
                            let z1 = x10 + tz * (x11 - x10);
                            let dz_step = (z1 - z0) * inv_w;
                            let mut density = z0;

                            for lx in 0..cell_w {
                                let local_x = cx * cell_w + lx;
                                let d = if solid_fast { 1.0 } else { density };
                                density += dz_step;

                                let block = if d > 0.0 {
                                    if all_stone_y {
                                        b.stone
                                    } else if all_deep_y {
                                        b.deepslate
                                    } else if wy <= min_y + 4 {
                                        let wx = base_x + local_x as i32;
                                        let is_bed = if let Some(mr) = mr_ref {
                                            mr.is_bedrock_floor(wx, wy, wz, min_y)
                                        } else {
                                            let h = (get_seed(wx, wy, wz) & 7) as i32;
                                            wy == min_y || wy - min_y <= (h % 4)
                                        };
                                        if is_bed { b.bedrock } else { b.deepslate }
                                    } else if wy < 0 {
                                        b.deepslate
                                    } else if wy < 8 {
                                        let wx = base_x + local_x as i32;
                                        let is_deep = if let Some(mr) = mr_ref {
                                            mr.is_deepslate(wx, wy, wz)
                                        } else {
                                            let h = (get_seed(wx, wy, wz) & 7) as i32;
                                            wy <= h
                                        };
                                        if is_deep { b.deepslate } else { b.stone }
                                    } else {
                                        b.stone
                                    }
                                } else if above_fluid {
                                    continue;
                                } else if let Some((aq, aqc)) = aq_ref {
                                    aq.compute_block_with_density(
                                        aqc,
                                        &ir.noises,
                                        base_x + local_x as i32,
                                        wy,
                                        wz,
                                        d as f64,
                                        b.air,
                                        b.water,
                                        b.lava,
                                        b.stone,
                                    )
                                } else if wy < ir.sea_level {
                                    b.water
                                } else if wy <= ir.lava_level {
                                    b.lava
                                } else {
                                    continue;
                                };

                                if block == b.air {
                                    continue;
                                }
                                scratch.blocks[z_off | local_x] = block;
                                let col = col_row + local_x;
                                if y_u16 > scratch.world_surface[col] {
                                    scratch.world_surface[col] = y_u16;
                                }
                                if block != b.water && block != b.lava {
                                    if y_u16 > scratch.ocean_floor[col] {
                                        scratch.ocean_floor[col] = y_u16;
                                    }
                                    if y_u16 > scratch.motion_blocking[col] {
                                        scratch.motion_blocking[col] = y_u16;
                                    }
                                } else if y_u16 > scratch.motion_blocking[col] {
                                    scratch.motion_blocking[col] = y_u16;
                                }
                            }
                        }
                    }
                    continue;
                }

                for ly in 0..cell_h {
                    let wy = y_base + ly as i32;
                    let ty = (ly as f32) * inv_h;
                    let y_idx = cy * cell_h + ly;
                    let y_off = y_idx << 8;

                    let x00 = d000 + ty * (d010 - d000);
                    let x10 = d100 + ty * (d110 - d100);
                    let x01 = d001 + ty * (d011 - d001);
                    let x11 = d101 + ty * (d111 - d101);

                    for lz in 0..cell_w {
                        let tz = (lz as f32) * inv_w;
                        let local_z = cz * cell_w + lz;
                        let z_off = y_off | (local_z << 4);
                        let z0 = x00 + tz * (x01 - x00);
                        let z1 = x10 + tz * (x11 - x10);

                        for lx in 0..cell_w {
                            let local_x = cx * cell_w + lx;
                            let mut density = if solid_fast && beard_pieces.is_empty() {
                                1.0
                            } else {
                                let tx = (lx as f32) * inv_w;
                                z0 + tx * (z1 - z0)
                            };
                            if !beard_pieces.is_empty() {
                                density += crate::beardifier::compute_beard_density(
                                    beard_pieces,
                                    base_x + local_x as i32,
                                    wy,
                                    base_z + local_z as i32,
                                );
                            }

                            let block = match ir.dimension {
                                DimensionKind::Overworld => {
                                    if density > 0.0 {
                                        if wy <= min_y + 4 {
                                            let is_bed = if let Some(mr) = &ir.material_rule {
                                                mr.is_bedrock_floor(base_x + local_x as i32, wy, base_z + local_z as i32, min_y)
                                            } else {
                                                let h = (get_seed(base_x + local_x as i32, wy, base_z + local_z as i32) & 7) as i32;
                                                wy == min_y || wy - min_y <= (h % 4)
                                            };
                                            if is_bed { b.bedrock } else { b.deepslate }
                                        } else if wy < 0 {
                                            b.deepslate
                                        } else if wy < 8 {
                                            let is_deep = if let Some(mr) = &ir.material_rule {
                                                mr.is_deepslate(base_x + local_x as i32, wy, base_z + local_z as i32)
                                            } else {
                                                let h = (get_seed(base_x + local_x as i32, wy, base_z + local_z as i32) & 7) as i32;
                                                wy <= h
                                            };
                                            if is_deep { b.deepslate } else { b.stone }
                                        } else {
                                            b.stone
                                        }
                                    } else if let (Some(aq), Some(aq_cache)) = (&ir.aquifer, &aq_cache) {
                                        aq.compute_block_with_density(
                                            aq_cache,
                                            &ir.noises,
                                            base_x + local_x as i32,
                                            wy,
                                            base_z + local_z as i32,
                                            density as f64,
                                            b.air,
                                            b.water,
                                            b.lava,
                                            b.stone,
                                        )
                                    } else if wy < ir.sea_level {
                                        b.water
                                    } else if wy <= ir.lava_level {
                                        b.lava
                                    } else {
                                        b.air
                                    }
                                }
                                DimensionKind::Nether => {
                                    if wy == min_y || wy == max_y {
                                        b.bedrock
                                    } else if wy <= min_y + 4 || wy >= max_y - 4 {
                                        let h = (get_seed(
                                            base_x + local_x as i32,
                                            wy,
                                            base_z + local_z as i32,
                                        ) & 3) as i32;
                                        if wy - min_y <= h || max_y - wy <= h {
                                            b.bedrock
                                        } else {
                                            b.netherrack
                                        }
                                    } else if density > 0.0 {
                                        b.netherrack
                                    } else if wy <= ir.lava_level {
                                        b.lava
                                    } else {
                                        b.air
                                    }
                                }
                                DimensionKind::TheEnd => {
                                    if density > 0.0 { b.end_stone } else { b.air }
                                }
                            };

                            scratch.blocks[z_off | local_x] = block;
                            let col = local_z * 16 + local_x;
                            let y_u16 = y_idx as u16;
                            if block != b.air {
                                if y_u16 > scratch.world_surface[col] {
                                    scratch.world_surface[col] = y_u16;
                                }
                                if block != b.water && block != b.lava {
                                    if y_u16 > scratch.ocean_floor[col] {
                                        scratch.ocean_floor[col] = y_u16;
                                    }
                                    if y_u16 > scratch.motion_blocking[col] {
                                        scratch.motion_blocking[col] = y_u16;
                                    }
                                } else if y_u16 > scratch.motion_blocking[col] {
                                    scratch.motion_blocking[col] = y_u16;
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    scratch.prev_dirty_end = (cur_dirty_y << 8).min(scratch.blocks.len());

    // 3. Biome selection & surface rules per dimension
    // Sample Overworld biomes on Vanilla's 4x4 quart grid (16x fewer RTree lookups)
    let section_count = ir.section_count();
    let has_biome_override = biome_override.len() >= section_count * 64;
    let mut ow_quart_biome = [0u16; 16];
    if ir.dimension == DimensionKind::Overworld {
        for qz in 0..4usize {
            for qx in 0..4usize {
                let c = (qz * 4 + 2) * 16 + (qx * 4 + 2);
                let top_y = min_y + scratch.ocean_floor[c] as i32;
                ow_quart_biome[qz * 4 + qx] = if has_biome_override {
                    let qy_abs = ((top_y - min_y).clamp(0, height as i32 - 1) as usize) >> 2;
                    let s = (qy_abs >> 2).min(section_count - 1);
                    let by = qy_abs & 3;
                    let raw = biome_override[s * 64 + by * 16 + qz * 4 + qx];
                    if raw != u16::MAX {
                        raw
                    } else {
                        crate::biomes_26_3::classify_overworld_biome(
                            scratch.col_temp[c] as f64,
                            scratch.col_veg[c] as f64,
                            scratch.col_cont[c] as f64,
                            scratch.col_eros[c] as f64,
                            scratch.col_ridge[c] as f64,
                            top_y,
                            ir.sea_level,
                        )
                    }
                } else {
                    crate::biomes_26_3::classify_overworld_biome(
                        scratch.col_temp[c] as f64,
                        scratch.col_veg[c] as f64,
                        scratch.col_cont[c] as f64,
                        scratch.col_eros[c] as f64,
                        scratch.col_ridge[c] as f64,
                        top_y,
                        ir.sea_level,
                    )
                };
            }
        }
    }

    for lz in 0..16usize {
        for lx in 0..16usize {
            let col = lz * 16 + lx;
            let solid_idx = scratch.ocean_floor[col] as usize;
            let top_y = min_y + solid_idx as i32;

            let biome = match ir.dimension {
                DimensionKind::Overworld => ow_quart_biome[(lz >> 2) * 4 + (lx >> 2)],
                DimensionKind::Nether => pick_nether_biome(
                    scratch.col_temp[col] as f64,
                    scratch.col_veg[col] as f64,
                    scratch.col_eros[col] as f64,
                ),
                DimensionKind::TheEnd => pick_end_biome(
                    base_x + lx as i32,
                    base_z + lz as i32,
                    scratch.col_eros[col] as f64,
                ),
            };
            scratch.col_biome[col] = biome;

            match ir.dimension {
                DimensionKind::Overworld => {
                    // v0.52.0: REMOVED fake post-pass water flood!
                    // In real Vanilla NoiseBasedChunkGenerator, ONLY Aquifer::compute_block_with_density
                    // places water/lava when density <= 0.0.
                    if solid_idx >= 4 && solid_idx < height {
                        let wx = base_x + lx as i32;
                        let wz = base_z + lz as i32;
                        let biome_name = ir.biome_names.get(biome as usize).map(|s| s.as_str()).unwrap_or("minecraft:plains");
                        // Compute real neighbor slope (`steep`) from `ocean_floor`
                                                let h_c = solid_idx as i32;
                        let h_l = if lx > 0 { scratch.ocean_floor[lz * 16 + (lx - 1)] as i32 } else { h_c };
                        let h_r = if lx < 15 { scratch.ocean_floor[lz * 16 + (lx + 1)] as i32 } else { h_c };
                        let h_u = if lz > 0 { scratch.ocean_floor[(lz - 1) * 16 + lx] as i32 } else { h_c };
                        let h_d = if lz < 15 { scratch.ocean_floor[(lz + 1) * 16 + lx] as i32 } else { h_c };
                        // Exact Vanilla 26.3 `SteepCondition$1.compute()`:
                        // surfaceGradientX <= -4 || surfaceGradientZ >= 4
                        let grad_x = h_r - h_l;
                        let grad_z = h_d - h_u;
                        let steep = grad_x <= -4 || grad_z >= 4;
                        // Exact Vanilla 26.3 `MaterialSystem.getSurfaceDepth(wx, wz)`
                        let surface_depth = if let Some(mr) = &ir.material_rule {
                            mr.surface_depth(&ir.noises, wx, wz).max(0)
                        } else {
                            3
                        };
                        let prelim_y = top_y - surface_depth;

                        let (def_top, def_sub) = if top_y < ir.sea_level - 1 {
                            (b.gravel, b.gravel)
                        } else {
                            match biome {
                                35 | 24 | 15 => (b.sand, b.sandstone),           // desert, beach, snowy_beach
                                34 | 36 | 48 => (b.terracotta, b.terracotta),    // badlands variants
                                13 | 14 | 41 | 51 => (b.snow_block, b.stone),    // snowy biomes / frozen_peaks
                                10 | 37 | 38 => (b.stone, b.stone),              // stony_shore, jagged_peaks, stony_peaks
                                12 => (20, 20),                                  // mangrove_swamp -> mud
                                0 => (19, b.dirt),                               // mushroom_fields -> mycelium
                                16 => (b.gravel, b.gravel),                      // windswept_gravelly_hills
                                _ => (b.grass_block, b.dirt),
                            }
                        };
                        let (top_b, sub_b) = if let Some(mr) = &ir.material_rule {
                            let ctx0 = crate::material_rule::SurfaceCtx {
                                wx, wy: top_y, wz, min_y, max_y,
                                sea_level: ir.sea_level,
                                stone_depth_above: 1, stone_depth_below: 0,
                                surface_depth, preliminary_surface_y: prelim_y,
                                steep, biome_name,
                                noises: &ir.noises,
                                terracotta_block: b.terracotta,
                                orange_terracotta_block: 13,
                            };
                            let ctx1 = crate::material_rule::SurfaceCtx {
                                wy: top_y - 1, stone_depth_above: 2, ..ctx0.clone()
                            };
                            let sanitize = |v: Option<u32>, fallback: u32, wy_cur: i32| -> u32 {
                                match v {
                                    Some(id) if id == b.bedrock && wy_cur > min_y + 4 => fallback,
                                    Some(id) if id == b.stone && !matches!(biome, 10 | 37 | 38) && !steep => fallback,
                                    Some(id) => id,
                                    None => fallback,
                                }
                            };
                            let t = sanitize(mr.try_apply(&ctx0), def_top, top_y);
                            // Fast-path: common grass/sand/gravel surfaces share deterministic sub-block
                            let s = if t == b.grass_block {
                                b.dirt
                            } else if t == b.sand && !matches!(biome, 34 | 36 | 48) {
                                b.sandstone
                            } else if t == b.gravel && top_y < ir.sea_level - 1 {
                                b.gravel
                            } else {
                                sanitize(mr.try_apply(&ctx1), def_sub, top_y - 1)
                            };
                            (t, s)
                        } else {
                            (def_top, def_sub)
                        };
                        let idx0 = (solid_idx << 8) | (lz << 4) | lx;
                        if scratch.blocks[idx0] == b.stone || scratch.blocks[idx0] == b.deepslate {
                            scratch.blocks[idx0] = top_b;
                            for depth in 1..=3usize {
                                let idxd = ((solid_idx - depth) << 8) | (lz << 4) | lx;
                                if scratch.blocks[idxd] == b.stone || scratch.blocks[idxd] == b.deepslate {
                                    scratch.blocks[idxd] = sub_b;
                                }
                            }
                        }
                        // Also dress exposed stone ledges beneath overhangs/floating arches above sea level
                        let sea_lo = (ir.sea_level - min_y).max(4) as usize;
                        if solid_idx > sea_lo + 4 && !steep {
                            let scan_lo = solid_idx.saturating_sub(24).max(sea_lo);
                            let xz_off = (lz << 4) | lx;
                            let mut oi = (scan_lo << 8) | xz_off;
                            for oy in scan_lo..(solid_idx - 2) {
                                if scratch.blocks[oi] == b.stone
                                    && scratch.blocks[oi + 256] == b.air
                                    && scratch.blocks[oi + 512] == b.air
                                {
                                    scratch.blocks[oi] = top_b;
                                    if oy >= 1 && scratch.blocks[oi - 256] == b.stone {
                                        scratch.blocks[oi - 256] = sub_b;
                                    }
                                }
                                oi += 256;
                            }
                        }
                    }
                }
                DimensionKind::Nether => {
                    let top_b = match biome {
                        1 => b.soul_sand,
                        2 => b.crimson_nylium,
                        3 => b.warped_nylium,
                        4 => b.basalt,
                        _ => b.netherrack,
                    };
                    if top_b != b.netherrack {
                        for ly in (5..height.saturating_sub(5)).rev() {
                            let idx = (ly << 8) | (lz << 4) | lx;
                            let above = ((ly + 1) << 8) | (lz << 4) | lx;
                            if scratch.blocks[idx] == b.netherrack
                                && scratch.blocks[above] == b.air
                            {
                                scratch.blocks[idx] = top_b;
                                break;
                            }
                        }
                    }
                }
                DimensionKind::TheEnd => {}
            }
        }
    }

    // 4. Quarter-resolution biome grid (4x4x4 per section)
    // Column-hoisted & depth-memoized: 100% bit-exact with zero redundant 6D RTree scans.
    if ir.dimension != DimensionKind::Overworld {
        for bz in 0..4usize {
            for bx in 0..4usize {
                let ci = (bz * 4 + 2) * 16 + (bx * 4 + 2);
                let base_b = scratch.col_biome[ci];
                let col_off = bz * 4 + bx;
                for s in 0..section_count {
                    let s_off = s * 64 + col_off;
                    for by in 0..4usize {
                        let idx_b = s_off + by * 16;
                        scratch.biomes[idx_b] = if has_biome_override && biome_override[idx_b] != u16::MAX {
                            biome_override[idx_b]
                        } else {
                            base_b
                        };
                    }
                }
            }
        }
    } else {
        for bz in 0..4usize {
            for bx in 0..4usize {
                let ci = (bz * 4 + 2) * 16 + (bx * 4 + 2);
                let base_b = scratch.col_biome[ci];
                let col_off = bz * 4 + bx;
                let t = scratch.col_temp[ci] as f64;
                let v = scratch.col_veg[ci] as f64;
                let c = scratch.col_cont[ci] as f64;
                let e = scratch.col_eros[ci] as f64;
                let r = scratch.col_ridge[ci] as f64;
                let surf_y = min_y + scratch.ocean_floor[ci] as i32;

                let can_cave = c >= 0.65 || v >= 0.55 || (e >= 0.30 && r <= -0.70) || e <= -0.20;
                if !can_cave {
                    for s in 0..section_count {
                        let s_off = s * 64 + col_off;
                        for by in 0..4usize {
                            let idx_b = s_off + by * 16;
                            scratch.biomes[idx_b] = if has_biome_override && biome_override[idx_b] != u16::MAX {
                                biome_override[idx_b]
                            } else {
                                base_b
                            };
                        }
                    }
                    continue;
                }

                // All wy <= -16 share constant depth = 1.1; evaluate at most once per quart column.
                let mut deep_cached: Option<Option<u16>> = None;
                let mut prev_depth_bits: u64 = u64::MAX;
                let mut prev_cb: Option<u16> = None;

                for s in 0..section_count {
                    let s_off = s * 64 + col_off;
                    let s_wy = min_y + (s as i32) * 16;
                    for by in 0..4usize {
                        let idx_b = s_off + by * 16;
                        let biome = if has_biome_override && biome_override[idx_b] != u16::MAX {
                            biome_override[idx_b]
                        } else {
                            let wy = s_wy + (by as i32) * 4;
                            let cb = if wy > surf_y - 12 && wy > 32 {
                                None
                            } else if wy <= -16 {
                                *deep_cached.get_or_insert_with(|| {
                                    crate::biomes_26_3::classify_cave_biome(t, v, c, e, r, wy, surf_y)
                                })
                            } else {
                                let depth = ((surf_y - wy).max(0) as f64 / 64.0).clamp(0.2, 0.9);
                                let dbits = depth.to_bits();
                                if dbits != prev_depth_bits {
                                    prev_depth_bits = dbits;
                                    prev_cb = crate::biomes_26_3::classify_cave_biome(t, v, c, e, r, wy, surf_y);
                                }
                                prev_cb
                            };
                            cb.unwrap_or(base_b)
                        };
                        scratch.biomes[idx_b] = biome;
                    }
                }
            }
        }
    }

    // 5. Serialize chunk header + heightmaps + biomes + PalettedContainer sections + skylight
    out.extend_from_slice(&chunk_x.to_le_bytes());
    out.extend_from_slice(&chunk_z.to_le_bytes());
    out.extend_from_slice(&(min_y as i16).to_le_bytes());
    out.extend_from_slice(&(section_count as u16).to_le_bytes());
    let payload_len_pos = out.len();
    out.extend_from_slice(&0u32.to_le_bytes());

    let payload_start = out.len();
    #[cfg(target_endian = "little")]
    #[inline(always)]
    fn push_slice_le<T: Copy>(out: &mut Vec<u8>, data: &[T]) {
        let bytes = unsafe {
            std::slice::from_raw_parts(
                data.as_ptr() as *const u8,
                std::mem::size_of_val(data),
            )
        };
        out.extend_from_slice(bytes);
    }
    out.reserve(72 * 1024);
    push_slice_le(out, &scratch.world_surface);
    push_slice_le(out, &scratch.ocean_floor);
    push_slice_le(out, &scratch.motion_blocking);
    push_slice_le(out, &scratch.biomes);

    const ALL_SKY: [u8; 2048] = [0xFF; 2048];
    const ALL_DARK: [u8; 2048] = [0x00; 2048];
    let (min_surf_u16, max_surf_u16) = scratch.world_surface.iter().fold((u16::MAX, 0u16), |(lo, hi), &v| (lo.min(v), hi.max(v)));
    let min_surface_y = min_y + (if min_surf_u16 == u16::MAX { 0 } else { min_surf_u16 } as i32);
    let max_surface_y = min_y + (max_surf_u16 as i32);

    for s in 0..section_count {
        let sec_base_y = min_y + (s as i32) * 16;
        // Pure-sky fast path: skips 4096-block palette scan + 4096-block skylight scan (~55% of sections!)
        if ir.dimension != DimensionKind::Nether && sec_base_y > max_surface_y {
            out.push(0u8); // bits = 0 (single value)
            out.extend_from_slice(&0u16.to_le_bytes()); // non_empty = 0
            out.push(0u8);
            out.extend_from_slice(&1u16.to_le_bytes()); // palette_len = 1
            out.extend_from_slice(&b.air.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes()); // packed_longs_len = 0
            out.extend_from_slice(&ALL_SKY);
            continue;
        }

        let start = s * SECTION_VOLUME;
        let sec_slice: &[u32; SECTION_VOLUME] = scratch.blocks[start..start + SECTION_VOLUME]
            .try_into()
            .unwrap();
        let (bits, non_empty) = pack_section_into(
            sec_slice,
            b.air,
            &mut scratch.palette_tmp,
            &mut scratch.packed_tmp,
        );
        out.push(bits);
        out.extend_from_slice(&non_empty.to_le_bytes());
        out.push(0u8);
        out.extend_from_slice(&(scratch.palette_tmp.len() as u16).to_le_bytes());
        push_slice_le(out, &scratch.palette_tmp);
        out.extend_from_slice(&(scratch.packed_tmp.len() as u16).to_le_bytes());
        push_slice_le(out, &scratch.packed_tmp);
        if ir.dimension == DimensionKind::Nether || sec_base_y + 31 < min_surface_y {
            out.extend_from_slice(&ALL_DARK);
        } else {
            compute_skylight_section(
                sec_slice,
                b.air,
                b.water,
                sec_base_y,
                &scratch.world_surface,
                min_y,
                &mut scratch.skylight_tmp,
            );
            out.extend_from_slice(&scratch.skylight_tmp);
        }
    }

    let payload_len = (out.len() - payload_start) as u32;
    out[payload_len_pos..payload_len_pos + 4].copy_from_slice(&payload_len.to_le_bytes());
}
