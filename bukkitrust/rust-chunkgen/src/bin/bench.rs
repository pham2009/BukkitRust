use bukkitrust::generator::{Scratch, generate_chunk_encoded};
use bukkitrust::pool::ChunkEngine;
use std::env;
use std::fs;
use std::thread;
use std::time::Instant;

fn read_proc_rss_kb() -> (u64, u64) {
    let mut rss = 0u64;
    let mut hwm = 0u64;
    if let Ok(s) = fs::read_to_string("/proc/self/status") {
        for line in s.lines() {
            if let Some(rest) = line.strip_prefix("VmRSS:") {
                rss = rest.split_whitespace().next().and_then(|x| x.parse().ok()).unwrap_or(0);
            } else if let Some(rest) = line.strip_prefix("VmHWM:") {
                hwm = rest.split_whitespace().next().and_then(|x| x.parse().ok()).unwrap_or(0);
            }
        }
    }
    (rss, hwm)
}

fn read_cpu_ticks() -> u64 {
    if let Ok(s) = fs::read_to_string("/proc/self/stat") {
        if let Some(end) = s.rfind(')') {
            let fields: Vec<&str> = s[end + 2..].split_whitespace().collect();
            let utime: u64 = fields.get(11).and_then(|x| x.parse().ok()).unwrap_or(0);
            let stime: u64 = fields.get(12).and_then(|x| x.parse().ok()).unwrap_or(0);
            return utime + stime;
        }
    }
    0
}

fn run_region_stream(half_blocks: i32, ir_path: &str, threads: usize) {
    let json = fs::read_to_string(ir_path)
        .unwrap_or_else(|e| panic!("failed to read IR file '{ir_path}': {e}"));
    let engine = ChunkEngine::from_ir_json(&json, threads)
        .unwrap_or_else(|e| panic!("failed to compile IR: {e}"));

    let min_c = -half_blocks / 16;
    let max_c = half_blocks / 16 - 1;
    let side = (max_c - min_c + 1) as usize;
    let total_chunks = side * side;
    let workers = engine.num_threads.max(1);
    let rows_per_worker = side.div_ceil(workers);

    println!(
        "=== Streaming Region Benchmark: -{}..+{} blocks ({}x{} = {} chunks) | IR={} | threads={} | ops={} (2D:{},3D:{}) ===",
        half_blocks, half_blocks, side, side, total_chunks, ir_path, workers,
        engine.ir.program.ops.len(), engine.ir.program.ops_2d.len(), engine.ir.program.ops_3d.len()
    );

    let cpu0 = read_cpu_ticks();
    let t0 = Instant::now();

    let total_bytes: u64 = thread::scope(|s| {
        let ir = &engine.ir;
        let mut handles = Vec::with_capacity(workers);
        for w in 0..workers {
            let r_start = w * rows_per_worker;
            let r_end = ((w + 1) * rows_per_worker).min(side);
            if r_start >= r_end {
                continue;
            }
            handles.push(s.spawn(move || {
                let mut scratch = Scratch::new(ir);
                let mut reusable_out = Vec::with_capacity(128 * 1024);
                let mut bytes: u64 = 0;
                for rz in r_start..r_end {
                    let cz = min_c + rz as i32;
                    for rx in 0..side {
                        let cx = min_c + rx as i32;
                        reusable_out.clear();
                        generate_chunk_encoded(ir, cx, cz, &mut scratch, &mut reusable_out);
                        bytes += reusable_out.len() as u64;
                    }
                }
                bytes
            }));
        }
        handles.into_iter().map(|h| h.join().unwrap_or(0)).sum()
    });

    let wall_s = t0.elapsed().as_secs_f64();
    let cpu_s = (read_cpu_ticks().saturating_sub(cpu0)) as f64 / 100.0;
    let cpu_pct = if wall_s > 0.0 { (cpu_s / wall_s) * 100.0 } else { 0.0 };
    let (rss_kb, hwm_kb) = read_proc_rss_kb();
    let total_gb = (total_bytes as f64) / (1024.0 * 1024.0 * 1024.0);

    println!(
        "DONE {} chunks in {:.2} s | {:.3} ms/ch | {:.1} ch/s | {:.2} GB encoded ({:.1} KB/ch) | CPU time {:.2} s (~{:.0}%) | RSS {:.1} MB (HWM {:.1} MB)",
        total_chunks,
        wall_s,
        (wall_s * 1000.0) / (total_chunks as f64),
        (total_chunks as f64) / wall_s,
        total_gb,
        (total_bytes as f64) / 1024.0 / (total_chunks as f64),
        cpu_s,
        cpu_pct,
        rss_kb as f64 / 1024.0,
        hwm_kb as f64 / 1024.0,
    );
}

fn run_one(label: &str, ir_path: &str, count: usize, threads: usize) {
    let json = fs::read_to_string(ir_path)
        .unwrap_or_else(|e| panic!("failed to read IR file '{ir_path}': {e}"));
    let engine = ChunkEngine::from_ir_json(&json, threads)
        .unwrap_or_else(|e| panic!("failed to compile IR: {e}"));

    let side = (count as f64).sqrt().ceil() as i32;
    let mut coords = Vec::with_capacity(count);
    'outer: for cz in 0..side {
        for cx in 0..side {
            coords.push((cx - side / 2, cz - side / 2));
            if coords.len() == count {
                break 'outer;
            }
        }
    }

    let _ = engine.generate_batch(&coords[..coords.len().min(4)]);
    let cpu0 = read_cpu_ticks();
    let t0 = Instant::now();
    let encoded = engine.generate_batch(&coords);
    let elapsed = t0.elapsed();
    let cpu1 = read_cpu_ticks();
    let (rss_kb, hwm_kb) = read_proc_rss_kb();
    let wall_s = elapsed.as_secs_f64();
    let ms = wall_s * 1000.0;
    let cpu_s = (cpu1.saturating_sub(cpu0)) as f64 / 100.0;
    let cpu_pct = if wall_s > 0.0 { (cpu_s / wall_s) * 100.0 } else { 0.0 };

    println!(
        "{:<22} | {:>2}T | {:>2} sec | ops={:>2} (2D:{:>2},3D:{:>2}) | {:>7.2} ms | {:>5.3} ms/ch | {:>6.1} ch/s | {:>5.1} KB/ch | CPU~{:>5.0}% | RSS {:>4.1} MB (HWM {:>4.1} MB)",
        label,
        engine.num_threads,
        engine.ir.section_count(),
        engine.ir.program.ops.len(),
        engine.ir.program.ops_2d.len(),
        engine.ir.program.ops_3d.len(),
        ms,
        ms / (coords.len() as f64),
        (coords.len() as f64) / wall_s,
        (encoded.len() as f64) / 1024.0 / (coords.len() as f64),
        cpu_pct,
        rss_kb as f64 / 1024.0,
        hwm_kb as f64 / 1024.0,
    );
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.get(1).map(String::as_str) == Some("--region") {
        let half_blocks: i32 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(3000);
        let ir_path = args.get(3).map(String::as_str).unwrap_or("examples/terralith_ir.json");
        let threads: usize = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(0);
        run_region_stream(half_blocks, ir_path, threads);
        return;
    }
    if args.get(1).map(String::as_str) == Some("--all-dims") {
        let count: usize = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(128);
        let threads: usize = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(0);
        println!("=== BUKKITRUST v0.4.0 Full Multi-Dimension Benchmark ({count} chunks/dim) ===");
        run_one("Overworld (vanilla)", "examples/vanilla_overworld_ir.json", count, threads);
        run_one("Terralith 2.6.5+26.3", "examples/terralith_ir.json", count, threads);
        run_one("Overworld (amplified)", "examples/amplified_datapack_ir.json", count, threads);
        run_one("The Nether", "examples/nether_ir.json", count, threads);
        run_one("The End", "examples/the_end_ir.json", count, threads);
        return;
    }
    let ir_path = args.get(1).map(String::as_str).unwrap_or("examples/vanilla_overworld_ir.json");
    let count: usize = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(64);
    let threads: usize = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(0);
    run_one(ir_path, ir_path, count, threads);
}
