//! Exact Minecraft 26.3 Overworld biome registry (all 56 biomes from
//! `server-26.3.jar`'s `data/minecraft/tags/worldgen/biome/is_overworld.json`)
//! and 1:1 `OverworldBiomeBuilder` 6D `Climate::ParameterPoint` table +
//! quantized squared-distance fitness search (matching `net.minecraft.world.level.biome.Climate`).

use std::sync::OnceLock;

pub const OVERWORLD_BIOME_NAMES: [&str; 56] = [
    "minecraft:mushroom_fields",         // 0
    "minecraft:deep_frozen_ocean",       // 1
    "minecraft:frozen_ocean",            // 2
    "minecraft:deep_cold_ocean",         // 3
    "minecraft:cold_ocean",              // 4
    "minecraft:deep_ocean",              // 5
    "minecraft:ocean",                   // 6
    "minecraft:deep_lukewarm_ocean",     // 7
    "minecraft:lukewarm_ocean",          // 8
    "minecraft:warm_ocean",              // 9
    "minecraft:stony_shore",             // 10
    "minecraft:swamp",                   // 11
    "minecraft:mangrove_swamp",          // 12
    "minecraft:snowy_slopes",            // 13
    "minecraft:snowy_plains",            // 14
    "minecraft:snowy_beach",             // 15
    "minecraft:windswept_gravelly_hills",// 16
    "minecraft:grove",                   // 17
    "minecraft:windswept_hills",         // 18
    "minecraft:snowy_taiga",             // 19
    "minecraft:windswept_forest",        // 20
    "minecraft:taiga",                   // 21
    "minecraft:plains",                  // 22
    "minecraft:meadow",                  // 23
    "minecraft:beach",                   // 24
    "minecraft:forest",                  // 25
    "minecraft:old_growth_spruce_taiga", // 26
    "minecraft:flower_forest",           // 27
    "minecraft:birch_forest",            // 28
    "minecraft:dark_forest",             // 29
    "minecraft:pale_garden",             // 30
    "minecraft:savanna_plateau",         // 31
    "minecraft:savanna",                 // 32
    "minecraft:jungle",                  // 33
    "minecraft:badlands",                // 34
    "minecraft:desert",                  // 35
    "minecraft:wooded_badlands",         // 36
    "minecraft:jagged_peaks",            // 37
    "minecraft:stony_peaks",             // 38
    "minecraft:frozen_river",            // 39
    "minecraft:river",                   // 40
    "minecraft:ice_spikes",              // 41
    "minecraft:dappled_forest",          // 42
    "minecraft:old_growth_pine_taiga",   // 43
    "minecraft:sunflower_plains",        // 44
    "minecraft:old_growth_birch_forest", // 45
    "minecraft:sparse_jungle",           // 46
    "minecraft:bamboo_jungle",           // 47
    "minecraft:eroded_badlands",         // 48
    "minecraft:windswept_savanna",       // 49
    "minecraft:cherry_grove",            // 50
    "minecraft:frozen_peaks",            // 51
    "minecraft:dripstone_caves",         // 52
    "minecraft:lush_caves",              // 53
    "minecraft:sulfur_caves",            // 54
    "minecraft:deep_dark",               // 55
];

// Biome ID constants matching OVERWORLD_BIOME_NAMES
const MUSHROOM_FIELDS: u8 = 0;
const DEEP_FROZEN_OCEAN: u8 = 1;
const FROZEN_OCEAN: u8 = 2;
const DEEP_COLD_OCEAN: u8 = 3;
const COLD_OCEAN: u8 = 4;
const DEEP_OCEAN: u8 = 5;
const OCEAN: u8 = 6;
const DEEP_LUKEWARM_OCEAN: u8 = 7;
const LUKEWARM_OCEAN: u8 = 8;
const WARM_OCEAN: u8 = 9;
const STONY_SHORE: u8 = 10;
const SWAMP: u8 = 11;
const MANGROVE_SWAMP: u8 = 12;
const SNOWY_SLOPES: u8 = 13;
const SNOWY_PLAINS: u8 = 14;
const SNOWY_BEACH: u8 = 15;
const WINDSWEPT_GRAVELLY_HILLS: u8 = 16;
const GROVE: u8 = 17;
const WINDSWEPT_HILLS: u8 = 18;
const SNOWY_TAIGA: u8 = 19;
const WINDSWEPT_FOREST: u8 = 20;
const TAIGA: u8 = 21;
const PLAINS: u8 = 22;
const MEADOW: u8 = 23;
const BEACH: u8 = 24;
const FOREST: u8 = 25;
const OLD_GROWTH_SPRUCE_TAIGA: u8 = 26;
const FLOWER_FOREST: u8 = 27;
const BIRCH_FOREST: u8 = 28;
const DARK_FOREST: u8 = 29;
const PALE_GARDEN: u8 = 30;
const SAVANNA_PLATEAU: u8 = 31;
const SAVANNA: u8 = 32;
const JUNGLE: u8 = 33;
const BADLANDS: u8 = 34;
const DESERT: u8 = 35;
const WOODED_BADLANDS: u8 = 36;
const JAGGED_PEAKS: u8 = 37;
const STONY_PEAKS: u8 = 38;
const FROZEN_RIVER: u8 = 39;
const RIVER: u8 = 40;
const ICE_SPIKES: u8 = 41;
const DAPPLED_FOREST: u8 = 42;
const OLD_GROWTH_PINE_TAIGA: u8 = 43;
const SUNFLOWER_PLAINS: u8 = 44;
const OLD_GROWTH_BIRCH_FOREST: u8 = 45;
const SPARSE_JUNGLE: u8 = 46;
const BAMBOO_JUNGLE: u8 = 47;
const ERODED_BADLANDS: u8 = 48;
const WINDSWEPT_SAVANNA: u8 = 49;
const CHERRY_GROVE: u8 = 50;
const FROZEN_PEAKS: u8 = 51;
const DRIPSTONE_CAVES: u8 = 52;
const LUSH_CAVES: u8 = 53;
const SULFUR_CAVES: u8 = 54;
const DEEP_DARK: u8 = 55;
const NONE: u8 = 255;

#[derive(Clone, Copy, Debug)]
struct Param {
    min: i64,
    max: i64,
}

impl Param {
    #[inline(always)]
    const fn quantize(v: f32) -> i64 {
        (v * 10000.0) as i64
    }
    #[inline(always)]
    fn span(min: f32, max: f32) -> Self {
        Self { min: Self::quantize(min), max: Self::quantize(max) }
    }
    #[inline(always)]
    fn span_p(a: Self, b: Self) -> Self {
        Self { min: a.min, max: b.max }
    }
    #[inline(always)]
    fn point(v: f32) -> Self {
        let q = Self::quantize(v);
        Self { min: q, max: q }
    }

}

#[derive(Clone, Copy, Debug)]
struct BiomePoint {
    t: Param,
    h: Param,
    c: Param,
    e: Param,
    d: Param,
    w: Param,
    offset: i64,
    biome: u8,
}



// Exact tables extracted from net.minecraft.world.level.biome.OverworldBiomeBuilder (server-26.3.jar)
const OCEANS: [[u8; 5]; 2] = [
    [DEEP_FROZEN_OCEAN, DEEP_COLD_OCEAN, DEEP_OCEAN, DEEP_LUKEWARM_OCEAN, WARM_OCEAN],
    [FROZEN_OCEAN, COLD_OCEAN, OCEAN, LUKEWARM_OCEAN, WARM_OCEAN],
];

const MIDDLE_BIOMES: [[u8; 5]; 5] = [
    [SNOWY_PLAINS, SNOWY_PLAINS, SNOWY_PLAINS, SNOWY_TAIGA, TAIGA],
    [PLAINS, PLAINS, FOREST, TAIGA, OLD_GROWTH_SPRUCE_TAIGA],
    [FLOWER_FOREST, PLAINS, FOREST, BIRCH_FOREST, DARK_FOREST],
    [SAVANNA, SAVANNA, FOREST, JUNGLE, JUNGLE],
    [DESERT, DESERT, DESERT, DESERT, DESERT],
];

const MIDDLE_BIOMES_VARIANT: [[u8; 5]; 5] = [
    [ICE_SPIKES, NONE, SNOWY_TAIGA, NONE, NONE],
    [DAPPLED_FOREST, NONE, NONE, NONE, OLD_GROWTH_PINE_TAIGA],
    [SUNFLOWER_PLAINS, NONE, NONE, OLD_GROWTH_BIRCH_FOREST, NONE],
    [NONE, NONE, PLAINS, SPARSE_JUNGLE, BAMBOO_JUNGLE],
    [NONE, NONE, NONE, NONE, NONE],
];

const PLATEAU_BIOMES: [[u8; 5]; 5] = [
    [SNOWY_PLAINS, SNOWY_PLAINS, SNOWY_PLAINS, SNOWY_TAIGA, SNOWY_TAIGA],
    [MEADOW, MEADOW, FOREST, TAIGA, OLD_GROWTH_SPRUCE_TAIGA],
    [MEADOW, MEADOW, MEADOW, MEADOW, PALE_GARDEN],
    [SAVANNA_PLATEAU, SAVANNA_PLATEAU, FOREST, FOREST, JUNGLE],
    [BADLANDS, BADLANDS, BADLANDS, WOODED_BADLANDS, WOODED_BADLANDS],
];

const PLATEAU_BIOMES_VARIANT: [[u8; 5]; 5] = [
    [ICE_SPIKES, NONE, NONE, NONE, NONE],
    [CHERRY_GROVE, NONE, MEADOW, MEADOW, OLD_GROWTH_PINE_TAIGA],
    [CHERRY_GROVE, CHERRY_GROVE, FOREST, BIRCH_FOREST, NONE],
    [NONE, NONE, NONE, NONE, NONE],
    [ERODED_BADLANDS, ERODED_BADLANDS, NONE, NONE, NONE],
];

const SHATTERED_BIOMES: [[u8; 5]; 5] = [
    [WINDSWEPT_GRAVELLY_HILLS, WINDSWEPT_GRAVELLY_HILLS, WINDSWEPT_HILLS, WINDSWEPT_FOREST, WINDSWEPT_FOREST],
    [WINDSWEPT_GRAVELLY_HILLS, WINDSWEPT_GRAVELLY_HILLS, WINDSWEPT_HILLS, WINDSWEPT_FOREST, WINDSWEPT_FOREST],
    [WINDSWEPT_HILLS, WINDSWEPT_HILLS, WINDSWEPT_HILLS, WINDSWEPT_FOREST, WINDSWEPT_FOREST],
    [NONE, NONE, NONE, NONE, NONE],
    [NONE, NONE, NONE, NONE, NONE],
];

#[inline]
fn pick_middle(ti: usize, hi: usize, w: Param) -> u8 {
    if w.max < 0 {
        MIDDLE_BIOMES[ti][hi]
    } else {
        let v = MIDDLE_BIOMES_VARIANT[ti][hi];
        if v != NONE { v } else { MIDDLE_BIOMES[ti][hi] }
    }
}

#[inline]
fn pick_badlands(hi: usize, w: Param) -> u8 {
    if hi < 2 {
        if w.max < 0 { BADLANDS } else { ERODED_BADLANDS }
    } else if hi < 3 {
        BADLANDS
    } else {
        WOODED_BADLANDS
    }
}

#[inline]
fn pick_middle_or_badlands(ti: usize, hi: usize, w: Param) -> u8 {
    if ti == 4 { pick_badlands(hi, w) } else { pick_middle(ti, hi, w) }
}

#[inline]
fn pick_plateau(ti: usize, hi: usize, w: Param) -> u8 {
    if w.max >= 0 {
        let v = PLATEAU_BIOMES_VARIANT[ti][hi];
        if v != NONE { return v; }
    }
    PLATEAU_BIOMES[ti][hi]
}

#[inline]
fn pick_slope(ti: usize, hi: usize, w: Param) -> u8 {
    if ti >= 3 {
        pick_plateau(ti, hi, w)
    } else if hi <= 1 {
        SNOWY_SLOPES
    } else {
        GROVE
    }
}

#[inline]
fn pick_middle_or_badlands_or_slope(ti: usize, hi: usize, w: Param) -> u8 {
    if ti == 0 {
        pick_slope(ti, hi, w)
    } else {
        pick_middle_or_badlands(ti, hi, w)
    }
}

#[inline]
fn maybe_windswept_savanna(ti: usize, hi: usize, w: Param, fallback: u8) -> u8 {
    if ti > 1 && hi < 4 && w.max >= 0 { WINDSWEPT_SAVANNA } else { fallback }
}

#[inline]
fn pick_shattered(ti: usize, hi: usize, w: Param) -> u8 {
    let s = SHATTERED_BIOMES[ti][hi];
    if s != NONE { s } else { pick_middle(ti, hi, w) }
}

#[inline]
fn pick_shattered_coast(ti: usize, hi: usize, w: Param) -> u8 {
    let b = pick_middle(ti, hi, w);
    maybe_windswept_savanna(ti, hi, w, b)
}

#[inline]
fn pick_beach(ti: usize, _hi: usize) -> u8 {
    if ti == 0 { SNOWY_BEACH } else if ti == 4 { DESERT } else { BEACH }
}

#[inline]
fn pick_peak(ti: usize, hi: usize, w: Param) -> u8 {
    if ti <= 2 {
        if w.max < 0 { JAGGED_PEAKS } else { FROZEN_PEAKS }
    } else if ti == 3 {
        STONY_PEAKS
    } else {
        pick_badlands(hi, w)
    }
}

struct Builder {
    out: Vec<BiomePoint>,
    full: Param,
    temps: [Param; 5],
    hums: [Param; 5],
    eros: [Param; 7],
    frozen: Param,
    unfrozen: Param,
    mushroom_c: Param,
    deep_ocean_c: Param,
    ocean_c: Param,
    coast_c: Param,
    inland_c: Param,
    near_inland_c: Param,
    mid_inland_c: Param,
    far_inland_c: Param,
}

impl Builder {
    fn new() -> Self {
        let temps = [
            Param::span(-1.0, -0.45),
            Param::span(-0.45, -0.15),
            Param::span(-0.15, 0.2),
            Param::span(0.2, 0.55),
            Param::span(0.55, 1.0),
        ];
        Self {
            out: Vec::with_capacity(8192),
            full: Param::span(-1.0, 1.0),
            temps,
            hums: [
                Param::span(-1.0, -0.35),
                Param::span(-0.35, -0.1),
                Param::span(-0.1, 0.1),
                Param::span(0.1, 0.3),
                Param::span(0.3, 1.0),
            ],
            eros: [
                Param::span(-1.0, -0.78),
                Param::span(-0.78, -0.375),
                Param::span(-0.375, -0.2225),
                Param::span(-0.2225, 0.05),
                Param::span(0.05, 0.45),
                Param::span(0.45, 0.55),
                Param::span(0.55, 1.0),
            ],
            frozen: temps[0],
            unfrozen: Param::span_p(temps[1], temps[4]),
            mushroom_c: Param::span(-1.2, -1.05),
            deep_ocean_c: Param::span(-1.05, -0.455),
            ocean_c: Param::span(-0.455, -0.19),
            coast_c: Param::span(-0.19, -0.11),
            inland_c: Param::span(-0.11, 0.55),
            near_inland_c: Param::span(-0.11, 0.03),
            mid_inland_c: Param::span(0.03, 0.3),
            far_inland_c: Param::span(0.3, 1.0),
        }
    }

    #[inline]
    fn add_surface(&mut self, t: Param, h: Param, c: Param, e: Param, w: Param, offset: f32, biome: u8) {
        let off = Param::quantize(offset);
        self.out.push(BiomePoint { t, h, c, e, d: Param::point(0.0), w, offset: off, biome });
        self.out.push(BiomePoint { t, h, c, e, d: Param::point(1.0), w, offset: off, biome });
    }

    #[inline]
    fn add_underground(&mut self, t: Param, h: Param, c: Param, e: Param, w: Param, offset: f32, biome: u8) {
        self.out.push(BiomePoint {
            t, h, c, e, d: Param::span(0.2, 0.9), w, offset: Param::quantize(offset), biome,
        });
    }

    #[inline]
    fn add_bottom(&mut self, t: Param, h: Param, c: Param, e: Param, w: Param, offset: f32, biome: u8) {
        self.out.push(BiomePoint {
            t, h, c, e, d: Param::point(1.1), w, offset: Param::quantize(offset), biome,
        });
    }

    fn build(mut self) -> Vec<BiomePoint> {
        let full = self.full;
        // 1. Off-coast biomes (Mushroom Fields + 2x5 Oceans)
        self.add_surface(full, full, self.mushroom_c, full, full, 0.0, MUSHROOM_FIELDS);
        for ti in 0..5 {
            self.add_surface(self.temps[ti], full, self.deep_ocean_c, full, full, 0.0, OCEANS[0][ti]);
            self.add_surface(self.temps[ti], full, self.ocean_c, full, full, 0.0, OCEANS[1][ti]);
        }

        // 2. Inland slices matching OverworldBiomeBuilder weirdness bands
        let w_slices: &[(u8, f32, f32)] = &[
            (0, -1.0, -0.93333334), // mid (neg)
            (1, -0.93333334, -0.7666667), // high (neg)
            (2, -0.7666667, -0.56666666), // peaks (neg)
            (1, -0.56666666, -0.4), // high (neg)
            (0, -0.4, -0.26666668), // mid (neg)
            (3, -0.26666668, -0.05), // low (neg)
            (4, -0.05, 0.05), // valleys
            (3, 0.05, 0.26666668), // low (pos)
            (0, 0.26666668, 0.4), // mid (pos)
            (1, 0.4, 0.56666666), // high (pos)
            (2, 0.56666666, 0.7666667), // peaks (pos)
            (1, 0.7666667, 0.93333334), // high (pos)
            (0, 0.93333334, 1.0), // mid (pos)
        ];

        for &(kind, w0, w1) in w_slices {
            let w = Param::span(w0, w1);
            match kind {
                0 => self.add_mid_slice(w),
                1 => self.add_high_slice(w),
                2 => self.add_peaks(w),
                3 => self.add_low_slice(w),
                _ => self.add_valleys(w),
            }
        }

        // 3. Underground & bottom biomes (exact server-26.3.jar thresholds incl. SULFUR_CAVES)
        self.add_underground(full, full, Param::span(0.8, 1.0), full, full, 0.0, DRIPSTONE_CAVES);
        self.add_underground(full, Param::span(0.7, 1.0), full, full, full, 0.0, LUSH_CAVES);
        self.add_underground(
            full,
            full,
            Param::span_p(self.coast_c, self.inland_c),
            Param::span_p(self.eros[5], self.eros[6]),
            Param::span(-1.1, -0.85),
            0.0,
            SULFUR_CAVES,
        );
        self.add_bottom(full, full, full, Param::span_p(self.eros[0], self.eros[1]), full, 0.0, DEEP_DARK);

        self.out
    }

    fn add_peaks(&mut self, w: Param) {
        let e = self.eros;
        for ti in 0..5 {
            let t = self.temps[ti];
            for hi in 0..5 {
                let h = self.hums[hi];
                let mb = pick_middle(ti, hi, w);
                let mb_bad = pick_middle_or_badlands(ti, hi, w);
                let mb_bad_slope = pick_middle_or_badlands_or_slope(ti, hi, w);
                let plat = pick_plateau(ti, hi, w);
                let shat = pick_shattered(ti, hi, w);
                let peak = pick_peak(ti, hi, w);
                let slope = pick_slope(ti, hi, w);
                let beach_shat = maybe_windswept_savanna(ti, hi, w, shat);

                self.add_surface(t, h, Param::span_p(self.coast_c, self.far_inland_c), e[0], w, 0.0, peak);
                self.add_surface(t, h, Param::span_p(self.coast_c, self.near_inland_c), e[1], w, 0.0, slope);
                self.add_surface(t, h, Param::span_p(self.mid_inland_c, self.far_inland_c), e[1], w, 0.0, peak);
                self.add_surface(t, h, Param::span_p(self.coast_c, self.near_inland_c), Param::span_p(e[2], e[3]), w, 0.0, mb);
                self.add_surface(t, h, Param::span_p(self.mid_inland_c, self.far_inland_c), e[2], w, 0.0, plat);
                self.add_surface(t, h, self.mid_inland_c, e[3], w, 0.0, mb_bad);
                self.add_surface(t, h, self.far_inland_c, e[3], w, 0.0, plat);
                self.add_surface(t, h, Param::span_p(self.coast_c, self.far_inland_c), e[4], w, 0.0, mb);
                self.add_surface(t, h, Param::span_p(self.coast_c, self.near_inland_c), e[5], w, 0.0, beach_shat);
                self.add_surface(t, h, Param::span_p(self.mid_inland_c, self.far_inland_c), e[5], w, 0.0, shat);
                self.add_surface(t, h, Param::span_p(self.coast_c, self.far_inland_c), e[6], w, 0.0, mb_bad_slope);
            }
        }
    }

    fn add_high_slice(&mut self, w: Param) {
        let e = self.eros;
        for ti in 0..5 {
            let t = self.temps[ti];
            for hi in 0..5 {
                let h = self.hums[hi];
                let mb = pick_middle(ti, hi, w);
                let mb_bad = pick_middle_or_badlands(ti, hi, w);
                let mb_bad_slope = pick_middle_or_badlands_or_slope(ti, hi, w);
                let plat = pick_plateau(ti, hi, w);
                let shat = pick_shattered(ti, hi, w);
                let peak = pick_peak(ti, hi, w);
                let slope = pick_slope(ti, hi, w);
                let beach_shat = maybe_windswept_savanna(ti, hi, w, mb);

                self.add_surface(t, h, self.coast_c, Param::span_p(e[0], e[1]), w, 0.0, mb);
                self.add_surface(t, h, self.near_inland_c, e[0], w, 0.0, slope);
                self.add_surface(t, h, Param::span_p(self.mid_inland_c, self.far_inland_c), e[0], w, 0.0, peak);
                self.add_surface(t, h, self.near_inland_c, e[1], w, 0.0, mb_bad_slope);
                self.add_surface(t, h, Param::span_p(self.mid_inland_c, self.far_inland_c), e[1], w, 0.0, slope);
                self.add_surface(t, h, Param::span_p(self.coast_c, self.near_inland_c), Param::span_p(e[2], e[3]), w, 0.0, mb);
                self.add_surface(t, h, Param::span_p(self.mid_inland_c, self.far_inland_c), e[2], w, 0.0, plat);
                self.add_surface(t, h, self.mid_inland_c, e[3], w, 0.0, mb_bad);
                self.add_surface(t, h, self.far_inland_c, e[3], w, 0.0, plat);
                self.add_surface(t, h, Param::span_p(self.coast_c, self.far_inland_c), e[4], w, 0.0, mb);
                self.add_surface(t, h, Param::span_p(self.coast_c, self.near_inland_c), e[5], w, 0.0, beach_shat);
                self.add_surface(t, h, Param::span_p(self.mid_inland_c, self.far_inland_c), e[5], w, 0.0, shat);
                self.add_surface(t, h, Param::span_p(self.coast_c, self.far_inland_c), e[6], w, 0.0, mb);
            }
        }
    }

    fn add_mid_slice(&mut self, w: Param) {
        let e = self.eros;
        self.add_surface(self.full, self.full, self.coast_c, Param::span_p(e[0], e[2]), w, 0.0, STONY_SHORE);
        self.add_surface(self.temps[1], self.full, Param::span_p(self.near_inland_c, self.far_inland_c), e[6], w, 0.0, SWAMP);
        self.add_surface(self.temps[2], self.full, Param::span_p(self.near_inland_c, self.far_inland_c), e[6], w, 0.0, SWAMP);
        self.add_surface(self.temps[3], self.full, Param::span_p(self.near_inland_c, self.far_inland_c), e[6], w, 0.0, MANGROVE_SWAMP);
        self.add_surface(self.temps[4], self.full, Param::span_p(self.near_inland_c, self.far_inland_c), e[6], w, 0.0, MANGROVE_SWAMP);

        for ti in 0..5 {
            let t = self.temps[ti];
            for hi in 0..5 {
                let h = self.hums[hi];
                let mb = pick_middle(ti, hi, w);
                let mb_bad = pick_middle_or_badlands(ti, hi, w);
                let mb_bad_slope = pick_middle_or_badlands_or_slope(ti, hi, w);
                let shat = pick_shattered(ti, hi, w);
                let plat = pick_plateau(ti, hi, w);
                let beach = pick_beach(ti, hi);
                let beach_ws = maybe_windswept_savanna(ti, hi, w, mb);
                let coast_shat = pick_shattered_coast(ti, hi, w);
                let slope = pick_slope(ti, hi, w);

                self.add_surface(t, h, Param::span_p(self.near_inland_c, self.far_inland_c), e[0], w, 0.0, slope);
                self.add_surface(t, h, Param::span_p(self.near_inland_c, self.mid_inland_c), e[1], w, 0.0, mb_bad_slope);
                self.add_surface(t, h, self.far_inland_c, e[1], w, 0.0, if ti == 0 { slope } else { plat });
                self.add_surface(t, h, self.near_inland_c, e[2], w, 0.0, mb);
                self.add_surface(t, h, self.mid_inland_c, e[2], w, 0.0, mb_bad);
                self.add_surface(t, h, self.far_inland_c, e[2], w, 0.0, plat);
                self.add_surface(t, h, Param::span_p(self.coast_c, self.near_inland_c), e[3], w, 0.0, mb);
                self.add_surface(t, h, Param::span_p(self.mid_inland_c, self.far_inland_c), e[3], w, 0.0, mb_bad);
                if w.max < 0 {
                    self.add_surface(t, h, self.coast_c, e[4], w, 0.0, beach);
                    self.add_surface(t, h, Param::span_p(self.near_inland_c, self.far_inland_c), e[4], w, 0.0, mb);
                } else {
                    self.add_surface(t, h, Param::span_p(self.coast_c, self.far_inland_c), e[4], w, 0.0, mb);
                }
                self.add_surface(t, h, self.coast_c, e[5], w, 0.0, coast_shat);
                self.add_surface(t, h, self.near_inland_c, e[5], w, 0.0, beach_ws);
                self.add_surface(t, h, Param::span_p(self.mid_inland_c, self.far_inland_c), e[5], w, 0.0, shat);
                self.add_surface(t, h, self.coast_c, e[6], w, 0.0, beach);
                if ti == 0 {
                    self.add_surface(t, h, Param::span_p(self.near_inland_c, self.far_inland_c), e[6], w, 0.0, mb);
                }
            }
        }
    }

    fn add_low_slice(&mut self, w: Param) {
        let e = self.eros;
        self.add_surface(self.full, self.full, self.coast_c, Param::span_p(e[0], e[2]), w, 0.0, STONY_SHORE);
        self.add_surface(self.temps[1], self.full, Param::span_p(self.near_inland_c, self.far_inland_c), e[6], w, 0.0, SWAMP);
        self.add_surface(self.temps[2], self.full, Param::span_p(self.near_inland_c, self.far_inland_c), e[6], w, 0.0, SWAMP);
        self.add_surface(self.temps[3], self.full, Param::span_p(self.near_inland_c, self.far_inland_c), e[6], w, 0.0, MANGROVE_SWAMP);
        self.add_surface(self.temps[4], self.full, Param::span_p(self.near_inland_c, self.far_inland_c), e[6], w, 0.0, MANGROVE_SWAMP);

        for ti in 0..5 {
            let t = self.temps[ti];
            for hi in 0..5 {
                let h = self.hums[hi];
                let mb = pick_middle(ti, hi, w);
                let mb_bad = pick_middle_or_badlands(ti, hi, w);
                let mb_bad_slope = pick_middle_or_badlands_or_slope(ti, hi, w);
                let beach = pick_beach(ti, hi);
                let beach_ws = maybe_windswept_savanna(ti, hi, w, mb);
                let coast_shat = pick_shattered_coast(ti, hi, w);

                self.add_surface(t, h, self.near_inland_c, Param::span_p(e[0], e[1]), w, 0.0, mb_bad);
                self.add_surface(t, h, Param::span_p(self.mid_inland_c, self.far_inland_c), Param::span_p(e[0], e[1]), w, 0.0, mb_bad_slope);
                self.add_surface(t, h, self.near_inland_c, Param::span_p(e[2], e[3]), w, 0.0, mb);
                self.add_surface(t, h, Param::span_p(self.mid_inland_c, self.far_inland_c), Param::span_p(e[2], e[3]), w, 0.0, mb_bad);
                self.add_surface(t, h, self.coast_c, Param::span_p(e[3], e[4]), w, 0.0, beach);
                self.add_surface(t, h, Param::span_p(self.near_inland_c, self.far_inland_c), e[4], w, 0.0, mb);
                self.add_surface(t, h, self.coast_c, e[5], w, 0.0, coast_shat);
                self.add_surface(t, h, self.near_inland_c, e[5], w, 0.0, beach_ws);
                self.add_surface(t, h, Param::span_p(self.mid_inland_c, self.far_inland_c), e[5], w, 0.0, mb);
                self.add_surface(t, h, self.coast_c, e[6], w, 0.0, beach);
                if ti == 0 {
                    self.add_surface(t, h, Param::span_p(self.near_inland_c, self.far_inland_c), e[6], w, 0.0, mb);
                }
            }
        }
    }

    fn add_valleys(&mut self, w: Param) {
        let e = self.eros;
        self.add_surface(self.frozen, self.full, self.coast_c, Param::span_p(e[0], e[1]), w, 0.0, if w.max < 0 { STONY_SHORE } else { FROZEN_RIVER });
        self.add_surface(self.unfrozen, self.full, self.coast_c, Param::span_p(e[0], e[1]), w, 0.0, if w.max < 0 { STONY_SHORE } else { RIVER });
        self.add_surface(self.frozen, self.full, self.near_inland_c, Param::span_p(e[0], e[1]), w, 0.0, FROZEN_RIVER);
        self.add_surface(self.unfrozen, self.full, self.near_inland_c, Param::span_p(e[0], e[1]), w, 0.0, RIVER);
        self.add_surface(self.frozen, self.full, Param::span_p(self.coast_c, self.far_inland_c), Param::span_p(e[2], e[5]), w, 0.0, FROZEN_RIVER);
        self.add_surface(self.unfrozen, self.full, Param::span_p(self.coast_c, self.far_inland_c), Param::span_p(e[2], e[5]), w, 0.0, RIVER);
        self.add_surface(self.frozen, self.full, self.coast_c, e[6], w, 0.0, FROZEN_RIVER);
        self.add_surface(self.unfrozen, self.full, self.coast_c, e[6], w, 0.0, RIVER);
        self.add_surface(self.temps[1], self.full, Param::span_p(self.inland_c, self.far_inland_c), e[6], w, 0.0, SWAMP);
        self.add_surface(self.temps[2], self.full, Param::span_p(self.inland_c, self.far_inland_c), e[6], w, 0.0, SWAMP);
        self.add_surface(self.temps[3], self.full, Param::span_p(self.inland_c, self.far_inland_c), e[6], w, 0.0, MANGROVE_SWAMP);
        self.add_surface(self.temps[4], self.full, Param::span_p(self.inland_c, self.far_inland_c), e[6], w, 0.0, MANGROVE_SWAMP);
        self.add_surface(self.frozen, self.full, Param::span_p(self.inland_c, self.far_inland_c), e[6], w, 0.0, FROZEN_RIVER);

        for ti in 0..5 {
            let t = self.temps[ti];
            for hi in 0..5 {
                let h = self.hums[hi];
                let mb_bad = pick_middle_or_badlands(ti, hi, w);
                self.add_surface(t, h, Param::span_p(self.mid_inland_c, self.far_inland_c), Param::span_p(e[0], e[1]), w, 0.0, mb_bad);
            }
        }
    }
}

// Exact port of net.minecraft.world.level.biome.Climate$RTree (branching factor = 6)
// with 7D squared-distance bounding-box branch-and-bound pruning.
#[derive(Clone, Copy)]
struct Box7 {
    min: [i64; 7],
    max: [i64; 7],
}

impl Box7 {
    #[inline(always)]
    fn from_point(p: &BiomePoint) -> Self {
        Self {
            min: [p.t.min, p.h.min, p.c.min, p.e.min, p.d.min, p.w.min, p.offset],
            max: [p.t.max, p.h.max, p.c.max, p.e.max, p.d.max, p.w.max, p.offset],
        }
    }
    #[inline(always)]
    fn union(&mut self, other: &Box7) {
        for i in 0..7 {
            if other.min[i] < self.min[i] { self.min[i] = other.min[i]; }
            if other.max[i] > self.max[i] { self.max[i] = other.max[i]; }
        }
    }
    #[inline(always)]
    fn distance_sq(&self, q: &[i64; 7]) -> i64 {
        let mut sum = 0i64;
        for i in 0..7 {
            let d_max = q[i] - self.max[i];
            let d_min = self.min[i] - q[i];
            let d = if d_max > 0 { d_max } else if d_min > 0 { d_min } else { 0 };
            sum += d * d;
        }
        sum
    }
}

enum RNode {
    Leaf(Box7, u8),
    SubTree(Box7, Vec<RNode>),
}

impl RNode {
    #[inline(always)]
    fn bounds(&self) -> Box7 {
        match self {
            RNode::Leaf(b, _) | RNode::SubTree(b, _) => *b,
        }
    }
    #[inline(always)]
    fn bounds_ref(&self) -> &Box7 {
        match self {
            RNode::Leaf(b, _) | RNode::SubTree(b, _) => b,
        }
    }
}

const RTREE_MAX_CHILDREN: usize = 6;

fn build_rtree(mut nodes: Vec<RNode>) -> RNode {
    assert!(!nodes.is_empty());
    if nodes.len() == 1 {
        return nodes.pop().unwrap();
    }
    // Choose axis with minimum total bounding-box cost (matching Climate$RTree.build)
    let mut best_axis = 0usize;
    let mut best_cost = i128::MAX;
    for axis in 0..7 {
        nodes.sort_by_key(|n| {
            let b = n.bounds();
            b.min[axis] + b.max[axis]
        });
        let chunk_sz = (nodes.len() + RTREE_MAX_CHILDREN - 1) / RTREE_MAX_CHILDREN;
        let mut cost = 0i128;
        for chunk in nodes.chunks(chunk_sz) {
            let mut b = chunk[0].bounds();
            for item in &chunk[1..] {
                b.union(&item.bounds());
            }
            for i in 0..7 {
                cost += (b.max[i] - b.min[i]) as i128;
            }
        }
        if cost < best_cost {
            best_cost = cost;
            best_axis = axis;
        }
    }
    nodes.sort_by_key(|n| {
        let b = n.bounds();
        b.min[best_axis] + b.max[best_axis]
    });
    let chunk_sz = (nodes.len() + RTREE_MAX_CHILDREN - 1) / RTREE_MAX_CHILDREN;
    let mut children = Vec::with_capacity(RTREE_MAX_CHILDREN);
    while !nodes.is_empty() {
        let take = chunk_sz.min(nodes.len());
        let part: Vec<RNode> = nodes.drain(0..take).collect();
        children.push(build_rtree(part));
    }
    let mut total = children[0].bounds();
    for ch in &children[1..] {
        total.union(&ch.bounds());
    }
    RNode::SubTree(total, children)
}

#[inline]
fn search_rtree(node: &RNode, q: &[i64; 7], best_dist: &mut i64, best_biome: &mut u8) {
    match node {
        RNode::Leaf(b, biome) => {
            let d = b.distance_sq(q);
            if d < *best_dist {
                *best_dist = d;
                *best_biome = *biome;
            }
        }
        RNode::SubTree(b, children) => {
            if b.distance_sq(q) >= *best_dist {
                return;
            }
            for ch in children {
                if ch.bounds_ref().distance_sq(q) < *best_dist {
                    search_rtree(ch, q, best_dist, best_biome);
                    if *best_dist == 0 {
                        return;
                    }
                }
            }
        }
    }
}

static BIOME_RTREE: OnceLock<RNode> = OnceLock::new();

#[inline]
fn rtree() -> &'static RNode {
    BIOME_RTREE.get_or_init(|| {
        let pts = Builder::new().build();
        let leaves: Vec<RNode> = pts
            .iter()
            .map(|p| RNode::Leaf(Box7::from_point(p), p.biome))
            .collect();
        build_rtree(leaves)
    })
}

/// Exact 6D `Climate::ParameterPoint` nearest-neighbor lookup via `Climate::RTree`
/// matching `net.minecraft.world.level.biome.OverworldBiomeBuilder` (`server-26.3.jar`).
#[inline]
pub fn sample_overworld_biome_exact(
    temp: f64,
    hum: f64,
    cont: f64,
    ero: f64,
    depth: f64,
    weird: f64,
) -> u8 {
    let q = [
        (temp * 10000.0) as i64,
        (hum * 10000.0) as i64,
        (cont * 10000.0) as i64,
        (ero * 10000.0) as i64,
        (depth * 10000.0) as i64,
        (weird * 10000.0) as i64,
        0i64,
    ];
    let mut best_fit = i64::MAX;
    let mut best_biome = PLAINS;
    search_rtree(rtree(), &q, &mut best_fit, &mut best_biome);
    best_biome
}

/// Surface Overworld biome classifier backed by the exact `OverworldBiomeBuilder` 6D table (`depth = 0.0`).
#[inline]
pub fn classify_overworld_biome(
    temp: f64,
    hum: f64,
    cont: f64,
    ero: f64,
    weird: f64,
    _top_y: i32,
    _sea_level: i32,
) -> u16 {
    sample_overworld_biome_exact(temp, hum, cont, ero, 0.0, weird) as u16
}

/// Underground/cave biome classifier backed by the exact `OverworldBiomeBuilder` 6D table.
#[inline]
pub fn classify_cave_biome(
    temp: f64,
    hum: f64,
    cont: f64,
    ero: f64,
    weird: f64,
    wy: i32,
    surf_y: i32,
) -> Option<u16> {
    if wy > surf_y - 12 && wy > 32 {
        return None;
    }
    // Fast-path: skip 7D RTree when outside all 4 underground biome candidate regions
    let near_drip = cont >= 0.65;
    let near_lush = hum >= 0.55;
    let near_sulfur = ero >= 0.30 && weird <= -0.70;
    let near_deep_dark = wy <= -16 && ero <= -0.20;
    if !(near_drip || near_lush || near_sulfur || near_deep_dark) {
        return None;
    }
    static CAVE_LEAVES: OnceLock<Vec<(Box7, u8)>> = OnceLock::new();
    let cave_leaves = CAVE_LEAVES.get_or_init(|| {
        Builder::new()
            .build()
            .into_iter()
            .filter(|p| matches!(p.biome, DRIPSTONE_CAVES | LUSH_CAVES | SULFUR_CAVES | DEEP_DARK))
            .map(|p| (Box7::from_point(&p), p.biome))
            .collect()
    });
    let depth = if wy <= -16 {
        1.1
    } else {
        ((surf_y - wy).max(0) as f64 / 64.0).clamp(0.2, 0.9)
    };
    let q = [
        (temp * 10000.0) as i64,
        (hum * 10000.0) as i64,
        (cont * 10000.0) as i64,
        (ero * 10000.0) as i64,
        (depth * 10000.0) as i64,
        (weird * 10000.0) as i64,
        0i64,
    ];
    let mut best_cave = i64::MAX;
    let mut best_cave_biome = 0u8;
    for (b, biome) in cave_leaves {
        let d = b.distance_sq(&q);
        if d < best_cave {
            if d == 0 {
                return Some(*biome as u16);
            }
            best_cave = d;
            best_cave_biome = *biome;
        }
    }
    #[inline]
    fn any_non_cave_closer(node: &RNode, q: &[i64; 7], limit: i64) -> bool {
        match node {
            RNode::Leaf(b, biome) => {
                !matches!(*biome, DRIPSTONE_CAVES | LUSH_CAVES | SULFUR_CAVES | DEEP_DARK)
                    && b.distance_sq(q) < limit
            }
            RNode::SubTree(b, children) => {
                if b.distance_sq(q) >= limit {
                    return false;
                }
                for ch in children {
                    if ch.bounds_ref().distance_sq(q) < limit && any_non_cave_closer(ch, q, limit) {
                        return true;
                    }
                }
                false
            }
        }
    }
    if any_non_cave_closer(rtree(), &q, best_cave) {
        return None;
    }
    Some(best_cave_biome as u16)
}
