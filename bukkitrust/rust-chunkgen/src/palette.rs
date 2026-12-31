//! Ultra-fast O(1) Minecraft `PalettedContainer` bit-packing for 16x16x16 sections.
//! Uses a direct-mapped 32-slot LUT for standard terrain block IDs (0..31) and
//! falls back cleanly to linear palette scan for arbitrary datapack IDs >= 32.

pub const SECTION_VOLUME: usize = 4096;

#[inline(always)]
pub fn pack_section_into(
    blocks: &[u32; SECTION_VOLUME],
    air_id: u32,
    palette_out: &mut Vec<u32>,
    packed_out: &mut Vec<u64>,
) -> (u8, u16) {
    palette_out.clear();
    packed_out.clear();

    let first = blocks[0];
    let mut uniform = true;
    // Fast word-sized scan: if all 4096 blocks match `first`, skip palette & bit-packing completely!
    for chunk in blocks.chunks_exact(8) {
        if chunk[0] != first
            || chunk[1] != first
            || chunk[2] != first
            || chunk[3] != first
            || chunk[4] != first
            || chunk[5] != first
            || chunk[6] != first
            || chunk[7] != first
        {
            uniform = false;
            break;
        }
    }
    if uniform {
        palette_out.push(first);
        return (0, if first == air_id { 0 } else { SECTION_VOLUME as u16 });
    }

    // O(1) direct LUT for block IDs 0..63 (covers all vanilla/Terralith terrain blocks)
    let mut lut = [0xFFu8; 64];
    let mut non_empty: u16 = 0;
    let mut indices_uninit = std::mem::MaybeUninit::<[u8; SECTION_VOLUME]>::uninit();
    let indices: &mut [u8; SECTION_VOLUME] = unsafe { indices_uninit.assume_init_mut() };
    let mut use_global = false;

    for (i, &b) in blocks.iter().enumerate() {
        if b != air_id {
            non_empty += 1;
        }
        if (b as usize) < 64 {
            let entry = lut[b as usize];
            if entry != 0xFF {
                indices[i] = entry;
            } else {
                let idx = palette_out.len() as u8;
                palette_out.push(b);
                lut[b as usize] = idx;
                indices[i] = idx;
            }
        } else {
            let mut found = None;
            for (p_idx, &p_val) in palette_out.iter().enumerate() {
                if p_val == b {
                    found = Some(p_idx as u8);
                    break;
                }
            }
            if let Some(idx) = found {
                indices[i] = idx;
            } else if palette_out.len() < 255 {
                let idx = palette_out.len() as u8;
                palette_out.push(b);
                indices[i] = idx;
            } else {
                use_global = true;
                break;
            }
        }
    }

    if use_global {
        let bits: u8 = 15;
        let entries_per_word = 4usize;
        let word_count = SECTION_VOLUME.div_ceil(entries_per_word);
        let mask = (1u64 << bits) - 1;
        packed_out.resize(word_count, 0);
        for (w, out_w) in packed_out.iter_mut().enumerate() {
            let base = w * 4;
            *out_w = ((blocks[base] as u64) & mask)
                | (((blocks[base + 1] as u64) & mask) << 15)
                | (((blocks[base + 2] as u64) & mask) << 30)
                | (((blocks[base + 3] as u64) & mask) << 45);
        }
        palette_out.clear();
        return (bits, non_empty);
    }

    let palette_len = palette_out.len();
    let bits: u8 = if palette_len <= 16 {
        4
    } else if palette_len <= 32 {
        5
    } else if palette_len <= 64 {
        6
    } else if palette_len <= 128 {
        7
    } else {
        8
    };

    if bits == 4 {
        // Ultra-fast unrolled 4-bit packing (16 entries per u64, 256 words total, no pre-zeroing)
        packed_out.clear();
        packed_out.reserve(256);
        let dst = packed_out.spare_capacity_mut();
        for w in 0..256usize {
            let base = w * 16;
            let mut word = 0u64;
            for k in 0..16 {
                word |= ((indices[base + k] as u64) & 0xF) << (k * 4);
            }
            dst[w].write(word);
        }
        unsafe { packed_out.set_len(256); }
        return (4, non_empty);
    }

    let bits_usize = bits as usize;
    let entries_per_word = 64 / bits_usize;
    let word_count = SECTION_VOLUME.div_ceil(entries_per_word);
    let mask = (1u64 << bits_usize) - 1;
    packed_out.clear();
    packed_out.reserve(word_count);
    let dst = packed_out.spare_capacity_mut();
    let mut i = 0usize;
    for w in 0..word_count {
        let mut word = 0u64;
        let end = (i + entries_per_word).min(SECTION_VOLUME);
        let mut shift = 0usize;
        while i < end {
            word |= ((indices[i] as u64) & mask) << shift;
            shift += bits_usize;
            i += 1;
        }
        dst[w].write(word);
    }
    unsafe { packed_out.set_len(word_count); }

    (bits, non_empty)
}
