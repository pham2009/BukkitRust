//! Multi-threaded batch generator using scoped OS threads (zero external runtime deps).

use crate::generator::{BATCH_MAGIC, BATCH_VERSION, Scratch, generate_chunk_encoded};
use crate::ir::WorldgenIr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;

static NEXT_ENGINE_ID: AtomicU64 = AtomicU64::new(1);

pub struct ChunkEngine {
    pub id: u64,
    pub ir: WorldgenIr,
    pub num_threads: usize,
}

impl ChunkEngine {
    pub fn from_ir_json(ir_json: &str, requested_threads: usize) -> Result<Self, String> {
        Self::from_ir_json_with_seed(ir_json, requested_threads, None)
    }

    pub fn from_ir_json_with_seed(
        ir_json: &str,
        requested_threads: usize,
        seed_override: Option<i64>,
    ) -> Result<Self, String> {
        let ir = WorldgenIr::from_json_with_seed(ir_json, seed_override)?;
        let num_threads = if requested_threads == 0 {
            thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(1)
        } else {
            requested_threads
        };
        let id = NEXT_ENGINE_ID.fetch_add(1, Ordering::Relaxed);
        Ok(Self { id, ir, num_threads })
    }

    /// Generates a batch of `(chunk_x, chunk_z)` coordinates in parallel and returns
    /// a contiguous BUKKITRUST binary buffer ready for zero-copy consumption by Java 25 FFM.
    pub fn generate_batch(&self, coords: &[(i32, i32)]) -> Vec<u8> {
        if coords.is_empty() {
            let mut empty = Vec::with_capacity(16);
            empty.extend_from_slice(&BATCH_MAGIC.to_le_bytes());
            empty.extend_from_slice(&BATCH_VERSION.to_le_bytes());
            empty.extend_from_slice(&0u32.to_le_bytes());
            empty.extend_from_slice(&16u32.to_le_bytes());
            return empty;
        }

        let workers = self.num_threads.min(coords.len()).max(1);
        let chunk_size = coords.len().div_ceil(workers);

        let shard_buffers: Vec<Vec<u8>> = if workers == 1 {
            let mut scratch = Scratch::new(&self.ir);
            let mut buf = Vec::with_capacity(coords.len() * 64 * 1024);
            for &(cx, cz) in coords {
                generate_chunk_encoded(&self.ir, cx, cz, &mut scratch, &mut buf);
            }
            vec![buf]
        } else {
            let ir = &self.ir;
            thread::scope(|s| {
                let mut handles = Vec::with_capacity(workers);
                for slice in coords.chunks(chunk_size) {
                    handles.push(s.spawn(move || {
                        let mut scratch = Scratch::new(ir);
                        let mut buf = Vec::with_capacity(slice.len() * 64 * 1024);
                        for &(cx, cz) in slice {
                            generate_chunk_encoded(ir, cx, cz, &mut scratch, &mut buf);
                        }
                        buf
                    }));
                }
                handles
                    .into_iter()
                    .map(|h| h.join().unwrap_or_default())
                    .collect()
            })
        };

        let body_len: usize = shard_buffers.iter().map(|b| b.len()).sum();
        let total_len = 16 + body_len;
        let mut out = Vec::with_capacity(total_len);
        out.extend_from_slice(&BATCH_MAGIC.to_le_bytes());
        out.extend_from_slice(&BATCH_VERSION.to_le_bytes());
        out.extend_from_slice(&(coords.len() as u32).to_le_bytes());
        out.extend_from_slice(&(total_len as u32).to_le_bytes());
        for shard in shard_buffers {
            out.extend_from_slice(&shard);
        }
        out
    }

    /// Generates chunks directly into `out` (reusing caller capacity, zero extra copy on 1T).
    pub fn generate_batch_into(&self, coords: &[(i32, i32)], out: &mut Vec<u8>) {
        out.clear();
        if coords.is_empty() {
            out.reserve(16);
            out.extend_from_slice(&BATCH_MAGIC.to_le_bytes());
            out.extend_from_slice(&BATCH_VERSION.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&16u32.to_le_bytes());
            return;
        }
        let workers = self.num_threads.min(coords.len()).max(1);
        if workers == 1 {
            out.reserve(16 + coords.len() * 64 * 1024);
            out.extend_from_slice(&BATCH_MAGIC.to_le_bytes());
            out.extend_from_slice(&BATCH_VERSION.to_le_bytes());
            out.extend_from_slice(&(coords.len() as u32).to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            let mut scratch = Scratch::new(&self.ir);
            for &(cx, cz) in coords {
                generate_chunk_encoded(&self.ir, cx, cz, &mut scratch, out);
            }
            let total = out.len() as u32;
            out[12..16].copy_from_slice(&total.to_le_bytes());
            return;
        }
        let encoded = self.generate_batch(coords);
        out.extend_from_slice(&encoded);
    }
}
