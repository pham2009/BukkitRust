//! Worldgen IR loader supporting multi-dimension generation (Overworld, Nether, The End)
//! and custom terrain datapacks.

use crate::density_vm::{Compiler, DensityProgram};
use crate::json;
use crate::aquifer::AquiferSampler;
use crate::material_rule::MaterialRuleSet;
use crate::noise::NormalNoise;
use crate::random::Xoroshiro128PlusPlus;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DimensionKind {
    Overworld,
    Nether,
    TheEnd,
}

#[derive(Clone, Debug)]
pub struct BlockPaletteIds {
    pub air: u32,
    pub stone: u32,
    pub deepslate: u32,
    pub dirt: u32,
    pub grass_block: u32,
    pub sand: u32,
    pub sandstone: u32,
    pub snow_block: u32,
    pub gravel: u32,
    pub water: u32,
    pub lava: u32,
    pub bedrock: u32,
    pub terracotta: u32,
    pub netherrack: u32,
    pub soul_sand: u32,
    pub basalt: u32,
    pub crimson_nylium: u32,
    pub warped_nylium: u32,
    pub end_stone: u32,
}

impl Default for BlockPaletteIds {
    fn default() -> Self {
        Self {
            air: 0,
            stone: 1,
            deepslate: 2,
            dirt: 3,
            grass_block: 4,
            sand: 5,
            sandstone: 6,
            snow_block: 7,
            gravel: 8,
            water: 9,
            lava: 10,
            bedrock: 11,
            terracotta: 12,
            netherrack: 13,
            soul_sand: 14,
            basalt: 15,
            crimson_nylium: 16,
            warped_nylium: 17,
            end_stone: 18,
        }
    }
}

#[derive(Clone, Debug)]
pub struct WorldgenIr {
    pub dimension: DimensionKind,
    pub seed: i64,
    pub min_y: i32,
    pub height: i32,
    pub sea_level: i32,
    pub lava_level: i32,
    pub size_horizontal: i32,
    pub size_vertical: i32,
    pub enable_caves: bool,
    pub noises: Vec<NormalNoise>,
    pub program: DensityProgram,
    pub material_rule: Option<MaterialRuleSet>,
    pub aquifer: Option<AquiferSampler>,
    pub blocks: BlockPaletteIds,
    pub biome_names: Vec<String>,
}

impl WorldgenIr {
    pub fn from_json(json_str: &str) -> Result<Self, String> {
        Self::from_json_with_seed(json_str, None)
    }

    pub fn from_json_with_seed(json_str: &str, seed_override: Option<i64>) -> Result<Self, String> {
        let root = json::parse(json_str)?;

        let dim_str = root
            .get("dimension")
            .and_then(|v| v.as_str())
            .unwrap_or("minecraft:overworld");
        let dimension = match dim_str.strip_prefix("minecraft:").unwrap_or(dim_str) {
            "the_nether" | "nether" => DimensionKind::Nether,
            "the_end" | "end" => DimensionKind::TheEnd,
            _ => DimensionKind::Overworld,
        };

        let seed = seed_override.unwrap_or_else(|| root.get("seed").and_then(|v| v.as_i64()).unwrap_or(0));
        let ns = root
            .get("noise_settings")
            .ok_or("IR missing 'noise_settings'")?;
        let default_min_y = match dimension {
            DimensionKind::Overworld => -64,
            DimensionKind::Nether | DimensionKind::TheEnd => 0,
        };
        let default_height = match dimension {
            DimensionKind::Overworld => 384,
            DimensionKind::Nether => 128,
            DimensionKind::TheEnd => 256,
        };
        let ns_noise = ns.get("noise");
        let min_y = ns
            .get("min_y")
            .or_else(|| ns_noise.and_then(|n| n.get("min_y")))
            .and_then(|v| v.as_i64())
            .unwrap_or(default_min_y) as i32;
        let height = ns
            .get("height")
            .or_else(|| ns_noise.and_then(|n| n.get("height")))
            .and_then(|v| v.as_i64())
            .unwrap_or(default_height) as i32;
        let sea_level = ns.get("sea_level").and_then(|v| v.as_i64()).unwrap_or(63) as i32;
        let lava_level = ns
            .get("lava_level")
            .and_then(|v| v.as_i64())
            .unwrap_or(match dimension {
                DimensionKind::Nether => 31,
                _ => -54,
            }) as i32;
        let size_horizontal = ns
            .get("size_horizontal")
            .and_then(|v| v.as_i64())
            .unwrap_or(1)
            .clamp(1, 4) as i32;
        let size_vertical = ns
            .get("size_vertical")
            .and_then(|v| v.as_i64())
            .unwrap_or(2)
            .clamp(1, 4) as i32;
        let enable_caves = ns
            .get("enable_caves")
            .and_then(|v| v.as_bool())
            .unwrap_or(dimension == DimensionKind::Overworld);

        if min_y % 16 != 0 || height <= 0 || height % 16 != 0 {
            return Err("min_y and height must be multiples of 16".to_string());
        }

        let mut base_rng = Xoroshiro128PlusPlus::from_i64(seed);
        let factory = base_rng.fork_positional();

        let mut noises = Vec::new();
        let mut noise_ids = HashMap::new();
        if let Some(noises_obj) = root.get("noises").and_then(|v| v.as_obj()) {
            for (name, spec) in noises_obj {
                let first_octave = spec
                    .get("firstOctave")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(-7) as i32;
                let amps: Vec<f64> = spec
                    .get("amplitudes")
                    .and_then(|v| v.as_arr())
                    .map(|a| a.iter().filter_map(|x| x.as_f64()).collect())
                    .unwrap_or_else(|| vec![1.0]);
                let idx = noises.len() as u16;
                let base_amp = spec.get("base_amplitude").and_then(|v| v.as_f64());
                let oct_count = spec
                    .get("octave_count")
                    .and_then(|v| v.as_i64())
                    .map(|x| x.max(1) as usize)
                    .unwrap_or_else(|| amps.len().max(1));
                let n = if let Some(ba) = base_amp {
                    NormalNoise::create_26_3(&factory, name, first_octave, ba, oct_count, &amps)
                } else {
                    NormalNoise::create(&factory, name, first_octave, &amps)
                };
                noises.push(n);
                noise_ids.insert(name.clone(), idx);
                if let Some(stripped) = name.strip_prefix("minecraft:") {
                    noise_ids.insert(stripped.to_string(), idx);
                }
            }
        }

        let mut defs = HashMap::new();
        if let Some(df_obj) = root.get("density_functions").and_then(|v| v.as_obj()) {
            for (k, v) in df_obj {
                defs.insert(k.clone(), v.clone());
                if let Some(stripped) = k.strip_prefix("minecraft:") {
                    defs.insert(stripped.to_string(), v.clone());
                }
            }
        }

        let router = ns
            .get("noise_router")
            .ok_or("noise_settings missing 'noise_router'")?;
        let mut compiler = Compiler::new(&noise_ids, &defs);
        compiler.set_terrain_rng(factory.from_hash_of("minecraft:terrain"));
        let compile_req = |c: &mut Compiler, key: &str| -> Result<u16, String> {
            let node = router
                .get(key)
                .ok_or_else(|| format!("noise_router missing '{key}'"))?;
            c.compile_node(node)
        };

        let final_density_reg = compile_req(&mut compiler, "final_density")?;
        let temperature_reg = compile_req(&mut compiler, "temperature")?;
        let vegetation_reg = compile_req(&mut compiler, "vegetation")?;
        let continents_reg = compile_req(&mut compiler, "continents")?;
        let erosion_reg = compile_req(&mut compiler, "erosion")?;
        let ridges_reg = compile_req(&mut compiler, "ridges")?;
        let depth_reg = compile_req(&mut compiler, "depth")?;
        let cave_cheese_reg = router
            .get("cave_cheese")
            .map(|n| compiler.compile_node(n))
            .transpose()?;
        let cave_spaghetti_reg = router
            .get("cave_spaghetti")
            .map(|n| compiler.compile_node(n))
            .transpose()?;

        let program = compiler.finalize(
            final_density_reg,
            temperature_reg,
            vegetation_reg,
            continents_reg,
            erosion_reg,
            ridges_reg,
            depth_reg,
            cave_cheese_reg,
            cave_spaghetti_reg,
        );

        let mut blocks = BlockPaletteIds::default();
        if let Some(pal) = root.get("block_palette").and_then(|v| v.as_obj()) {
            let get_id = |k: &str, default: u32| -> u32 {
                pal.get(k)
                    .or_else(|| pal.get(&format!("minecraft:{k}")))
                    .and_then(|v| v.as_i64())
                    .map(|x| x as u32)
                    .unwrap_or(default)
            };
            blocks.air = get_id("air", blocks.air);
            blocks.stone = get_id("stone", blocks.stone);
            blocks.deepslate = get_id("deepslate", blocks.deepslate);
            blocks.dirt = get_id("dirt", blocks.dirt);
            blocks.grass_block = get_id("grass_block", blocks.grass_block);
            blocks.sand = get_id("sand", blocks.sand);
            blocks.sandstone = get_id("sandstone", blocks.sandstone);
            blocks.snow_block = get_id("snow_block", blocks.snow_block);
            blocks.gravel = get_id("gravel", blocks.gravel);
            blocks.water = get_id("water", blocks.water);
            blocks.lava = get_id("lava", blocks.lava);
            blocks.bedrock = get_id("bedrock", blocks.bedrock);
            blocks.terracotta = get_id("terracotta", blocks.terracotta);
            blocks.netherrack = get_id("netherrack", blocks.netherrack);
            blocks.soul_sand = get_id("soul_sand", blocks.soul_sand);
            blocks.basalt = get_id("basalt", blocks.basalt);
            blocks.crimson_nylium = get_id("crimson_nylium", blocks.crimson_nylium);
            blocks.warped_nylium = get_id("warped_nylium", blocks.warped_nylium);
            blocks.end_stone = get_id("end_stone", blocks.end_stone);
        }

        let biome_names = match dimension {
            DimensionKind::Overworld => crate::biomes_26_3::OVERWORLD_BIOME_NAMES.to_vec(),
            DimensionKind::Nether => vec![
                "minecraft:nether_wastes",
                "minecraft:soul_sand_valley",
                "minecraft:crimson_forest",
                "minecraft:warped_forest",
                "minecraft:basalt_deltas",
            ],
            DimensionKind::TheEnd => vec![
                "minecraft:the_end",
                "minecraft:end_highlands",
                "minecraft:end_midlands",
                "minecraft:small_end_islands",
                "minecraft:end_barrens",
            ],
        }
        .into_iter()
        .map(String::from)
        .collect();

        let mut block_map = HashMap::new();
        block_map.insert("air".to_string(), blocks.air);
        block_map.insert("minecraft:air".to_string(), blocks.air);
        block_map.insert("stone".to_string(), blocks.stone);
        block_map.insert("minecraft:stone".to_string(), blocks.stone);
        block_map.insert("deepslate".to_string(), blocks.deepslate);
        block_map.insert("minecraft:deepslate".to_string(), blocks.deepslate);
        block_map.insert("dirt".to_string(), blocks.dirt);
        block_map.insert("minecraft:dirt".to_string(), blocks.dirt);
        block_map.insert("grass_block".to_string(), blocks.grass_block);
        block_map.insert("minecraft:grass_block".to_string(), blocks.grass_block);
        block_map.insert("sand".to_string(), blocks.sand);
        block_map.insert("minecraft:sand".to_string(), blocks.sand);
        block_map.insert("sandstone".to_string(), blocks.sandstone);
        block_map.insert("minecraft:sandstone".to_string(), blocks.sandstone);
        block_map.insert("snow_block".to_string(), blocks.snow_block);
        block_map.insert("minecraft:snow_block".to_string(), blocks.snow_block);
        block_map.insert("gravel".to_string(), blocks.gravel);
        block_map.insert("minecraft:gravel".to_string(), blocks.gravel);
        block_map.insert("water".to_string(), blocks.water);
        block_map.insert("minecraft:water".to_string(), blocks.water);
        block_map.insert("lava".to_string(), blocks.lava);
        block_map.insert("minecraft:lava".to_string(), blocks.lava);
        block_map.insert("bedrock".to_string(), blocks.bedrock);
        block_map.insert("minecraft:bedrock".to_string(), blocks.bedrock);
        block_map.insert("terracotta".to_string(), blocks.terracotta);
        block_map.insert("minecraft:terracotta".to_string(), blocks.terracotta);
        for (k, id) in [
            ("orange_terracotta", 13u32),
            ("white_terracotta", 14u32),
            ("red_sand", 15u32),
            ("red_sandstone", 16u32),
            ("coarse_dirt", 17u32),
            ("podzol", 18u32),
            ("mycelium", 19u32),
            ("mud", 20u32),
            ("powder_snow", 21u32),
            ("ice", 22u32),
            ("packed_ice", 23u32),
            ("calcite", 24u32),
        ] {
            block_map.insert(k.to_string(), id);
            block_map.insert(format!("minecraft:{k}"), id);
        }

        let material_rule = if let (Some(mr_key), Some(mr_obj)) = (
            ns.get("material_rule").and_then(|v| v.as_str()),
            root.get("material_rules").and_then(|v| v.as_obj()),
        ) {
            let mut mr_defs = HashMap::with_capacity(mr_obj.len() * 2);
            for (k, v) in mr_obj {
                mr_defs.insert(k.clone(), v.clone());
                if let Some(stripped) = k.strip_prefix("minecraft:") {
                    mr_defs.insert(stripped.to_string(), v.clone());
                }
            }
            MaterialRuleSet::compile(mr_key, &mr_defs, &factory, &noise_ids, &block_map)
        } else {
            None
        };

        let aquifer = if dimension == DimensionKind::Overworld {
            AquiferSampler::from_noises(&factory, &noise_ids, sea_level, lava_level)
        } else {
            None
        };

        Ok(Self {
            dimension,
            seed,
            min_y,
            height,
            sea_level,
            lava_level,
            size_horizontal,
            size_vertical,
            enable_caves,
            noises,
            program,
            material_rule,
            aquifer,
            blocks,
            biome_names,
        })
    }

    #[inline(always)]
    pub fn section_count(&self) -> usize {
        (self.height / 16) as usize
    }
}
