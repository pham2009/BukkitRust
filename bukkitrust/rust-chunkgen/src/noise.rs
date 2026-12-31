//! Ultra-fast ImprovedNoise (Perlin) v0.8.0:
//! - Compact `p: [u8; 256]` (half the L1 cache footprint of p[512] across ~150 octaves)
//! - Flat L1-hot `GRADIENT: [[f32; 4]; 16]` table (256 bytes total, single load per corner)
//! - `f32` inner math + `HALF_ROUND_OFF` fast wrap
//! - Pre-compacted non-zero octaves (`ActiveOctave`)
//! - Dedicated `add_column_y` / `get_value_2d_f32` fast paths that hoist X/Z floor, wrap,
//!   smoothstep, and permutation lookups out of the Y loop (49x fewer X/Z ops per column)

use crate::random::{PositionalRandom, Xoroshiro128PlusPlus};

const ROUND_OFF: f64 = 33_554_432.0; // 2^25
const HALF_ROUND_OFF: f64 = f64::from_bits(0x416F_FFFF_FFFF_FFFF);

#[repr(align(16))]
struct AlignedGrads([[f32; 4]; 16]);

static GRADIENT: AlignedGrads = AlignedGrads([
    [1.0, 1.0, 0.0, 0.0],
    [-1.0, 1.0, 0.0, 0.0],
    [1.0, -1.0, 0.0, 0.0],
    [-1.0, -1.0, 0.0, 0.0],
    [1.0, 0.0, 1.0, 0.0],
    [-1.0, 0.0, 1.0, 0.0],
    [1.0, 0.0, -1.0, 0.0],
    [-1.0, 0.0, -1.0, 0.0],
    [0.0, 1.0, 1.0, 0.0],
    [0.0, -1.0, 1.0, 0.0],
    [0.0, 1.0, -1.0, 0.0],
    [0.0, -1.0, -1.0, 0.0],
    [1.0, 1.0, 0.0, 0.0],
    [0.0, -1.0, 1.0, 0.0],
    [-1.0, 1.0, 0.0, 0.0],
    [0.0, -1.0, -1.0, 0.0],
]);

#[inline(always)]
fn smoothstep_f32(t: f32) -> f32 {
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

#[inline(always)]
fn grad_dot_f32(hash: u8, x: f32, y: f32, z: f32) -> f32 {
    let g = &GRADIENT.0[(hash & 15) as usize];
    g[0] * x + g[1] * y + g[2] * z
}

#[inline(always)]
fn lerp_f32(t: f32, a: f32, b: f32) -> f32 {
    a + t * (b - a)
}

#[inline(always)]
pub fn wrap(val: f64) -> f64 {
    val - (val * (1.0 / ROUND_OFF) + 0.5).floor() * ROUND_OFF
}

#[inline(always)]
pub fn wrap_fast(val: f64) -> f64 {
    if val.abs() < HALF_ROUND_OFF {
        val
    } else {
        wrap(val)
    }
}

#[derive(Clone, Debug)]
pub struct ImprovedNoise {
    p: [u8; 256],
    pub xo: f64,
    pub yo: f64,
    pub zo: f64,
}

impl ImprovedNoise {
    pub fn new(rng: &mut Xoroshiro128PlusPlus) -> Self {
        let xo = rng.next_f64() * 256.0;
        let yo = rng.next_f64() * 256.0;
        let zo = rng.next_f64() * 256.0;
        let mut p = [0u8; 256];
        for i in 0..256 {
            p[i] = i as u8;
        }
        for i in 0..256 {
            let j = i + rng.next_i32_bound((256 - i) as u32) as usize;
            p.swap(i, j);
        }
        Self { p, xo, yo, zo }
    }

    #[inline(always)]
    pub fn noise(&self, x: f64, y: f64, z: f64) -> f32 {
        let d0 = x + self.xo;
        let d1 = y + self.yo;
        let d2 = z + self.zo;
        let fx = d0.floor();
        let fy = d1.floor();
        let fz = d2.floor();
        let ix = fx as i32;
        let iy = fy as i32;
        let iz = fz as i32;
        let dx = (d0 - fx) as f32;
        let dy = (d1 - fy) as f32;
        let dz = (d2 - fz) as f32;

        let u = smoothstep_f32(dx);
        let v = smoothstep_f32(dy);
        let w = smoothstep_f32(dz);

        let a = self.p[(ix & 255) as usize] as i32 + iy;
        let b = self.p[((ix + 1) & 255) as usize] as i32 + iy;
        let aa = self.p[(a & 255) as usize] as i32 + iz;
        let ab = self.p[((a + 1) & 255) as usize] as i32 + iz;
        let ba = self.p[(b & 255) as usize] as i32 + iz;
        let bb = self.p[((b + 1) & 255) as usize] as i32 + iz;

        let n000 = grad_dot_f32(self.p[(aa & 255) as usize], dx, dy, dz);
        let n100 = grad_dot_f32(self.p[(ba & 255) as usize], dx - 1.0, dy, dz);
        let n010 = grad_dot_f32(self.p[(ab & 255) as usize], dx, dy - 1.0, dz);
        let n110 = grad_dot_f32(self.p[(bb & 255) as usize], dx - 1.0, dy - 1.0, dz);
        let n001 = grad_dot_f32(self.p[((aa + 1) & 255) as usize], dx, dy, dz - 1.0);
        let n101 = grad_dot_f32(self.p[((ba + 1) & 255) as usize], dx - 1.0, dy, dz - 1.0);
        let n011 = grad_dot_f32(self.p[((ab + 1) & 255) as usize], dx, dy - 1.0, dz - 1.0);
        let n111 = grad_dot_f32(self.p[((bb + 1) & 255) as usize], dx - 1.0, dy - 1.0, dz - 1.0);

        let x00 = lerp_f32(u, n000, n100);
        let x10 = lerp_f32(u, n010, n110);
        let x01 = lerp_f32(u, n001, n101);
        let x11 = lerp_f32(u, n011, n111);
        let y0 = lerp_f32(v, x00, x10);
        let y1 = lerp_f32(v, x01, x11);
        lerp_f32(w, y0, y1)
    }

    /// Accumulate a full Y column for fixed `(x, z)` — hoists X/Z wrap, floor, smoothstep,
    /// and first-level permutation lookups out of the Y loop!
    /// Evaluate 1 octave across ALL `n_cols` columns x `ny` Y levels in a single L1-pinned pass.
    /// `out` is row-major by Y: `out[cy * n_cols + col]`.
    #[inline(always)]
    pub fn add_grid_xz_y(
        &self,
        xs: &[f64],
        zs: &[f64],
        y_start: f64,
        y_step: f64,
        ny: usize,
        weight: f32,
        out: &mut [f32],
    ) {
        let n_cols = xs.len();
        debug_assert!(n_cols <= 25 && zs.len() == n_cols);
        let mut px0 = [0i32; 25];
        let mut px1 = [0i32; 25];
        let mut iz = [0i32; 25];
        let mut dx = [0f32; 25];
        let mut dx1 = [0f32; 25];
        let mut dz = [0f32; 25];
        let mut dz1 = [0f32; 25];
        let mut u = [0f32; 25];
        let mut w = [0f32; 25];

        let p = &self.p;
        for c in 0..n_cols {
            let d0 = xs[c] + self.xo;
            let d2 = zs[c] + self.zo;
            let fx = d0.floor();
            let fz = d2.floor();
            let ix = fx as i32;
            iz[c] = fz as i32;
            let cdx = (d0 - fx) as f32;
            let cdz = (d2 - fz) as f32;
            dx[c] = cdx;
            dx1[c] = cdx - 1.0;
            dz[c] = cdz;
            dz1[c] = cdz - 1.0;
            u[c] = smoothstep_f32(cdx);
            w[c] = smoothstep_f32(cdz);
            px0[c] = p[(ix & 255) as usize] as i32;
            px1[c] = p[((ix + 1) & 255) as usize] as i32;
        }

        let mut d1 = y_start + self.yo;
        for cy in 0..ny {
            let fy = d1.floor();
            let iy = fy as i32;
            let dy = (d1 - fy) as f32;
            let dy1 = dy - 1.0;
            let v = smoothstep_f32(dy);
            let row = &mut out[cy * n_cols..(cy + 1) * n_cols];

            for c in 0..n_cols {
                let a = px0[c] + iy;
                let b = px1[c] + iy;
                let ciz = iz[c];
                let aa = p[(a & 255) as usize] as i32 + ciz;
                let ab = p[((a + 1) & 255) as usize] as i32 + ciz;
                let ba = p[(b & 255) as usize] as i32 + ciz;
                let bb = p[((b + 1) & 255) as usize] as i32 + ciz;

                let cdx = dx[c];
                let cdx1 = dx1[c];
                let cdz = dz[c];
                let cdz1 = dz1[c];
                let cu = u[c];
                let cw = w[c];

                let n000 = grad_dot_f32(p[(aa & 255) as usize], cdx, dy, cdz);
                let n100 = grad_dot_f32(p[(ba & 255) as usize], cdx1, dy, cdz);
                let n010 = grad_dot_f32(p[(ab & 255) as usize], cdx, dy1, cdz);
                let n110 = grad_dot_f32(p[(bb & 255) as usize], cdx1, dy1, cdz);
                let n001 = grad_dot_f32(p[((aa + 1) & 255) as usize], cdx, dy, cdz1);
                let n101 = grad_dot_f32(p[((ba + 1) & 255) as usize], cdx1, dy, cdz1);
                let n011 = grad_dot_f32(p[((ab + 1) & 255) as usize], cdx, dy1, cdz1);
                let n111 = grad_dot_f32(p[((bb + 1) & 255) as usize], cdx1, dy1, cdz1);

                let x00 = lerp_f32(cu, n000, n100);
                let x10 = lerp_f32(cu, n010, n110);
                let x01 = lerp_f32(cu, n001, n101);
                let x11 = lerp_f32(cu, n011, n111);
                let y0 = lerp_f32(v, x00, x10);
                let y1 = lerp_f32(v, x01, x11);
                row[c] += weight * lerp_f32(cw, y0, y1);
            }
            d1 += y_step;
        }
    }

    #[inline(always)]
    pub fn add_column_y(&self, x: f64, z: f64, y_start: f64, y_step: f64, weight: f32, out: &mut [f32]) {
        let d0 = x + self.xo;
        let d2 = z + self.zo;
        let fx = d0.floor();
        let fz = d2.floor();
        let ix = fx as i32;
        let iz = fz as i32;
        let dx = (d0 - fx) as f32;
        let dz = (d2 - fz) as f32;
        let dx1 = dx - 1.0;
        let dz1 = dz - 1.0;
        let u = smoothstep_f32(dx);
        let w = smoothstep_f32(dz);

        let px0 = self.p[(ix & 255) as usize] as i32;
        let px1 = self.p[((ix + 1) & 255) as usize] as i32;

        let mut d1 = y_start + self.yo;
        for slot in out.iter_mut() {
            let fy = d1.floor();
            let iy = fy as i32;
            let dy = (d1 - fy) as f32;
            let dy1 = dy - 1.0;
            let v = smoothstep_f32(dy);

            let a = px0 + iy;
            let b = px1 + iy;
            let aa = self.p[(a & 255) as usize] as i32 + iz;
            let ab = self.p[((a + 1) & 255) as usize] as i32 + iz;
            let ba = self.p[(b & 255) as usize] as i32 + iz;
            let bb = self.p[((b + 1) & 255) as usize] as i32 + iz;

            let n000 = grad_dot_f32(self.p[(aa & 255) as usize], dx, dy, dz);
            let n100 = grad_dot_f32(self.p[(ba & 255) as usize], dx1, dy, dz);
            let n010 = grad_dot_f32(self.p[(ab & 255) as usize], dx, dy1, dz);
            let n110 = grad_dot_f32(self.p[(bb & 255) as usize], dx1, dy1, dz);
            let n001 = grad_dot_f32(self.p[((aa + 1) & 255) as usize], dx, dy, dz1);
            let n101 = grad_dot_f32(self.p[((ba + 1) & 255) as usize], dx1, dy, dz1);
            let n011 = grad_dot_f32(self.p[((ab + 1) & 255) as usize], dx, dy1, dz1);
            let n111 = grad_dot_f32(self.p[((bb + 1) & 255) as usize], dx1, dy1, dz1);

            let x00 = lerp_f32(u, n000, n100);
            let x10 = lerp_f32(u, n010, n110);
            let x01 = lerp_f32(u, n001, n101);
            let x11 = lerp_f32(u, n011, n111);
            let y0 = lerp_f32(v, x00, x10);
            let y1 = lerp_f32(v, x01, x11);
            *slot += weight * lerp_f32(w, y0, y1);

            d1 += y_step;
        }
    }
}

#[derive(Clone, Debug)]
struct ActiveOctave {
    noise: ImprovedNoise,
    freq: f64,
    weight: f32,
}

#[derive(Clone, Debug)]
pub struct PerlinNoise {
    active_octaves: Vec<ActiveOctave>,
}

impl PerlinNoise {
    pub fn create_modern(rng: &mut Xoroshiro128PlusPlus, first_octave: i32, amplitudes: &[f64]) -> Self {
        let count = amplitudes.len();
        let factory = rng.fork_positional();
        let lowest_freq_input_factor = 2.0_f64.powi(first_octave);
        let lowest_freq_value_factor =
            2.0_f64.powi((count - 1) as i32) / (2.0_f64.powi(count as i32) - 1.0);

        let mut active_octaves = Vec::with_capacity(count);
        let mut freq = lowest_freq_input_factor;
        let mut amp_factor = lowest_freq_value_factor;
        for (i, &amp) in amplitudes.iter().enumerate() {
            if amp != 0.0 {
                let oct_idx = first_octave + i as i32;
                let mut oct_rng = factory.from_hash_of(&format!("octave_{oct_idx}"));
                active_octaves.push(ActiveOctave {
                    noise: ImprovedNoise::new(&mut oct_rng),
                    freq,
                    weight: (amp * amp_factor) as f32,
                });
            }
            freq *= 2.0;
            amp_factor *= 0.5;
        }
        Self { active_octaves }
    }

    #[inline(always)]
    pub fn get_value(&self, x: f64, y: f64, z: f64) -> f32 {
        let mut sum = 0.0f32;
        for oct in &self.active_octaves {
            let f = oct.freq;
            sum += oct.weight * oct.noise.noise(wrap_fast(x * f), wrap_fast(y * f), wrap_fast(z * f));
        }
        sum
    }

    #[inline(always)]
    pub fn add_grid(
        &self,
        xs: &[f64],
        zs: &[f64],
        y_start: f64,
        y_step: f64,
        ny: usize,
        scale: f32,
        out: &mut [f32],
    ) {
        let n_cols = xs.len();
        let mut wxs = [0.0f64; 25];
        let mut wzs = [0.0f64; 25];
        for oct in &self.active_octaves {
            let f = oct.freq;
            for c in 0..n_cols {
                wxs[c] = wrap_fast(xs[c] * f);
                wzs[c] = wrap_fast(zs[c] * f);
            }
            let wy = wrap_fast(y_start * f);
            oct.noise.add_grid_xz_y(
                &wxs[..n_cols],
                &wzs[..n_cols],
                wy,
                y_step * f,
                ny,
                oct.weight * scale,
                out,
            );
        }
    }

    #[inline(always)]
    pub fn add_column_y(&self, x: f64, z: f64, y_start: f64, y_step: f64, scale: f32, out: &mut [f32]) {
        for oct in &self.active_octaves {
            let f = oct.freq;
            let wx = wrap_fast(x * f);
            let wz = wrap_fast(z * f);
            let wy = wrap_fast(y_start * f);
            oct.noise.add_column_y(wx, wz, wy, y_step * f, oct.weight * scale, out);
        }
    }
}

#[derive(Clone, Debug)]
pub struct NormalNoise {
    first: PerlinNoise,
    second: PerlinNoise,
    value_factor: f32,
}

impl NormalNoise {
    const INPUT_FACTOR: f64 = 1.018_126_888_217_522_7;

    pub fn create(factory: &PositionalRandom, name: &str, first_octave: i32, amplitudes: &[f64]) -> Self {
        let mut rng = factory.from_hash_of(name);
        let first = PerlinNoise::create_modern(&mut rng, first_octave, amplitudes);
        let second = PerlinNoise::create_modern(&mut rng, first_octave, amplitudes);
        let mut min_nz = usize::MAX;
        let mut max_nz = 0usize;
        for (i, &a) in amplitudes.iter().enumerate() {
            if a != 0.0 {
                min_nz = min_nz.min(i);
                max_nz = max_nz.max(i);
            }
        }
        let span = if min_nz <= max_nz {
            (max_nz - min_nz) as f64
        } else {
            0.0
        };
        let expected_dev = 0.1 * (1.0 + 1.0 / (span + 1.0));
        let value_factor = ((1.0 / 6.0) / expected_dev) as f32;
        Self {
            first,
            second,
            value_factor,
        }
    }

    /// Exact Minecraft 26.3 `NormalNoise` constructor verified against `mojang_26.3.jar`:
    /// uses `base_octave`, `base_amplitude`, `octave_count`, `amplitude_modifiers`,
    /// `DEVIATION_SCALE = 0.2702247831245211`, and `norm = (sum_abs / 3.0) / (dev * sqrt(2))`.
    pub fn create_26_3(
        factory: &PositionalRandom,
        name: &str,
        base_octave: i32,
        base_amplitude: f64,
        octave_count: usize,
        amplitude_modifiers: &[f64],
    ) -> Self {
        let mut rng = factory.from_hash_of(name);
        let count = octave_count.max(1);
        let first = PerlinNoise::create_modern(&mut rng, base_octave, amplitude_modifiers);
        let second = PerlinNoise::create_modern(&mut rng, base_octave, amplitude_modifiers);

        let mut amp_factor = base_amplitude
            * (0.5_f64.powi(-((count - 1) as i32)) / (0.5_f64.powi(-(count as i32)) - 1.0));
        let mut sum_abs = 0.0_f64;
        let mut dev_sq = 0.0_f64;
        for i in 0..count {
            let m = if amplitude_modifiers.is_empty() {
                1.0
            } else {
                amplitude_modifiers.get(i).copied().unwrap_or(1.0)
            };
            if m != 0.0 {
                let a = (amp_factor * m).abs();
                sum_abs += a;
                let d = 0.270_224_783_124_521_1 * a;
                dev_sq += d * d;
            }
            amp_factor *= 0.5;
        }
        let dev = dev_sq.sqrt();
        let value_factor = if dev == 0.0 {
            0.0
        } else {
            ((sum_abs * (1.0 / 3.0)) / (dev * std::f64::consts::SQRT_2)) as f32
        };
        Self {
            first,
            second,
            value_factor,
        }
    }

    #[inline(always)]
    pub fn get_value_f32(&self, x: f64, y: f64, z: f64) -> f32 {
        let sx = x * Self::INPUT_FACTOR;
        let sy = y * Self::INPUT_FACTOR;
        let sz = z * Self::INPUT_FACTOR;
        (self.first.get_value(x, y, z) + self.second.get_value(sx, sy, sz)) * self.value_factor
    }

    /// Fill `out[cy * n_cols + col]` for an entire chunk column grid (up to 25 columns x ny Y levels).
    #[inline(always)]
    pub fn fill_grid(
        &self,
        xs: &[f64],
        zs: &[f64],
        y_start: f64,
        y_step: f64,
        ny: usize,
        out: &mut [f32],
    ) {
        out.fill(0.0);
        let n_cols = xs.len();
        let mut sxs = [0.0f64; 25];
        let mut szs = [0.0f64; 25];
        for c in 0..n_cols {
            sxs[c] = xs[c] * Self::INPUT_FACTOR;
            szs[c] = zs[c] * Self::INPUT_FACTOR;
        }
        let sy = y_start * Self::INPUT_FACTOR;
        let sstep = y_step * Self::INPUT_FACTOR;
        self.first.add_grid(xs, zs, y_start, y_step, ny, self.value_factor, out);
        self.second.add_grid(&sxs[..n_cols], &szs[..n_cols], sy, sstep, ny, self.value_factor, out);
    }

    #[inline(always)]
    pub fn fill_column_y(&self, x: f64, z: f64, y_start: f64, y_step: f64, out: &mut [f32]) {
        out.fill(0.0);
        let sx = x * Self::INPUT_FACTOR;
        let sz = z * Self::INPUT_FACTOR;
        let sy = y_start * Self::INPUT_FACTOR;
        let sstep = y_step * Self::INPUT_FACTOR;
        self.first.add_column_y(x, z, y_start, y_step, self.value_factor, out);
        self.second.add_column_y(sx, sz, sy, sstep, self.value_factor, out);
    }

    #[inline(always)]
    pub fn get_value(&self, x: f64, y: f64, z: f64) -> f64 {
        self.get_value_f32(x, y, z) as f64
    }
}


/// Exact Minecraft 26.3 `SmearedPerlinNoise` + `BlendedNoise` (`minecraft:old_blended_noise`)
/// verified directly against `mojang_26.3.jar` bytecode:
///   - `NOISE_SEED` = `minecraft:terrain`
///   - `min_limit`: `create_fbm(rng, -15, smear_y, 0.9999847412109375)` (16 sequential `SmearedPerlinNoise`)
///   - `max_limit`: `create_fbm(rng, -15, smear_y, 0.9999847412109375)` (16 sequential `SmearedPerlinNoise`)
///   - `main_noise`: `create_fbm(rng, -7, smear_y / y_factor, 12.75)` (8 sequential `SmearedPerlinNoise`)
///   - `t = clamp(main + 0.5, 0.0, 1.0)`
///   - `result = lerp(t, min_limit, max_limit)`
#[derive(Clone, Debug)]
struct SmearedOctave {
    noise: ImprovedNoise,
    freq: f64,
    weight: f32,
    fudge_y_scale: f64,
}

impl ImprovedNoise {
    /// Exact Minecraft 26.3 `SmearedPerlinNoise.get(x, y, z)`.
    #[inline(always)]
    pub fn noise_smeared(&self, x: f64, y: f64, z: f64, fudge_y_scale: f64) -> f32 {
        let wx = wrap_fast(x) + self.xo;
        let wy = wrap_fast(y) + self.yo;
        let wz = wrap_fast(z) + self.zo;
        let fx = wx.floor();
        let fy = wy.floor();
        let fz = wz.floor();
        let ix = fx as i32;
        let iy = fy as i32;
        let iz = fz as i32;
        let dx = (wx - fx) as f32;
        let dy_raw = wy - fy;
        let dz = (wz - fz) as f32;

        let fudge_input = if y >= 0.0 && y < dy_raw { y } else { dy_raw };
        let fudge = (fudge_input / fudge_y_scale + 1.000_000_011_686_097_4e-7).floor() * fudge_y_scale;
        let dy_fudged = (dy_raw - fudge) as f32;

        let u = smoothstep_f32(dx);
        let v = smoothstep_f32(dy_raw as f32);
        let w = smoothstep_f32(dz);

        let a = self.p[(ix & 255) as usize] as i32 + iy;
        let b = self.p[((ix + 1) & 255) as usize] as i32 + iy;
        let aa = self.p[(a & 255) as usize] as i32 + iz;
        let ab = self.p[((a + 1) & 255) as usize] as i32 + iz;
        let ba = self.p[(b & 255) as usize] as i32 + iz;
        let bb = self.p[((b + 1) & 255) as usize] as i32 + iz;

        let n000 = grad_dot_f32(self.p[(aa & 255) as usize], dx, dy_fudged, dz);
        let n100 = grad_dot_f32(self.p[(ba & 255) as usize], dx - 1.0, dy_fudged, dz);
        let n010 = grad_dot_f32(self.p[(ab & 255) as usize], dx, dy_fudged - 1.0, dz);
        let n110 = grad_dot_f32(self.p[(bb & 255) as usize], dx - 1.0, dy_fudged - 1.0, dz);
        let n001 = grad_dot_f32(self.p[((aa + 1) & 255) as usize], dx, dy_fudged, dz - 1.0);
        let n101 = grad_dot_f32(self.p[((ba + 1) & 255) as usize], dx - 1.0, dy_fudged, dz - 1.0);
        let n011 = grad_dot_f32(self.p[((ab + 1) & 255) as usize], dx, dy_fudged - 1.0, dz - 1.0);
        let n111 = grad_dot_f32(self.p[((bb + 1) & 255) as usize], dx - 1.0, dy_fudged - 1.0, dz - 1.0);

        let x00 = lerp_f32(u, n000, n100);
        let x10 = lerp_f32(u, n010, n110);
        let x01 = lerp_f32(u, n001, n101);
        let x11 = lerp_f32(u, n011, n111);
        let y0 = lerp_f32(v, x00, x10);
        let y1 = lerp_f32(v, x01, x11);
        lerp_f32(w, y0, y1)
    }

    /// Batched smeared octave across `n_cols <= 25` columns x `ny` Y levels,
    /// using Vanilla 26.3's `last_iy` corner-dot caching + X/Z hoisting!
    #[inline(always)]
    pub fn add_grid_smeared_xz_y(
        &self,
        xs: &[f64],
        zs: &[f64],
        y_start: f64,
        y_step: f64,
        ny: usize,
        fudge_y_scale: f64,
        weight: f32,
        out: &mut [f32],
    ) {
        let n_cols = xs.len();
        let inv_fudge = 1.0 / fudge_y_scale;
        let p = &self.p;
        for c in 0..n_cols {
            let wx = wrap_fast(xs[c]) + self.xo;
            let wz = wrap_fast(zs[c]) + self.zo;
            let fx = wx.floor();
            let fz = wz.floor();
            let ix = fx as i32;
            let iz = fz as i32;
            let dx = (wx - fx) as f32;
            let dz = (wz - fz) as f32;
            let dx1 = dx - 1.0;
            let dz1 = dz - 1.0;
            let u = smoothstep_f32(dx);
            let w = smoothstep_f32(dz);
            let px0 = p[(ix & 255) as usize] as i32;
            let px1 = p[((ix + 1) & 255) as usize] as i32;

            let mut last_iy = i32::MIN;
            let mut xz000 = 0.0f32; let mut gy000 = 0.0f32;
            let mut xz100 = 0.0f32; let mut gy100 = 0.0f32;
            let mut xz010 = 0.0f32; let mut gy010 = 0.0f32;
            let mut xz110 = 0.0f32; let mut gy110 = 0.0f32;
            let mut xz001 = 0.0f32; let mut gy001 = 0.0f32;
            let mut xz101 = 0.0f32; let mut gy101 = 0.0f32;
            let mut xz011 = 0.0f32; let mut gy011 = 0.0f32;
            let mut xz111 = 0.0f32; let mut gy111 = 0.0f32;

            for cy in 0..ny {
                let ys = y_start + (cy as f64) * y_step;
                let wy = wrap_fast(ys) + self.yo;
                let fy = wy.floor();
                let iy = fy as i32;
                let dy_raw = wy - fy;
                let v = smoothstep_f32(dy_raw as f32);

                if iy != last_iy {
                    let a = px0 + iy;
                    let b = px1 + iy;
                    let aa = p[(a & 255) as usize] as i32 + iz;
                    let ab = p[((a + 1) & 255) as usize] as i32 + iz;
                    let ba = p[(b & 255) as usize] as i32 + iz;
                    let bb = p[((b + 1) & 255) as usize] as i32 + iz;

                    let g = &GRADIENT.0[(p[(aa & 255) as usize] & 15) as usize];
                    xz000 = g[0] * dx + g[2] * dz; gy000 = g[1];
                    let g = &GRADIENT.0[(p[(ba & 255) as usize] & 15) as usize];
                    xz100 = g[0] * dx1 + g[2] * dz; gy100 = g[1];
                    let g = &GRADIENT.0[(p[(ab & 255) as usize] & 15) as usize];
                    xz010 = g[0] * dx + g[2] * dz; gy010 = g[1];
                    let g = &GRADIENT.0[(p[(bb & 255) as usize] & 15) as usize];
                    xz110 = g[0] * dx1 + g[2] * dz; gy110 = g[1];
                    let g = &GRADIENT.0[(p[((aa + 1) & 255) as usize] & 15) as usize];
                    xz001 = g[0] * dx + g[2] * dz1; gy001 = g[1];
                    let g = &GRADIENT.0[(p[((ba + 1) & 255) as usize] & 15) as usize];
                    xz101 = g[0] * dx1 + g[2] * dz1; gy101 = g[1];
                    let g = &GRADIENT.0[(p[((ab + 1) & 255) as usize] & 15) as usize];
                    xz011 = g[0] * dx + g[2] * dz1; gy011 = g[1];
                    let g = &GRADIENT.0[(p[((bb + 1) & 255) as usize] & 15) as usize];
                    xz111 = g[0] * dx1 + g[2] * dz1; gy111 = g[1];
                    last_iy = iy;
                }

                let fudge_input = if ys >= 0.0 && ys < dy_raw { ys } else { dy_raw };
                let fudge = (fudge_input * inv_fudge + 1.000_000_011_686_097_4e-7).floor() * fudge_y_scale;
                let dy_f = (dy_raw - fudge) as f32;
                let dy_f1 = dy_f - 1.0;

                let n000 = xz000 + gy000 * dy_f;
                let n100 = xz100 + gy100 * dy_f;
                let n010 = xz010 + gy010 * dy_f1;
                let n110 = xz110 + gy110 * dy_f1;
                let n001 = xz001 + gy001 * dy_f;
                let n101 = xz101 + gy101 * dy_f;
                let n011 = xz011 + gy011 * dy_f1;
                let n111 = xz111 + gy111 * dy_f1;

                let x00 = lerp_f32(u, n000, n100);
                let x10 = lerp_f32(u, n010, n110);
                let x01 = lerp_f32(u, n001, n101);
                let x11 = lerp_f32(u, n011, n111);
                let y0 = lerp_f32(v, x00, x10);
                let y1 = lerp_f32(v, x01, x11);
                out[cy * n_cols + c] += weight * lerp_f32(w, y0, y1);
            }
        }
    }
}

#[derive(Clone, Debug)]
struct SmearedFbm {
    layers: Vec<SmearedOctave>,
}

impl SmearedFbm {
    fn create(rng: &mut Xoroshiro128PlusPlus, first_octave: i32, smear_y: f64, amp_total: f64) -> Self {
        let count = (-first_octave + 1) as usize;
        let mut freq = 1.0_f64;
        let mut amp = amp_total / (2.0_f64.powi(count as i32) - 1.0);
        let mut layers = Vec::with_capacity(count);
        for _ in (0..count).rev() {
            layers.push(SmearedOctave {
                noise: ImprovedNoise::new(rng),
                freq,
                weight: amp as f32,
                fudge_y_scale: smear_y * freq,
            });
            freq *= 0.5;
            amp *= 2.0;
        }
        Self { layers }
    }

    #[inline(always)]
    fn sample(&self, x: f64, y: f64, z: f64) -> f32 {
        let mut sum = 0.0f32;
        for l in &self.layers {
            let f = l.freq;
            sum += l.weight * l.noise.noise_smeared(x * f, y * f, z * f, l.fudge_y_scale);
        }
        sum
    }

    #[inline(always)]
    fn add_grid(&self, xs: &[f64], zs: &[f64], y_start: f64, y_step: f64, ny: usize, out: &mut [f32]) {
        let n_cols = xs.len();
        let mut sxs = [0.0f64; 25];
        let mut szs = [0.0f64; 25];
        for l in &self.layers {
            let f = l.freq;
            for c in 0..n_cols {
                sxs[c] = xs[c] * f;
                szs[c] = zs[c] * f;
            }
            l.noise.add_grid_smeared_xz_y(
                &sxs[..n_cols],
                &szs[..n_cols],
                y_start * f,
                y_step * f,
                ny,
                l.fudge_y_scale,
                l.weight,
                out,
            );
        }
    }
}

#[derive(Clone, Debug)]
pub struct BlendedNoise {
    min_limit: SmearedFbm,
    max_limit: SmearedFbm,
    main_noise: SmearedFbm,
    xz_factor: f64,
    y_factor: f64,
    xz_mul: f64,
    y_mul: f64,
}

impl BlendedNoise {
    pub fn create(
        rng: &mut Xoroshiro128PlusPlus,
        xz_scale: f64,
        y_scale: f64,
        xz_factor: f64,
        y_factor: f64,
        smear_scale_multiplier: f64,
    ) -> Self {
        let xz_mul = 684.412 * xz_scale;
        let y_mul = 684.412 * y_scale;
        let smear_y = y_mul * smear_scale_multiplier;
        let y_f = y_factor.max(1e-6);
        let xz_f = xz_factor.max(1e-6);
        let smear_main_y = smear_y / y_f;

        let min_limit = SmearedFbm::create(rng, -15, smear_y, 0.999_984_741_210_937_5);
        let max_limit = SmearedFbm::create(rng, -15, smear_y, 0.999_984_741_210_937_5);
        let main_noise = SmearedFbm::create(rng, -7, smear_main_y, 12.75);
        Self {
            min_limit,
            max_limit,
            main_noise,
            xz_factor: xz_f,
            y_factor: y_f,
            xz_mul,
            y_mul,
        }
    }

    #[inline(always)]
    pub fn sample_f32(&self, x: f64, y: f64, z: f64) -> f32 {
        let bx = x * self.xz_mul;
        let by = y * self.y_mul;
        let bz = z * self.xz_mul;

        let main_val = self.main_noise.sample(bx / self.xz_factor, by / self.y_factor, bz / self.xz_factor);
        let t = (main_val + 0.5).clamp(0.0, 1.0);
        if t <= 0.0 {
            self.min_limit.sample(bx, by, bz)
        } else if t >= 1.0 {
            self.max_limit.sample(bx, by, bz)
        } else {
            let min_val = self.min_limit.sample(bx, by, bz);
            let max_val = self.max_limit.sample(bx, by, bz);
            min_val + t * (max_val - min_val)
        }
    }

    #[inline(always)]
    pub fn fill_column_y(&self, x: f64, z: f64, y_start: f64, y_step: f64, out: &mut [f32]) {
        self.fill_grid(&[x], &[z], y_start, y_step, out.len(), out);
    }

    #[inline(always)]
    pub fn fill_grid(
        &self,
        xs: &[f64],
        zs: &[f64],
        y_start: f64,
        y_step: f64,
        ny: usize,
        out: &mut [f32],
    ) {
        let n_cols = xs.len();
        let total = ny * n_cols;
        if total == 0 {
            return;
        }
        if n_cols > 25 || total > 4096 {
            for cy in 0..ny {
                let wy = y_start + (cy as f64) * y_step;
                let row = cy * n_cols;
                for c in 0..n_cols {
                    out[row + c] = self.sample_f32(xs[c], wy, zs[c]);
                }
            }
            return;
        }

        let mut bxs = [0.0f64; 25];
        let mut bzs = [0.0f64; 25];
        let mut mxs = [0.0f64; 25];
        let mut mzs = [0.0f64; 25];
        let inv_xzf = 1.0 / self.xz_factor;
        for c in 0..n_cols {
            let bx = xs[c] * self.xz_mul;
            let bz = zs[c] * self.xz_mul;
            bxs[c] = bx;
            bzs[c] = bz;
            mxs[c] = bx * inv_xzf;
            mzs[c] = bz * inv_xzf;
        }
        let by_start = y_start * self.y_mul;
        let by_step = y_step * self.y_mul;

        let mut main_buf = [0.0f32; 4096];
        let mut min_buf = [0.0f32; 4096];
        let mut max_buf = [0.0f32; 4096];
        let main_slice = &mut main_buf[..total];
        let min_slice = &mut min_buf[..total];
        let max_slice = &mut max_buf[..total];

        self.main_noise.add_grid(
            &mxs[..n_cols],
            &mzs[..n_cols],
            by_start / self.y_factor,
            by_step / self.y_factor,
            ny,
            main_slice,
        );

        let mut need_min = false;
        let mut need_max = false;
        for slot in main_slice.iter_mut() {
            let t = (*slot + 0.5).clamp(0.0, 1.0);
            *slot = t;
            if t < 1.0 {
                need_min = true;
            }
            if t > 0.0 {
                need_max = true;
            }
        }
        if need_min {
            self.min_limit.add_grid(&bxs[..n_cols], &bzs[..n_cols], by_start, by_step, ny, min_slice);
        }
        if need_max {
            self.max_limit.add_grid(&bxs[..n_cols], &bzs[..n_cols], by_start, by_step, ny, max_slice);
        }

        for i in 0..total {
            let t = main_slice[i];
            out[i] = if t <= 0.0 {
                min_slice[i]
            } else if t >= 1.0 {
                max_slice[i]
            } else {
                min_slice[i] + t * (max_slice[i] - min_slice[i])
            };
        }
    }
}
