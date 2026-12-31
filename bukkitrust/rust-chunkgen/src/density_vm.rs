//! Flat register-based bytecode VM for Minecraft `DensityFunction` ASTs.
//!
//! v0.8.0:
//! - Compile-time 2D-vs-3D dependency analysis (`is_3d: Vec<bool>`) hoists 2D ops
//!   once per `(x, z)` column (49x fewer 2D noise calls).
//! - Octave-major column-Y batch evaluation (`eval_column_3d_batch`) evaluates each
//!   3D noise/op across all `ny` vertical cell corners in a single contiguous L1-hot pass,
//!   hoisting X/Z `wrap_fast`, `floor`, `smoothstep`, and permutation lookups out of the Y loop.
//! - Lazy cave evaluation (`ops_cave`) still runs only on solid underground cells.

use crate::json::Json;
use crate::noise::{BlendedNoise, NormalNoise};
use crate::random::Xoroshiro128PlusPlus;
use std::collections::HashMap;

#[derive(Clone, Debug)]
pub enum SplineValue {
    Const(f64),
    Reg(u16),
}

#[derive(Clone, Debug)]
pub struct SplinePoint {
    pub location: f64,
    pub value: SplineValue,
    pub derivative: f64,
}

#[derive(Clone, Debug)]
pub enum Op {
    Const(f64),
    Noise {
        noise_idx: u16,
        xz_scale: f64,
        y_scale: f64,
    },
    ShiftedNoise {
        noise_idx: u16,
        xz_scale: f64,
        y_scale: f64,
        shift_x: u16,
        shift_y: u16,
        shift_z: u16,
    },
    YClampedGradient {
        from_y: f64,
        to_y: f64,
        from_value: f64,
        to_value: f64,
    },
    DistanceToPoint {
        px: f64,
        py: f64,
        pz: f64,
    },
    FindTopSurface {
        density: u16,
        upper_bound: u16,
        lower_bound: i32,
        cell_height: i32,
    },
    Add(u16, u16),
    Sub(u16, u16),
    Mul(u16, u16),
    Div(u16, u16),
    Reciprocal(u16),
    Lerp(u16, u16, u16),
    Min(u16, u16),
    Max(u16, u16),
    Abs(u16),
    Square(u16),
    Cube(u16),
    HalfNegative(u16),
    QuarterNegative(u16),
    Squeeze(u16),
    Clamp {
        src: u16,
        min: f64,
        max: f64,
    },
    RangeChoice {
        input: u16,
        min_inc: f64,
        max_exc: f64,
        when_in: u16,
        when_out: u16,
    },
    Spline {
        coord: u16,
        points: Vec<SplinePoint>,
    },
    Cache2D(u16),
    ShiftB { noise_idx: u16 },
    OldBlendedNoise(u16),
}

#[derive(Clone, Debug)]
pub struct DensityProgram {
    pub ops: Vec<Op>,
    /// True if op[i] depends on Y (directly or transitively). False => hoistable to 2D column pass!
    pub is_3d: Vec<bool>,
    pub final_density_reg: u16,
    pub temperature_reg: u16,
    pub vegetation_reg: u16,
    pub continents_reg: u16,
    pub erosion_reg: u16,
    pub ridges_reg: u16,
    pub depth_reg: u16,
    pub cave_cheese_reg: Option<u16>,
    pub cave_spaghetti_reg: Option<u16>,
    /// Pre-computed register indices for 2D column pass, 3D terrain pass, and 3D cave-only pass.
    pub ops_2d: Vec<u16>,
    pub ops_3d: Vec<u16>,
    pub ops_cave: Vec<u16>,
    pub blended: Vec<BlendedNoise>,
}

impl DensityProgram {
    /// Evaluate ONLY 2D column-invariant ops once per `(x, z)`.
    #[inline(always)]
    pub fn eval_column_2d(&self, noises: &[NormalNoise], x: f64, z: f64, regs: &mut [f64]) {
        for &idx in &self.ops_2d {
            let i = idx as usize;
            regs[i] = eval_op(&self.ops[i], noises, &self.blended, x, 0.0, z, regs);
        }
    }

    /// Evaluate ONLY terrain Y-dependent ops (skips cave noises in the sky!).
    #[inline(always)]
    pub fn eval_cell_3d(&self, noises: &[NormalNoise], x: f64, y: f64, z: f64, regs: &mut [f64]) {
        for &idx in &self.ops_3d {
            let i = idx as usize;
            regs[i] = eval_op(&self.ops[i], noises, &self.blended, x, y, z, regs);
        }
    }

    /// Evaluate cave-only 3D ops strictly below the cave cutoff height.
    #[inline(always)]
    pub fn eval_caves_3d(&self, noises: &[NormalNoise], x: f64, y: f64, z: f64, regs: &mut [f64]) {
        for &idx in &self.ops_cave {
            let i = idx as usize;
            regs[i] = eval_op(&self.ops[i], noises, &self.blended, x, y, z, regs);
        }
    }

    #[inline(always)]
    pub fn eval_column_2d_f32(&self, noises: &[NormalNoise], x: f64, z: f64, regs: &mut [f32]) {
        for &idx in &self.ops_2d {
            let i = idx as usize;
            regs[i] = eval_op_f32(&self.ops[i], noises, &self.blended, x, 0.0, z, regs);
        }
    }

    #[inline(always)]
    pub fn eval_cell_3d_f32(&self, noises: &[NormalNoise], x: f64, y: f64, z: f64, regs: &mut [f32]) {
        for &idx in &self.ops_3d {
            let i = idx as usize;
            regs[i] = eval_op_f32(&self.ops[i], noises, &self.blended, x, y, z, regs);
        }
    }

    #[inline(always)]
    pub fn eval_caves_3d_f32(&self, noises: &[NormalNoise], x: f64, y: f64, z: f64, regs: &mut [f32]) {
        for &idx in &self.ops_cave {
            let i = idx as usize;
            regs[i] = eval_op_f32(&self.ops[i], noises, &self.blended, x, y, z, regs);
        }
    }

    /// Octave-major column-Y batch evaluation for 3D terrain ops.
    /// `regs_2d` holds the already-evaluated 2D registers for `(x, z)`.
    /// `col_regs` has length `ops.len() * ny` (row-major by op index, contiguous along Y).
    /// After returning, the final density values for `cy in 0..ny` live in
    /// `col_regs[final_density_reg * ny .. (final_density_reg + 1) * ny]`.
    #[inline(always)]
    pub fn eval_column_3d_batch(
        &self,
        noises: &[NormalNoise],
        x: f64,
        z: f64,
        y_start: f64,
        y_step: f64,
        ny: usize,
        regs_2d: &[f32],
        col_regs: &mut [f32],
    ) {
        // Seed 2D ops that may be referenced by 3D ops (fast memcpy/fill only for used regs).
        for &idx in &self.ops_2d {
            let i = idx as usize;
            let v = regs_2d[i];
            col_regs[i * ny..(i + 1) * ny].fill(v);
        }

        for &idx in &self.ops_3d {
            let i = idx as usize;
            let dst_start = i * ny;
            match self.ops[i] {
                Op::Const(c) => {
                    col_regs[dst_start..dst_start + ny].fill(c as f32);
                }
                Op::Noise {
                    noise_idx,
                    xz_scale,
                    y_scale,
                } => {
                    noises[noise_idx as usize].fill_column_y(
                        x * xz_scale,
                        z * xz_scale,
                        y_start * y_scale,
                        y_step * y_scale,
                        &mut col_regs[dst_start..dst_start + ny],
                    );
                }
                Op::ShiftedNoise {
                    noise_idx,
                    xz_scale,
                    y_scale,
                    shift_x,
                    shift_y,
                    shift_z,
                } => {
                    let sx_i = shift_x as usize;
                    let sy_i = shift_y as usize;
                    let sz_i = shift_z as usize;
                    if !self.is_3d[sx_i] && !self.is_3d[sy_i] && !self.is_3d[sz_i] {
                        noises[noise_idx as usize].fill_column_y(
                            x * xz_scale + regs_2d[sx_i] as f64,
                            z * xz_scale + regs_2d[sz_i] as f64,
                            y_start * y_scale + regs_2d[sy_i] as f64,
                            y_step * y_scale,
                            &mut col_regs[dst_start..dst_start + ny],
                        );
                    } else {
                        let n = &noises[noise_idx as usize];
                        for cy in 0..ny {
                            let wy = y_start + (cy as f64) * y_step;
                            let val = n.get_value_f32(
                                x * xz_scale + col_regs[sx_i * ny + cy] as f64,
                                wy * y_scale + col_regs[sy_i * ny + cy] as f64,
                                z * xz_scale + col_regs[sz_i * ny + cy] as f64,
                            );
                            col_regs[dst_start + cy] = val;
                        }
                    }
                }
                Op::YClampedGradient {
                    from_y,
                    to_y,
                    from_value,
                    to_value,
                } => {
                    let fy = from_y as f32;
                    let ty = to_y as f32;
                    let fv = from_value as f32;
                    let tv = to_value as f32;
                    let inv_span = (1.0 / (to_y - from_y)) as f32;
                    let dv = tv - fv;
                    let ys = y_start as f32;
                    let yst = y_step as f32;
                    for cy in 0..ny {
                        let y = ys + (cy as f32) * yst;
                        col_regs[dst_start + cy] = if y <= fy {
                            fv
                        } else if y >= ty {
                            tv
                        } else {
                            fv + (y - fy) * inv_span * dv
                        };
                    }
                }
                Op::DistanceToPoint { px, py, pz } => {
                    let dx = x - px;
                    let dz = z - pz;
                    let d2_xz = dx * dx + dz * dz;
                    for cy in 0..ny {
                        let dy = (y_start + (cy as f64) * y_step) - py;
                        col_regs[dst_start + cy] = (d2_xz + dy * dy).sqrt() as f32;
                    }
                }
                Op::FindTopSurface { density, upper_bound, lower_bound, cell_height } => {
                    let sd = (density as usize) * ny;
                    let su = (upper_bound as usize) * ny;
                    let ch = cell_height.max(1) as f64;
                    let ub = col_regs[su] as f64;
                    let ub_snapped = (ub / ch).floor() * ch;
                    let lb = lower_bound as f64;
                    let mut found = lb as f32;
                    for cy in (0..ny).rev() {
                        let y = y_start + (cy as f64) * y_step;
                        if y <= ub_snapped && y >= lb && col_regs[sd + cy] > 0.0 {
                            found = y as f32;
                            break;
                        }
                    }
                    col_regs[dst_start..dst_start + ny].fill(found);
                }
                Op::Add(a, b) => {
                    let sa = (a as usize) * ny;
                    let sb = (b as usize) * ny;
                    for cy in 0..ny {
                        col_regs[dst_start + cy] = col_regs[sa + cy] + col_regs[sb + cy];
                    }
                }
                Op::Sub(a, b) => {
                    let sa = (a as usize) * ny;
                    let sb = (b as usize) * ny;
                    for cy in 0..ny {
                        col_regs[dst_start + cy] = col_regs[sa + cy] - col_regs[sb + cy];
                    }
                }
                Op::Div(a, b) => {
                    let sa = (a as usize) * ny;
                    let sb = (b as usize) * ny;
                    for cy in 0..ny {
                        let d = col_regs[sb + cy];
                        col_regs[dst_start + cy] = if d != 0.0 { col_regs[sa + cy] / d } else { 0.0 };
                    }
                }
                Op::Reciprocal(a) => {
                    let sa = (a as usize) * ny;
                    for cy in 0..ny {
                        let v = col_regs[sa + cy];
                        col_regs[dst_start + cy] = if v != 0.0 { 1.0 / v } else { 0.0 };
                    }
                }
                Op::Lerp(a, b, t) => {
                    let sa = (a as usize) * ny;
                    let sb = (b as usize) * ny;
                    let st = (t as usize) * ny;
                    for cy in 0..ny {
                        let va = col_regs[sa + cy];
                        col_regs[dst_start + cy] = va + col_regs[st + cy] * (col_regs[sb + cy] - va);
                    }
                }
                Op::Mul(a, b) => {
                    let sa = (a as usize) * ny;
                    let sb = (b as usize) * ny;
                    for cy in 0..ny {
                        col_regs[dst_start + cy] = col_regs[sa + cy] * col_regs[sb + cy];
                    }
                }
                Op::Min(a, b) => {
                    let sa = (a as usize) * ny;
                    let sb = (b as usize) * ny;
                    for cy in 0..ny {
                        col_regs[dst_start + cy] = col_regs[sa + cy].min(col_regs[sb + cy]);
                    }
                }
                Op::Max(a, b) => {
                    let sa = (a as usize) * ny;
                    let sb = (b as usize) * ny;
                    for cy in 0..ny {
                        col_regs[dst_start + cy] = col_regs[sa + cy].max(col_regs[sb + cy]);
                    }
                }
                Op::Abs(a) => {
                    let sa = (a as usize) * ny;
                    for cy in 0..ny {
                        col_regs[dst_start + cy] = col_regs[sa + cy].abs();
                    }
                }
                Op::Square(a) => {
                    let sa = (a as usize) * ny;
                    for cy in 0..ny {
                        let v = col_regs[sa + cy];
                        col_regs[dst_start + cy] = v * v;
                    }
                }
                Op::Cube(a) => {
                    let sa = (a as usize) * ny;
                    for cy in 0..ny {
                        let v = col_regs[sa + cy];
                        col_regs[dst_start + cy] = v * v * v;
                    }
                }
                Op::HalfNegative(a) => {
                    let sa = (a as usize) * ny;
                    for cy in 0..ny {
                        let v = col_regs[sa + cy];
                        col_regs[dst_start + cy] = if v > 0.0 { v } else { v * 0.5 };
                    }
                }
                Op::QuarterNegative(a) => {
                    let sa = (a as usize) * ny;
                    for cy in 0..ny {
                        let v = col_regs[sa + cy];
                        col_regs[dst_start + cy] = if v > 0.0 { v } else { v * 0.25 };
                    }
                }
                Op::Squeeze(a) => {
                    let sa = (a as usize) * ny;
                    for cy in 0..ny {
                        let v = col_regs[sa + cy].clamp(-1.0, 1.0);
                        col_regs[dst_start + cy] = v * 0.5 - v * v * v / 24.0;
                    }
                }
                Op::Clamp { src, min, max } => {
                    let sa = (src as usize) * ny;
                    let lo = min as f32;
                    let hi = max as f32;
                    for cy in 0..ny {
                        col_regs[dst_start + cy] = col_regs[sa + cy].clamp(lo, hi);
                    }
                }
                Op::RangeChoice {
                    input,
                    min_inc,
                    max_exc,
                    when_in,
                    when_out,
                } => {
                    let si = (input as usize) * ny;
                    let wi = (when_in as usize) * ny;
                    let wo = (when_out as usize) * ny;
                    let lo = min_inc as f32;
                    let hi = max_exc as f32;
                    for cy in 0..ny {
                        let v = col_regs[si + cy];
                        col_regs[dst_start + cy] = if v >= lo && v < hi {
                            col_regs[wi + cy]
                        } else {
                            col_regs[wo + cy]
                        };
                    }
                }
                Op::Spline { coord, ref points } => {
                    let sc = (coord as usize) * ny;
                    for cy in 0..ny {
                        let val = eval_spline_strided(col_regs[sc + cy] as f64, points, col_regs, ny, cy) as f32;
                        col_regs[dst_start + cy] = val;
                    }
                }
                Op::Cache2D(src) => {
                    let sa = (src as usize) * ny;
                    for cy in 0..ny {
                        col_regs[dst_start + cy] = col_regs[sa + cy];
                    }
                }
                Op::ShiftB { noise_idx } => {
                    let v = noises[noise_idx as usize].get_value_f32(z * 0.25, x * 0.25, 0.0) * 4.0;
                    col_regs[dst_start..dst_start + ny].fill(v);
                }
                Op::OldBlendedNoise(bi) => {
                    let bn = &self.blended[bi as usize];
                    bn.fill_column_y(x, z, y_start, y_step, &mut col_regs[dst_start..dst_start + ny]);
                }
            }
        }
    }

    /// Full chunk-volume octave-major batch evaluation (`n_cols` columns x `ny` Y levels).
    /// `regs_2d` is column-major `[col * ops_len + op]`.
    /// `grid_regs` is `[op * (ny * n_cols) + cy * n_cols + col]`.
    #[inline(always)]
    pub fn eval_grid_3d_batch(
        &self,
        noises: &[NormalNoise],
        xs: &[f64],
        zs: &[f64],
        y_start: f64,
        y_step: f64,
        ny: usize,
        regs_2d: &[f32],
        grid_regs: &mut [f32],
    ) {
        let n_cols = xs.len();
        let vol = ny * n_cols;
        let ops_len = self.ops.len();

        // Broadcast 2D register values for each column across Y.
        for &idx in &self.ops_2d {
            let i = idx as usize;
            let dst = &mut grid_regs[i * vol..(i + 1) * vol];
            for cy in 0..ny {
                let row = &mut dst[cy * n_cols..(cy + 1) * n_cols];
                for c in 0..n_cols {
                    row[c] = regs_2d[c * ops_len + i];
                }
            }
        }

        let mut sxs = [0.0f64; 25];
        let mut szs = [0.0f64; 25];

        for &idx in &self.ops_3d {
            let i = idx as usize;
            let dst_start = i * vol;
            match self.ops[i] {
                Op::Const(c) => {
                    grid_regs[dst_start..dst_start + vol].fill(c as f32);
                }
                Op::Noise {
                    noise_idx,
                    xz_scale,
                    y_scale,
                } => {
                    for c in 0..n_cols {
                        sxs[c] = xs[c] * xz_scale;
                        szs[c] = zs[c] * xz_scale;
                    }
                    noises[noise_idx as usize].fill_grid(
                        &sxs[..n_cols],
                        &szs[..n_cols],
                        y_start * y_scale,
                        y_step * y_scale,
                        ny,
                        &mut grid_regs[dst_start..dst_start + vol],
                    );
                }
                Op::ShiftedNoise {
                    noise_idx,
                    xz_scale,
                    y_scale,
                    shift_x,
                    shift_y,
                    shift_z,
                } => {
                    let sx_i = shift_x as usize;
                    let sy_i = shift_y as usize;
                    let sz_i = shift_z as usize;
                    let n = &noises[noise_idx as usize];
                    if !self.is_3d[sx_i] && !self.is_3d[sy_i] && !self.is_3d[sz_i] {
                        let same_y = (1..n_cols).all(|c| {
                            regs_2d[c * ops_len + sy_i] == regs_2d[sy_i]
                        });
                        if same_y {
                            for c in 0..n_cols {
                                sxs[c] = xs[c] * xz_scale + regs_2d[c * ops_len + sx_i] as f64;
                                szs[c] = zs[c] * xz_scale + regs_2d[c * ops_len + sz_i] as f64;
                            }
                            n.fill_grid(
                                &sxs[..n_cols],
                                &szs[..n_cols],
                                y_start * y_scale + regs_2d[sy_i] as f64,
                                y_step * y_scale,
                                ny,
                                &mut grid_regs[dst_start..dst_start + vol],
                            );
                        } else {
                            let mut col_tmp = [0.0f32; 128];
                            for c in 0..n_cols {
                                let base = c * ops_len;
                                n.fill_column_y(
                                    xs[c] * xz_scale + regs_2d[base + sx_i] as f64,
                                    zs[c] * xz_scale + regs_2d[base + sz_i] as f64,
                                    y_start * y_scale + regs_2d[base + sy_i] as f64,
                                    y_step * y_scale,
                                    &mut col_tmp[..ny],
                                );
                                for cy in 0..ny {
                                    grid_regs[dst_start + cy * n_cols + c] = col_tmp[cy];
                                }
                            }
                        }
                    } else {
                        for cy in 0..ny {
                            let wy = y_start + (cy as f64) * y_step;
                            for c in 0..n_cols {
                                let cell = cy * n_cols + c;
                                let val = n.get_value_f32(
                                    xs[c] * xz_scale + grid_regs[sx_i * vol + cell] as f64,
                                    wy * y_scale + grid_regs[sy_i * vol + cell] as f64,
                                    zs[c] * xz_scale + grid_regs[sz_i * vol + cell] as f64,
                                );
                                grid_regs[dst_start + cell] = val;
                            }
                        }
                    }
                }
                Op::YClampedGradient {
                    from_y,
                    to_y,
                    from_value,
                    to_value,
                } => {
                    let fy = from_y as f32;
                    let ty = to_y as f32;
                    let fv = from_value as f32;
                    let tv = to_value as f32;
                    let inv_span = (1.0 / (to_y - from_y)) as f32;
                    let dv = tv - fv;
                    let ys = y_start as f32;
                    let yst = y_step as f32;
                    for cy in 0..ny {
                        let y = ys + (cy as f32) * yst;
                        let val = if y <= fy {
                            fv
                        } else if y >= ty {
                            tv
                        } else {
                            fv + (y - fy) * inv_span * dv
                        };
                        grid_regs[dst_start + cy * n_cols..dst_start + (cy + 1) * n_cols].fill(val);
                    }
                }
                Op::DistanceToPoint { px, py, pz } => {
                    for cy in 0..ny {
                        let dy = (y_start + (cy as f64) * y_step) - py;
                        let dy2 = dy * dy;
                        let row = dst_start + cy * n_cols;
                        for col in 0..n_cols {
                            let dx = xs[col] - px;
                            let dz = zs[col] - pz;
                            grid_regs[row + col] = (dx * dx + dy2 + dz * dz).sqrt() as f32;
                        }
                    }
                }
                Op::FindTopSurface { density, upper_bound, lower_bound, cell_height } => {
                    let sd = (density as usize) * vol;
                    let su = (upper_bound as usize) * vol;
                    let ch = cell_height.max(1) as f64;
                    let lb = lower_bound as f64;
                    for col in 0..n_cols {
                        let ub = grid_regs[su + col] as f64;
                        let ub_snapped = (ub / ch).floor() * ch;
                        let mut found = lb as f32;
                        for cy in (0..ny).rev() {
                            let y = y_start + (cy as f64) * y_step;
                            if y <= ub_snapped && y >= lb && grid_regs[sd + cy * n_cols + col] > 0.0 {
                                found = y as f32;
                                break;
                            }
                        }
                        for cy in 0..ny {
                            grid_regs[dst_start + cy * n_cols + col] = found;
                        }
                    }
                }
                Op::Add(a, b) => {
                    let sa = (a as usize) * vol;
                    let sb = (b as usize) * vol;
                    for k in 0..vol {
                        grid_regs[dst_start + k] = grid_regs[sa + k] + grid_regs[sb + k];
                    }
                }
                Op::Sub(a, b) => {
                    let sa = (a as usize) * vol;
                    let sb = (b as usize) * vol;
                    for k in 0..vol {
                        grid_regs[dst_start + k] = grid_regs[sa + k] - grid_regs[sb + k];
                    }
                }
                Op::Div(a, b) => {
                    let sa = (a as usize) * vol;
                    let sb = (b as usize) * vol;
                    for k in 0..vol {
                        let d = grid_regs[sb + k];
                        grid_regs[dst_start + k] = if d != 0.0 { grid_regs[sa + k] / d } else { 0.0 };
                    }
                }
                Op::Reciprocal(a) => {
                    let sa = (a as usize) * vol;
                    for k in 0..vol {
                        let v = grid_regs[sa + k];
                        grid_regs[dst_start + k] = if v != 0.0 { 1.0 / v } else { 0.0 };
                    }
                }
                Op::Lerp(a, b, t) => {
                    let sa = (a as usize) * vol;
                    let sb = (b as usize) * vol;
                    let st = (t as usize) * vol;
                    for k in 0..vol {
                        let va = grid_regs[sa + k];
                        grid_regs[dst_start + k] = va + grid_regs[st + k] * (grid_regs[sb + k] - va);
                    }
                }
                Op::Mul(a, b) => {
                    let sa = (a as usize) * vol;
                    let sb = (b as usize) * vol;
                    for k in 0..vol {
                        grid_regs[dst_start + k] = grid_regs[sa + k] * grid_regs[sb + k];
                    }
                }
                Op::Min(a, b) => {
                    let sa = (a as usize) * vol;
                    let sb = (b as usize) * vol;
                    for k in 0..vol {
                        grid_regs[dst_start + k] = grid_regs[sa + k].min(grid_regs[sb + k]);
                    }
                }
                Op::Max(a, b) => {
                    let sa = (a as usize) * vol;
                    let sb = (b as usize) * vol;
                    for k in 0..vol {
                        grid_regs[dst_start + k] = grid_regs[sa + k].max(grid_regs[sb + k]);
                    }
                }
                Op::Abs(a) => {
                    let sa = (a as usize) * vol;
                    for k in 0..vol {
                        grid_regs[dst_start + k] = grid_regs[sa + k].abs();
                    }
                }
                Op::Square(a) => {
                    let sa = (a as usize) * vol;
                    for k in 0..vol {
                        let v = grid_regs[sa + k];
                        grid_regs[dst_start + k] = v * v;
                    }
                }
                Op::Cube(a) => {
                    let sa = (a as usize) * vol;
                    for k in 0..vol {
                        let v = grid_regs[sa + k];
                        grid_regs[dst_start + k] = v * v * v;
                    }
                }
                Op::HalfNegative(a) => {
                    let sa = (a as usize) * vol;
                    for k in 0..vol {
                        let v = grid_regs[sa + k];
                        grid_regs[dst_start + k] = if v > 0.0 { v } else { v * 0.5 };
                    }
                }
                Op::QuarterNegative(a) => {
                    let sa = (a as usize) * vol;
                    for k in 0..vol {
                        let v = grid_regs[sa + k];
                        grid_regs[dst_start + k] = if v > 0.0 { v } else { v * 0.25 };
                    }
                }
                Op::Squeeze(a) => {
                    let sa = (a as usize) * vol;
                    for k in 0..vol {
                        let v = grid_regs[sa + k].clamp(-1.0, 1.0);
                        grid_regs[dst_start + k] = v * 0.5 - v * v * v / 24.0;
                    }
                }
                Op::Clamp { src, min, max } => {
                    let sa = (src as usize) * vol;
                    let lo = min as f32;
                    let hi = max as f32;
                    for k in 0..vol {
                        grid_regs[dst_start + k] = grid_regs[sa + k].clamp(lo, hi);
                    }
                }
                Op::RangeChoice {
                    input,
                    min_inc,
                    max_exc,
                    when_in,
                    when_out,
                } => {
                    let si = (input as usize) * vol;
                    let wi = (when_in as usize) * vol;
                    let wo = (when_out as usize) * vol;
                    let lo = min_inc as f32;
                    let hi = max_exc as f32;
                    for k in 0..vol {
                        let v = grid_regs[si + k];
                        grid_regs[dst_start + k] = if v >= lo && v < hi {
                            grid_regs[wi + k]
                        } else {
                            grid_regs[wo + k]
                        };
                    }
                }
                Op::Spline { coord, ref points } => {
                    let sc = (coord as usize) * vol;
                    for k in 0..vol {
                        let val = eval_spline_strided(grid_regs[sc + k] as f64, points, grid_regs, vol, k) as f32;
                        grid_regs[dst_start + k] = val;
                    }
                }
                Op::Cache2D(src) => {
                    let sa = (src as usize) * vol;
                    for k in 0..vol {
                        grid_regs[dst_start + k] = grid_regs[sa + k];
                    }
                }
                Op::ShiftB { noise_idx } => {
                    let n = &noises[noise_idx as usize];
                    for c in 0..n_cols {
                        let v = n.get_value_f32(zs[c] * 0.25, xs[c] * 0.25, 0.0) * 4.0;
                        for cy in 0..ny {
                            grid_regs[dst_start + cy * n_cols + c] = v;
                        }
                    }
                }
                Op::OldBlendedNoise(bi) => {
                    let bn = &self.blended[bi as usize];
                    let total = ny * n_cols;
                    bn.fill_grid(xs, zs, y_start, y_step, ny, &mut grid_regs[dst_start..dst_start + total]);
                }
            }
        }
    }

    #[inline(always)]
    pub fn eval_all(&self, noises: &[NormalNoise], x: f64, y: f64, z: f64, regs: &mut [f64]) {
        self.eval_column_2d(noises, x, z, regs);
        self.eval_cell_3d(noises, x, y, z, regs);
    }
}

#[inline(always)]
fn eval_op(op: &Op, noises: &[NormalNoise], blended: &[BlendedNoise], x: f64, y: f64, z: f64, regs: &[f64]) -> f64 {
    match *op {
        Op::Const(c) => c,
        Op::Noise {
            noise_idx,
            xz_scale,
            y_scale,
        } => noises[noise_idx as usize].get_value(x * xz_scale, y * y_scale, z * xz_scale),
        Op::ShiftedNoise {
            noise_idx,
            xz_scale,
            y_scale,
            shift_x,
            shift_y,
            shift_z,
        } => noises[noise_idx as usize].get_value(
            x * xz_scale + regs[shift_x as usize],
            y * y_scale + regs[shift_y as usize],
            z * xz_scale + regs[shift_z as usize],
        ),
        Op::YClampedGradient {
            from_y,
            to_y,
            from_value,
            to_value,
        } => {
            if y <= from_y {
                from_value
            } else if y >= to_y {
                to_value
            } else {
                let t = (y - from_y) / (to_y - from_y);
                from_value + t * (to_value - from_value)
            }
        }
        Op::DistanceToPoint { px, py, pz } => {
            let dx = x - px;
            let dy = y - py;
            let dz = z - pz;
            (dx * dx + dy * dy + dz * dz).sqrt()
        }
        Op::FindTopSurface { density, upper_bound, lower_bound, cell_height } => {
            let ch = cell_height.max(1) as f64;
            let ub = (regs[upper_bound as usize] / ch).floor() * ch;
            let lb = lower_bound as f64;
            if y <= ub && y >= lb && regs[density as usize] > 0.0 { y } else { lb }
        }
        Op::Add(a, b) => regs[a as usize] + regs[b as usize],
        Op::Sub(a, b) => regs[a as usize] - regs[b as usize],
        Op::Div(a, b) => { let d = regs[b as usize]; if d != 0.0 { regs[a as usize] / d } else { 0.0 } }
        Op::Reciprocal(a) => { let v = regs[a as usize]; if v != 0.0 { 1.0 / v } else { 0.0 } }
        Op::Lerp(a, b, t) => { let va = regs[a as usize]; va + regs[t as usize] * (regs[b as usize] - va) }
        Op::Mul(a, b) => regs[a as usize] * regs[b as usize],
        Op::Min(a, b) => regs[a as usize].min(regs[b as usize]),
        Op::Max(a, b) => regs[a as usize].max(regs[b as usize]),
        Op::Abs(a) => regs[a as usize].abs(),
        Op::Square(a) => {
            let v = regs[a as usize];
            v * v
        }
        Op::Cube(a) => {
            let v = regs[a as usize];
            v * v * v
        }
        Op::HalfNegative(a) => {
            let v = regs[a as usize];
            if v > 0.0 { v } else { v * 0.5 }
        }
        Op::QuarterNegative(a) => {
            let v = regs[a as usize];
            if v > 0.0 { v } else { v * 0.25 }
        }
        Op::Squeeze(a) => {
            let v = regs[a as usize].clamp(-1.0, 1.0);
            v * 0.5 - v * v * v / 24.0
        }
        Op::Clamp { src, min, max } => regs[src as usize].clamp(min, max),
        Op::RangeChoice {
            input,
            min_inc,
            max_exc,
            when_in,
            when_out,
        } => {
            let v = regs[input as usize];
            if v >= min_inc && v < max_exc {
                regs[when_in as usize]
            } else {
                regs[when_out as usize]
            }
        }
        Op::Spline { coord, ref points } => eval_spline_f64_regs(regs[coord as usize], points, regs),
        Op::Cache2D(src) => regs[src as usize],
        Op::ShiftB { noise_idx } => (noises[noise_idx as usize].get_value(z * 0.25, x * 0.25, 0.0)) * 4.0,
        Op::OldBlendedNoise(bi) => blended[bi as usize].sample_f32(x, y, z) as f64,
    }
}

#[inline(always)]
fn eval_spline_core(x: f64, points: &[SplinePoint], mut get_val: impl FnMut(&SplineValue) -> f64) -> f64 {
    if points.is_empty() {
        return 0.0;
    }
    if x <= points[0].location {
        let p = &points[0];
        return get_val(&p.value) + p.derivative * (x - p.location);
    }
    let last = &points[points.len() - 1];
    if x >= last.location {
        return get_val(&last.value) + last.derivative * (x - last.location);
    }
    let mut lo = 0usize;
    while lo + 1 < points.len() && points[lo + 1].location < x {
        lo += 1;
    }
    let p0 = &points[lo];
    let p1 = &points[lo + 1];
    let v0 = get_val(&p0.value);
    let v1 = get_val(&p1.value);
    let span = p1.location - p0.location;
    if span == 0.0 {
        return v0;
    }
    let t = (x - p0.location) / span;
    let d1 = p0.derivative * span - (v1 - v0);
    let d2 = -p1.derivative * span + (v1 - v0);
    let linear = v0 + t * (v1 - v0);
    linear + t * (1.0 - t) * (d1 * (1.0 - t) + d2 * t)
}

#[inline(always)]
fn eval_spline_f64_regs(x: f64, points: &[SplinePoint], regs: &[f64]) -> f64 {
    eval_spline_core(x, points, |v| match *v {
        SplineValue::Const(c) => c,
        SplineValue::Reg(r) => regs[r as usize],
    })
}

#[inline(always)]
fn eval_spline_f32_regs(x: f64, points: &[SplinePoint], regs: &[f32]) -> f64 {
    eval_spline_core(x, points, |v| match *v {
        SplineValue::Const(c) => c,
        SplineValue::Reg(r) => regs[r as usize] as f64,
    })
}

#[inline(always)]
fn eval_spline_strided(x: f64, points: &[SplinePoint], regs: &[f32], stride: usize, idx: usize) -> f64 {
    eval_spline_core(x, points, |v| match *v {
        SplineValue::Const(c) => c,
        SplineValue::Reg(r) => regs[(r as usize) * stride + idx] as f64,
    })
}

pub struct Compiler<'a> {
    noise_ids: &'a HashMap<String, u16>,
    defs: &'a HashMap<String, Json>,
    ops: Vec<Op>,
    cse: HashMap<String, u16>,
    named_regs: HashMap<String, u16>,
    blended: Vec<BlendedNoise>,
    terrain_rng: Option<Xoroshiro128PlusPlus>,
}

impl<'a> Compiler<'a> {
    pub fn new(noise_ids: &'a HashMap<String, u16>, defs: &'a HashMap<String, Json>) -> Self {
        Self {
            noise_ids,
            defs,
            ops: Vec::with_capacity(64),
            cse: HashMap::new(),
            named_regs: HashMap::new(),
            blended: Vec::new(),
            terrain_rng: None,
        }
    }

    pub fn set_terrain_rng(&mut self, rng: Xoroshiro128PlusPlus) {
        self.terrain_rng = Some(rng);
    }

    fn emit(&mut self, key: String, op: Op) -> u16 {
        if let Some(&reg) = self.cse.get(&key) {
            return reg;
        }
        let reg = self.ops.len() as u16;
        self.ops.push(op);
        self.cse.insert(key, reg);
        reg
    }

    pub fn compile_node(&mut self, node: &Json) -> Result<u16, String> {
        match node {
            Json::Num(n) => Ok(self.emit(format!("c:{:.17}", n), Op::Const(*n))),
            Json::Str(name) => {
                if let Some(&r) = self.named_regs.get(name) {
                    return Ok(r);
                }
                let def = self
                    .defs
                    .get(name)
                    .or_else(|| name.strip_prefix("minecraft:").and_then(|s| self.defs.get(s)))
                    .ok_or_else(|| format!("unknown density_function reference: {name}"))?;
                let r = self.compile_node(def)?;
                self.named_regs.insert(name.clone(), r);
                Ok(r)
            }
            Json::Obj(map) => {
                let ty = map
                    .get("type")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| "density_function object missing 'type'".to_string())?;
                let ty = ty.strip_prefix("minecraft:").unwrap_or(ty);
                match ty {
                    "constant" => {
                        let v = map.get("argument").and_then(|x| x.as_f64()).unwrap_or(0.0);
                        Ok(self.emit(format!("c:{:.17}", v), Op::Const(v)))
                    }
                    "noise" => {
                        let name = map
                            .get("noise")
                            .and_then(|v| v.as_str())
                            .ok_or("noise missing 'noise' id")?;
                        let noise_idx = *self
                            .noise_ids
                            .get(name)
                            .or_else(|| name.strip_prefix("minecraft:").and_then(|s| self.noise_ids.get(s)))
                            .ok_or_else(|| format!("unknown noise: {name}"))?;
                        let xz_scale = map.get("xz_scale").and_then(|x| x.as_f64()).unwrap_or(1.0);
                        let y_scale = map.get("y_scale").and_then(|x| x.as_f64()).unwrap_or(1.0);
                        if map.contains_key("shift_x") || map.contains_key("shift_y") || map.contains_key("shift_z") {
                            let sx = self.compile_node(map.get("shift_x").unwrap_or(&Json::Num(0.0)))?;
                            let sy = self.compile_node(map.get("shift_y").unwrap_or(&Json::Num(0.0)))?;
                            let sz = self.compile_node(map.get("shift_z").unwrap_or(&Json::Num(0.0)))?;
                            Ok(self.emit(
                                format!("sn:{noise_idx}:{xz_scale:.12}:{y_scale:.12}:{sx}:{sy}:{sz}"),
                                Op::ShiftedNoise {
                                    noise_idx,
                                    xz_scale,
                                    y_scale,
                                    shift_x: sx,
                                    shift_y: sy,
                                    shift_z: sz,
                                },
                            ))
                        } else {
                            Ok(self.emit(
                                format!("n:{noise_idx}:{xz_scale:.12}:{y_scale:.12}"),
                                Op::Noise {
                                    noise_idx,
                                    xz_scale,
                                    y_scale,
                                },
                            ))
                        }
                    }
                    "shifted_noise" => {
                        let name = map
                            .get("noise")
                            .and_then(|v| v.as_str())
                            .ok_or("shifted_noise missing 'noise' id")?;
                        let noise_idx = *self
                            .noise_ids
                            .get(name)
                            .ok_or_else(|| format!("unknown noise: {name}"))?;
                        let xz_scale = map.get("xz_scale").and_then(|x| x.as_f64()).unwrap_or(1.0);
                        let y_scale = map.get("y_scale").and_then(|x| x.as_f64()).unwrap_or(1.0);
                        let sx = self.compile_node(map.get("shift_x").unwrap_or(&Json::Num(0.0)))?;
                        let sy = self.compile_node(map.get("shift_y").unwrap_or(&Json::Num(0.0)))?;
                        let sz = self.compile_node(map.get("shift_z").unwrap_or(&Json::Num(0.0)))?;
                        Ok(self.emit(
                            format!("sn:{noise_idx}:{xz_scale:.12}:{y_scale:.12}:{sx}:{sy}:{sz}"),
                            Op::ShiftedNoise {
                                noise_idx,
                                xz_scale,
                                y_scale,
                                shift_x: sx,
                                shift_y: sy,
                                shift_z: sz,
                            },
                        ))
                    }
                    "sub" | "div" => {
                        let a = self.compile_node(map.get("argument1").or_else(|| map.get("left")).ok_or("missing argument1/left")?)?;
                        let b = self.compile_node(map.get("argument2").or_else(|| map.get("right")).ok_or("missing argument2/right")?)?;
                        let op = if ty == "sub" { Op::Sub(a, b) } else { Op::Div(a, b) };
                        Ok(self.emit(format!("{ty}:{a}:{b}"), op))
                    }
                    "reciprocal" => {
                        let a = self.compile_node(map.get("argument").or_else(|| map.get("input")).ok_or("reciprocal missing argument/input")?)?;
                        Ok(self.emit(format!("recip:{a}"), Op::Reciprocal(a)))
                    }
                    "lerp" => {
                        let a = self.compile_node(map.get("first").or_else(|| map.get("argument1")).or_else(|| map.get("start")).ok_or("lerp missing first/start")?)?;
                        let b = self.compile_node(map.get("second").or_else(|| map.get("argument2")).or_else(|| map.get("end")).ok_or("lerp missing second/end")?)?;
                        let t = self.compile_node(map.get("alpha").or_else(|| map.get("delta")).ok_or("lerp missing alpha")?)?;
                        Ok(self.emit(format!("lerp:{a}:{b}:{t}"), Op::Lerp(a, b, t)))
                    }
                    "cache" | "blend_density" => {
                        let a = self.compile_node(map.get("argument").or_else(|| map.get("input")).ok_or("missing argument/input")?)?;
                        Ok(a)
                    }
                    "beardifier" | "blend_offset" => {
                        Ok(self.emit("c:0.0".to_string(), Op::Const(0.0)))
                    }
                    "blend_alpha" => {
                        Ok(self.emit("c:1.0".to_string(), Op::Const(1.0)))
                    }
                    "shift_b" => {
                        let name = map
                            .get("noise")
                            .or_else(|| map.get("argument"))
                            .and_then(|v| v.as_str())
                            .ok_or("shift_b missing 'noise'/'argument' id")?;
                        let noise_idx = *self
                            .noise_ids
                            .get(name)
                            .or_else(|| name.strip_prefix("minecraft:").and_then(|s| self.noise_ids.get(s)))
                            .ok_or_else(|| format!("unknown noise: {name}"))?;
                        Ok(self.emit(format!("sb:{noise_idx}"), Op::ShiftB { noise_idx }))
                    }
                    "shift_a" | "shift" => {
                        let name = map
                            .get("noise")
                            .or_else(|| map.get("argument"))
                            .and_then(|v| v.as_str())
                            .ok_or_else(|| format!("{ty} missing 'noise'/'argument' id"))?;
                        let noise_idx = *self
                            .noise_ids
                            .get(name)
                            .or_else(|| name.strip_prefix("minecraft:").and_then(|s| self.noise_ids.get(s)))
                            .ok_or_else(|| format!("unknown noise: {name}"))?;
                        let y_scale = if ty == "shift" { 0.25 } else { 0.0 };
                        let n = self.emit(
                            format!("n:{noise_idx}:0.250000000000:{y_scale:.12}"),
                            Op::Noise {
                                noise_idx,
                                xz_scale: 0.25,
                                y_scale,
                            },
                        );
                        let four = self.emit("c:4.00000000000000000".to_string(), Op::Const(4.0));
                        let (lo, hi) = if n <= four { (n, four) } else { (four, n) };
                        Ok(self.emit(format!("mul:{lo}:{hi}"), Op::Mul(lo, hi)))
                    }
                    "old_blended_noise" => {
                        let xz_scale = map.get("xz_scale").and_then(|x| x.as_f64()).unwrap_or(0.25);
                        let y_scale = map.get("y_scale").and_then(|x| x.as_f64()).unwrap_or(0.125);
                        let xz_factor = map.get("xz_factor").and_then(|x| x.as_f64()).unwrap_or(80.0);
                        let y_factor = map.get("y_factor").and_then(|x| x.as_f64()).unwrap_or(160.0);
                        let smear = map.get("smear_scale_multiplier").and_then(|v| v.as_f64()).unwrap_or(8.0);
                        let key = format!("obn:{xz_scale:.6}:{y_scale:.6}:{xz_factor:.6}:{y_factor:.6}:{smear:.6}");
                        if let Some(&reg) = self.cse.get(&key) {
                            Ok(reg)
                        } else {
                            let mut rng = self
                                .terrain_rng
                                .take()
                                .unwrap_or_else(|| Xoroshiro128PlusPlus::from_i64(0));
                            let bn = BlendedNoise::create(&mut rng, xz_scale, y_scale, xz_factor, y_factor, smear);
                            self.terrain_rng = Some(rng);
                            let bi = self.blended.len() as u16;
                            self.blended.push(bn);
                            Ok(self.emit(key, Op::OldBlendedNoise(bi)))
                        }
                    }
                    "end_islands" | "end_outer_islands" | "zero" => {
                        Ok(self.emit("c:0.0".to_string(), Op::Const(0.0)))
                    }
                    "weird_scaled_sampler" | "weird_utility_density" => {
                        if let Some(inp) = map.get("input").or_else(|| map.get("argument")) {
                            self.compile_node(inp)
                        } else {
                            Ok(self.emit("c:0.0".to_string(), Op::Const(0.0)))
                        }
                    }
                    "negate" => {
                        let a = self.compile_node(map.get("input").or_else(|| map.get("argument")).ok_or("negate missing input/argument")?)?;
                        let neg = self.emit("c:-1.00000000000000000".to_string(), Op::Const(-1.0));
                        let (lo, hi) = if a <= neg { (a, neg) } else { (neg, a) };
                        Ok(self.emit(format!("mul:{lo}:{hi}"), Op::Mul(lo, hi)))
                    }
                    "cache_all_in_cell" | "slice" => {
                        let a = self.compile_node(map.get("input").or_else(|| map.get("argument")).ok_or_else(|| format!("{ty} missing input/argument"))?)?;
                        Ok(a)
                    }
                    "interval_select" => {
                        let input = self.compile_node(map.get("input").ok_or("interval_select missing input")?)?;
                        let funcs = map.get("functions").and_then(|v| v.as_arr()).ok_or("interval_select missing functions")?;
                        let thresh = map.get("thresholds").and_then(|v| v.as_arr()).ok_or("interval_select missing thresholds")?;
                        if funcs.is_empty() {
                            return Ok(self.emit("c:0.0".to_string(), Op::Const(0.0)));
                        }
                        let mut acc = self.compile_node(&funcs[0])?;
                        for i in 0..thresh.len() {
                            if i + 1 >= funcs.len() { break; }
                            let t_val = thresh[i].as_f64().unwrap_or(0.0);
                            let f_next = self.compile_node(&funcs[i + 1])?;
                            acc = self.emit(
                                format!("rc:{input}:{t_val}:1e30:{f_next}:{acc}"),
                                Op::RangeChoice {
                                    input,
                                    min_inc: t_val,
                                    max_exc: 1.0e30,
                                    when_in: f_next,
                                    when_out: acc,
                                },
                            );
                        }
                        Ok(acc)
                    }
                    "distance_to_point" => {
                        let (mut px, mut py, mut pz) = (0.0, 0.0, 0.0);
                        if let Some(arr) = map.get("point").and_then(|v| v.as_arr()) {
                            if let Some(v) = arr.get(0).and_then(|x| x.as_f64()) { px = v; }
                            if let Some(v) = arr.get(1).and_then(|x| x.as_f64()) { py = v; }
                            if let Some(v) = arr.get(2).and_then(|x| x.as_f64()) { pz = v; }
                        }
                        Ok(self.emit(
                            format!("dtp:{px}:{py}:{pz}"),
                            Op::DistanceToPoint { px, py, pz },
                        ))
                    }
                    "find_top_surface" => {
                        let lower_bound = map.get("lower_bound").and_then(|x| x.as_i64()).unwrap_or(-64) as i32;
                        let cell_height = map.get("cell_height").and_then(|x| x.as_i64()).unwrap_or(8).max(1) as i32;
                        let density = if let Some(d_node) = map.get("density") {
                            self.compile_node(d_node)?
                        } else {
                            self.emit("c:0.0".to_string(), Op::Const(0.0))
                        };
                        let upper_bound = if let Some(u_node) = map.get("upper_bound") {
                            self.compile_node(u_node)?
                        } else {
                            self.emit("c:320.0".to_string(), Op::Const(320.0))
                        };
                        Ok(self.emit(
                            format!("fts:{density}:{upper_bound}:{lower_bound}:{cell_height}"),
                            Op::FindTopSurface { density, upper_bound, lower_bound, cell_height },
                        ))
                    }
                    "y_clamped_gradient" | "gradient" => {
                        let from_y = map.get("from_y").or_else(|| map.get("from_coordinate")).and_then(|x| x.as_f64()).unwrap_or(-64.0);
                        let to_y = map.get("to_y").or_else(|| map.get("to_coordinate")).and_then(|x| x.as_f64()).unwrap_or(320.0);
                        let from_value = map
                            .get("from_value")
                            .and_then(|x| x.as_f64())
                            .unwrap_or(1.0);
                        let to_value = map
                            .get("to_value")
                            .and_then(|x| x.as_f64())
                            .unwrap_or(-1.0);
                        Ok(self.emit(
                            format!("yg:{from_y}:{to_y}:{from_value}:{to_value}"),
                            Op::YClampedGradient {
                                from_y,
                                to_y,
                                from_value,
                                to_value,
                            },
                        ))
                    }
                    "add" | "mul" | "min" | "max" => {
                        let a = self.compile_node(map.get("argument1").or_else(|| map.get("left")).ok_or("missing argument1/left")?)?;
                        let b = self.compile_node(map.get("argument2").or_else(|| map.get("right")).ok_or("missing argument2/right")?)?;
                        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
                        let op = match ty {
                            "add" => Op::Add(lo, hi),
                            "mul" => Op::Mul(lo, hi),
                            "min" => Op::Min(lo, hi),
                            _ => Op::Max(lo, hi),
                        };
                        Ok(self.emit(format!("{ty}:{lo}:{hi}"), op))
                    }
                    "abs" | "square" | "cube" | "half_negative" | "quarter_negative" | "squeeze"
                    | "cache_2d" | "flat_cache" | "interpolated" | "cache_once" => {
                        let a = self.compile_node(map.get("argument").or_else(|| map.get("input")).ok_or("missing argument/input")?)?;
                        match ty {
                            "abs" => Ok(self.emit(format!("abs:{a}"), Op::Abs(a))),
                            "square" => Ok(self.emit(format!("sq:{a}"), Op::Square(a))),
                            "cube" => Ok(self.emit(format!("cu:{a}"), Op::Cube(a))),
                            "half_negative" => Ok(self.emit(format!("hn:{a}"), Op::HalfNegative(a))),
                            "quarter_negative" => {
                                Ok(self.emit(format!("qn:{a}"), Op::QuarterNegative(a)))
                            }
                            "squeeze" => Ok(self.emit(format!("sqz:{a}"), Op::Squeeze(a))),
                            "cache_2d" | "flat_cache" => {
                                Ok(self.emit(format!("c2d:{a}"), Op::Cache2D(a)))
                            }
                            _ => Ok(a),
                        }
                    }
                    "clamp" => {
                        let src = self.compile_node(map.get("input").ok_or("clamp missing input")?)?;
                        let min = map.get("min").and_then(|x| x.as_f64()).unwrap_or(-1.0);
                        let max = map.get("max").and_then(|x| x.as_f64()).unwrap_or(1.0);
                        Ok(self.emit(
                            format!("cl:{src}:{min}:{max}"),
                            Op::Clamp { src, min, max },
                        ))
                    }
                    "range_choice" => {
                        let input =
                            self.compile_node(map.get("input").ok_or("range_choice missing input")?)?;
                        let min_inc = map
                            .get("min_inclusive")
                            .and_then(|x| x.as_f64())
                            .unwrap_or(0.0);
                        let max_exc = map
                            .get("max_exclusive")
                            .and_then(|x| x.as_f64())
                            .unwrap_or(1.0);
                        let when_in = self.compile_node(
                            map.get("when_in_range")
                                .ok_or("range_choice missing when_in_range")?,
                        )?;
                        let when_out = self.compile_node(
                            map.get("when_out_of_range")
                                .ok_or("range_choice missing when_out_of_range")?,
                        )?;
                        Ok(self.emit(
                            format!("rc:{input}:{min_inc}:{max_exc}:{when_in}:{when_out}"),
                            Op::RangeChoice {
                                input,
                                min_inc,
                                max_exc,
                                when_in,
                                when_out,
                            },
                        ))
                    }
                    "spline" => {
                        let sp = map
                            .get("spline")
                            .ok_or("spline node missing 'spline' object")?;
                        self.compile_spline_obj(sp)
                    }
                    other => Err(format!("unsupported density_function type: {other}")),
                }
            }
            _ => Err("density_function must be number, string ref, or object".to_string()),
        }
    }

    fn compile_spline_obj(&mut self, sp: &Json) -> Result<u16, String> {
        let coord = self.compile_node(
            sp.get("coordinate").ok_or("spline missing 'coordinate'")?,
        )?;
        let pts_json = sp
            .get("points")
            .and_then(|p| p.as_arr())
            .ok_or("spline missing 'points'")?;
        let mut points = Vec::with_capacity(pts_json.len());
        let mut key = format!("sp:{coord}:");
        for p in pts_json {
            let location = p.get("location").and_then(|x| x.as_f64()).unwrap_or(0.0);
            let derivative = p.get("derivative").and_then(|x| x.as_f64()).unwrap_or(0.0);
            let value = match p.get("value") {
                Some(Json::Num(n)) => {
                    key.push_str(&format!("{location:.4}=c{n:.4}/{derivative:.4};"));
                    SplineValue::Const(*n)
                }
                Some(sub @ Json::Obj(_)) => {
                    let r = self.compile_spline_obj(sub)?;
                    key.push_str(&format!("{location:.4}=r{r}/{derivative:.4};"));
                    SplineValue::Reg(r)
                }
                Some(other) => {
                    let r = self.compile_node(other)?;
                    key.push_str(&format!("{location:.4}=r{r}/{derivative:.4};"));
                    SplineValue::Reg(r)
                }
                None => {
                    key.push_str(&format!("{location:.4}=c0/{derivative:.4};"));
                    SplineValue::Const(0.0)
                }
            };
            points.push(SplinePoint {
                location,
                value,
                derivative,
            });
        }
        Ok(self.emit(key, Op::Spline { coord, points }))
    }

    pub fn finalize(
        self,
        final_density_reg: u16,
        temperature_reg: u16,
        vegetation_reg: u16,
        continents_reg: u16,
        erosion_reg: u16,
        ridges_reg: u16,
        depth_reg: u16,
        cave_cheese_reg: Option<u16>,
        cave_spaghetti_reg: Option<u16>,
    ) -> DensityProgram {
        let mut is_3d = vec![false; self.ops.len()];
        let mut is_cave_only = vec![false; self.ops.len()];
        let mut ops_2d = Vec::with_capacity(self.ops.len());
        let mut ops_3d = Vec::with_capacity(self.ops.len());
        let mut ops_cave = Vec::with_capacity(self.ops.len());
        for &cr in [cave_cheese_reg, cave_spaghetti_reg].iter().flatten() {
            is_cave_only[cr as usize] = true;
        }
        // Any op reachable from final_density is terrain-required, NOT cave-only
        let mut stack = vec![final_density_reg];
        let mut in_terrain = vec![false; self.ops.len()];
        while let Some(r) = stack.pop() {
            let idx = r as usize;
            if in_terrain[idx] { continue; }
            in_terrain[idx] = true;
            match self.ops[idx] {
                Op::Add(a, b) | Op::Sub(a, b) | Op::Mul(a, b) | Op::Div(a, b) | Op::Min(a, b) | Op::Max(a, b) => { stack.push(a); stack.push(b); }
                Op::Reciprocal(a) => { stack.push(a); }
                Op::Lerp(a, b, t) => { stack.push(a); stack.push(b); stack.push(t); }
                Op::Abs(a) | Op::Square(a) | Op::Cube(a) | Op::HalfNegative(a) | Op::QuarterNegative(a)
                | Op::Squeeze(a) | Op::Clamp { src: a, .. } | Op::Cache2D(a) => { stack.push(a); }
                Op::Spline { coord, ref points } => {
                    stack.push(coord);
                    for p in points {
                        if let SplineValue::Reg(r) = p.value {
                            stack.push(r);
                        }
                    }
                }
                Op::RangeChoice { input, when_in, when_out, .. } => { stack.push(input); stack.push(when_in); stack.push(when_out); }
                Op::ShiftedNoise { shift_x, shift_y, shift_z, .. } => { stack.push(shift_x); stack.push(shift_y); stack.push(shift_z); }
                _ => {}
            }
        }

        for (i, op) in self.ops.iter().enumerate() {
            let dep_y = match *op {
                Op::Const(_) => false,
                Op::Noise { y_scale, .. } => y_scale != 0.0,
                Op::ShiftedNoise {
                    y_scale,
                    shift_x,
                    shift_y,
                    shift_z,
                    ..
                } => {
                    y_scale != 0.0
                        || is_3d[shift_x as usize]
                        || is_3d[shift_y as usize]
                        || is_3d[shift_z as usize]
                }
                Op::YClampedGradient { .. } | Op::DistanceToPoint { .. } | Op::FindTopSurface { .. } => true,
                Op::Lerp(a, b, t) => is_3d[a as usize] || is_3d[b as usize] || is_3d[t as usize],
                Op::Reciprocal(a) => is_3d[a as usize],
                Op::Add(a, b) | Op::Sub(a, b) | Op::Mul(a, b) | Op::Div(a, b) | Op::Min(a, b) | Op::Max(a, b) => {
                    is_3d[a as usize] || is_3d[b as usize]
                }
                Op::Abs(a)
                | Op::Square(a)
                | Op::Cube(a)
                | Op::HalfNegative(a)
                | Op::QuarterNegative(a)
                | Op::Squeeze(a)
                | Op::Clamp { src: a, .. } => is_3d[a as usize],
                Op::Spline { coord, ref points } => {
                    is_3d[coord as usize]
                        || points.iter().any(|p| match p.value {
                            SplineValue::Const(_) => false,
                            SplineValue::Reg(r) => is_3d[r as usize],
                        })
                }
                Op::RangeChoice {
                    input,
                    when_in,
                    when_out,
                    ..
                } => is_3d[input as usize] || is_3d[when_in as usize] || is_3d[when_out as usize],
                Op::Cache2D(a) => is_3d[a as usize],
                Op::ShiftB { .. } => false,
                Op::OldBlendedNoise(_) => true,
            };
            is_3d[i] = dep_y;
            if dep_y {
                if is_cave_only[i] && !in_terrain[i] {
                    ops_cave.push(i as u16);
                } else {
                    ops_3d.push(i as u16);
                }
            } else {
                ops_2d.push(i as u16);
            }
        }

        DensityProgram {
            ops: self.ops,
            is_3d,
            final_density_reg,
            temperature_reg,
            vegetation_reg,
            continents_reg,
            erosion_reg,
            ridges_reg,
            depth_reg,
            cave_cheese_reg,
            cave_spaghetti_reg,
            ops_2d,
            ops_3d,
            ops_cave,
            blended: self.blended,
        }
    }
}

#[inline(always)]
fn eval_op_f32(op: &Op, noises: &[NormalNoise], blended: &[BlendedNoise], x: f64, y: f64, z: f64, regs: &[f32]) -> f32 {
    match *op {
        Op::Const(c) => c as f32,
        Op::Noise { noise_idx, xz_scale, y_scale } => {
            noises[noise_idx as usize].get_value_f32(x * xz_scale, y * y_scale, z * xz_scale)
        }
        Op::ShiftedNoise { noise_idx, xz_scale, y_scale, shift_x, shift_y, shift_z } => {
            noises[noise_idx as usize].get_value_f32(
                x * xz_scale + regs[shift_x as usize] as f64,
                y * y_scale + regs[shift_y as usize] as f64,
                z * xz_scale + regs[shift_z as usize] as f64,
            )
        }
        Op::YClampedGradient { from_y, to_y, from_value, to_value } => {
            if y <= from_y {
                from_value as f32
            } else if y >= to_y {
                to_value as f32
            } else {
                let t = ((y - from_y) / (to_y - from_y)) as f32;
                (from_value as f32) + t * ((to_value - from_value) as f32)
            }
        }
        Op::DistanceToPoint { px, py, pz } => {
            let dx = x - px;
            let dy = y - py;
            let dz = z - pz;
            (dx * dx + dy * dy + dz * dz).sqrt() as f32
        }
        Op::FindTopSurface { density, upper_bound, lower_bound, cell_height } => {
            let ch = cell_height.max(1) as f64;
            let ub = ((regs[upper_bound as usize] as f64) / ch).floor() * ch;
            let lb = lower_bound as f64;
            if y <= ub && y >= lb && regs[density as usize] > 0.0 { y as f32 } else { lb as f32 }
        }
        Op::Add(a, b) => regs[a as usize] + regs[b as usize],
        Op::Sub(a, b) => regs[a as usize] - regs[b as usize],
        Op::Div(a, b) => { let d = regs[b as usize]; if d != 0.0 { regs[a as usize] / d } else { 0.0 } }
        Op::Reciprocal(a) => { let v = regs[a as usize]; if v != 0.0 { 1.0 / v } else { 0.0 } }
        Op::Lerp(a, b, t) => { let va = regs[a as usize]; va + regs[t as usize] * (regs[b as usize] - va) }
        Op::Mul(a, b) => regs[a as usize] * regs[b as usize],
        Op::Min(a, b) => regs[a as usize].min(regs[b as usize]),
        Op::Max(a, b) => regs[a as usize].max(regs[b as usize]),
        Op::Abs(a) => regs[a as usize].abs(),
        Op::Square(a) => { let v = regs[a as usize]; v * v }
        Op::Cube(a) => { let v = regs[a as usize]; v * v * v }
        Op::HalfNegative(a) => { let v = regs[a as usize]; if v > 0.0 { v } else { v * 0.5 } }
        Op::QuarterNegative(a) => { let v = regs[a as usize]; if v > 0.0 { v } else { v * 0.25 } }
        Op::Squeeze(a) => { let v = regs[a as usize].clamp(-1.0, 1.0); v * 0.5 - v * v * v / 24.0 }
        Op::Clamp { src, min, max } => regs[src as usize].clamp(min as f32, max as f32),
        Op::RangeChoice { input, min_inc, max_exc, when_in, when_out } => {
            let v = regs[input as usize] as f64;
            if v >= min_inc && v < max_exc { regs[when_in as usize] } else { regs[when_out as usize] }
        }
        Op::Spline { coord, ref points } => eval_spline_f32_regs(regs[coord as usize] as f64, points, regs) as f32,
        Op::Cache2D(src) => regs[src as usize],
        Op::ShiftB { noise_idx } => noises[noise_idx as usize].get_value_f32(z * 0.25, x * 0.25, 0.0) * 4.0,
        Op::OldBlendedNoise(bi) => blended[bi as usize].sample_f32(x, y, z),
    }
}
