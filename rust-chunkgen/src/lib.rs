//! `bukkitrust`: High-performance Rust chunk generation engine for Paper (Java 25 FFM)
//! supporting vanilla terrain and custom datapacks via Worldgen IR bytecode compilation.

pub mod aquifer;
pub mod beardifier;
mod biomes_26_3;
pub mod density_vm;
pub mod generator;
pub mod ir;
pub mod json;
pub mod light;
pub mod material_rule;
pub mod noise;
pub mod palette;
pub mod pool;
pub mod random;
pub mod vanilla_perlin;

use pool::ChunkEngine;
use std::cell::RefCell;
use std::slice;

thread_local! {
    static LAST_ERR: RefCell<String> = const { RefCell::new(String::new()) };
}

fn set_last_error(msg: impl Into<String>) {
    LAST_ERR.with(|e| *e.borrow_mut() = msg.into());
}

/// Create a new chunk engine from a UTF-8 Worldgen IR JSON buffer.
/// Pass `num_threads = 0` to auto-detect all available CPU cores.
/// Returns null on error (inspect with `bukkitrust_last_error`).
#[unsafe(no_mangle)]
pub extern "C" fn bukkitrust_create_engine(
    ir_json_ptr: *const u8,
    ir_json_len: usize,
    num_threads: usize,
) -> *mut ChunkEngine {
    if ir_json_ptr.is_null() {
        set_last_error("ir_json_ptr is null");
        return std::ptr::null_mut();
    }
    let bytes = unsafe { slice::from_raw_parts(ir_json_ptr, ir_json_len) };
    let Ok(s) = std::str::from_utf8(bytes) else {
        set_last_error("IR JSON is not valid UTF-8");
        return std::ptr::null_mut();
    };
    match ChunkEngine::from_ir_json(s, num_threads) {
        Ok(engine) => Box::into_raw(Box::new(engine)),
        Err(err) => {
            set_last_error(err);
            std::ptr::null_mut()
        }
    }
}

/// Create a new chunk engine overriding the JSON `"seed"` with the real Paper `worldInfo.getSeed()`.
#[unsafe(no_mangle)]
pub extern "C" fn bukkitrust_create_engine_with_seed(
    ir_json_ptr: *const u8,
    ir_json_len: usize,
    num_threads: usize,
    seed_override: i64,
    has_seed_override: i32,
) -> *mut ChunkEngine {
    if ir_json_ptr.is_null() {
        set_last_error("ir_json_ptr is null");
        return std::ptr::null_mut();
    }
    let bytes = unsafe { slice::from_raw_parts(ir_json_ptr, ir_json_len) };
    let Ok(s) = std::str::from_utf8(bytes) else {
        set_last_error("IR JSON is not valid UTF-8");
        return std::ptr::null_mut();
    };
    let ov = if has_seed_override != 0 {
        Some(seed_override)
    } else {
        None
    };
    match ChunkEngine::from_ir_json_with_seed(s, num_threads, ov) {
        Ok(engine) => Box::into_raw(Box::new(engine)),
        Err(err) => {
            set_last_error(err);
            std::ptr::null_mut()
        }
    }
}

/// Returns the active world seed configured in this `ChunkEngine`.
#[unsafe(no_mangle)]
pub extern "C" fn bukkitrust_engine_seed(engine: *const ChunkEngine) -> i64 {
    if engine.is_null() {
        return 0;
    }
    unsafe { (*engine).ir.seed }
}

/// Free a previously created `ChunkEngine`.
#[unsafe(no_mangle)]
pub extern "C" fn bukkitrust_free_engine(engine: *mut ChunkEngine) {
    if !engine.is_null() {
        unsafe {
            drop(Box::from_raw(engine));
        }
    }
}

/// Generate a batch of chunks and copy the packed BUKKITRUST binary payload directly into
/// caller-owned native memory (`out_ptr`, e.g. Java 25 `MemorySegment`).
///
/// `coords_ptr` points to `chunk_count * 2` interleaved `i32` values: `[x0, z0, x1, z1, ...]`.
/// Returns:
/// - `>= 0`: exact byte length written to `out_ptr`.
/// - `-1`: null pointer or invalid engine.
/// - `-(needed_bytes)`: output buffer too small; allocate at least `needed_bytes` and retry.
#[unsafe(no_mangle)]
pub extern "C" fn bukkitrust_generate_batch(
    engine: *const ChunkEngine,
    coords_ptr: *const i32,
    chunk_count: usize,
    out_ptr: *mut u8,
    out_cap: usize,
) -> i64 {
    if engine.is_null() || (chunk_count > 0 && coords_ptr.is_null()) || out_ptr.is_null() {
        set_last_error("null pointer passed to bukkitrust_generate_batch");
        return -1;
    }
    let eng = unsafe { &*engine };
    let mut coords = Vec::with_capacity(chunk_count);
    if chunk_count > 0 {
        let raw = unsafe { slice::from_raw_parts(coords_ptr, chunk_count * 2) };
        for pair in raw.chunks_exact(2) {
            coords.push((pair[0], pair[1]));
        }
    }
    let encoded = eng.generate_batch(&coords);
    if encoded.len() > out_cap {
        set_last_error(format!(
            "output buffer too small: need {} bytes, got {}",
            encoded.len(),
            out_cap
        ));
        return -(encoded.len() as i64);
    }
    unsafe {
        std::ptr::copy_nonoverlapping(encoded.as_ptr(), out_ptr, encoded.len());
    }
    encoded.len() as i64
}

/// Returns the number of compiled DensityFunction bytecode ops in the engine.
#[unsafe(no_mangle)]
pub extern "C" fn bukkitrust_op_count(engine: *const ChunkEngine) -> u32 {
    if engine.is_null() {
        return 0;
    }
    unsafe { (*engine).ir.program.ops.len() as u32 }
}

/// Returns the number of compiled `material_rule` nodes (0 if none loaded).
#[unsafe(no_mangle)]
pub extern "C" fn bukkitrust_material_rule_count(engine: *const ChunkEngine) -> u32 {
    if engine.is_null() {
        return 0;
    }
    unsafe {
        (*engine)
            .ir
            .material_rule
            .as_ref()
            .map(|m| m.compiled_count as u32)
            .unwrap_or(0)
    }
}

/// Returns the engine's configured thread count.
#[unsafe(no_mangle)]
pub extern "C" fn bukkitrust_thread_count(engine: *const ChunkEngine) -> u32 {
    if engine.is_null() {
        return 0;
    }
    unsafe { (*engine).num_threads as u32 }
}

/// Copies the last thread-local error message into `out_ptr` and returns its byte length.
#[unsafe(no_mangle)]
pub extern "C" fn bukkitrust_last_error(out_ptr: *mut u8, out_cap: usize) -> usize {
    if out_ptr.is_null() || out_cap == 0 {
        return 0;
    }
    LAST_ERR.with(|e| {
        let s = e.borrow();
        let n = s.len().min(out_cap);
        unsafe {
            std::ptr::copy_nonoverlapping(s.as_ptr(), out_ptr, n);
        }
        n
    })
}

thread_local! {
    static TL_ONE: RefCell<(Option<(u64, generator::Scratch)>, Vec<u8>)> =
        const { RefCell::new((None, Vec::new())) };
}

fn generate_one_shared(
    engine: *const ChunkEngine,
    chunk_x: i32,
    chunk_z: i32,
    pieces: &[beardifier::RigidPiece],
    biomes: &[u16],
    out_ptr: *mut u8,
    out_cap: usize,
) -> i64 {
    let eng = unsafe { &*engine };
    let engine_key = eng.id;
    TL_ONE.with(|cell| {
        let mut guard = cell.borrow_mut();
        let (scratch_opt, buf) = &mut *guard;
        let need_new = match scratch_opt {
            Some((k, _)) => *k != engine_key,
            None => true,
        };
        if need_new {
            *scratch_opt = Some((engine_key, generator::Scratch::new(&eng.ir)));
        }
        let (_, scratch) = scratch_opt.as_mut().unwrap();
        buf.clear();
        if buf.capacity() < 80 * 1024 {
            buf.reserve(80 * 1024);
        }
        buf.extend_from_slice(&generator::BATCH_MAGIC.to_le_bytes());
        buf.extend_from_slice(&generator::BATCH_VERSION.to_le_bytes());
        buf.extend_from_slice(&1u32.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        generator::generate_chunk_encoded_with_beard_and_biomes(&eng.ir, chunk_x, chunk_z, pieces, biomes, scratch, buf);
        let total = buf.len() as u32;
        buf[12..16].copy_from_slice(&total.to_le_bytes());
        if buf.len() > out_cap {
            set_last_error(format!(
                "output buffer too small: need {} bytes, got {}",
                buf.len(),
                out_cap
            ));
            return -(buf.len() as i64);
        }
        unsafe {
            std::ptr::copy_nonoverlapping(buf.as_ptr(), out_ptr, buf.len());
        }
        buf.len() as i64
    })
}

/// Generate a single chunk directly on the calling thread using the shared thread-local `Scratch`.
#[unsafe(no_mangle)]
pub extern "C" fn bukkitrust_generate_one(
    engine: *const ChunkEngine,
    chunk_x: i32,
    chunk_z: i32,
    out_ptr: *mut u8,
    out_cap: usize,
) -> i64 {
    if engine.is_null() || out_ptr.is_null() {
        set_last_error("null pointer passed to bukkitrust_generate_one");
        return -1;
    }
    generate_one_shared(engine, chunk_x, chunk_z, &[], &[], out_ptr, out_cap)
}

/// Generate a single chunk with optional Vanilla `Beardifier` rigid structure pieces,
/// sharing the same thread-local `Scratch` buffer as `bukkitrust_generate_one` (50% less RAM per thread).
#[unsafe(no_mangle)]
pub extern "C" fn bukkitrust_generate_one_with_beard(
    engine: *const ChunkEngine,
    chunk_x: i32,
    chunk_z: i32,
    pieces_ptr: *const beardifier::RigidPiece,
    pieces_len: usize,
    out_ptr: *mut u8,
    out_cap: usize,
) -> i64 {
    if engine.is_null() || out_ptr.is_null() {
        set_last_error("null pointer passed to bukkitrust_generate_one_with_beard");
        return -1;
    }
    let pieces: &[beardifier::RigidPiece] = if pieces_ptr.is_null() || pieces_len == 0 {
        &[]
    } else {
        unsafe { slice::from_raw_parts(pieces_ptr, pieces_len) }
    };
    generate_one_shared(engine, chunk_x, chunk_z, pieces, &[], out_ptr, out_cap)
}

/// Generate a single chunk with optional Vanilla `Beardifier` rigid pieces AND exact
/// Paper `BiomeSource` 3D quarter-resolution biome IDs (`section_count * 64` `u16`s,
/// `u16::MAX` sentinel falls back to Rust's classifier).
#[unsafe(no_mangle)]
pub extern "C" fn bukkitrust_generate_one_with_beard_and_biomes(
    engine: *const ChunkEngine,
    chunk_x: i32,
    chunk_z: i32,
    pieces_ptr: *const beardifier::RigidPiece,
    pieces_len: usize,
    biomes_ptr: *const u16,
    biomes_len: usize,
    out_ptr: *mut u8,
    out_cap: usize,
) -> i64 {
    if engine.is_null() || out_ptr.is_null() {
        set_last_error("null pointer passed to bukkitrust_generate_one_with_beard_and_biomes");
        return -1;
    }
    let pieces: &[beardifier::RigidPiece] = if pieces_ptr.is_null() || pieces_len == 0 {
        &[]
    } else {
        unsafe { slice::from_raw_parts(pieces_ptr, pieces_len) }
    };
    let biomes: &[u16] = if biomes_ptr.is_null() || biomes_len == 0 {
        &[]
    } else {
        unsafe { slice::from_raw_parts(biomes_ptr, biomes_len) }
    };
    generate_one_shared(engine, chunk_x, chunk_z, pieces, biomes, out_ptr, out_cap)
}

/// Returns 1 if the 3D aquifer sampler is active, 0 otherwise.
#[unsafe(no_mangle)]
pub extern "C" fn bukkitrust_has_aquifer(engine: *const ChunkEngine) -> i32 {
    if engine.is_null() {
        return 0;
    }
    unsafe { if (*engine).ir.aquifer.is_some() { 1 } else { 0 } }
}

/// Generate a square ring of chunks centered at `(center_x, center_z)` with Chebyshev `radius`,
/// ordered outward ring-by-ring so the client sees terrain expand like a smooth wave.
#[unsafe(no_mangle)]
pub extern "C" fn bukkitrust_generate_ring_wave(
    engine: *const ChunkEngine,
    center_x: i32,
    center_z: i32,
    radius: i32,
    out_ptr: *mut u8,
    out_cap: usize,
) -> i64 {
    if engine.is_null() || out_ptr.is_null() || radius < 0 {
        set_last_error("invalid argument passed to bukkitrust_generate_ring_wave");
        return -1;
    }
    let eng = unsafe { &*engine };
    let r = radius;
    let side = (2 * r + 1) as usize;
    let mut coords = Vec::with_capacity(side * side);
    for ring in 0..=r {
        if ring == 0 {
            coords.push((center_x, center_z));
        } else {
            for dx in -ring..=ring {
                coords.push((center_x + dx, center_z - ring));
                coords.push((center_x + dx, center_z + ring));
            }
            for dz in (-ring + 1)..ring {
                coords.push((center_x - ring, center_z + dz));
                coords.push((center_x + ring, center_z + dz));
            }
        }
    }
    let encoded = eng.generate_batch(&coords);
    if encoded.len() > out_cap {
        set_last_error(format!(
            "output buffer too small: need {} bytes, got {}",
            encoded.len(),
            out_cap
        ));
        return -(encoded.len() as i64);
    }
    unsafe {
        std::ptr::copy_nonoverlapping(encoded.as_ptr(), out_ptr, encoded.len());
    }
    encoded.len() as i64
}


/// Evaluate router channels + final_density at Y = [-64, -32, 0, 32, 64, 96, 128, 160]
/// for live `/bukkitrustdiff <x> <z>` verification against Paper Vanilla 26.3.
/// Writes 13 f32 values into `out_ptr`:
///   [0..5] = temp, veg, cont, eros, ridge
///   [5..13] = final_density at y = -64, -32, 0, 32, 64, 96, 128, 160
#[unsafe(no_mangle)]
pub extern "C" fn bukkitrust_eval_debug_column(
    engine: *const ChunkEngine,
    wx: i32,
    wz: i32,
    out_ptr: *mut f32,
    out_cap: usize,
) -> i32 {
    if engine.is_null() || out_ptr.is_null() || out_cap < 13 {
        return -1;
    }
    let eng = unsafe { &*engine };
    let prog = &eng.ir.program;
    let mut regs = vec![0.0f64; prog.ops.len().max(1)];
    let x = wx as f64;
    let z = wz as f64;
    prog.eval_column_2d(&eng.ir.noises, x, z, &mut regs);

    let out = unsafe { slice::from_raw_parts_mut(out_ptr, 13) };
    out[0] = regs[prog.temperature_reg as usize] as f32;
    out[1] = regs[prog.vegetation_reg as usize] as f32;
    out[2] = regs[prog.continents_reg as usize] as f32;
    out[3] = regs[prog.erosion_reg as usize] as f32;
    out[4] = regs[prog.ridges_reg as usize] as f32;

    let ys = [-64, -32, 0, 32, 64, 96, 128, 160];
    for (k, &wy) in ys.iter().enumerate() {
        prog.eval_cell_3d(&eng.ir.noises, x, wy as f64, z, &mut regs);
        out[5 + k] = regs[prog.final_density_reg as usize] as f32;
    }
    13
}
