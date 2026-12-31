//! Exact section-local skylight propagation engine (6-neighbor iterative BFS
//! flood-fill with zero heap allocations, 4-bit nibble packing = 2048 bytes/section).

#[inline(always)]
fn is_light_transparent(block: u32, air_id: u32, water_id: u32) -> bool {
    block == air_id || block == water_id
}

pub fn compute_skylight_section(
    blocks: &[u32; 4096],
    air_id: u32,
    water_id: u32,
    section_base_y: i32,
    world_surface: &[u16; 256],
    min_y: i32,
    out_nibbles: &mut [u8; 2048],
) {
    let section_top_y = section_base_y + 15;
    let mut min_surface = i32::MAX;
    let mut max_surface = i32::MIN;
    for &h in world_surface.iter() {
        let hy = min_y + h as i32;
        min_surface = min_surface.min(hy);
        max_surface = max_surface.max(hy);
    }

    // Fast path 1: entire section is strictly above highest surface -> full skylight 15 everywhere.
    if section_base_y > max_surface {
        out_nibbles.fill(0xFF);
        return;
    }

    // Fast path 2: entire section is well below lowest surface -> zero skylight.
    if section_top_y + 16 < min_surface {
        out_nibbles.fill(0x00);
        return;
    }

    // Pass 1: Mark open-sky air voxels (wy > world_surface) with light 15
    // Only enqueue 15-emitters that border a non-15 transparent voxel (skips ~80%+ of BFS pops).
    let mut raw = [0u8; 4096];
    let mut lit_count = 0usize;
    let mut queue_buf = std::mem::MaybeUninit::<[u16; 4096]>::uninit();
    let queue: &mut [u16; 4096] = unsafe { queue_buf.assume_init_mut() };
    let mut head = 0usize;
    let mut tail = 0usize;

    for z in 0..16usize {
        let z_off = z << 4;
        for x in 0..16usize {
            let surf = min_y + world_surface[z_off + x] as i32;
            for ly in (0..16usize).rev() {
                let wy = section_base_y + ly as i32;
                let idx = (ly << 8) | z_off | x;
                let blk = blocks[idx];
                if wy > surf && blk == air_id {
                    raw[idx] = 15;
                    lit_count += 1;
                } else if !is_light_transparent(blk, air_id, water_id) {
                    break;
                }
            }
        }
    }

    // Fast exit: no open-sky voxels in this section -> all 0.
    if lit_count == 0 {
        out_nibbles.fill(0x00);
        return;
    }
    // Fast exit: entire section is open-sky air -> all 15.
    if lit_count == 4096 {
        out_nibbles.fill(0xFF);
        return;
    }

    // Enqueue only boundary 15-emitters adjacent to a dark transparent voxel.
    for z in 0..16usize {
        let z_off = z << 4;
        for x in 0..16usize {
            let surf = min_y + world_surface[z_off + x] as i32;
            let start_ly = (surf + 1 - section_base_y).clamp(0, 16) as usize;
            for ly in start_ly..16usize {
                let idx = (ly << 8) | z_off | x;
                if raw[idx] != 15 {
                    continue;
                }
                let boundary =
                    (x > 0 && raw[idx - 1] == 0 && is_light_transparent(blocks[idx - 1], air_id, water_id))
                    || (x < 15 && raw[idx + 1] == 0 && is_light_transparent(blocks[idx + 1], air_id, water_id))
                    || (z > 0 && raw[idx - 16] == 0 && is_light_transparent(blocks[idx - 16], air_id, water_id))
                    || (z < 15 && raw[idx + 16] == 0 && is_light_transparent(blocks[idx + 16], air_id, water_id))
                    || (ly > 0 && raw[idx - 256] == 0 && is_light_transparent(blocks[idx - 256], air_id, water_id));
                if boundary {
                    queue[tail] = idx as u16;
                    tail += 1;
                }
            }
        }
    }

    // Pass 2: Full 6-neighbor (±X, ±Y, ±Z) iterative BFS flood-fill to convergence
    // (exact Manhattan attenuation matching Minecraft's SkyLightEngine in air cells).
    while head != tail {
        let idx = queue[head] as usize;
        head = (head + 1) & 4095;
        let lvl = raw[idx];
        if lvl <= 1 {
            continue;
        }
        let next = lvl - 1;
        let x = idx & 15;
        let z = (idx >> 4) & 15;
        let y = (idx >> 8) & 15;

        // -X
        if x > 0 {
            let ni = idx - 1;
            if is_light_transparent(blocks[ni], air_id, water_id) && raw[ni] < next {
                raw[ni] = next;
                queue[tail] = ni as u16;
                tail = (tail + 1) & 4095;
            }
        }
        // +X
        if x < 15 {
            let ni = idx + 1;
            if is_light_transparent(blocks[ni], air_id, water_id) && raw[ni] < next {
                raw[ni] = next;
                queue[tail] = ni as u16;
                tail = (tail + 1) & 4095;
            }
        }
        // -Z
        if z > 0 {
            let ni = idx - 16;
            if is_light_transparent(blocks[ni], air_id, water_id) && raw[ni] < next {
                raw[ni] = next;
                queue[tail] = ni as u16;
                tail = (tail + 1) & 4095;
            }
        }
        // +Z
        if z < 15 {
            let ni = idx + 16;
            if is_light_transparent(blocks[ni], air_id, water_id) && raw[ni] < next {
                raw[ni] = next;
                queue[tail] = ni as u16;
                tail = (tail + 1) & 4095;
            }
        }
        // -Y (direct downward propagation in open air stays attenuated by 1 when under overhang)
        if y > 0 {
            let ni = idx - 256;
            if is_light_transparent(blocks[ni], air_id, water_id) && raw[ni] < next {
                raw[ni] = next;
                queue[tail] = ni as u16;
                tail = (tail + 1) & 4095;
            }
        }
        // +Y
        if y < 15 {
            let ni = idx + 256;
            if is_light_transparent(blocks[ni], air_id, water_id) && raw[ni] < next {
                raw[ni] = next;
                queue[tail] = ni as u16;
                tail = (tail + 1) & 4095;
            }
        }
    }

    // Pack 4-bit nibbles (2 voxels per byte)
    for i in 0..2048usize {
        let base = i << 1;
        out_nibbles[i] = raw[base] | (raw[base + 1] << 4);
    }
}
