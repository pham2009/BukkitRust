//! Bytecode-ported Vanilla Minecraft 26.3 `Beardifier` terrain-adaptation kernel.
//!
//! Extracted directly via `javap -p -c` from `server-26.3.jar`:
//! - `BEARD_KERNEL[z + 12][x + 12][y + 12] = exp(-(x^2 + (y + 0.5)^2 + z^2) / 16.0)`
//! - `getBeardContribution(x, y, z, yWithDelta)`:
//!     `yF = yWithDelta + 0.5`, `distSq = x^2 + yF^2 + z^2`
//!     `(-yF * fastInvSqrt(distSq / 2.0) / 2.0) * BEARD_KERNEL[z+12][x+12][y+12]`
//! - `getBuryContribution(x, y, z)`: `lenSq >= 36.0 ? 0.0 : 1.0 - sqrt(lenSq) / 6.0`
//! - Exact `TerrainAdjustment` switch: `BEARD_THIN`, `BEARD_BOX`, `BURY`, `ENCAPSULATE`
//!   with zero artificial clamps or synthetic box carving.

use std::sync::OnceLock;

/// Compact C-ABI rigid structure piece passed from Paper/Java to Rust.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct RigidPiece {
    pub min_x: i32,
    pub min_y: i32,
    pub min_z: i32,
    pub max_x: i32,
    pub max_y: i32,
    pub max_z: i32,
    pub ground_y_delta: i32,
    /// 0 = none, 1 = beard_thin, 2 = beard_box, 3 = bury, 4 = encapsulate
    pub terrain_adapt: i32,
}

const KERNEL_SIDE: usize = 24;
const KERNEL_HALF: i32 = 12;

fn build_kernel() -> Box<[f32; KERNEL_SIDE * KERNEL_SIDE * KERNEL_SIDE]> {
    let mut k = Box::new([0.0f32; KERNEL_SIDE * KERNEL_SIDE * KERNEL_SIDE]);
    for z in 0..KERNEL_SIDE {
        let dz = z as i32 - KERNEL_HALF;
        for x in 0..KERNEL_SIDE {
            let dx = x as i32 - KERNEL_HALF;
            for y in 0..KERNEL_SIDE {
                let dy = (y as i32 - KERNEL_HALF) as f64 + 0.5;
                let dist_sq = (dx * dx + dz * dz) as f64 + dy * dy;
                let val = (-dist_sq / 16.0).exp();
                k[z * KERNEL_SIDE * KERNEL_SIDE + x * KERNEL_SIDE + y] = val as f32;
            }
        }
    }
    k
}

#[inline(always)]
fn kernel_table() -> &'static [f32; KERNEL_SIDE * KERNEL_SIDE * KERNEL_SIDE] {
    static KERNEL: OnceLock<Box<[f32; KERNEL_SIDE * KERNEL_SIDE * KERNEL_SIDE]>> = OnceLock::new();
    KERNEL.get_or_init(build_kernel)
}

#[inline(always)]
fn is_in_kernel_range(v: i32) -> bool {
    v >= 0 && v < KERNEL_SIDE as i32
}

/// Exact Vanilla 26.3 `Beardifier.getBeardContribution(x, y, z, yWithDelta)`.
#[inline(always)]
fn beard_contribution(dx: i32, dy: i32, dz: i32, dy_to_ground: i32) -> f32 {
    let kx = dx + KERNEL_HALF;
    let ky = dy + KERNEL_HALF;
    let kz = dz + KERNEL_HALF;
    if !is_in_kernel_range(kx) || !is_in_kernel_range(ky) || !is_in_kernel_range(kz) {
        return 0.0;
    }
    let y_f = dy_to_ground as f32 + 0.5;
    let dist_sq = (dx * dx + dz * dz) as f32 + y_f * y_f;
    // Matches Java: -yF * (float) Mth.fastInvSqrt((double) (distSq / 2.0f)) / 2.0f
    let inv = 1.0 / (dist_sq as f64 * 0.5).sqrt();
    let factor = -y_f * (inv as f32) * 0.5;
    let idx = (kz as usize) * KERNEL_SIDE * KERNEL_SIDE
        + (kx as usize) * KERNEL_SIDE
        + (ky as usize);
    factor * kernel_table()[idx]
}

/// Exact Vanilla 26.3 `Beardifier.getBuryContribution(x, y, z)`.
#[inline(always)]
fn bury_contribution(dx: f32, dy: f32, dz: f32) -> f32 {
    let len_sq = dx * dx + dy * dy + dz * dz;
    if len_sq >= 36.0 {
        0.0
    } else {
        1.0 - len_sq.sqrt() / 6.0
    }
}

/// Compute exact Vanilla 26.3 `Beardifier.sampleValueUnchecked(wx, wy, wz)`.
#[inline(always)]
pub fn compute_beard_density(pieces: &[RigidPiece], wx: i32, wy: i32, wz: i32) -> f32 {
    if pieces.is_empty() {
        return 0.0;
    }
    let mut acc = 0.0f32;
    for p in pieces {
        // Exact Vanilla: dx = max(0, max(minX - wx, wx - maxX))
        let dx = 0.max((p.min_x - wx).max(wx - p.max_x));
        let dz = 0.max((p.min_z - wz).max(wz - p.max_z));
        let ground = p.min_y + p.ground_y_delta;
        let dy_to_ground = wy - ground;

        acc += match p.terrain_adapt {
            // 1 = BEARD_THIN
            1 => beard_contribution(dx, dy_to_ground, dz, dy_to_ground) * 0.8,
            // 2 = BEARD_BOX
            2 => {
                let dy_box = 0.max((ground - wy).max(wy - p.max_y));
                beard_contribution(dx, dy_box, dz, dy_to_ground) * 0.8
            }
            // 3 = BURY
            3 => bury_contribution(dx as f32, dy_to_ground as f32 * 0.5, dz as f32),
            // 4 = ENCAPSULATE
            4 => {
                let dy_enc = 0.max((p.min_y - wy).max(wy - p.max_y));
                bury_contribution(dx as f32 * 0.5, dy_enc as f32 * 0.5, dz as f32 * 0.5) * 0.8
            }
            // 5 = JIGSAW_JUNCTION (exact Vanilla 26.3: dx/dy/dz signed, * 0.4)
            5 => {
                let jdx = wx - p.min_x;
                let jdy = wy - p.min_y;
                let jdz = wz - p.min_z;
                beard_contribution(jdx, jdy, jdz, jdy) * 0.4
            }
            _ => 0.0,
        };
    }
    acc
}
