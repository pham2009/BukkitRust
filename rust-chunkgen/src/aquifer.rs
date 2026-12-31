//! Bytecode-ported Vanilla Minecraft 26.3 `Aquifer$NoiseBasedAquifer` with per-chunk 3D grid caching.
//!
//! Extracted directly via `javap -p -c` from `server-26.3.jar`:
//! - `similarity(d1, d2) = 1.0 - (d2 - d1) / 25.0`
//! - `calculatePressure(wx, wy, wz, barrier_cache, s1, s2)` exact asymmetric pressure curve + `2.0` water/lava barrier
//! - `computeRandomizedFluidSurfaceLevel`: `floorDiv(16, 40, 16)`, `gy*40 + 20 + quantize(spread*10, 3)`
//! - `computeFluidType`: `floorDiv(64, 40, 64)`, `|lava_noise| > 0.3` when `level <= -10`
//! - 3-nearest-cell barrier check (`d1`, `d2`, `d3`): returns `stone` when `density + sim * pressure >= 0.0`

use crate::noise::NormalNoise;
use crate::random::PositionalRandom;
use std::collections::HashMap;

const X_SPACING: i32 = 16;
const Y_SPACING: i32 = 12;
const Z_SPACING: i32 = 16;
const X_OFFSET_MAX: u32 = 10;
const Y_OFFSET_MAX: u32 = 9;
const Z_OFFSET_MAX: u32 = 10;

// Grid cache dimensions covering one 16x16 chunk vertically across Y = -64..12
const CACHE_GX: usize = 3; // gx0 ..= gx0 + 2
const CACHE_GY: usize = 13; // gy0 ..= gy0 + 12 (covers Y = -72..81, full Overworld aquifer range)
const CACHE_GZ: usize = 3; // gz0 ..= gz0 + 2
const CACHE_GY0: i32 = -6; // -6 * 12 = -72 (covers down to min_y = -64)

#[derive(Clone, Copy, Debug)]
struct FluidCell {
    cx: i32,
    cy: i32,
    cz: i32,
    level: i32,
    is_lava: bool,
}

#[derive(Clone, Debug)]
pub struct AquiferChunkCache {
    gx0: i32,
    gz0: i32,
    cells: [FluidCell; CACHE_GX * CACHE_GY * CACHE_GZ],
}

#[derive(Clone, Debug)]
pub struct AquiferSampler {
    barrier_noise: u16,
    floodedness_noise: u16,
    spread_noise: u16,
    lava_noise: u16,
    rng: PositionalRandom,
    sea_level: i32,
    lava_level: i32,
}

#[inline(always)]
fn similarity(d1: i32, d2: i32) -> f64 {
    1.0 - (d2 - d1) as f64 / 25.0
}

#[inline(always)]
fn quantize_int(val: f64, step: i32) -> i32 {
    (val / step as f64).floor() as i32 * step
}

#[inline(always)]
fn fluid_kind_at(cell: FluidCell, wy: i32) -> u8 {
    // 0 = air, 1 = water, 2 = lava
    if cell.level == i32::MIN || wy >= cell.level {
        0
    } else if cell.is_lava {
        2
    } else {
        1
    }
}

impl AquiferSampler {
    pub fn from_noises(
        factory: &PositionalRandom,
        noise_ids: &HashMap<String, u16>,
        sea_level: i32,
        lava_level: i32,
    ) -> Option<Self> {
        let get = |name: &str| -> Option<u16> {
            noise_ids
                .get(name)
                .or_else(|| {
                    name.strip_prefix("minecraft:")
                        .and_then(|s| noise_ids.get(s))
                })
                .copied()
        };
        Some(Self {
            barrier_noise: get("minecraft:aquifer_barrier")?,
            floodedness_noise: get("minecraft:aquifer_fluid_level_floodedness")?,
            spread_noise: get("minecraft:aquifer_fluid_level_spread")?,
            lava_noise: get("minecraft:aquifer_lava")?,
            rng: factory.from_hash_of("minecraft:aquifer").fork_positional(),
            sea_level,
            lava_level,
        })
    }

    /// Exact Vanilla 26.3 `computeRandomizedFluidSurfaceLevel`.
    #[inline(always)]
    fn compute_randomized_level(
        &self,
        noises: &[NormalNoise],
        cx: i32,
        cy: i32,
        cz: i32,
        max_surface: i32,
    ) -> i32 {
        let gx = cx.div_euclid(16);
        let gy = cy.div_euclid(40);
        let gz = cz.div_euclid(16);
        let base_y = gy * 40 + 20;
        let spread = noises[self.spread_noise as usize]
            .get_value_f32(gx as f64, (gy as f64) * 0.7142857142857143, gz as f64) as f64
            * 10.0;
        let level = base_y + quantize_int(spread, 3);
        max_surface.min(level)
    }

    /// Exact Vanilla 26.3 `computeFluidType`.
    #[inline(always)]
    fn compute_is_lava(
        &self,
        noises: &[NormalNoise],
        cx: i32,
        cy: i32,
        cz: i32,
        global_is_lava: bool,
        level: i32,
    ) -> bool {
        if level <= -10 && level != i32::MIN && !global_is_lava {
            let gx = cx.div_euclid(64);
            let gy = cy.div_euclid(40);
            let gz = cz.div_euclid(64);
            let lv = noises[self.lava_noise as usize]
                .get_value_f32(gx as f64, gy as f64, gz as f64) as f64;
            lv.abs() > 0.3
        } else {
            global_is_lava
        }
    }

    /// Exact Vanilla 26.3 `calculatePressure`.
    #[inline(always)]
    fn calculate_pressure(
        &self,
        noises: &[NormalNoise],
        wx: i32,
        wy: i32,
        wz: i32,
        barrier_cache: &mut f64,
        s1: FluidCell,
        s2: FluidCell,
    ) -> f64 {
        let k1 = fluid_kind_at(s1, wy);
        let k2 = fluid_kind_at(s2, wy);
        if (k1 == 2 && k2 == 1) || (k1 == 1 && k2 == 2) {
            return 2.0;
        }
        let fluid_diff = (s1.level - s2.level).abs();
        if s1.level == i32::MIN || s2.level == i32::MIN || fluid_diff == 0 {
            return 0.0;
        }
        let avg = 0.5 * (s1.level + s2.level) as f64;
        let y_off = (wy as f64 + 0.5) - avg;
        let half = fluid_diff as f64 / 2.0;
        let dist_from_edge = half - y_off.abs();

        let pressure = if y_off > 0.0 {
            if dist_from_edge > 0.0 {
                dist_from_edge / 1.5
            } else {
                dist_from_edge / 2.5
            }
        } else {
            let d = 3.0 + dist_from_edge;
            if d > 0.0 { d / 3.0 } else { d / 10.0 }
        };

        let barrier = if !(-2.0..=2.0).contains(&pressure) {
            0.0
        } else {
            if barrier_cache.is_nan() {
                *barrier_cache = noises[self.barrier_noise as usize]
                    .get_value_f32(wx as f64, (wy as f64) * 0.5, wz as f64) as f64;
            }
            *barrier_cache
        };
        2.0 * (barrier + pressure)
    }

    /// Precomputes the jittered `16x12x16` aquifer cell grid once per chunk (without exclusion).
    pub fn build_chunk_cache(&self, noises: &[NormalNoise], chunk_x: i32, chunk_z: i32) -> AquiferChunkCache {
        self.build_chunk_cache_with_exclusion(noises, chunk_x, chunk_z, -64, 8, 0, &[0.0; 256], &[], 0, 0)
    }

    /// Precomputes the jittered `16x12x16` aquifer cell grid with exact Vanilla 26.3
    /// `overworld.json` `aquifers.exclusion = min(-0.225 - erosion, max(depth - 0.9, 0.0))`.
    #[allow(clippy::too_many_arguments)]
    pub fn build_chunk_cache_with_exclusion(
        &self,
        noises: &[NormalNoise],
        chunk_x: i32,
        chunk_z: i32,
        min_y: i32,
        cell_h: usize,
        ny: usize,
        col_eros: &[f32; 256],
        depth_grid: &[f32],
        n_cols: usize,
        nz_cols: usize,
    ) -> AquiferChunkCache {
        let gx0 = ((chunk_x << 4) - 5).div_euclid(X_SPACING);
        let gz0 = ((chunk_z << 4) - 5).div_euclid(Z_SPACING);
        let mut cells = [FluidCell { cx: 0, cy: 0, cz: 0, level: i32::MIN, is_lava: false }; CACHE_GX * CACHE_GY * CACHE_GZ];

        for oz in 0..CACHE_GZ {
            let gz = gz0 + oz as i32;
            for oy in 0..CACHE_GY {
                let gy = CACHE_GY0 + oy as i32;
                for ox in 0..CACHE_GX {
                    let gx = gx0 + ox as i32;
                    let mut r = self.rng.at(gx, gy, gz);
                    let cx = gx * X_SPACING + r.next_i32_bound(X_OFFSET_MAX) as i32;
                    let cy = gy * Y_SPACING + r.next_i32_bound(Y_OFFSET_MAX) as i32;
                    let cz = gz * Z_SPACING + r.next_i32_bound(Z_OFFSET_MAX) as i32;

                    // Global fluid picker: below lava_level -> lava, else sea_level water
                    let (global_level, global_is_lava) = if cy <= self.lava_level {
                        (self.lava_level, true)
                    } else {
                        (self.sea_level, false)
                    };

                    // Exact Vanilla 26.3 `computeSurfaceLevel` bytecode (adjustSurfaceLevel = max_surface + 8)
                    let flooded = (noises[self.floodedness_noise as usize]
                        .get_value_f32(cx as f64, (cy as f64) * 0.67, cz as f64) as f64)
                        .clamp(-1.0, 1.0);
                    let dist = (self.sea_level + 8 - cy) as f64;
                    let factor = (1.0 - dist / 64.0).clamp(0.0, 1.0);
                    let global_thresh = -0.3 + (1.0 - factor) * 1.1;
                    let local_thresh = -0.8 + (1.0 - factor) * 1.2;

                    // Exact Vanilla 26.3 `overworld.json` aquifers.exclusion:
                    // min(-0.225 - erosion, max(depth - 0.9, 0.0)) > 0.0 -> dry air (i32::MIN)
                    let excluded = if !depth_grid.is_empty() && n_cols > 0 && nz_cols > 0 && ny > 0 {
                        let lx = (cx - (chunk_x << 4)).clamp(0, 15) as usize;
                        let lz = (cz - (chunk_z << 4)).clamp(0, 15) as usize;
                        let erosion = col_eros[lz * 16 + lx] as f64;
                        let gcx = (lx / 4).min(n_cols / nz_cols.max(1) - 1);
                        let gcz = (lz / 4).min(nz_cols - 1);
                        let gcy = ((cy - min_y).div_euclid(cell_h.max(1) as i32)).clamp(0, ny as i32 - 1) as usize;
                        let depth_idx = gcy * n_cols + gcx * nz_cols + gcz;
                        let depth = depth_grid.get(depth_idx).copied().unwrap_or(0.0) as f64;
                        let excl = (-0.225 - erosion).min((depth - 0.9).max(0.0));
                        excl > 0.0
                    } else {
                        false
                    };
                    let level = if excluded {
                        i32::MIN
                    } else if flooded - global_thresh > 0.0 {
                        global_level
                    } else if flooded - local_thresh > 0.0 {
                        self.compute_randomized_level(noises, cx, cy, cz, self.sea_level - 1)
                    } else {
                        i32::MIN
                    };
                    let is_lava = if level == i32::MIN {
                        false
                    } else {
                        self.compute_is_lava(noises, cx, cy, cz, global_is_lava, level)
                    };

                    let idx = (oz * CACHE_GY + oy) * CACHE_GX + ox;
                    cells[idx] = FluidCell { cx, cy, cz, level, is_lava };
                }
            }
        }
        AquiferChunkCache { gx0, gz0, cells }
    }

    /// Evaluates cached bytecode-exact Vanilla 26.3 `NoiseBasedAquifer` substance.
    #[inline(always)]
    pub fn compute_block_cached(
        &self,
        cache: &AquiferChunkCache,
        noises: &[NormalNoise],
        wx: i32,
        wy: i32,
        wz: i32,
        air: u32,
        water: u32,
        lava: u32,
        stone: u32,
    ) -> u32 {
        self.compute_block_with_density(cache, noises, wx, wy, wz, -0.5, air, water, lava, stone)
    }

    #[inline(always)]
    pub fn compute_block_with_density(
        &self,
        cache: &AquiferChunkCache,
        noises: &[NormalNoise],
        wx: i32,
        wy: i32,
        wz: i32,
        density: f64,
        air: u32,
        water: u32,
        lava: u32,
        stone: u32,
    ) -> u32 {
        if wy > self.sea_level {
            return air;
        }
        if wy <= self.lava_level {
            return lava;
        }
        // Real Vanilla 26.3 aquifer covers full -64..sea_level-1 range (no artificial wy >= 0 cutoff).

        let gx = (wx - 5).div_euclid(X_SPACING) - cache.gx0;
        let gy = (wy - 1).div_euclid(Y_SPACING) - CACHE_GY0;
        let gz = (wz - 5).div_euclid(Z_SPACING) - cache.gz0;

        if gx < 0 || gz < 0 || gy < 0 || gx + 1 >= CACHE_GX as i32 || gz + 1 >= CACHE_GZ as i32 || gy + 1 >= CACHE_GY as i32 {
            return air;
        }

        let empty = FluidCell { cx: 0, cy: 0, cz: 0, level: i32::MIN, is_lava: false };
        let (mut d1, mut d2, mut d3) = (i32::MAX, i32::MAX, i32::MAX);
        let (mut c1, mut c2, mut c3) = (empty, empty, empty);

        for oz in 0..=1 {
            let z_off = ((gz + oz) as usize) * CACHE_GY;
            for oy in 0..=1 {
                let y_off = (z_off + (gy + oy) as usize) * CACHE_GX;
                for ox in 0..=1 {
                    let cell = cache.cells[y_off + (gx + ox) as usize];
                    let dx = cell.cx - wx;
                    let dy = cell.cy - wy;
                    let dz = cell.cz - wz;
                    let dist_sq = dx * dx + dy * dy + dz * dz;
                    if dist_sq < d1 {
                        d3 = d2; c3 = c2;
                        d2 = d1; c2 = c1;
                        d1 = dist_sq; c1 = cell;
                    } else if dist_sq < d2 {
                        d3 = d2; c3 = c2;
                        d2 = dist_sq; c2 = cell;
                    } else if dist_sq < d3 {
                        d3 = dist_sq; c3 = cell;
                    }
                }
            }
        }

        let block1 = match fluid_kind_at(c1, wy) {
            2 => lava,
            1 => water,
            _ => air,
        };
        if block1 == air {
            return air;
        }

        // Seal ALL fluid-to-dry Voronoi boundaries (2-cell edges AND 3-cell corners) with stone
        let sim12 = similarity(d1, d2);
        let sim13 = similarity(d1, d3);
        let sim23 = similarity(d2, d3);
        if (c2.level == i32::MIN && sim12 > 0.0)
            || (c3.level == i32::MIN && (sim13 > 0.0 || sim23 > 0.0))
        {
            return stone;
        }
        // Exact Vanilla 26.3 3-cell barrier pressure checks
        if sim12 > 0.0 {
            let mut barrier_cache = f64::NAN;
            let p12 = sim12 * self.calculate_pressure(noises, wx, wy, wz, &mut barrier_cache, c1, c2);
            if density + p12 >= 0.0 {
                return stone;
            }
            if sim13 > 0.0 {
                let p13 = sim12 * sim13 * self.calculate_pressure(noises, wx, wy, wz, &mut barrier_cache, c1, c3);
                if density + p13 >= 0.0 {
                    return stone;
                }
            }
            if sim23 > 0.0 {
                let p23 = sim12 * sim23 * self.calculate_pressure(noises, wx, wy, wz, &mut barrier_cache, c2, c3);
                if density + p23 >= 0.0 {
                    return stone;
                }
            }
        }
        block1
    }
}
