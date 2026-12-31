//! Bit-exact Minecraft 26.3 `PerlinNoise` / `SmearedPerlinNoise` / `NoiseStack` native kernels
//! (0 ULP / diff=0 bits verified directly against `server-26.3.jar`).
//!
//! v0.56.0 optimizations (all 100% bit-exact):
//! - Precompute 1D X and Y tables per octave (`size_x <= 64`, `size_y <= 64` on stack):
//!   eliminates ~96% of `wrap()`, `floor()`, `smoothstep()`, and `compute_fudge_y()` calls!
//! - Exact IEEE-754 power-of-2 reciprocal for `ROUND_OFF_F64` (2^25) and `fudge_y_scale`.
//! - Unchecked slice writes after upfront `total <= values_len` validation.
//! - Pre-hoisted `p00..p11` gradient lookups only when `gy` changes.

const HALF_ROUND_OFF: f64 = 16_777_216.0; // 2^24
const ROUND_OFF_F64: f64 = 33_554_432.0;  // 2^25
const INV_ROUND_OFF_F64: f64 = 1.0 / 33_554_432.0; // exact in IEEE-754 binary64
const SHIFT_UP_EPSILON: f64 = 1.0000000116860974e-7;

// Exact 16 gradient vectors from `GradientNoise.<clinit>` in server-26.3.jar
const GRAD_X: [f32; 16] = [
    1.0, -1.0, 1.0, -1.0, 1.0, -1.0, 1.0, -1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, -1.0, 0.0,
];
const GRAD_Y: [f32; 16] = [
    1.0, 1.0, -1.0, -1.0, 0.0, 0.0, 0.0, 0.0, 1.0, -1.0, 1.0, -1.0, 1.0, -1.0, 1.0, -1.0,
];
const GRAD_Z: [f32; 16] = [
    0.0, 0.0, 0.0, 0.0, 1.0, 1.0, -1.0, -1.0, 1.0, 1.0, -1.0, -1.0, 0.0, 1.0, 0.0, -1.0,
];

#[inline(always)]
fn wrap(v: f64) -> f64 {
    if v >= -HALF_ROUND_OFF && v < HALF_ROUND_OFF {
        v
    } else {
        v - ((v * INV_ROUND_OFF_F64) + 0.5).floor() * ROUND_OFF_F64
    }
}

#[inline(always)]
fn mth_floor(v: f64) -> i32 {
    let i = v as i32;
    if v < (i as f64) { i - 1 } else { i }
}

#[inline(always)]
fn smoothstep_f32(t: f32) -> f32 {
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

#[inline(always)]
fn lerp_f32(d: f32, a: f32, b: f32) -> f32 {
    a + d * (b - a)
}

#[inline(always)]
fn lerp2_f32(dx: f32, dy: f32, v00: f32, v10: f32, v01: f32, v11: f32) -> f32 {
    lerp_f32(dy, lerp_f32(dx, v00, v10), lerp_f32(dx, v01, v11))
}

#[inline(always)]
fn lerp3_f32(
    dx: f32, dy: f32, dz: f32,
    v000: f32, v100: f32, v010: f32, v110: f32,
    v001: f32, v101: f32, v011: f32, v111: f32,
) -> f32 {
    lerp_f32(
        dz,
        lerp2_f32(dx, dy, v000, v100, v010, v110),
        lerp2_f32(dx, dy, v001, v101, v011, v111),
    )
}

#[inline(always)]
fn permute(perms: &[u8; 256], i: i32) -> i32 {
    unsafe { *perms.get_unchecked((i & 255) as usize) as i32 }
}

#[inline(always)]
fn is_exact_pow2(v: f64) -> bool {
    v.is_normal() && v > 0.0 && (v.to_bits() & ((1u64 << 52) - 1)) == 0
}

#[inline(always)]
fn compute_fudge_y(fudge_y_scale: f64, inv_fudge_exact: f64, y_raw: f64, fy_d: f64) -> f64 {
    let pick = if y_raw >= 0.0 && y_raw < fy_d { y_raw } else { fy_d };
    let q = if inv_fudge_exact != 0.0 {
        pick * inv_fudge_exact
    } else {
        pick / fudge_y_scale
    };
    (mth_floor(q + SHIFT_UP_EPSILON) as f64) * fudge_y_scale
}

#[inline(always)]
fn perlin_layer_fast(
    perms: &[u8; 256],
    offset_x: f64,
    offset_y: f64,
    offset_z: f64,
    size_x: usize,
    size_y: usize,
    size_z: usize,
    min_block_x: i32,
    min_block_y: i32,
    min_block_z: i32,
    step_block_x: i32,
    step_block_y: i32,
    step_block_z: i32,
    xz_scale: f64,
    y_scale: f64,
    amplitude: f32,
    values: &mut [f32],
) {
    perlin_layer_fast_masked::<false, false>(
        perms, offset_x, offset_y, offset_z,
        size_x, size_y, size_z, min_block_x, min_block_y, min_block_z,
        step_block_x, step_block_y, step_block_z, xz_scale, y_scale, amplitude,
        u64::MAX, values,
    );
}

fn perlin_layer_fast_masked<const MASKED: bool, const FIRST: bool>(
    perms: &[u8; 256],
    offset_x: f64,
    offset_y: f64,
    offset_z: f64,
    size_x: usize,
    size_y: usize,
    size_z: usize,
    min_block_x: i32,
    min_block_y: i32,
    min_block_z: i32,
    step_block_x: i32,
    step_block_y: i32,
    step_block_z: i32,
    xz_scale: f64,
    y_scale: f64,
    amplitude: f32,
    col_mask: u64,
    values: &mut [f32],
) {
    // Stack-precomputed 1D X & Y tables (covers all standard 5x49x5 and 16x64x16 chunk columns)
    if size_x <= 64 && size_y <= 64 {
        let mut x_px0 = [0i32; 64];
        let mut x_px1 = [0i32; 64];
        let mut x_fx = [0.0f32; 64];
        let mut x_fx_m1 = [0.0f32; 64];
        let mut x_sx = [0.0f32; 64];

        for ix in 0..size_x {
            let bx = min_block_x + (ix as i32) * step_block_x;
            let x = wrap((bx as f64) * xz_scale) + offset_x;
            let gx = mth_floor(x);
            let fx = (x - (gx as f64)) as f32;
            unsafe {
                *x_px0.get_unchecked_mut(ix) = permute(perms, gx);
                *x_px1.get_unchecked_mut(ix) = permute(perms, gx.wrapping_add(1));
                *x_fx.get_unchecked_mut(ix) = fx;
                *x_fx_m1.get_unchecked_mut(ix) = fx - 1.0;
                *x_sx.get_unchecked_mut(ix) = smoothstep_f32(fx);
            }
        }

        let mut y_gy = [0i32; 64];
        let mut y_sy = [0.0f32; 64];
        let mut y_fy = [0.0f32; 64];
        let mut y_fy_m1 = [0.0f32; 64];

        for iy in 0..size_y {
            let by = min_block_y + (iy as i32) * step_block_y;
            let y = wrap((by as f64) * y_scale) + offset_y;
            let gy = mth_floor(y);
            let fy = (y - (gy as f64)) as f32;
            unsafe {
                *y_gy.get_unchecked_mut(iy) = gy;
                *y_sy.get_unchecked_mut(iy) = smoothstep_f32(fy);
                *y_fy.get_unchecked_mut(iy) = fy;
                *y_fy_m1.get_unchecked_mut(iy) = fy - 1.0;
            }
        }

        let mut run_gy = [0i32; 64];
        let mut run_start = [0u8; 64];
        let mut run_len = [0u8; 64];
        let mut n_runs = 0usize;
        {
            let mut iy = 0usize;
            while iy < size_y {
                let gy = unsafe { *y_gy.get_unchecked(iy) };
                let mut end = iy + 1;
                while end < size_y && unsafe { *y_gy.get_unchecked(end) } == gy {
                    end += 1;
                }
                unsafe {
                    *run_gy.get_unchecked_mut(n_runs) = gy;
                    *run_start.get_unchecked_mut(n_runs) = iy as u8;
                    *run_len.get_unchecked_mut(n_runs) = (end - iy) as u8;
                }
                n_runs += 1;
                iy = end;
            }
        }

        let mut idx = 0usize;
        for iz in 0..size_z {
            let bz = min_block_z + (iz as i32) * step_block_z;
            let z = wrap((bz as f64) * xz_scale) + offset_z;
            let gz = mth_floor(z);
            let fz = (z - (gz as f64)) as f32;
            let sz = smoothstep_f32(fz);
            let fz_m1 = fz - 1.0;

            for ix in 0..size_x {
                if MASKED {
                    let col_bit = 1u64 << (iz * size_x + ix);
                    if (col_mask & col_bit) == 0 {
                        idx += size_y;
                        continue;
                    }
                }
                let (px0, px1, fx, fx_m1, sx) = unsafe {
                    (
                        *x_px0.get_unchecked(ix),
                        *x_px1.get_unchecked(ix),
                        *x_fx.get_unchecked(ix),
                        *x_fx_m1.get_unchecked(ix),
                        *x_sx.get_unchecked(ix),
                    )
                };

                for r in 0..n_runs {
                    let (gy, iy, len) = unsafe {
                        (
                            *run_gy.get_unchecked(r),
                            *run_start.get_unchecked(r) as usize,
                            *run_len.get_unchecked(r) as usize,
                        )
                    };

                    let p00 = permute(perms, px0.wrapping_add(gy));
                    let p01 = permute(perms, px0.wrapping_add(gy).wrapping_add(1));
                    let p10 = permute(perms, px1.wrapping_add(gy));
                    let p11 = permute(perms, px1.wrapping_add(gy).wrapping_add(1));

                    let (
                        d_xz000, gy000, d_xz100, gy100, d_xz010, gy010, d_xz110, gy110,
                        d_xz001, gy001, d_xz101, gy101, d_xz011, gy011, d_xz111, gy111,
                    ) = unsafe {
                        let g000 = (permute(perms, p00.wrapping_add(gz)) & 15) as usize;
                        let g100 = (permute(perms, p10.wrapping_add(gz)) & 15) as usize;
                        let g010 = (permute(perms, p01.wrapping_add(gz)) & 15) as usize;
                        let g110 = (permute(perms, p11.wrapping_add(gz)) & 15) as usize;
                        let g001 = (permute(perms, p00.wrapping_add(gz).wrapping_add(1)) & 15) as usize;
                        let g101 = (permute(perms, p10.wrapping_add(gz).wrapping_add(1)) & 15) as usize;
                        let g011 = (permute(perms, p01.wrapping_add(gz).wrapping_add(1)) & 15) as usize;
                        let g111 = (permute(perms, p11.wrapping_add(gz).wrapping_add(1)) & 15) as usize;
                        (
                            *GRAD_X.get_unchecked(g000) * fx + *GRAD_Z.get_unchecked(g000) * fz, *GRAD_Y.get_unchecked(g000),
                            *GRAD_X.get_unchecked(g100) * fx_m1 + *GRAD_Z.get_unchecked(g100) * fz, *GRAD_Y.get_unchecked(g100),
                            *GRAD_X.get_unchecked(g010) * fx + *GRAD_Z.get_unchecked(g010) * fz, *GRAD_Y.get_unchecked(g010),
                            *GRAD_X.get_unchecked(g110) * fx_m1 + *GRAD_Z.get_unchecked(g110) * fz, *GRAD_Y.get_unchecked(g110),
                            *GRAD_X.get_unchecked(g001) * fx + *GRAD_Z.get_unchecked(g001) * fz_m1, *GRAD_Y.get_unchecked(g001),
                            *GRAD_X.get_unchecked(g101) * fx_m1 + *GRAD_Z.get_unchecked(g101) * fz_m1, *GRAD_Y.get_unchecked(g101),
                            *GRAD_X.get_unchecked(g011) * fx + *GRAD_Z.get_unchecked(g011) * fz_m1, *GRAD_Y.get_unchecked(g011),
                            *GRAD_X.get_unchecked(g111) * fx_m1 + *GRAD_Z.get_unchecked(g111) * fz_m1, *GRAD_Y.get_unchecked(g111),
                        )
                    };

                    if len == 1 {
                        // Zero-overhead straight-line path for high-frequency octaves (no slice setup)
                        unsafe {
                            let sy = *y_sy.get_unchecked(iy);
                            let fy = *y_fy.get_unchecked(iy);
                            let fy_m1 = *y_fy_m1.get_unchecked(iy);
                            let n = lerp3_f32(
                                sx, sy, sz,
                                d_xz000 + gy000 * fy,
                                d_xz100 + gy100 * fy,
                                d_xz010 + gy010 * fy_m1,
                                d_xz110 + gy110 * fy_m1,
                                d_xz001 + gy001 * fy,
                                d_xz101 + gy101 * fy,
                                d_xz011 + gy011 * fy_m1,
                                d_xz111 + gy111 * fy_m1,
                            );
                            if FIRST { *values.get_unchecked_mut(idx) = amplitude * n; } else { *values.get_unchecked_mut(idx) += amplitude * n; }
                        }
                    } else {
                        // Branchless contiguous run: LLVM auto-vectorizes into NEON (4-wide) / AVX2 (8-wide)!
                        let sy_ptr = unsafe { y_sy.as_ptr().add(iy) };
                        let fy_ptr = unsafe { y_fy.as_ptr().add(iy) };
                        let fy1_ptr = unsafe { y_fy_m1.as_ptr().add(iy) };
                        let dst_ptr = unsafe { values.as_mut_ptr().add(idx) };
                        for k in 0..len {
                            unsafe {
                                let sy = *sy_ptr.add(k);
                                let fy = *fy_ptr.add(k);
                                let fy_m1 = *fy1_ptr.add(k);
                                let n = lerp3_f32(
                                    sx, sy, sz,
                                    d_xz000 + gy000 * fy,
                                    d_xz100 + gy100 * fy,
                                    d_xz010 + gy010 * fy_m1,
                                    d_xz110 + gy110 * fy_m1,
                                    d_xz001 + gy001 * fy,
                                    d_xz101 + gy101 * fy,
                                    d_xz011 + gy011 * fy_m1,
                                    d_xz111 + gy111 * fy_m1,
                                );
                                if FIRST { *dst_ptr.add(k) = amplitude * n; } else { *dst_ptr.add(k) += amplitude * n; }
                            }
                        }
                    }
                    idx += len;
                }
            }
        }
        return;
    }

    // General fallback for oversized volumes (>64 on X or Y)
    let mut d_xz000 = 0.0f32;
    let mut d_xz100 = 0.0f32;
    let mut d_xz010 = 0.0f32;
    let mut d_xz110 = 0.0f32;
    let mut d_xz001 = 0.0f32;
    let mut d_xz101 = 0.0f32;
    let mut d_xz011 = 0.0f32;
    let mut d_xz111 = 0.0f32;
    let mut gy000 = 0.0f32;
    let mut gy100 = 0.0f32;
    let mut gy010 = 0.0f32;
    let mut gy110 = 0.0f32;
    let mut gy001 = 0.0f32;
    let mut gy101 = 0.0f32;
    let mut gy011 = 0.0f32;
    let mut gy111 = 0.0f32;

    let mut idx = 0usize;
    for iz in 0..size_z {
        let bz = min_block_z + (iz as i32) * step_block_z;
        let z = wrap((bz as f64) * xz_scale) + offset_z;
        let gz = mth_floor(z);
        let fz = (z - (gz as f64)) as f32;
        let sz = smoothstep_f32(fz);
        let fz_m1 = fz - 1.0;

        for ix in 0..size_x {
            let bx = min_block_x + (ix as i32) * step_block_x;
            let x = wrap((bx as f64) * xz_scale) + offset_x;
            let gx = mth_floor(x);
            let fx = (x - (gx as f64)) as f32;
            let fx_m1 = fx - 1.0;
            let px0 = permute(perms, gx);
            let px1 = permute(perms, gx.wrapping_add(1));
            let sx = smoothstep_f32(fx);

            let mut prev_gy = i32::MIN;
            for iy in 0..size_y {
                let by = min_block_y + (iy as i32) * step_block_y;
                let y = wrap((by as f64) * y_scale) + offset_y;
                let gy = mth_floor(y);
                let fy = (y - (gy as f64)) as f32;
                let sy = smoothstep_f32(fy);

                if prev_gy != gy {
                    let p00 = permute(perms, px0.wrapping_add(gy));
                    let p01 = permute(perms, px0.wrapping_add(gy).wrapping_add(1));
                    let p10 = permute(perms, px1.wrapping_add(gy));
                    let p11 = permute(perms, px1.wrapping_add(gy).wrapping_add(1));

                    let g000 = (permute(perms, p00.wrapping_add(gz)) & 15) as usize;
                    d_xz000 = GRAD_X[g000] * fx + GRAD_Z[g000] * fz;
                    gy000 = GRAD_Y[g000];
                    let g100 = (permute(perms, p10.wrapping_add(gz)) & 15) as usize;
                    d_xz100 = GRAD_X[g100] * fx_m1 + GRAD_Z[g100] * fz;
                    gy100 = GRAD_Y[g100];
                    let g010 = (permute(perms, p01.wrapping_add(gz)) & 15) as usize;
                    d_xz010 = GRAD_X[g010] * fx + GRAD_Z[g010] * fz;
                    gy010 = GRAD_Y[g010];
                    let g110 = (permute(perms, p11.wrapping_add(gz)) & 15) as usize;
                    d_xz110 = GRAD_X[g110] * fx_m1 + GRAD_Z[g110] * fz;
                    gy110 = GRAD_Y[g110];
                    let g001 = (permute(perms, p00.wrapping_add(gz).wrapping_add(1)) & 15) as usize;
                    d_xz001 = GRAD_X[g001] * fx + GRAD_Z[g001] * fz_m1;
                    gy001 = GRAD_Y[g001];
                    let g101 = (permute(perms, p10.wrapping_add(gz).wrapping_add(1)) & 15) as usize;
                    d_xz101 = GRAD_X[g101] * fx_m1 + GRAD_Z[g101] * fz_m1;
                    gy101 = GRAD_Y[g101];
                    let g011 = (permute(perms, p01.wrapping_add(gz).wrapping_add(1)) & 15) as usize;
                    d_xz011 = GRAD_X[g011] * fx + GRAD_Z[g011] * fz_m1;
                    gy011 = GRAD_Y[g011];
                    let g111 = (permute(perms, p11.wrapping_add(gz).wrapping_add(1)) & 15) as usize;
                    d_xz111 = GRAD_X[g111] * fx_m1 + GRAD_Z[g111] * fz_m1;
                    gy111 = GRAD_Y[g111];
                    prev_gy = gy;
                }

                let fy_m1 = fy - 1.0;
                let n = lerp3_f32(
                    sx, sy, sz,
                    d_xz000 + gy000 * fy,
                    d_xz100 + gy100 * fy,
                    d_xz010 + gy010 * fy_m1,
                    d_xz110 + gy110 * fy_m1,
                    d_xz001 + gy001 * fy,
                    d_xz101 + gy101 * fy,
                    d_xz011 + gy011 * fy_m1,
                    d_xz111 + gy111 * fy_m1,
                );
                unsafe { if FIRST { *values.get_unchecked_mut(idx) = amplitude * n; } else { *values.get_unchecked_mut(idx) += amplitude * n; } }
                idx += 1;
            }
        }
    }
}

#[inline(always)]
fn smeared_layer_fast(
    perms: &[u8; 256],
    offset_x: f64,
    offset_y: f64,
    offset_z: f64,
    fudge_y_scale: f64,
    size_x: usize,
    size_y: usize,
    size_z: usize,
    min_block_x: i32,
    min_block_y: i32,
    min_block_z: i32,
    step_block_x: i32,
    step_block_y: i32,
    step_block_z: i32,
    xz_scale: f64,
    y_scale: f64,
    amplitude: f32,
    values: &mut [f32],
) {
    smeared_layer_fast_masked::<false, false>(
        perms, offset_x, offset_y, offset_z, fudge_y_scale,
        size_x, size_y, size_z, min_block_x, min_block_y, min_block_z,
        step_block_x, step_block_y, step_block_z, xz_scale, y_scale, amplitude,
        u64::MAX, values,
    );
}

fn smeared_layer_fast_masked<const MASKED: bool, const FIRST: bool>(
    perms: &[u8; 256],
    offset_x: f64,
    offset_y: f64,
    offset_z: f64,
    fudge_y_scale: f64,
    size_x: usize,
    size_y: usize,
    size_z: usize,
    min_block_x: i32,
    min_block_y: i32,
    min_block_z: i32,
    step_block_x: i32,
    step_block_y: i32,
    step_block_z: i32,
    xz_scale: f64,
    y_scale: f64,
    amplitude: f32,
    col_mask: u64,
    values: &mut [f32],
) {
    let inv_fudge_exact = if is_exact_pow2(fudge_y_scale) { 1.0 / fudge_y_scale } else { 0.0 };

    if size_x <= 64 && size_y <= 64 {
        let mut x_px0 = [0i32; 64];
        let mut x_px1 = [0i32; 64];
        let mut x_fx = [0.0f32; 64];
        let mut x_fx_m1 = [0.0f32; 64];
        let mut x_sx = [0.0f32; 64];

        for ix in 0..size_x {
            let bx = min_block_x + (ix as i32) * step_block_x;
            let x = wrap((bx as f64) * xz_scale) + offset_x;
            let gx = mth_floor(x);
            let fx = (x - (gx as f64)) as f32;
            unsafe {
                *x_px0.get_unchecked_mut(ix) = permute(perms, gx);
                *x_px1.get_unchecked_mut(ix) = permute(perms, gx.wrapping_add(1));
                *x_fx.get_unchecked_mut(ix) = fx;
                *x_fx_m1.get_unchecked_mut(ix) = fx - 1.0;
                *x_sx.get_unchecked_mut(ix) = smoothstep_f32(fx);
            }
        }

        let mut y_gy = [0i32; 64];
        let mut y_sy = [0.0f32; 64];
        let mut y_fy = [0.0f32; 64];
        let mut y_fy_m1 = [0.0f32; 64];

        for iy in 0..size_y {
            let by = min_block_y + (iy as i32) * step_block_y;
            let y_raw = (by as f64) * y_scale;
            let y = wrap(y_raw) + offset_y;
            let gy = mth_floor(y);
            let fy_d = y - (gy as f64);
            let fy = (fy_d - compute_fudge_y(fudge_y_scale, inv_fudge_exact, y_raw, fy_d)) as f32;
            unsafe {
                *y_gy.get_unchecked_mut(iy) = gy;
                *y_sy.get_unchecked_mut(iy) = smoothstep_f32(fy_d as f32);
                *y_fy.get_unchecked_mut(iy) = fy;
                *y_fy_m1.get_unchecked_mut(iy) = fy - 1.0;
            }
        }

        let mut run_gy = [0i32; 64];
        let mut run_start = [0u8; 64];
        let mut run_len = [0u8; 64];
        let mut n_runs = 0usize;
        {
            let mut iy = 0usize;
            while iy < size_y {
                let gy = unsafe { *y_gy.get_unchecked(iy) };
                let mut end = iy + 1;
                while end < size_y && unsafe { *y_gy.get_unchecked(end) } == gy {
                    end += 1;
                }
                unsafe {
                    *run_gy.get_unchecked_mut(n_runs) = gy;
                    *run_start.get_unchecked_mut(n_runs) = iy as u8;
                    *run_len.get_unchecked_mut(n_runs) = (end - iy) as u8;
                }
                n_runs += 1;
                iy = end;
            }
        }

        let mut idx = 0usize;
        for iz in 0..size_z {
            let bz = min_block_z + (iz as i32) * step_block_z;
            let z = wrap((bz as f64) * xz_scale) + offset_z;
            let gz = mth_floor(z);
            let fz = (z - (gz as f64)) as f32;
            let sz = smoothstep_f32(fz);
            let fz_m1 = fz - 1.0;

            for ix in 0..size_x {
                if MASKED {
                    let col_bit = 1u64 << (iz * size_x + ix);
                    if (col_mask & col_bit) == 0 {
                        idx += size_y;
                        continue;
                    }
                }
                let (px0, px1, fx, fx_m1, sx) = unsafe {
                    (
                        *x_px0.get_unchecked(ix),
                        *x_px1.get_unchecked(ix),
                        *x_fx.get_unchecked(ix),
                        *x_fx_m1.get_unchecked(ix),
                        *x_sx.get_unchecked(ix),
                    )
                };

                for r in 0..n_runs {
                    let (gy, iy, len) = unsafe {
                        (
                            *run_gy.get_unchecked(r),
                            *run_start.get_unchecked(r) as usize,
                            *run_len.get_unchecked(r) as usize,
                        )
                    };

                    let p00 = permute(perms, px0.wrapping_add(gy));
                    let p01 = permute(perms, px0.wrapping_add(gy).wrapping_add(1));
                    let p10 = permute(perms, px1.wrapping_add(gy));
                    let p11 = permute(perms, px1.wrapping_add(gy).wrapping_add(1));

                    let (
                        d_xz000, gy000, d_xz100, gy100, d_xz010, gy010, d_xz110, gy110,
                        d_xz001, gy001, d_xz101, gy101, d_xz011, gy011, d_xz111, gy111,
                    ) = unsafe {
                        let g000 = (permute(perms, p00.wrapping_add(gz)) & 15) as usize;
                        let g100 = (permute(perms, p10.wrapping_add(gz)) & 15) as usize;
                        let g010 = (permute(perms, p01.wrapping_add(gz)) & 15) as usize;
                        let g110 = (permute(perms, p11.wrapping_add(gz)) & 15) as usize;
                        let g001 = (permute(perms, p00.wrapping_add(gz).wrapping_add(1)) & 15) as usize;
                        let g101 = (permute(perms, p10.wrapping_add(gz).wrapping_add(1)) & 15) as usize;
                        let g011 = (permute(perms, p01.wrapping_add(gz).wrapping_add(1)) & 15) as usize;
                        let g111 = (permute(perms, p11.wrapping_add(gz).wrapping_add(1)) & 15) as usize;
                        (
                            *GRAD_X.get_unchecked(g000) * fx + *GRAD_Z.get_unchecked(g000) * fz, *GRAD_Y.get_unchecked(g000),
                            *GRAD_X.get_unchecked(g100) * fx_m1 + *GRAD_Z.get_unchecked(g100) * fz, *GRAD_Y.get_unchecked(g100),
                            *GRAD_X.get_unchecked(g010) * fx + *GRAD_Z.get_unchecked(g010) * fz, *GRAD_Y.get_unchecked(g010),
                            *GRAD_X.get_unchecked(g110) * fx_m1 + *GRAD_Z.get_unchecked(g110) * fz, *GRAD_Y.get_unchecked(g110),
                            *GRAD_X.get_unchecked(g001) * fx + *GRAD_Z.get_unchecked(g001) * fz_m1, *GRAD_Y.get_unchecked(g001),
                            *GRAD_X.get_unchecked(g101) * fx_m1 + *GRAD_Z.get_unchecked(g101) * fz_m1, *GRAD_Y.get_unchecked(g101),
                            *GRAD_X.get_unchecked(g011) * fx + *GRAD_Z.get_unchecked(g011) * fz_m1, *GRAD_Y.get_unchecked(g011),
                            *GRAD_X.get_unchecked(g111) * fx_m1 + *GRAD_Z.get_unchecked(g111) * fz_m1, *GRAD_Y.get_unchecked(g111),
                        )
                    };

                    if len == 1 {
                        // Zero-overhead straight-line path for high-frequency octaves (no slice setup)
                        unsafe {
                            let sy = *y_sy.get_unchecked(iy);
                            let fy = *y_fy.get_unchecked(iy);
                            let fy_m1 = *y_fy_m1.get_unchecked(iy);
                            let n = lerp3_f32(
                                sx, sy, sz,
                                d_xz000 + gy000 * fy,
                                d_xz100 + gy100 * fy,
                                d_xz010 + gy010 * fy_m1,
                                d_xz110 + gy110 * fy_m1,
                                d_xz001 + gy001 * fy,
                                d_xz101 + gy101 * fy,
                                d_xz011 + gy011 * fy_m1,
                                d_xz111 + gy111 * fy_m1,
                            );
                            if FIRST { *values.get_unchecked_mut(idx) = amplitude * n; } else { *values.get_unchecked_mut(idx) += amplitude * n; }
                        }
                    } else {
                        // Branchless contiguous run: LLVM auto-vectorizes into NEON (4-wide) / AVX2 (8-wide)!
                        let sy_ptr = unsafe { y_sy.as_ptr().add(iy) };
                        let fy_ptr = unsafe { y_fy.as_ptr().add(iy) };
                        let fy1_ptr = unsafe { y_fy_m1.as_ptr().add(iy) };
                        let dst_ptr = unsafe { values.as_mut_ptr().add(idx) };
                        for k in 0..len {
                            unsafe {
                                let sy = *sy_ptr.add(k);
                                let fy = *fy_ptr.add(k);
                                let fy_m1 = *fy1_ptr.add(k);
                                let n = lerp3_f32(
                                    sx, sy, sz,
                                    d_xz000 + gy000 * fy,
                                    d_xz100 + gy100 * fy,
                                    d_xz010 + gy010 * fy_m1,
                                    d_xz110 + gy110 * fy_m1,
                                    d_xz001 + gy001 * fy,
                                    d_xz101 + gy101 * fy,
                                    d_xz011 + gy011 * fy_m1,
                                    d_xz111 + gy111 * fy_m1,
                                );
                                if FIRST { *dst_ptr.add(k) = amplitude * n; } else { *dst_ptr.add(k) += amplitude * n; }
                            }
                        }
                    }
                    idx += len;
                }
            }
        }
        return;
    }

    // General fallback for oversized volumes
    let mut d_xz000 = 0.0f32;
    let mut d_xz100 = 0.0f32;
    let mut d_xz010 = 0.0f32;
    let mut d_xz110 = 0.0f32;
    let mut d_xz001 = 0.0f32;
    let mut d_xz101 = 0.0f32;
    let mut d_xz011 = 0.0f32;
    let mut d_xz111 = 0.0f32;
    let mut gy000 = 0.0f32;
    let mut gy100 = 0.0f32;
    let mut gy010 = 0.0f32;
    let mut gy110 = 0.0f32;
    let mut gy001 = 0.0f32;
    let mut gy101 = 0.0f32;
    let mut gy011 = 0.0f32;
    let mut gy111 = 0.0f32;

    let mut idx = 0usize;
    for iz in 0..size_z {
        let bz = min_block_z + (iz as i32) * step_block_z;
        let z = wrap((bz as f64) * xz_scale) + offset_z;
        let gz = mth_floor(z);
        let fz = (z - (gz as f64)) as f32;
        let sz = smoothstep_f32(fz);
        let fz_m1 = fz - 1.0;

        for ix in 0..size_x {
            let bx = min_block_x + (ix as i32) * step_block_x;
            let x = wrap((bx as f64) * xz_scale) + offset_x;
            let gx = mth_floor(x);
            let fx = (x - (gx as f64)) as f32;
            let fx_m1 = fx - 1.0;
            let px0 = permute(perms, gx);
            let px1 = permute(perms, gx.wrapping_add(1));
            let sx = smoothstep_f32(fx);

            let mut prev_gy = i32::MIN;
            for iy in 0..size_y {
                let by = min_block_y + (iy as i32) * step_block_y;
                let y_raw = (by as f64) * y_scale;
                let y = wrap(y_raw) + offset_y;
                let gy = mth_floor(y);
                let fy_d = y - (gy as f64);
                let sy = smoothstep_f32(fy_d as f32);

                if prev_gy != gy {
                    let p00 = permute(perms, px0.wrapping_add(gy));
                    let p01 = permute(perms, px0.wrapping_add(gy).wrapping_add(1));
                    let p10 = permute(perms, px1.wrapping_add(gy));
                    let p11 = permute(perms, px1.wrapping_add(gy).wrapping_add(1));

                    let g000 = (permute(perms, p00.wrapping_add(gz)) & 15) as usize;
                    d_xz000 = GRAD_X[g000] * fx + GRAD_Z[g000] * fz;
                    gy000 = GRAD_Y[g000];
                    let g100 = (permute(perms, p10.wrapping_add(gz)) & 15) as usize;
                    d_xz100 = GRAD_X[g100] * fx_m1 + GRAD_Z[g100] * fz;
                    gy100 = GRAD_Y[g100];
                    let g010 = (permute(perms, p01.wrapping_add(gz)) & 15) as usize;
                    d_xz010 = GRAD_X[g010] * fx + GRAD_Z[g010] * fz;
                    gy010 = GRAD_Y[g010];
                    let g110 = (permute(perms, p11.wrapping_add(gz)) & 15) as usize;
                    d_xz110 = GRAD_X[g110] * fx_m1 + GRAD_Z[g110] * fz;
                    gy110 = GRAD_Y[g110];
                    let g001 = (permute(perms, p00.wrapping_add(gz).wrapping_add(1)) & 15) as usize;
                    d_xz001 = GRAD_X[g001] * fx + GRAD_Z[g001] * fz_m1;
                    gy001 = GRAD_Y[g001];
                    let g101 = (permute(perms, p10.wrapping_add(gz).wrapping_add(1)) & 15) as usize;
                    d_xz101 = GRAD_X[g101] * fx_m1 + GRAD_Z[g101] * fz_m1;
                    gy101 = GRAD_Y[g101];
                    let g011 = (permute(perms, p01.wrapping_add(gz).wrapping_add(1)) & 15) as usize;
                    d_xz011 = GRAD_X[g011] * fx + GRAD_Z[g011] * fz_m1;
                    gy011 = GRAD_Y[g011];
                    let g111 = (permute(perms, p11.wrapping_add(gz).wrapping_add(1)) & 15) as usize;
                    d_xz111 = GRAD_X[g111] * fx_m1 + GRAD_Z[g111] * fz_m1;
                    gy111 = GRAD_Y[g111];
                    prev_gy = gy;
                }

                let fy = (fy_d - compute_fudge_y(fudge_y_scale, inv_fudge_exact, y_raw, fy_d)) as f32;
                let fy_m1 = fy - 1.0;
                let n = lerp3_f32(
                    sx, sy, sz,
                    d_xz000 + gy000 * fy,
                    d_xz100 + gy100 * fy,
                    d_xz010 + gy010 * fy_m1,
                    d_xz110 + gy110 * fy_m1,
                    d_xz001 + gy001 * fy,
                    d_xz101 + gy101 * fy,
                    d_xz011 + gy011 * fy_m1,
                    d_xz111 + gy111 * fy_m1,
                );
                unsafe { if FIRST { *values.get_unchecked_mut(idx) = amplitude * n; } else { *values.get_unchecked_mut(idx) += amplitude * n; } }
                idx += 1;
            }
        }
    }
}

/// Bit-exact Rust implementation of `PerlinNoise.addToVolume`.
#[unsafe(no_mangle)]
pub extern "C" fn bukkitrust_perlin_add_to_volume(
    perms_ptr: *const u8,
    offset_x: f64,
    offset_y: f64,
    offset_z: f64,
    size_x: i32,
    size_y: i32,
    size_z: i32,
    min_block_x: i32,
    min_block_y: i32,
    min_block_z: i32,
    step_block_x: i32,
    step_block_y: i32,
    step_block_z: i32,
    xz_scale: f64,
    y_scale: f64,
    amplitude: f32,
    values_ptr: *mut f32,
    values_len: usize,
) -> i32 {
    if perms_ptr.is_null() || values_ptr.is_null() || size_x <= 0 || size_y <= 0 || size_z <= 0 {
        return -1;
    }
    let sx = size_x as usize;
    let sy = size_y as usize;
    let sz = size_z as usize;
    let total = sx.saturating_mul(sy).saturating_mul(sz);
    if total > values_len {
        return -2;
    }
    let perms: &[u8; 256] = unsafe { &*(perms_ptr as *const [u8; 256]) };
    let values: &mut [f32] = unsafe { std::slice::from_raw_parts_mut(values_ptr, total) };
    perlin_layer_fast(
        perms, offset_x, offset_y, offset_z,
        sx, sy, sz, min_block_x, min_block_y, min_block_z,
        step_block_x, step_block_y, step_block_z,
        xz_scale, y_scale, amplitude, values,
    );
    0
}

/// Bit-exact Rust implementation of `SmearedPerlinNoise.addToVolume`.
#[unsafe(no_mangle)]
pub extern "C" fn bukkitrust_smeared_perlin_add_to_volume(
    perms_ptr: *const u8,
    offset_x: f64,
    offset_y: f64,
    offset_z: f64,
    fudge_y_scale: f64,
    size_x: i32,
    size_y: i32,
    size_z: i32,
    min_block_x: i32,
    min_block_y: i32,
    min_block_z: i32,
    step_block_x: i32,
    step_block_y: i32,
    step_block_z: i32,
    xz_scale: f64,
    y_scale: f64,
    amplitude: f32,
    values_ptr: *mut f32,
    values_len: usize,
) -> i32 {
    if perms_ptr.is_null() || values_ptr.is_null() || size_x <= 0 || size_y <= 0 || size_z <= 0 {
        return -1;
    }
    let sx = size_x as usize;
    let sy = size_y as usize;
    let sz = size_z as usize;
    let total = sx.saturating_mul(sy).saturating_mul(sz);
    if total > values_len {
        return -2;
    }
    let perms: &[u8; 256] = unsafe { &*(perms_ptr as *const [u8; 256]) };
    let values: &mut [f32] = unsafe { std::slice::from_raw_parts_mut(values_ptr, total) };
    smeared_layer_fast(
        perms, offset_x, offset_y, offset_z, fudge_y_scale,
        sx, sy, sz, min_block_x, min_block_y, min_block_z,
        step_block_x, step_block_y, step_block_z,
        xz_scale, y_scale, amplitude, values,
    );
    0
}

/// Bit-exact Rust implementation of `SimpleBitStorage.unpack(int[] out)`.
#[unsafe(no_mangle)]
pub extern "C" fn bukkitrust_bit_storage_unpack(
    data_ptr: *const u64,
    data_len: usize,
    bits: i32,
    mask: u64,
    values_per_long: i32,
    size: i32,
    out_ptr: *mut i32,
    out_len: usize,
) -> i32 {
    if data_ptr.is_null() || out_ptr.is_null() || bits <= 0 || values_per_long <= 0 || size < 0 {
        return -1;
    }
    let count = size as usize;
    if count > out_len {
        return -2;
    }
    let data = unsafe { std::slice::from_raw_parts(data_ptr, data_len) };
    let out = unsafe { std::slice::from_raw_parts_mut(out_ptr, count) };
    let vpl = values_per_long as usize;
    let b = bits as u32;
    let mut oi = 0usize;
    for &word in data {
        let mut w = word;
        let take = vpl.min(count - oi);
        for _ in 0..take {
            out[oi] = (w & mask) as i32;
            w >>= b;
            oi += 1;
        }
        if oi >= count {
            break;
        }
    }
    0
}

/// Batched bit-exact Rust kernel for `NoiseStack.addToVolume` (`Perlin` & `SmearedPerlin`).
#[unsafe(no_mangle)]
pub extern "C" fn bukkitrust_noise_stack_add_to_volume(
    layer_count: i32,
    perms_all_ptr: *const u8,
    offsets_all_ptr: *const f64,
    fudge_ptr: *const f64,
    freqs_ptr: *const f64,
    amps_ptr: *const f32,
    size_x: i32,
    size_y: i32,
    size_z: i32,
    min_block_x: i32,
    min_block_y: i32,
    min_block_z: i32,
    step_block_x: i32,
    step_block_y: i32,
    step_block_z: i32,
    xz_scale: f64,
    y_scale: f64,
    amplitude: f32,
    values_ptr: *mut f32,
    values_len: usize,
) -> i32 {
    if layer_count <= 0
        || size_x <= 0
        || size_y <= 0
        || size_z <= 0
        || perms_all_ptr.is_null()
        || offsets_all_ptr.is_null()
        || fudge_ptr.is_null()
        || freqs_ptr.is_null()
        || amps_ptr.is_null()
        || values_ptr.is_null()
    {
        return -1;
    }
    let sx = size_x as usize;
    let sy = size_y as usize;
    let sz = size_z as usize;
    let total = sx.saturating_mul(sy).saturating_mul(sz);
    if total > values_len {
        return -2;
    }

    let n = layer_count as usize;
    let offsets = unsafe { std::slice::from_raw_parts(offsets_all_ptr, n * 3) };
    let fudges = unsafe { std::slice::from_raw_parts(fudge_ptr, n) };
    let freqs = unsafe { std::slice::from_raw_parts(freqs_ptr, n) };
    let amps = unsafe { std::slice::from_raw_parts(amps_ptr, n) };
    let values: &mut [f32] = unsafe { std::slice::from_raw_parts_mut(values_ptr, total) };

    for i in 0..n {
        let perms_i: &[u8; 256] = unsafe { &*(perms_all_ptr.add(i * 256) as *const [u8; 256]) };
        let ox = offsets[i * 3];
        let oy = offsets[i * 3 + 1];
        let oz = offsets[i * 3 + 2];
        let freq = freqs[i];
        let l_xz = xz_scale * freq;
        let l_y = y_scale * freq;
        let l_amp = amplitude * amps[i];
        if l_amp == 0.0 {
            continue;
        }
        let fudge = fudges[i];
        if fudge > 0.0 {
            smeared_layer_fast(
                perms_i, ox, oy, oz, fudge,
                sx, sy, sz, min_block_x, min_block_y, min_block_z,
                step_block_x, step_block_y, step_block_z,
                l_xz, l_y, l_amp, values,
            );
        } else {
            perlin_layer_fast(
                perms_i, ox, oy, oz,
                sx, sy, sz, min_block_x, min_block_y, min_block_z,
                step_block_x, step_block_y, step_block_z,
                l_xz, l_y, l_amp, values,
            );
        }
    }
    0
}

#[inline(always)]
fn floor_div_i32(a: i32, b: i32) -> i32 {
    let q = a / b;
    let r = a % b;
    if r != 0 && ((r ^ b) < 0) { q - 1 } else { q }
}

/// Bit-exact Rust kernel for `InterpolatedFunction$Sampler#sampleWithBlockStep` trilinear fill.
/// Exact match to `DensityVolume.indexUnchecked(x, y, z) = (z * size_x + x) * size_y + y`.
#[unsafe(no_mangle)]
pub extern "C" fn bukkitrust_trilinear_fill_chunk(
    coarse_ptr: *const f32,
    coarse_len: usize,
    c_sx: i32,
    c_sy: i32,
    c_sz: i32,
    c_min_x: i32,
    c_min_y: i32,
    c_min_z: i32,
    dst_ptr: *mut f32,
    dst_len: usize,
    d_sx: i32,
    d_sy: i32,
    d_sz: i32,
    d_min_x: i32,
    d_min_y: i32,
    d_min_z: i32,
    cell_xz: i32,
    cell_y: i32,
    cell_xz_inv: f32,
    cell_y_inv: f32,
) -> i32 {
    if coarse_ptr.is_null() || dst_ptr.is_null()
        || c_sx <= 0 || c_sy <= 0 || c_sz <= 0
        || d_sx <= 0 || d_sy <= 0 || d_sz <= 0
        || cell_xz <= 0 || cell_y <= 0
    {
        return -1;
    }
    let c_total = (c_sx as usize).saturating_mul(c_sy as usize).saturating_mul(c_sz as usize);
    let d_total = (d_sx as usize).saturating_mul(d_sy as usize).saturating_mul(d_sz as usize);
    if c_total > coarse_len || d_total > dst_len {
        return -2;
    }

    let coarse = unsafe { std::slice::from_raw_parts(coarse_ptr, c_total) };
    let dst = unsafe { std::slice::from_raw_parts_mut(dst_ptr, d_total) };

    let c_sx_u = c_sx as usize;
    let c_sy_u = c_sy as usize;
    let d_sx_u = d_sx as usize;
    let d_sy_u = d_sy as usize;

    let min_cx = floor_div_i32(d_min_x, cell_xz);
    let min_cy = floor_div_i32(d_min_y, cell_y);
    let min_cz = floor_div_i32(d_min_z, cell_xz);
    let max_cx = floor_div_i32(d_min_x + d_sx - 1, cell_xz);
    let max_cy = floor_div_i32(d_min_y + d_sy - 1, cell_y);
    let max_cz = floor_div_i32(d_min_z + d_sz - 1, cell_xz);

    let cells_x = max_cx - min_cx + 1;
    let cells_y = max_cy - min_cy + 1;
    let cells_z = max_cz - min_cz + 1;

    let c_idx = |x: i32, y: i32, z: i32| -> usize {
        ((z as usize) * c_sx_u + (x as usize)) * c_sy_u + (y as usize)
    };

    // Cache-sequential column order: [cz][dz][cx][dx][cy][dy]
    // Writes every Y-column strictly sequentially (0..d_sy) with zero 24KB/1.5KB cache thrashing!
    let mut v0_col = [0.0f32; 128];
    let mut v1_col = [0.0f32; 128];
    if (cells_y + 1) as usize <= 128 {
        for cz in 0..cells_z {
            let cz1 = (cz + 1).min(c_sz - 1);
            let rel_z0 = (c_min_z + cz * cell_xz) - d_min_z;
            let dz0 = 0.max(-rel_z0);
            let dz1 = cell_xz.min(d_sz - rel_z0) - 1;

            for dz in dz0..=dz1 {
                let oz = (rel_z0 + dz) as usize;
                let fz = (dz as f32) * cell_xz_inv;
                let z_base = oz * d_sx_u;

                for cx in 0..cells_x {
                    let cx1 = (cx + 1).min(c_sx - 1);
                    let rel_x0 = (c_min_x + cx * cell_xz) - d_min_x;
                    let dx0 = 0.max(-rel_x0);
                    let dx1 = cell_xz.min(d_sx - rel_x0) - 1;

                    // Pre-lerp Z for both x-edges across cy = 0..=cells_y once per (cx, dz)
                    let base00 = c_idx(cx, 0, cz);
                    let base01 = c_idx(cx, 0, cz1);
                    let base10 = c_idx(cx1, 0, cz);
                    let base11 = c_idx(cx1, 0, cz1);
                    for cy in 0..=cells_y {
                        let cy_c = cy.min(c_sy - 1) as usize;
                        unsafe {
                            *v0_col.get_unchecked_mut(cy as usize) = lerp_f32(
                                fz,
                                *coarse.get_unchecked(base00 + cy_c),
                                *coarse.get_unchecked(base01 + cy_c),
                            );
                            *v1_col.get_unchecked_mut(cy as usize) = lerp_f32(
                                fz,
                                *coarse.get_unchecked(base10 + cy_c),
                                *coarse.get_unchecked(base11 + cy_c),
                            );
                        }
                    }

                    for dx in dx0..=dx1 {
                        let ox = (rel_x0 + dx) as usize;
                        let fx = (dx as f32) * cell_xz_inv;
                        let col_base = (z_base + ox) * d_sy_u;

                        let mut bot = unsafe { lerp_f32(fx, *v0_col.get_unchecked(0), *v1_col.get_unchecked(0)) };
                        for cy in 0..cells_y {
                            let top = unsafe {
                                lerp_f32(
                                    fx,
                                    *v0_col.get_unchecked((cy + 1) as usize),
                                    *v1_col.get_unchecked((cy + 1) as usize),
                                )
                            };
                            let step = (top - bot) * cell_y_inv;
                            let rel_y0 = (c_min_y + cy * cell_y) - d_min_y;
                            let dy0 = 0.max(-rel_y0);
                            let dy1 = cell_y.min(d_sy - rel_y0) - 1;
                            let mut di = col_base + ((rel_y0 + dy0) as usize);
                            if dy0 == 0 && dy1 == 7 {
                                let mut val = bot;
                                unsafe {
                                    *dst.get_unchecked_mut(di) = val;     val += step;
                                    *dst.get_unchecked_mut(di + 1) = val; val += step;
                                    *dst.get_unchecked_mut(di + 2) = val; val += step;
                                    *dst.get_unchecked_mut(di + 3) = val; val += step;
                                    *dst.get_unchecked_mut(di + 4) = val; val += step;
                                    *dst.get_unchecked_mut(di + 5) = val; val += step;
                                    *dst.get_unchecked_mut(di + 6) = val; val += step;
                                    *dst.get_unchecked_mut(di + 7) = val;
                                }
                            } else {
                                let mut val = bot + step * (dy0 as f32);
                                for _ in dy0..=dy1 {
                                    unsafe { *dst.get_unchecked_mut(di) = val; }
                                    val += step;
                                    di += 1;
                                }
                            }
                            bot = top;
                        }
                    }
                }
            }
        }
        return 0;
    }

    for cz in 0..cells_z {
        let cz1 = (cz + 1).min(c_sz - 1);
        let rel_z0 = (c_min_z + cz * cell_xz) - d_min_z;
        let dz0 = 0.max(-rel_z0);
        let dz1 = cell_xz.min(d_sz - rel_z0) - 1;

        for cx in 0..cells_x {
            let cx1 = (cx + 1).min(c_sx - 1);
            let rel_x0 = (c_min_x + cx * cell_xz) - d_min_x;
            let dx0 = 0.max(-rel_x0);
            let dx1 = cell_xz.min(d_sx - rel_x0) - 1;

            let mut c000 = unsafe { *coarse.get_unchecked(c_idx(cx, 0, cz)) };
            let mut c100 = unsafe { *coarse.get_unchecked(c_idx(cx1, 0, cz)) };
            let mut c001 = unsafe { *coarse.get_unchecked(c_idx(cx, 0, cz1)) };
            let mut c101 = unsafe { *coarse.get_unchecked(c_idx(cx1, 0, cz1)) };

            for cy in 0..cells_y {
                let cy1 = (cy + 1).min(c_sy - 1);
                let c010 = unsafe { *coarse.get_unchecked(c_idx(cx, cy1, cz)) };
                let c110 = unsafe { *coarse.get_unchecked(c_idx(cx1, cy1, cz)) };
                let c011 = unsafe { *coarse.get_unchecked(c_idx(cx, cy1, cz1)) };
                let c111 = unsafe { *coarse.get_unchecked(c_idx(cx1, cy1, cz1)) };

                let rel_y0 = (c_min_y + cy * cell_y) - d_min_y;
                let dy0 = 0.max(-rel_y0);
                let dy1 = cell_y.min(d_sy - rel_y0) - 1;

                for dz in dz0..=dz1 {
                    let oz = (rel_z0 + dz) as usize;
                    let fz = (dz as f32) * cell_xz_inv;
                    let v00 = lerp_f32(fz, c000, c001);
                    let v01 = lerp_f32(fz, c010, c011);
                    let v10 = lerp_f32(fz, c100, c101);
                    let v11 = lerp_f32(fz, c110, c111);

                    let z_base = oz * d_sx_u;
                    for dx in dx0..=dx1 {
                        let ox = (rel_x0 + dx) as usize;
                        let fx = (dx as f32) * cell_xz_inv;
                        let bot = lerp_f32(fx, v00, v10);
                        let top = lerp_f32(fx, v01, v11);
                        let step = (top - bot) * cell_y_inv;
                        let mut di = (z_base + ox) * d_sy_u + ((rel_y0 + dy0) as usize);
                        if dy0 == 0 && dy1 == 7 {
                            let mut val = bot;
                            unsafe {
                                *dst.get_unchecked_mut(di) = val;     val += step;
                                *dst.get_unchecked_mut(di + 1) = val; val += step;
                                *dst.get_unchecked_mut(di + 2) = val; val += step;
                                *dst.get_unchecked_mut(di + 3) = val; val += step;
                                *dst.get_unchecked_mut(di + 4) = val; val += step;
                                *dst.get_unchecked_mut(di + 5) = val; val += step;
                                *dst.get_unchecked_mut(di + 6) = val; val += step;
                                *dst.get_unchecked_mut(di + 7) = val;
                            }
                        } else {
                            let mut val = bot + step * (dy0 as f32);
                            for _ in dy0..=dy1 {
                                unsafe { *dst.get_unchecked_mut(di) = val; }
                                val += step;
                                di += 1;
                            }
                        }
                    }
                }

                c000 = c010;
                c100 = c110;
                c001 = c011;
                c101 = c111;
            }
        }
    }
    0
}

#[inline(always)]
fn sample_grad_point(
    perms: &[u8; 256],
    gx: i32,
    gy: i32,
    gz: i32,
    fx: f32,
    fy_grad: f32,
    fz: f32,
    sy: f32,
) -> f32 {
    let px0 = permute(perms, gx);
    let px1 = permute(perms, gx.wrapping_add(1));
    let p00 = permute(perms, px0.wrapping_add(gy));
    let p01 = permute(perms, px0.wrapping_add(gy).wrapping_add(1));
    let p10 = permute(perms, px1.wrapping_add(gy));
    let p11 = permute(perms, px1.wrapping_add(gy).wrapping_add(1));

    let fx_m1 = fx - 1.0;
    let fy_m1 = fy_grad - 1.0;
    let fz_m1 = fz - 1.0;
    let sx = smoothstep_f32(fx);
    let sz = smoothstep_f32(fz);

    unsafe {
        let g000 = (permute(perms, p00.wrapping_add(gz)) & 15) as usize;
        let g100 = (permute(perms, p10.wrapping_add(gz)) & 15) as usize;
        let g010 = (permute(perms, p01.wrapping_add(gz)) & 15) as usize;
        let g110 = (permute(perms, p11.wrapping_add(gz)) & 15) as usize;
        let g001 = (permute(perms, p00.wrapping_add(gz).wrapping_add(1)) & 15) as usize;
        let g101 = (permute(perms, p10.wrapping_add(gz).wrapping_add(1)) & 15) as usize;
        let g011 = (permute(perms, p01.wrapping_add(gz).wrapping_add(1)) & 15) as usize;
        let g111 = (permute(perms, p11.wrapping_add(gz).wrapping_add(1)) & 15) as usize;

        let d000 = *GRAD_X.get_unchecked(g000) * fx + *GRAD_Y.get_unchecked(g000) * fy_grad + *GRAD_Z.get_unchecked(g000) * fz;
        let d100 = *GRAD_X.get_unchecked(g100) * fx_m1 + *GRAD_Y.get_unchecked(g100) * fy_grad + *GRAD_Z.get_unchecked(g100) * fz;
        let d010 = *GRAD_X.get_unchecked(g010) * fx + *GRAD_Y.get_unchecked(g010) * fy_m1 + *GRAD_Z.get_unchecked(g010) * fz;
        let d110 = *GRAD_X.get_unchecked(g110) * fx_m1 + *GRAD_Y.get_unchecked(g110) * fy_m1 + *GRAD_Z.get_unchecked(g110) * fz;
        let d001 = *GRAD_X.get_unchecked(g001) * fx + *GRAD_Y.get_unchecked(g001) * fy_grad + *GRAD_Z.get_unchecked(g001) * fz_m1;
        let d101 = *GRAD_X.get_unchecked(g101) * fx_m1 + *GRAD_Y.get_unchecked(g101) * fy_grad + *GRAD_Z.get_unchecked(g101) * fz_m1;
        let d011 = *GRAD_X.get_unchecked(g011) * fx + *GRAD_Y.get_unchecked(g011) * fy_m1 + *GRAD_Z.get_unchecked(g011) * fz_m1;
        let d111 = *GRAD_X.get_unchecked(g111) * fx_m1 + *GRAD_Y.get_unchecked(g111) * fy_m1 + *GRAD_Z.get_unchecked(g111) * fz_m1;

        lerp3_f32(sx, sy, sz, d000, d100, d010, d110, d001, d101, d011, d111)
    }
}

/// Bit-exact Rust batch kernel for `NoiseFunction$ShiftedXzSampler#sampleVolume`.
/// Reads `shiftX` directly from `dst_ptr` in-place (zero extra allocation),
/// matching `NoiseStack.get(bx*xzScale + shiftX[i], by*yScale, bz*xzScale + shiftZ[i])`.
#[unsafe(no_mangle)]
pub extern "C" fn bukkitrust_noise_stack_shifted_xz(
    layer_count: i32,
    perms_all_ptr: *const u8,
    offsets_all_ptr: *const f64,
    fudge_ptr: *const f64,
    freqs_ptr: *const f64,
    amps_ptr: *const f32,
    size_x: i32,
    size_y: i32,
    size_z: i32,
    min_block_x: i32,
    min_block_y: i32,
    min_block_z: i32,
    step_block_x: i32,
    step_block_y: i32,
    step_block_z: i32,
    xz_scale: f64,
    y_scale: f64,
    shift_z_ptr: *const f32,
    dst_ptr: *mut f32,
    values_len: usize,
) -> i32 {
    if layer_count <= 0
        || size_x <= 0 || size_y <= 0 || size_z <= 0
        || perms_all_ptr.is_null() || offsets_all_ptr.is_null()
        || fudge_ptr.is_null() || freqs_ptr.is_null() || amps_ptr.is_null()
        || shift_z_ptr.is_null() || dst_ptr.is_null()
    {
        return -1;
    }
    let sx = size_x as usize;
    let sy = size_y as usize;
    let sz = size_z as usize;
    let total = sx.saturating_mul(sy).saturating_mul(sz);
    if total > values_len {
        return -2;
    }

    let n = layer_count as usize;
    let offsets = unsafe { std::slice::from_raw_parts(offsets_all_ptr, n * 3) };
    let fudges = unsafe { std::slice::from_raw_parts(fudge_ptr, n) };
    let freqs = unsafe { std::slice::from_raw_parts(freqs_ptr, n) };
    let amps = unsafe { std::slice::from_raw_parts(amps_ptr, n) };
    let shift_z = unsafe { std::slice::from_raw_parts(shift_z_ptr, total) };
    let dst = unsafe { std::slice::from_raw_parts_mut(dst_ptr, total) };

    // Stack-precompute exact inv_fudge and (when n <= 32 && sy <= 64) full 1D Y table per layer!
    // Uses MaybeUninit to eliminate the 24 KB memset per call; computes only 1 row when flat_y.
    if n <= 32 && sy <= 64 {
        let flat_y = y_scale == 0.0 || step_block_y == 0;
        let y_count = if flat_y { 1usize } else { sy };
        let mut y_gy_u = std::mem::MaybeUninit::<[[i32; 64]; 32]>::uninit();
        let mut y_fy_u = std::mem::MaybeUninit::<[[f32; 64]; 32]>::uninit();
        let mut y_sy_u = std::mem::MaybeUninit::<[[f32; 64]; 32]>::uninit();
        let y_gy = unsafe { &mut *y_gy_u.as_mut_ptr() };
        let y_fy = unsafe { &mut *y_fy_u.as_mut_ptr() };
        let y_sy = unsafe { &mut *y_sy_u.as_mut_ptr() };
        for i in 0..n {
            let freq = unsafe { *freqs.get_unchecked(i) };
            let oy = unsafe { *offsets.get_unchecked(i * 3 + 1) };
            let fudge = unsafe { *fudges.get_unchecked(i) };
            let inv_fg = if fudge > 0.0 && is_exact_pow2(fudge) { 1.0 / fudge } else { 0.0 };
            let l_y = y_scale;
            for iy in 0..y_count {
                let by_scaled = ((min_block_y + (iy as i32) * step_block_y) as f64) * l_y;
                let y_raw = by_scaled * freq;
                let y = wrap(y_raw) + oy;
                let gy = mth_floor(y);
                let fy_d = y - (gy as f64);
                let fy_grad = if fudge > 0.0 {
                    (fy_d - compute_fudge_y(fudge, inv_fg, y_raw, fy_d)) as f32
                } else {
                    fy_d as f32
                };
                unsafe {
                    *y_gy.get_unchecked_mut(i).get_unchecked_mut(iy) = gy;
                    *y_fy.get_unchecked_mut(i).get_unchecked_mut(iy) = fy_grad;
                    *y_sy.get_unchecked_mut(i).get_unchecked_mut(iy) = smoothstep_f32(fy_d as f32);
                }
            }
        }

        let mut idx = 0usize;
        for iz in 0..sz {
            let bz_scaled = ((min_block_z + (iz as i32) * step_block_z) as f64) * xz_scale;
            for ix in 0..sx {
                let bx_scaled = ((min_block_x + (ix as i32) * step_block_x) as f64) * xz_scale;
                if flat_y && sy > 1 {
                    let shx0 = unsafe { *dst.get_unchecked(idx) };
                    let shz0 = unsafe { *shift_z.get_unchecked(idx) };
                    let b0x = shx0.to_bits();
                    let b0z = shz0.to_bits();
                    let mut all_same = true;
                    for iy in 1..sy {
                        unsafe {
                            if (*dst.get_unchecked(idx + iy)).to_bits() != b0x
                                || (*shift_z.get_unchecked(idx + iy)).to_bits() != b0z
                            {
                                all_same = false;
                                break;
                            }
                        }
                    }
                    if all_same {
                        let wx = bx_scaled + (shx0 as f64);
                        let wz = bz_scaled + (shz0 as f64);
                        let mut sum = 0.0f32;
                        for i in 0..n {
                            let amp = unsafe { *amps.get_unchecked(i) };
                            if amp == 0.0 { continue; }
                            let freq = unsafe { *freqs.get_unchecked(i) };
                            let ox = unsafe { *offsets.get_unchecked(i * 3) };
                            let oz = unsafe { *offsets.get_unchecked(i * 3 + 2) };
                            let perms_i: &[u8; 256] = unsafe { &*(perms_all_ptr.add(i * 256) as *const [u8; 256]) };

                            let x = wrap(wx * freq) + ox;
                            let z = wrap(wz * freq) + oz;
                            let gx = mth_floor(x);
                            let gz = mth_floor(z);
                            let fx = (x - (gx as f64)) as f32;
                            let fz = (z - (gz as f64)) as f32;
                            let (gy, fy_grad, sy_f) = unsafe {
                                (
                                    *y_gy.get_unchecked(i).get_unchecked(0),
                                    *y_fy.get_unchecked(i).get_unchecked(0),
                                    *y_sy.get_unchecked(i).get_unchecked(0),
                                )
                            };
                            sum += amp * sample_grad_point(perms_i, gx, gy, gz, fx, fy_grad, fz, sy_f);
                        }
                        unsafe { dst.get_unchecked_mut(idx..idx + sy).fill(sum); }
                        idx += sy;
                        continue;
                    }
                }
                for iy in 0..sy {
                    let shx = unsafe { *dst.get_unchecked(idx) } as f64;
                    let shz = unsafe { *shift_z.get_unchecked(idx) } as f64;
                    let wx = bx_scaled + shx;
                    let wz = bz_scaled + shz;

                    let mut sum = 0.0f32;
                    for i in 0..n {
                        let amp = unsafe { *amps.get_unchecked(i) };
                        if amp == 0.0 { continue; }
                        let freq = unsafe { *freqs.get_unchecked(i) };
                        let ox = unsafe { *offsets.get_unchecked(i * 3) };
                        let oz = unsafe { *offsets.get_unchecked(i * 3 + 2) };
                        let perms_i: &[u8; 256] = unsafe { &*(perms_all_ptr.add(i * 256) as *const [u8; 256]) };

                        let x = wrap(wx * freq) + ox;
                        let z = wrap(wz * freq) + oz;
                        let gx = mth_floor(x);
                        let gz = mth_floor(z);
                        let fx = (x - (gx as f64)) as f32;
                        let fz = (z - (gz as f64)) as f32;
                        let y_i = if flat_y { 0 } else { iy };
                        let (gy, fy_grad, sy_f) = unsafe {
                            (
                                *y_gy.get_unchecked(i).get_unchecked(y_i),
                                *y_fy.get_unchecked(i).get_unchecked(y_i),
                                *y_sy.get_unchecked(i).get_unchecked(y_i),
                            )
                        };
                        sum += amp * sample_grad_point(perms_i, gx, gy, gz, fx, fy_grad, fz, sy_f);
                    }
                    unsafe { *dst.get_unchecked_mut(idx) = sum; }
                    idx += 1;
                }
            }
        }
        return 0;
    }

    let mut idx = 0usize;
    for iz in 0..sz {
        let bz_scaled = ((min_block_z + (iz as i32) * step_block_z) as f64) * xz_scale;
        for ix in 0..sx {
            let bx_scaled = ((min_block_x + (ix as i32) * step_block_x) as f64) * xz_scale;
            for iy in 0..sy {
                let by_scaled = ((min_block_y + (iy as i32) * step_block_y) as f64) * y_scale;
                let shx = unsafe { *dst.get_unchecked(idx) } as f64;
                let shz = unsafe { *shift_z.get_unchecked(idx) } as f64;
                let wx = bx_scaled + shx;
                let wz = bz_scaled + shz;

                let mut sum = 0.0f32;
                for i in 0..n {
                    let amp = unsafe { *amps.get_unchecked(i) };
                    if amp == 0.0 { continue; }
                    let freq = unsafe { *freqs.get_unchecked(i) };
                    let x_raw = wx * freq;
                    let y_raw = by_scaled * freq;
                    let z_raw = wz * freq;
                    let ox = unsafe { *offsets.get_unchecked(i * 3) };
                    let oy = unsafe { *offsets.get_unchecked(i * 3 + 1) };
                    let oz = unsafe { *offsets.get_unchecked(i * 3 + 2) };
                    let perms_i: &[u8; 256] = unsafe { &*(perms_all_ptr.add(i * 256) as *const [u8; 256]) };

                    let x = wrap(x_raw) + ox;
                    let y = wrap(y_raw) + oy;
                    let z = wrap(z_raw) + oz;
                    let gx = mth_floor(x);
                    let gy = mth_floor(y);
                    let gz = mth_floor(z);
                    let fx = (x - (gx as f64)) as f32;
                    let fy_d = y - (gy as f64);
                    let fz = (z - (gz as f64)) as f32;
                    let sy_f = smoothstep_f32(fy_d as f32);
                    let fudge = unsafe { *fudges.get_unchecked(i) };
                    let fy_grad = if fudge > 0.0 {
                        let inv_fg = if is_exact_pow2(fudge) { 1.0 / fudge } else { 0.0 };
                        (fy_d - compute_fudge_y(fudge, inv_fg, y_raw, fy_d)) as f32
                    } else {
                        fy_d as f32
                    };
                    sum += amp * sample_grad_point(perms_i, gx, gy, gz, fx, fy_grad, fz, sy_f);
                }
                unsafe { *dst.get_unchecked_mut(idx) = sum; }
                idx += 1;
            }
        }
    }
    0
}

/// Bit-exact Rust batch kernel for `NoiseFunction$ShiftedXyzSampler#sampleVolume`.
/// Reads `shiftX` directly from `dst_ptr` in-place (zero extra allocation).
#[unsafe(no_mangle)]
pub extern "C" fn bukkitrust_noise_stack_shifted_xyz(
    layer_count: i32,
    perms_all_ptr: *const u8,
    offsets_all_ptr: *const f64,
    fudge_ptr: *const f64,
    freqs_ptr: *const f64,
    amps_ptr: *const f32,
    size_x: i32,
    size_y: i32,
    size_z: i32,
    min_block_x: i32,
    min_block_y: i32,
    min_block_z: i32,
    step_block_x: i32,
    step_block_y: i32,
    step_block_z: i32,
    xz_scale: f64,
    y_scale: f64,
    shift_y_ptr: *const f32,
    shift_z_ptr: *const f32,
    dst_ptr: *mut f32,
    values_len: usize,
) -> i32 {
    if layer_count <= 0
        || size_x <= 0 || size_y <= 0 || size_z <= 0
        || perms_all_ptr.is_null() || offsets_all_ptr.is_null()
        || fudge_ptr.is_null() || freqs_ptr.is_null() || amps_ptr.is_null()
        || shift_y_ptr.is_null() || shift_z_ptr.is_null() || dst_ptr.is_null()
    {
        return -1;
    }
    let sx = size_x as usize;
    let sy = size_y as usize;
    let sz = size_z as usize;
    let total = sx.saturating_mul(sy).saturating_mul(sz);
    if total > values_len {
        return -2;
    }

    let n = layer_count as usize;
    let offsets = unsafe { std::slice::from_raw_parts(offsets_all_ptr, n * 3) };
    let fudges = unsafe { std::slice::from_raw_parts(fudge_ptr, n) };
    let freqs = unsafe { std::slice::from_raw_parts(freqs_ptr, n) };
    let amps = unsafe { std::slice::from_raw_parts(amps_ptr, n) };
    let shift_y = unsafe { std::slice::from_raw_parts(shift_y_ptr, total) };
    let shift_z = unsafe { std::slice::from_raw_parts(shift_z_ptr, total) };
    let dst = unsafe { std::slice::from_raw_parts_mut(dst_ptr, total) };

    let mut inv_fudges = [0.0f64; 32];
    if n <= 32 {
        for i in 0..n {
            let fg = unsafe { *fudges.get_unchecked(i) };
            if fg > 0.0 && is_exact_pow2(fg) {
                inv_fudges[i] = 1.0 / fg;
            }
        }
    }
    let mut idx = 0usize;
    for iz in 0..sz {
        let bz_scaled = ((min_block_z + (iz as i32) * step_block_z) as f64) * xz_scale;
        for ix in 0..sx {
            let bx_scaled = ((min_block_x + (ix as i32) * step_block_x) as f64) * xz_scale;
            for iy in 0..sy {
                let by_scaled = ((min_block_y + (iy as i32) * step_block_y) as f64) * y_scale;
                let shx = unsafe { *dst.get_unchecked(idx) } as f64;
                let shy = unsafe { *shift_y.get_unchecked(idx) } as f64;
                let shz = unsafe { *shift_z.get_unchecked(idx) } as f64;
                let wx = bx_scaled + shx;
                let wy = by_scaled + shy;
                let wz = bz_scaled + shz;

                let mut sum = 0.0f32;
                for i in 0..n {
                    let amp = unsafe { *amps.get_unchecked(i) };
                    if amp == 0.0 { continue; }
                    let freq = unsafe { *freqs.get_unchecked(i) };
                    let x_raw = wx * freq;
                    let y_raw = wy * freq;
                    let z_raw = wz * freq;
                    let ox = unsafe { *offsets.get_unchecked(i * 3) };
                    let oy = unsafe { *offsets.get_unchecked(i * 3 + 1) };
                    let oz = unsafe { *offsets.get_unchecked(i * 3 + 2) };
                    let perms_i: &[u8; 256] = unsafe { &*(perms_all_ptr.add(i * 256) as *const [u8; 256]) };

                    let x = wrap(x_raw) + ox;
                    let y = wrap(y_raw) + oy;
                    let z = wrap(z_raw) + oz;
                    let gx = mth_floor(x);
                    let gy = mth_floor(y);
                    let gz = mth_floor(z);
                    let fx = (x - (gx as f64)) as f32;
                    let fy_d = y - (gy as f64);
                    let fz = (z - (gz as f64)) as f32;
                    let sy_f = smoothstep_f32(fy_d as f32);
                    let fudge = unsafe { *fudges.get_unchecked(i) };
                    let fy_grad = if fudge > 0.0 {
                        let inv_fg = if i < 32 { inv_fudges[i] } else if is_exact_pow2(fudge) { 1.0 / fudge } else { 0.0 };
                        (fy_d - compute_fudge_y(fudge, inv_fg, y_raw, fy_d)) as f32
                    } else {
                        fy_d as f32
                    };
                    let val = sample_grad_point(perms_i, gx, gy, gz, fx, fy_grad, fz, sy_f);
                    sum += amp * val;
                }
                unsafe { *dst.get_unchecked_mut(idx) = sum; }
                idx += 1;
            }
        }
    }
    0
}

#[inline(always)]
fn eval_stack_into(
    layer_count: usize,
    perms_all_ptr: *const u8,
    offsets: &[f64],
    fudges: &[f64],
    freqs: &[f64],
    amps: &[f32],
    sx: usize,
    sy: usize,
    sz: usize,
    min_x: i32,
    min_y: i32,
    min_z: i32,
    step_x: i32,
    step_y: i32,
    step_z: i32,
    xz_scale: f64,
    y_scale: f64,
    dst: &mut [f32],
) {
    eval_stack_into_masked::<false>(
        layer_count, perms_all_ptr, offsets, fudges, freqs, amps,
        sx, sy, sz, min_x, min_y, min_z, step_x, step_y, step_z,
        xz_scale, y_scale, u64::MAX, dst,
    );
}

fn eval_stack_into_masked<const MASKED: bool>(
    layer_count: usize,
    perms_all_ptr: *const u8,
    offsets: &[f64],
    fudges: &[f64],
    freqs: &[f64],
    amps: &[f32],
    sx: usize,
    sy: usize,
    sz: usize,
    min_x: i32,
    min_y: i32,
    min_z: i32,
    step_x: i32,
    step_y: i32,
    step_z: i32,
    xz_scale: f64,
    y_scale: f64,
    col_mask: u64,
    dst: &mut [f32],
) {
    let mut is_first = true;
    for i in 0..layer_count {
        let l_amp = unsafe { *amps.get_unchecked(i) };
        if l_amp == 0.0 {
            continue;
        }
        let perms_i: &[u8; 256] = unsafe { &*(perms_all_ptr.add(i * 256) as *const [u8; 256]) };
        let ox = unsafe { *offsets.get_unchecked(i * 3) };
        let oy = unsafe { *offsets.get_unchecked(i * 3 + 1) };
        let oz = unsafe { *offsets.get_unchecked(i * 3 + 2) };
        let freq = unsafe { *freqs.get_unchecked(i) };
        let l_xz = xz_scale * freq;
        let l_y = y_scale * freq;
        let fudge = unsafe { *fudges.get_unchecked(i) };
        if is_first {
            is_first = false;
            if fudge > 0.0 {
                smeared_layer_fast_masked::<MASKED, true>(
                    perms_i, ox, oy, oz, fudge,
                    sx, sy, sz, min_x, min_y, min_z, step_x, step_y, step_z,
                    l_xz, l_y, l_amp, col_mask, dst,
                );
            } else {
                perlin_layer_fast_masked::<MASKED, true>(
                    perms_i, ox, oy, oz,
                    sx, sy, sz, min_x, min_y, min_z, step_x, step_y, step_z,
                    l_xz, l_y, l_amp, col_mask, dst,
                );
            }
        } else if fudge > 0.0 {
            smeared_layer_fast_masked::<MASKED, false>(
                perms_i, ox, oy, oz, fudge,
                sx, sy, sz, min_x, min_y, min_z, step_x, step_y, step_z,
                l_xz, l_y, l_amp, col_mask, dst,
            );
        } else {
            perlin_layer_fast_masked::<MASKED, false>(
                perms_i, ox, oy, oz,
                sx, sy, sz, min_x, min_y, min_z, step_x, step_y, step_z,
                l_xz, l_y, l_amp, col_mask, dst,
            );
        }
    }
    if is_first {
        dst.fill(0.0);
    }
}

/// Fused, bit-exact Rust kernel for Paper 26.3 `BlendedNoise`
/// (`Lerp(Clamp(mainNoise + 0.5, 0, 1), minLimitNoise, maxLimitNoise)`).
/// Eliminates 2 `ScopedDensityBuffer` allocations, 2 FFM crossings, and 3 Java passes,
/// and completely skips `minLimitNoise` / `maxLimitNoise` (16 octaves each!) when all cells
/// saturate to `t == 1.0` or `t == 0.0`.
#[unsafe(no_mangle)]
pub extern "C" fn bukkitrust_blended_noise_volume(
    main_n: i32, main_perms: *const u8, main_off: *const f64, main_fg: *const f64, main_fr: *const f64, main_am: *const f32,
    main_xz: f64, main_y: f64,
    min_n: i32, min_perms: *const u8, min_off: *const f64, min_fg: *const f64, min_fr: *const f64, min_am: *const f32,
    max_n: i32, max_perms: *const u8, max_off: *const f64, max_fg: *const f64, max_fr: *const f64, max_am: *const f32,
    limit_xz: f64, limit_y: f64,
    size_x: i32, size_y: i32, size_z: i32,
    min_x: i32, min_y: i32, min_z: i32,
    step_x: i32, step_y: i32, step_z: i32,
    dst_ptr: *mut f32, dst_len: usize,
) -> i32 {
    if main_n <= 0 || min_n <= 0 || max_n <= 0
        || size_x <= 0 || size_y <= 0 || size_z <= 0
        || main_perms.is_null() || main_off.is_null() || main_fg.is_null() || main_fr.is_null() || main_am.is_null()
        || min_perms.is_null() || min_off.is_null() || min_fg.is_null() || min_fr.is_null() || min_am.is_null()
        || max_perms.is_null() || max_off.is_null() || max_fg.is_null() || max_fr.is_null() || max_am.is_null()
        || dst_ptr.is_null()
    {
        return -1;
    }
    let sx = size_x as usize;
    let sy = size_y as usize;
    let sz = size_z as usize;
    let total = sx.saturating_mul(sy).saturating_mul(sz);
    if total > dst_len || total > 4096 {
        return -2;
    }

    let mn = main_n as usize;
    let ln = min_n as usize;
    let hn = max_n as usize;
    let main_o = unsafe { std::slice::from_raw_parts(main_off, mn * 3) };
    let main_f = unsafe { std::slice::from_raw_parts(main_fg, mn) };
    let main_q = unsafe { std::slice::from_raw_parts(main_fr, mn) };
    let main_a = unsafe { std::slice::from_raw_parts(main_am, mn) };

    let min_o = unsafe { std::slice::from_raw_parts(min_off, ln * 3) };
    let min_f = unsafe { std::slice::from_raw_parts(min_fg, ln) };
    let min_q = unsafe { std::slice::from_raw_parts(min_fr, ln) };
    let min_a = unsafe { std::slice::from_raw_parts(min_am, ln) };

    let max_o = unsafe { std::slice::from_raw_parts(max_off, hn * 3) };
    let max_f = unsafe { std::slice::from_raw_parts(max_fg, hn) };
    let max_q = unsafe { std::slice::from_raw_parts(max_fr, hn) };
    let max_a = unsafe { std::slice::from_raw_parts(max_am, hn) };

    let dst = unsafe { std::slice::from_raw_parts_mut(dst_ptr, total) };
    // 1. Evaluate mainNoise into dst (L1 resident) — FIRST=true skips zero-fill!
    eval_stack_into_masked::<false>(
        mn, main_perms, main_o, main_f, main_q, main_a,
        sx, sy, sz, min_x, min_y, min_z, step_x, step_y, step_z,
        main_xz, main_y, u64::MAX, dst,
    );

    // 2. Clamp(mainNoise + 0.5, 0.0, 1.0) and build exact per-column saturation bitmasks (layout [iz][ix][iy])
    let n_cols = sx * sz;
    let use_col_mask = n_cols <= 64;
    let mut need_min = false;
    let mut need_max = false;
    let mut min_col_mask = 0u64;
    let mut max_col_mask = 0u64;

    if use_col_mask {
        let mut base = 0usize;
        for c in 0..n_cols {
            let mut cm_min = false;
            let mut cm_max = false;
            for iy in 0..sy {
                let k = base + iy;
                let t = (unsafe { *dst.get_unchecked(k) } + 0.5).clamp(0.0, 1.0);
                unsafe { *dst.get_unchecked_mut(k) = t; }
                cm_min |= t != 1.0;
                cm_max |= t != 0.0;
            }
            if cm_min { min_col_mask |= 1u64 << c; need_min = true; }
            if cm_max { max_col_mask |= 1u64 << c; need_max = true; }
            base += sy;
        }
    } else {
        for k in 0..total {
            let t = (unsafe { *dst.get_unchecked(k) } + 0.5).clamp(0.0, 1.0);
            unsafe { *dst.get_unchecked_mut(k) = t; }
            need_min |= t != 1.0;
            need_max |= t != 0.0;
        }
    }

    // 3. Fast saturated whole-volume exits (skip 16 octaves entirely!)
    if !need_max {
        // All t == 0.0 => Lerp(0.0, min, max) == min
        eval_stack_into_masked::<false>(
            ln, min_perms, min_o, min_f, min_q, min_a,
            sx, sy, sz, min_x, min_y, min_z, step_x, step_y, step_z,
            limit_xz, limit_y, u64::MAX, dst,
        );
        return 0;
    }
    if !need_min {
        // All t == 1.0 => Lerp(1.0, min, max) == max
        eval_stack_into_masked::<false>(
            hn, max_perms, max_o, max_f, max_q, max_a,
            sx, sy, sz, min_x, min_y, min_z, step_x, step_y, step_z,
            limit_xz, limit_y, u64::MAX, dst,
        );
        return 0;
    }

    // 4. General mixed case: zero heap allocation, only zero [0..total] (not full 32 KB!)
    let mut min_buf = std::mem::MaybeUninit::<[f32; 4096]>::uninit();
    let mut max_buf = std::mem::MaybeUninit::<[f32; 4096]>::uninit();
    let min_s = unsafe {
        let ptr = min_buf.as_mut_ptr() as *mut f32;
        std::slice::from_raw_parts_mut(ptr, total)
    };
    let max_s = unsafe {
        let ptr = max_buf.as_mut_ptr() as *mut f32;
        std::slice::from_raw_parts_mut(ptr, total)
    };

    if use_col_mask {
        eval_stack_into_masked::<true>(
            ln, min_perms, min_o, min_f, min_q, min_a,
            sx, sy, sz, min_x, min_y, min_z, step_x, step_y, step_z,
            limit_xz, limit_y, min_col_mask, min_s,
        );
        eval_stack_into_masked::<true>(
            hn, max_perms, max_o, max_f, max_q, max_a,
            sx, sy, sz, min_x, min_y, min_z, step_x, step_y, step_z,
            limit_xz, limit_y, max_col_mask, max_s,
        );
    } else {
        eval_stack_into(
            ln, min_perms, min_o, min_f, min_q, min_a,
            sx, sy, sz, min_x, min_y, min_z, step_x, step_y, step_z,
            limit_xz, limit_y, min_s,
        );
        eval_stack_into(
            hn, max_perms, max_o, max_f, max_q, max_a,
            sx, sy, sz, min_x, min_y, min_z, step_x, step_y, step_z,
            limit_xz, limit_y, max_s,
        );
    }

    // 5. Exact bit-for-bit match to Paper 26.3 LerpFunction$Sampler.sampleVolume
    for k in 0..total {
        unsafe {
            let t = *dst.get_unchecked(k);
            let a = *min_s.get_unchecked(k);
            let b = *max_s.get_unchecked(k);
            let out = if t == 0.0 {
                a
            } else if t == 1.0 {
                b
            } else {
                a + t * (b - a)
            };
            *dst.get_unchecked_mut(k) = out;
        }
    }
    0
}

/// Flattened node for Minecraft 26.3 `CubicSpline$Multipoint` (0 ULP exact IEEE-754).
/// `coord_idx < 0` marks a constant leaf whose `f32` bit pattern is stored in `loc_off`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct SplineNode {
    pub coord_idx: i32,
    pub n_pts: u32,
    pub loc_off: u32,
    pub child_off: u32,
}

#[inline(always)]
fn spline_linear_extend(x: f32, loc: f32, val: f32, deriv: f32) -> f32 {
    if deriv == 0.0 { val } else { val + deriv * (x - loc) }
}

#[inline]
fn eval_spline_node(
    node_idx: usize,
    nodes: &[SplineNode],
    locs: &[f32],
    derivs: &[f32],
    children: &[u32],
    coords: &[f32],
) -> f32 {
    let node = unsafe { *nodes.get_unchecked(node_idx) };
    if node.coord_idx < 0 {
        return f32::from_bits(node.loc_off);
    }
    let c = unsafe { *coords.get_unchecked(node.coord_idx as usize) };
    let n = node.n_pts as usize;
    let lo_base = node.loc_off as usize;
    let ch_base = node.child_off as usize;

    let first_loc = unsafe { *locs.get_unchecked(lo_base) };
    if c < first_loc {
        let v = eval_spline_node(unsafe { *children.get_unchecked(ch_base) as usize }, nodes, locs, derivs, children, coords);
        return spline_linear_extend(c, first_loc, v, unsafe { *derivs.get_unchecked(lo_base) });
    }
    let last = n - 1;
    let last_loc = unsafe { *locs.get_unchecked(lo_base + last) };
    if c > last_loc {
        let v = eval_spline_node(unsafe { *children.get_unchecked(ch_base + last) as usize }, nodes, locs, derivs, children, coords);
        return spline_linear_extend(c, last_loc, v, unsafe { *derivs.get_unchecked(lo_base + last) });
    }

    let mut lo = 0usize;
    let mut hi = n;
    while hi - lo > 1 {
        let mid = (lo + hi) >> 1;
        if unsafe { *locs.get_unchecked(lo_base + mid) } <= c {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    if lo == last {
        return eval_spline_node(unsafe { *children.get_unchecked(ch_base + last) as usize }, nodes, locs, derivs, children, coords);
    }

    let x0 = unsafe { *locs.get_unchecked(lo_base + lo) };
    let x1 = unsafe { *locs.get_unchecked(lo_base + lo + 1) };
    let dx = x1 - x0;
    let t = (c - x0) / dx;

    let y0 = eval_spline_node(unsafe { *children.get_unchecked(ch_base + lo) as usize }, nodes, locs, derivs, children, coords);
    let y1 = eval_spline_node(unsafe { *children.get_unchecked(ch_base + lo + 1) as usize }, nodes, locs, derivs, children, coords);
    let d0 = unsafe { *derivs.get_unchecked(lo_base + lo) };
    let d1 = unsafe { *derivs.get_unchecked(lo_base + lo + 1) };

    let a = d0 * dx - (y1 - y0);
    let b = -d1 * dx + (y1 - y0);
    let lin = y0 + t * (y1 - y0);
    lin + t * (1.0 - t) * (a + t * (b - a))
}

/// Zero-alloc, 0-ULP Rust VM for evaluating a flattened `CubicSpline` tree over a volume.
/// Includes exact bit-pattern (`to_bits()`) consecutive-sample deduplication so 2D terrain
/// splines (`offset`, `factor`, `jaggedness`) evaluate once per column instead of `size_y` times.
#[unsafe(no_mangle)]
pub extern "C" fn bukkitrust_eval_spline_volume(
    root_idx: u32,
    nodes_ptr: *const SplineNode, node_count: usize,
    locs_ptr: *const f32, locs_len: usize,
    derivs_ptr: *const f32, derivs_len: usize,
    children_ptr: *const u32, children_len: usize,
    coord_ptrs: *const *const f32, coord_count: usize,
    dst_ptr: *mut f32, total: usize,
) -> i32 {
    if nodes_ptr.is_null() || locs_ptr.is_null() || derivs_ptr.is_null()
        || children_ptr.is_null() || coord_ptrs.is_null() || dst_ptr.is_null()
        || node_count == 0 || (root_idx as usize) >= node_count
        || locs_len != derivs_len || coord_count == 0 || coord_count > 16 || total == 0
    {
        return -1;
    }
    let nodes = unsafe { std::slice::from_raw_parts(nodes_ptr, node_count) };
    let locs = unsafe { std::slice::from_raw_parts(locs_ptr, locs_len) };
    let derivs = unsafe { std::slice::from_raw_parts(derivs_ptr, derivs_len) };
    let children = unsafe { std::slice::from_raw_parts(children_ptr, children_len) };
    let c_ptrs = unsafe { std::slice::from_raw_parts(coord_ptrs, coord_count) };
    let dst = unsafe { std::slice::from_raw_parts_mut(dst_ptr, total) };

    for &cp in c_ptrs {
        if cp.is_null() { return -1; }
    }

    let mut cur = [0.0f32; 16];
    let mut prev_bits = [0u32; 16];
    let mut has_prev = false;
    let mut prev_val = 0.0f32;
    let root = root_idx as usize;

    for k in 0..total {
        let mut same = has_prev;
        for ci in 0..coord_count {
            let v = unsafe { *(*c_ptrs.get_unchecked(ci)).add(k) };
            let vb = v.to_bits();
            unsafe { *cur.get_unchecked_mut(ci) = v; }
            if same && unsafe { *prev_bits.get_unchecked(ci) } != vb {
                same = false;
            }
            unsafe { *prev_bits.get_unchecked_mut(ci) = vb; }
        }
        if same {
            unsafe { *dst.get_unchecked_mut(k) = prev_val; }
        } else {
            let val = eval_spline_node(root, nodes, locs, derivs, children, &cur[..coord_count]);
            prev_val = val;
            has_prev = true;
            unsafe { *dst.get_unchecked_mut(k) = val; }
        }
    }
    0
}

/// Java 25 FFM critical-friendly packed variant of `bukkitrust_eval_spline_volume`.
/// `coords_flat_ptr` is a single contiguous `[coord_count][total]` float buffer so Java
/// can pass one `MemorySegment` with zero heap pointer arrays.
#[unsafe(no_mangle)]
pub extern "C" fn bukkitrust_eval_spline_volume_packed(
    root_idx: u32,
    nodes_ptr: *const SplineNode, node_count: usize,
    locs_ptr: *const f32, locs_len: usize,
    derivs_ptr: *const f32, derivs_len: usize,
    children_ptr: *const u32, children_len: usize,
    coords_flat_ptr: *const f32, coord_count: usize,
    dst_ptr: *mut f32, total: usize,
) -> i32 {
    if nodes_ptr.is_null() || locs_ptr.is_null() || derivs_ptr.is_null()
        || children_ptr.is_null() || coords_flat_ptr.is_null() || dst_ptr.is_null()
        || node_count == 0 || (root_idx as usize) >= node_count
        || locs_len != derivs_len || coord_count == 0 || coord_count > 16 || total == 0
    {
        return -1;
    }
    let nodes = unsafe { std::slice::from_raw_parts(nodes_ptr, node_count) };
    let locs = unsafe { std::slice::from_raw_parts(locs_ptr, locs_len) };
    let derivs = unsafe { std::slice::from_raw_parts(derivs_ptr, derivs_len) };
    let children = unsafe { std::slice::from_raw_parts(children_ptr, children_len) };
    let coords_flat = unsafe { std::slice::from_raw_parts(coords_flat_ptr, coord_count * total) };
    let dst = unsafe { std::slice::from_raw_parts_mut(dst_ptr, total) };

    let mut cur = [0.0f32; 16];
    let mut prev_bits = [0u32; 16];
    let mut has_prev = false;
    let mut prev_val = 0.0f32;
    let root = root_idx as usize;

    for k in 0..total {
        let mut same = has_prev;
        for ci in 0..coord_count {
            let v = unsafe { *coords_flat.get_unchecked(ci * total + k) };
            let vb = v.to_bits();
            unsafe { *cur.get_unchecked_mut(ci) = v; }
            if same && unsafe { *prev_bits.get_unchecked(ci) } != vb {
                same = false;
            }
            unsafe { *prev_bits.get_unchecked_mut(ci) = vb; }
        }
        if same {
            unsafe { *dst.get_unchecked_mut(k) = prev_val; }
        } else {
            let val = eval_spline_node(root, nodes, locs, derivs, children, &cur[..coord_count]);
            prev_val = val;
            has_prev = true;
            unsafe { *dst.get_unchecked_mut(k) = val; }
        }
    }
    0
}

/// Flattened node for Minecraft 26.3 `Climate$RTree` (6D axis-aligned bounding box, exact i64 math).
/// Layout: `min[6]`, `max[6]`, `first_child` (or leaf index when `child_count == 0`), `child_count`.
/// Matches `Climate$RTree$Node.distance(long[])` using exact `max(q - max, min - q, 0)^2` sum.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct RTreeNode6D {
    pub min: [i64; 6],
    pub max: [i64; 6],
    pub first_child: i32,
    pub child_count: i32,
}

#[inline(always)]
fn rtree_dist6(node: &RTreeNode6D, q: &[i64; 6]) -> u64 {
    let mut d = 0u64;
    for a in 0..6 {
        let qa = unsafe { *q.get_unchecked(a) };
        let lo = unsafe { *node.min.get_unchecked(a) };
        let hi = unsafe { *node.max.get_unchecked(a) };
        let delta = if qa > hi {
            (qa - hi) as u64
        } else if qa < lo {
            (lo - qa) as u64
        } else {
            0u64
        };
        d = d.wrapping_add(delta.wrapping_mul(delta));
    }
    d
}

/// Evaluates `Climate$RTree#search` for a single 6D target point using a fixed-depth stack
/// (zero recursion, zero heap allocation, warm-start `last_leaf_idx` just like Vanilla's `lastResult`).
#[inline]
fn rtree_search_one(
    nodes: &[RTreeNode6D],
    root_idx: usize,
    q: &[i64; 6],
    last_leaf_idx: i32,
) -> (i32, u64) {
    let mut best_leaf = last_leaf_idx;
    let mut best_dist = if best_leaf >= 0 && (best_leaf as usize) < nodes.len() {
        rtree_dist6(unsafe { nodes.get_unchecked(best_leaf as usize) }, q)
    } else {
        u64::MAX
    };

    // Fast-path: exact match inside warm-start leaf box (distance == 0)
    if best_dist == 0 {
        return (best_leaf, 0);
    }

    // Fixed stack traversal (depth <= 16 covers trees with up to 6^16 nodes)
    let mut stack = [0usize; 64];
    let mut sp;
    let root = unsafe { nodes.get_unchecked(root_idx) };
    if root.child_count == 0 {
        return (root.first_child, rtree_dist6(root, q));
    }
    stack[0] = root_idx;
    sp = 1;

    while sp > 0 {
        sp -= 1;
        let ni = unsafe { *stack.get_unchecked(sp) };
        let node = unsafe { nodes.get_unchecked(ni) };
        let start = node.first_child as usize;
        let count = node.child_count as usize;
        for c in start..start + count {
            let child = unsafe { nodes.get_unchecked(c) };
            let dist = rtree_dist6(child, q);
            if dist < best_dist {
                if child.child_count == 0 {
                    best_dist = dist;
                    best_leaf = c as i32;
                    if best_dist == 0 {
                        return (best_leaf, 0);
                    }
                } else if sp < 64 {
                    unsafe { *stack.get_unchecked_mut(sp) = c; }
                    sp += 1;
                }
            }
        }
    }
    (best_leaf, best_dist)
}

/// Batch 6D R-Tree biome resolver for Minecraft 26.3 `MultiNoiseBiomeSource#createResolverForChunk`.
/// Evaluates `count` biome cells (typically 1024-1536 per chunk) in a single critical FFM call.
/// `targets_ptr` is a contiguous `[count][6]` array of quantized `i64` climate coordinates.
/// Writes the winning leaf's `first_child` (biome ID) into `out_ids_ptr[0..count]`.
#[unsafe(no_mangle)]
pub extern "C" fn bukkitrust_rtree_search_batch(
    nodes_ptr: *const RTreeNode6D,
    node_count: usize,
    root_idx: usize,
    targets_ptr: *const i64,
    count: usize,
    out_ids_ptr: *mut i32,
) -> i32 {
    if nodes_ptr.is_null() || targets_ptr.is_null() || out_ids_ptr.is_null()
        || node_count == 0 || root_idx >= node_count || count == 0
    {
        return -1;
    }
    let nodes = unsafe { std::slice::from_raw_parts(nodes_ptr, node_count) };
    let targets = unsafe { std::slice::from_raw_parts(targets_ptr, count * 6) };
    let out_ids = unsafe { std::slice::from_raw_parts_mut(out_ids_ptr, count) };

    let mut last_leaf_idx = -1i32;
    let mut prev_q = [0i64; 6];
    let mut has_prev = false;
    let mut prev_biome = 0i32;

    for i in 0..count {
        let base = i * 6;
        let q = unsafe {
            [
                *targets.get_unchecked(base),
                *targets.get_unchecked(base + 1),
                *targets.get_unchecked(base + 2),
                *targets.get_unchecked(base + 3),
                *targets.get_unchecked(base + 4),
                *targets.get_unchecked(base + 5),
            ]
        };
        if has_prev && q == prev_q {
            unsafe { *out_ids.get_unchecked_mut(i) = prev_biome; }
            continue;
        }
        let (leaf_idx, _dist) = rtree_search_one(nodes, root_idx, &q, last_leaf_idx);
        let biome_id = if leaf_idx >= 0 && (leaf_idx as usize) < node_count {
            unsafe { nodes.get_unchecked(leaf_idx as usize).first_child }
        } else {
            -1
        };
        last_leaf_idx = leaf_idx;
        prev_q = q;
        prev_biome = biome_id;
        has_prev = true;
        unsafe { *out_ids.get_unchecked_mut(i) = biome_id; }
    }
    0
}

/// Exact 7-axis Vanilla 26.3 `Climate$RTree$Node` (6 climate axes + axis 6 `offset` vs target `0L`).
/// Total size: 120 bytes, 8-byte aligned (`#[repr(C)]`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct RTreeNode7D {
    pub min: [i64; 6],
    pub max: [i64; 6],
    pub off_min: i64,
    pub off_max: i64,
    pub first_child: i32,
    pub child_count: i32,
}

#[inline(always)]
fn rtree_dist7(node: &RTreeNode7D, q: &[i64; 6]) -> u64 {
    let mut d = 0u64;
    for a in 0..6 {
        let qa = unsafe { *q.get_unchecked(a) };
        let lo = unsafe { *node.min.get_unchecked(a) };
        let hi = unsafe { *node.max.get_unchecked(a) };
        let delta = if qa > hi {
            (qa - hi) as u64
        } else if qa < lo {
            (lo - qa) as u64
        } else {
            0u64
        };
        d = d.wrapping_add(delta.wrapping_mul(delta));
    }
    // Axis 6 (`offset`): Vanilla `TargetPoint.toParameterArray()[6]` is always 0L.
    let o_delta = if 0i64 > node.off_max {
        (-node.off_max) as u64
    } else if 0i64 < node.off_min {
        node.off_min as u64
    } else {
        0u64
    };
    d.wrapping_add(o_delta.wrapping_mul(o_delta))
}

#[inline]
fn rtree_search_one_7d(
    nodes: &[RTreeNode7D],
    root_idx: usize,
    q: &[i64; 6],
    last_leaf_idx: i32,
) -> (i32, u64) {
    let mut best_leaf = last_leaf_idx;
    let mut best_dist = if best_leaf >= 0 && (best_leaf as usize) < nodes.len() {
        rtree_dist7(unsafe { nodes.get_unchecked(best_leaf as usize) }, q)
    } else {
        u64::MAX
    };
    if best_dist == 0 {
        return (best_leaf, 0);
    }

    let mut stack = [0usize; 64];
    let root = unsafe { nodes.get_unchecked(root_idx) };
    if root.child_count == 0 {
        return (root.first_child, rtree_dist7(root, q));
    }
    stack[0] = root_idx;
    let mut sp = 1usize;

    while sp > 0 {
        sp -= 1;
        let ni = unsafe { *stack.get_unchecked(sp) };
        let node = unsafe { nodes.get_unchecked(ni) };
        let start = node.first_child as usize;
        let count = node.child_count as usize;
        for c in start..start + count {
            let child = unsafe { nodes.get_unchecked(c) };
            let dist = rtree_dist7(child, q);
            if dist < best_dist {
                if child.child_count == 0 {
                    best_dist = dist;
                    best_leaf = c as i32;
                    if best_dist == 0 {
                        return (best_leaf, 0);
                    }
                } else if sp < 64 {
                    unsafe { *stack.get_unchecked_mut(sp) = c; }
                    sp += 1;
                }
            }
        }
    }
    (best_leaf, best_dist)
}

/// Exact 7-axis Vanilla 26.3 `Climate$RTree#search` batch kernel (includes `offset` axis 6).
#[unsafe(no_mangle)]
pub extern "C" fn bukkitrust_rtree_search_batch_7d(
    nodes_ptr: *const RTreeNode7D,
    node_count: usize,
    root_idx: usize,
    targets_ptr: *const i64,
    count: usize,
    out_ids_ptr: *mut i32,
) -> i32 {
    if nodes_ptr.is_null() || targets_ptr.is_null() || out_ids_ptr.is_null()
        || node_count == 0 || root_idx >= node_count || count == 0
    {
        return -1;
    }
    let nodes = unsafe { std::slice::from_raw_parts(nodes_ptr, node_count) };
    let targets = unsafe { std::slice::from_raw_parts(targets_ptr, count * 6) };
    let out_ids = unsafe { std::slice::from_raw_parts_mut(out_ids_ptr, count) };

    let mut last_leaf_idx = -1i32;
    let mut prev_q = [0i64; 6];
    let mut has_prev = false;
    let mut prev_biome = 0i32;

    for i in 0..count {
        let base = i * 6;
        let q = unsafe {
            [
                *targets.get_unchecked(base),
                *targets.get_unchecked(base + 1),
                *targets.get_unchecked(base + 2),
                *targets.get_unchecked(base + 3),
                *targets.get_unchecked(base + 4),
                *targets.get_unchecked(base + 5),
            ]
        };
        if has_prev && q == prev_q {
            unsafe { *out_ids.get_unchecked_mut(i) = prev_biome; }
            continue;
        }
        let (leaf_idx, _dist) = rtree_search_one_7d(nodes, root_idx, &q, last_leaf_idx);
        let biome_id = if leaf_idx >= 0 && (leaf_idx as usize) < node_count {
            unsafe { nodes.get_unchecked(leaf_idx as usize).first_child }
        } else {
            -1
        };
        last_leaf_idx = leaf_idx;
        prev_q = q;
        prev_biome = biome_id;
        has_prev = true;
        unsafe { *out_ids.get_unchecked_mut(i) = biome_id; }
    }
    0
}

/// Exact Vanilla 26.3 `BlockPos.asLong` unpacking for aquifer cell centers.
#[inline(always)]
fn unpack_block_pos(packed: i64) -> (i32, i32, i32) {
    // Minecraft 1.14+..26.3 BlockPos layout: X (26 bits @ 38), Z (26 bits @ 12), Y (12 bits @ 0)
    let x = (packed >> 38) as i32;
    let y = ((packed << 52) >> 52) as i32;
    let z = ((packed << 26) >> 38) as i32;
    (x, y, z)
}

/// Output record for one block's 4 nearest aquifer cells (exact Vanilla 26.3 `computeSubstance`).
/// 32 bytes, 4-byte aligned (`#[repr(C)]`).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AquiferNearest4 {
    pub idx1: i32,
    pub idx2: i32,
    pub idx3: i32,
    pub idx4: i32,
    pub dist1: i32,
    pub dist2: i32,
    pub dist3: i32,
    pub dist4: i32,
}

/// Exact Vanilla 26.3 `Aquifer$NoiseBasedAquifer` 2x3x2 (12-cell) nearest-4 search batch kernel.
/// - `loc_cache_ptr`: `aquiferLocationCache` (`i64` packed `BlockPos` array, length `loc_len`).
///   Uncomputed entries (`i64::MAX`) are skipped (caller populates or falls back for that cell).
/// - `block_xyz_ptr`: contiguous `[count][3]` array of `(blockX, blockY, blockZ)` `i32` coordinates.
/// - Writes exact `(idx1..idx4, dist1..dist4)` to `out_ptr[0..count]` using Vanilla's strict `<` tie-breaking.
/// - Returns `0` on success, `-1` on invalid arguments.
#[unsafe(no_mangle)]
pub extern "C" fn bukkitrust_aquifer_find_nearest4_batch(
    loc_cache_ptr: *const i64,
    loc_len: usize,
    min_grid_x: i32,
    min_grid_y: i32,
    min_grid_z: i32,
    grid_size_x: i32,
    grid_size_z: i32,
    block_xyz_ptr: *const i32,
    count: usize,
    out_ptr: *mut AquiferNearest4,
) -> i32 {
    if loc_cache_ptr.is_null() || block_xyz_ptr.is_null() || out_ptr.is_null()
        || loc_len == 0 || grid_size_x <= 0 || grid_size_z <= 0 || count == 0
    {
        return -1;
    }
    let loc_cache = unsafe { std::slice::from_raw_parts(loc_cache_ptr, loc_len) };
    let coords = unsafe { std::slice::from_raw_parts(block_xyz_ptr, count * 3) };
    let out = unsafe { std::slice::from_raw_parts_mut(out_ptr, count) };

    for i in 0..count {
        let base = i * 3;
        let bx = unsafe { *coords.get_unchecked(base) };
        let by = unsafe { *coords.get_unchecked(base + 1) };
        let bz = unsafe { *coords.get_unchecked(base + 2) };

        // Exact Vanilla 26.3 grid coordinates:
        // SAMPLE_OFFSET_X = -5, SAMPLE_OFFSET_Y = 1, SAMPLE_OFFSET_Z = -5
        // X_SPACING = 16 (>>4), Y_SPACING = 12, Z_SPACING = 16 (>>4)
        let gx0 = (bx - 5) >> 4;
        let gy0 = floor_div_i32(by + 1, 12);
        let gz0 = (bz - 5) >> 4;

        let mut d1 = i32::MAX;
        let mut d2 = i32::MAX;
        let mut d3 = i32::MAX;
        let mut d4 = i32::MAX;
        let mut i1 = -1i32;
        let mut i2 = -1i32;
        let mut i3 = -1i32;
        let mut i4 = -1i32;

        // Exact Vanilla loop order: dx in 0..=1, dy in -1..=1, dz in 0..=1 (12 cells)
        for dx in 0..=1 {
            let gx = gx0 + dx - min_grid_x;
            for dy in -1..=1 {
                let gy = gy0 + dy - min_grid_y;
                let row_base = (gy * grid_size_z) as i64;
                for dz in 0..=1 {
                    let gz = gz0 + dz - min_grid_z;
                    let idx_i = ((row_base + gz as i64) * grid_size_x as i64 + gx as i64) as usize;
                    if idx_i >= loc_len {
                        continue;
                    }
                    let packed = unsafe { *loc_cache.get_unchecked(idx_i) };
                    if packed == i64::MAX {
                        continue;
                    }
                    let (cx, cy, cz) = unpack_block_pos(packed);
                    let ox = cx - bx;
                    let oy = cy - by;
                    let oz = cz - bz;
                    let dist = ox.wrapping_mul(ox)
                        .wrapping_add(oy.wrapping_mul(oy))
                        .wrapping_add(oz.wrapping_mul(oz));

                    if d1 >= dist {
                        i4 = i3; d4 = d3;
                        i3 = i2; d3 = d2;
                        i2 = i1; d2 = d1;
                        i1 = idx_i as i32; d1 = dist;
                    } else if d2 >= dist {
                        i4 = i3; d4 = d3;
                        i3 = i2; d3 = d2;
                        i2 = idx_i as i32; d2 = dist;
                    } else if d3 >= dist {
                        i4 = i3; d4 = d3;
                        i3 = idx_i as i32; d3 = dist;
                    } else if d4 >= dist {
                        i4 = idx_i as i32; d4 = dist;
                    }
                }
            }
        }

        unsafe {
            *out.get_unchecked_mut(i) = AquiferNearest4 {
                idx1: i1, idx2: i2, idx3: i3, idx4: i4,
                dist1: d1, dist2: d2, dist3: d3, dist4: d4,
            };
        }
    }
    0
}

/// Exact Vanilla 26.3 `Aquifer$NoiseBasedAquifer#calculatePressure` batch kernel (0 ULP f64).
/// Inputs per item `i`:
/// - `by_ptr[i]`: block Y coordinate
/// - `level1_ptr[i]`, `level2_ptr[i]`: `FluidStatus.fluidLevel` of the two aquifer cells
/// - `barrier_ptr[i]`: pre-sampled `barrierNoise.sampleValue(x, y, z)` (ignored if `pressure` outside `[-2, 2]`)
/// - `lava_water_ptr[i]`: `1` if one state is LAVA and the other is WATER, else `0`
/// Writes exact `calculatePressure` result into `out_pressure_ptr[i]`.
#[unsafe(no_mangle)]
pub extern "C" fn bukkitrust_aquifer_eval_pressure_batch(
    by_ptr: *const i32,
    level1_ptr: *const i32,
    level2_ptr: *const i32,
    barrier_ptr: *const f64,
    lava_water_ptr: *const u8,
    count: usize,
    out_pressure_ptr: *mut f64,
) -> i32 {
    if by_ptr.is_null() || level1_ptr.is_null() || level2_ptr.is_null()
        || barrier_ptr.is_null() || lava_water_ptr.is_null()
        || out_pressure_ptr.is_null() || count == 0
    {
        return -1;
    }
    let bys = unsafe { std::slice::from_raw_parts(by_ptr, count) };
    let l1s = unsafe { std::slice::from_raw_parts(level1_ptr, count) };
    let l2s = unsafe { std::slice::from_raw_parts(level2_ptr, count) };
    let barriers = unsafe { std::slice::from_raw_parts(barrier_ptr, count) };
    let lws = unsafe { std::slice::from_raw_parts(lava_water_ptr, count) };
    let out = unsafe { std::slice::from_raw_parts_mut(out_pressure_ptr, count) };

    for i in 0..count {
        let lw = unsafe { *lws.get_unchecked(i) };
        if lw != 0 {
            unsafe { *out.get_unchecked_mut(i) = 2.0; }
            continue;
        }
        let l1 = unsafe { *l1s.get_unchecked(i) };
        let l2 = unsafe { *l2s.get_unchecked(i) };
        let level_diff = (l1 - l2).abs();
        if level_diff == 0 {
            unsafe { *out.get_unchecked_mut(i) = 0.0; }
            continue;
        }
        let by = unsafe { *bys.get_unchecked(i) };
        let mid = 0.5 * (l1 + l2) as f64;
        let d = (by as f64 + 0.5) - mid;
        let half_diff = level_diff as f64 / 2.0;
        let o = half_diff - d.abs();
        let pressure = if d > 0.0 {
            if o > 0.0 { o / 1.5 } else { o / 2.5 }
        } else {
            let p = 3.0 + o;
            if p > 0.0 { p / 3.0 } else { p / 10.0 }
        };
        let final_p = if pressure < -2.0 || pressure > 2.0 {
            pressure
        } else {
            pressure + unsafe { *barriers.get_unchecked(i) }
        };
        unsafe { *out.get_unchecked_mut(i) = 2.0 * final_p; }
    }
    0
}
