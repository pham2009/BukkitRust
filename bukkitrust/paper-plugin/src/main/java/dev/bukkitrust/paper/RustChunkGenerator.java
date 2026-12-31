package dev.bukkitrust.paper;

import dev.bukkitrust.bridge.ChunkBatchResult;
import dev.bukkitrust.bridge.NativeChunkEngine;
import org.bukkit.HeightMap;
import org.bukkit.Material;
import org.bukkit.World;
import org.bukkit.block.data.BlockData;
import org.bukkit.generator.ChunkGenerator;
import org.bukkit.generator.WorldInfo;

import java.util.Random;

/**
 * Paper 26.3 {@link ChunkGenerator} (v0.21.0):
 * <ul>
 *   <li>Uses Rust thread-local zero-alloc {@code bukkitrust_generate_one} with safe shutdown guard ({@code batch == null})</li>
 *   <li>Pre-caches {@link BlockData} and NMS {@code BlockState} handles ONCE (zero per-call {@code createBlockData()})</li>
 *   <li>Fast path: bulk bit-packs entire 16x16x16 sections into {@code SimpleBitStorage#getRaw()} {@code long[]}
 *       via {@link NmsSectionBridge#writeSectionBulk} (ZERO per-block {@code synchronized} locks!)</li>
 *   <li>Skips pure-air sections (~52.5% of chunk) with zero Java calls</li>
 *   <li>Fallback: {@code LevelChunkSection#setBlockState(..., false)} or pre-cached {@code BlockData} X-span RLE</li>
 * </ul>
 */
public final class RustChunkGenerator extends ChunkGenerator {

    private static final Material[] OVERWORLD_MATERIALS = {
            Material.AIR,          // 0
            Material.STONE,        // 1
            Material.DEEPSLATE,    // 2
            Material.DIRT,         // 3
            Material.GRASS_BLOCK,  // 4
            Material.SAND,         // 5
            Material.SANDSTONE,    // 6
            Material.SNOW_BLOCK,   // 7
            Material.GRAVEL,       // 8
            Material.WATER,        // 9
            Material.LAVA,         // 10
            Material.BEDROCK,           // 11
            Material.TERRACOTTA,        // 12
            Material.ORANGE_TERRACOTTA, // 13
            Material.WHITE_TERRACOTTA,  // 14
            Material.RED_SAND,          // 15
            Material.RED_SANDSTONE,     // 16
            Material.COARSE_DIRT,       // 17
            Material.PODZOL,            // 18
            Material.MYCELIUM,          // 19
            Material.MUD,               // 20
            Material.POWDER_SNOW,       // 21
            Material.ICE,               // 22
            Material.PACKED_ICE,        // 23
            Material.CALCITE            // 24
    };

    private static final Material[] NETHER_MATERIALS = {
            Material.AIR,            // 0
            Material.NETHERRACK,     // 1
            Material.SOUL_SAND,      // 2
            Material.CRIMSON_NYLIUM, // 3
            Material.WARPED_NYLIUM,  // 4
            Material.BASALT,         // 5
            Material.NETHERRACK,     // 6
            Material.NETHERRACK,     // 7
            Material.NETHERRACK,     // 8
            Material.LAVA,           // 9
            Material.LAVA,           // 10
            Material.BEDROCK         // 11
    };

    private static final ThreadLocal<DecodeScratch> TL_SCRATCH =
            ThreadLocal.withInitial(DecodeScratch::new);

    private static final class DecodeScratch {
        final int[] blocks = new int[4096];
        final int[] palette = new int[256];
        final int[] uniform = new int[1];
    }

    private final BukkitRustPlugin plugin;
    private volatile NativeChunkEngine engine;
    private volatile boolean seedSynced = false;
    private volatile Object cachedNmsLevel = null;
    private final NmsSectionBridge nms;
    private final NmsBeardBridge nmsBeard;
    private static final java.util.Map<String, Short> OVERWORLD_BIOME_IDS = createOverworldBiomeIds();
    private static java.util.Map<String, Short> createOverworldBiomeIds() {
        String[] names = {
                "minecraft:mushroom_fields", "minecraft:deep_frozen_ocean", "minecraft:frozen_ocean",
                "minecraft:deep_cold_ocean", "minecraft:cold_ocean", "minecraft:deep_ocean",
                "minecraft:ocean", "minecraft:deep_lukewarm_ocean", "minecraft:lukewarm_ocean",
                "minecraft:warm_ocean", "minecraft:stony_shore", "minecraft:swamp",
                "minecraft:mangrove_swamp", "minecraft:snowy_slopes", "minecraft:snowy_plains",
                "minecraft:snowy_beach", "minecraft:windswept_gravelly_hills", "minecraft:grove",
                "minecraft:windswept_hills", "minecraft:snowy_taiga", "minecraft:windswept_forest",
                "minecraft:taiga", "minecraft:plains", "minecraft:meadow",
                "minecraft:beach", "minecraft:forest", "minecraft:old_growth_spruce_taiga",
                "minecraft:flower_forest", "minecraft:birch_forest", "minecraft:dark_forest",
                "minecraft:pale_garden", "minecraft:savanna_plateau", "minecraft:savanna",
                "minecraft:jungle", "minecraft:badlands", "minecraft:desert",
                "minecraft:wooded_badlands", "minecraft:jagged_peaks", "minecraft:stony_peaks",
                "minecraft:frozen_river", "minecraft:river", "minecraft:ice_spikes",
                "minecraft:dappled_forest", "minecraft:old_growth_pine_taiga", "minecraft:sunflower_plains",
                "minecraft:old_growth_birch_forest", "minecraft:sparse_jungle", "minecraft:bamboo_jungle",
                "minecraft:eroded_badlands", "minecraft:windswept_savanna", "minecraft:cherry_grove",
                "minecraft:frozen_peaks", "minecraft:dripstone_caves", "minecraft:lush_caves",
                "minecraft:sulfur_caves", "minecraft:deep_dark"
        };
        java.util.HashMap<String, Short> m = new java.util.HashMap<>(names.length * 2);
        for (short i = 0; i < names.length; i++) {
            m.put(names[i], i);
        }
        return m;
    }

    private final ThreadLocal<short[]> tlBiomeGrid = ThreadLocal.withInitial(() -> new short[24 * 64]);
    private final ThreadLocal<int[][]> tlBeardHolder = ThreadLocal.withInitial(() -> new int[1][]);
    private final ThreadLocal<java.util.LinkedHashMap<Long, short[]>> tlHeightCache =
            ThreadLocal.withInitial(() -> new java.util.LinkedHashMap<>(48, 0.75f, true) {
                @Override
                protected boolean removeEldestEntry(java.util.Map.Entry<Long, short[]> eldest) {
                    return size() > 32;
                }
            });
    private final boolean enableDecorations;
    private final boolean enableStructures;

    private final BlockData[] overworldData;
    private final BlockData[] netherData;
    private final BlockData endStoneData;
    private final Object[] overworldNms;
    private final Object[] netherNms;
    private final Object[] endNms;
    private final Object endStoneNms;

    public RustChunkGenerator(
            BukkitRustPlugin plugin,
            NativeChunkEngine engine,
            NmsSectionBridge nms,
            NmsBeardBridge nmsBeard,
            boolean enableDecorations,
            boolean enableStructures
    ) {
        this.plugin = plugin;
        this.engine = engine;
        this.nms = nms;
        this.nmsBeard = nmsBeard;
        this.enableDecorations = enableDecorations;
        this.enableStructures = enableStructures;

        this.overworldData = new BlockData[OVERWORLD_MATERIALS.length];
        this.overworldNms = new Object[OVERWORLD_MATERIALS.length];
        for (int i = 0; i < OVERWORLD_MATERIALS.length; i++) {
            BlockData bd = OVERWORLD_MATERIALS[i].createBlockData();
            overworldData[i] = bd;
            overworldNms[i] = nms.toNmsState(bd);
        }

        this.netherData = new BlockData[NETHER_MATERIALS.length];
        this.netherNms = new Object[NETHER_MATERIALS.length];
        for (int i = 0; i < NETHER_MATERIALS.length; i++) {
            BlockData bd = NETHER_MATERIALS[i].createBlockData();
            netherData[i] = bd;
            netherNms[i] = nms.toNmsState(bd);
        }

        this.endStoneData = Material.END_STONE.createBlockData();
        this.endStoneNms = nms.toNmsState(endStoneData);
        this.endNms = new Object[]{overworldNms[0], endStoneNms};
    }

    @Override
    public boolean shouldGenerateNoise(WorldInfo worldInfo, Random random, int chunkX, int chunkZ) {
        return false; // Handled by Rust density VM
    }

    @Override
    public boolean shouldGenerateSurface(WorldInfo worldInfo, Random random, int chunkX, int chunkZ) {
        return false; // Handled by Rust surface pass
    }

    @Override
    public boolean shouldGenerateCaves(WorldInfo worldInfo, Random random, int chunkX, int chunkZ) {
        return false; // v0.41.0: Overworld 3D caves already in final_density; avoids carving flooded columns & 37s stall
    }

    @Override
    public boolean shouldGenerateBedrock() {
        return false; // Handled by Rust bedrock pass
    }

    @Override
    public boolean shouldGenerateDecorations() {
        return enableDecorations;
    }

    @Override
    public boolean shouldGenerateStructures() {
        return enableStructures;
    }

    @Override
    public int getBaseHeight(WorldInfo worldInfo, Random random, int x, int z, HeightMap heightMap) {
        NativeChunkEngine eng = this.engine;
        if (eng == null || eng.isShuttingDown()) {
            throw new UnsupportedOperationException("Rust engine unavailable");
        }
        int cx = x >> 4;
        int cz = z >> 4;
        long key = ((long) cx & 0xFFFFFFFFL) | (((long) cz & 0xFFFFFFFFL) << 32);
        java.util.LinkedHashMap<Long, short[]> cache = tlHeightCache.get();
        short[] packed = cache.get(key);
        if (packed == null) {
            ChunkBatchResult batch = eng.generateOne(cx, cz);
            if (batch == null) {
                throw new UnsupportedOperationException("Rust generateOne returned null");
            }
            ChunkBatchResult.ChunkView view = batch.readAllViews()[0];
            int minY = view.minY();
            // [0..255] = worldSurface (top solid or water + 1), [256..511] = oceanFloor (top solid + 1)
            packed = new short[512];
            for (int lz = 0; lz < 16; lz++) {
                for (int lx = 0; lx < 16; lx++) {
                    int idx = (lz << 4) | lx;
                    packed[idx] = (short) (minY + view.worldSurfaceHeightAt(lx, lz) + 1);
                    packed[256 + idx] = (short) (minY + view.oceanFloorHeightAt(lx, lz) + 1);
                }
            }
            cache.put(key, packed);
        }
        int localIdx = ((z & 15) << 4) | (x & 15);
        return (heightMap == HeightMap.OCEAN_FLOOR || heightMap == HeightMap.OCEAN_FLOOR_WG)
                ? packed[256 + localIdx]
                : packed[localIdx];
    }

    private BlockData mapBlockData(int id, World.Environment env) {
        if (env == World.Environment.NETHER) {
            return (id >= 0 && id < netherData.length) ? netherData[id] : netherData[1];
        }
        if (env == World.Environment.THE_END) {
            return id == 0 ? overworldData[0] : endStoneData;
        }
        return (id >= 0 && id < overworldData.length) ? overworldData[id] : overworldData[1];
    }

    private Object mapNmsState(int id, World.Environment env) {
        if (env == World.Environment.NETHER) {
            return (id >= 0 && id < netherNms.length) ? netherNms[id] : netherNms[1];
        }
        if (env == World.Environment.THE_END) {
            return id == 0 ? overworldNms[0] : endStoneNms;
        }
        return (id >= 0 && id < overworldNms.length) ? overworldNms[id] : overworldNms[1];
    }

    private Object[] nmsLutFor(World.Environment env) {
        if (env == World.Environment.NETHER) return netherNms;
        if (env == World.Environment.THE_END) return endNms;
        return overworldNms;
    }

    @Override
    public void generateNoise(WorldInfo worldInfo, Random random, int chunkX, int chunkZ, ChunkData chunkData) {
        if (!seedSynced) {
            synchronized (this) {
                if (!seedSynced) {
                    NativeChunkEngine synced = plugin.ensureSeed(worldInfo.getName(), worldInfo.getSeed());
                    if (synced != null) {
                        this.engine = synced;
                    }
                    this.seedSynced = true;
                }
            }
        }
        NativeChunkEngine eng = this.engine;
        // v0.21.0 shutdown guard: engine returns null safely once onDisable() starts shutting down
        if (eng == null || eng.isShuttingDown()) {
            return;
        }
        int pieceCount = 0;
        int[] pieces = null;
        if (nmsBeard != null && nmsBeard.isAvailable()) {
            int[][] holder = tlBeardHolder.get();
            holder[0] = null;
            Object lvl = this.cachedNmsLevel;
            if (lvl == null) {
                lvl = nmsBeard.resolveNmsLevel(worldInfo.getName());
                if (lvl != null) this.cachedNmsLevel = lvl;
            }
            pieceCount = nmsBeard.collectPieces(chunkData, lvl, chunkX, chunkZ, holder);
            pieces = holder[0];
        }
        short[] biomeIds = null;
        int biomeCount = 0;
        if (worldInfo.getEnvironment() == World.Environment.NORMAL) {
            int minYB = chunkData.getMinHeight();
            int secCount = (chunkData.getMaxHeight() - minYB) >> 4;
            if (secCount > 0) {
                biomeCount = secCount * 64;
                biomeIds = tlBiomeGrid.get();
                if (biomeIds.length < biomeCount) {
                    biomeIds = new short[biomeCount];
                    tlBiomeGrid.set(biomeIds);
                }
                // v0.52.0: Sample Paper BiomeSource on 4x4 surface grid (16 calls/chunk instead of 1,536!)
                // to stop ARM64 GC/CPU spikes; cave biomes use Rust's sentinel (-1) fallback.
                java.util.Arrays.fill(biomeIds, 0, biomeCount, (short) -1);
                int surfY = Math.max(minYB + 2, Math.min(chunkData.getMaxHeight() - 2, 64));
                int surfQ = (surfY - minYB) >> 2;
                int surfS = Math.min(secCount - 1, Math.max(0, surfQ >> 2));
                int surfQy = surfQ & 3;
                int baseOff = surfS * 64 + surfQy * 16;
                for (int qz = 0; qz < 4; qz++) {
                    int lz = (qz << 2) + 2;
                    for (int qx = 0; qx < 4; qx++) {
                        int lx = (qx << 2) + 2;
                        org.bukkit.block.Biome b = chunkData.getBiome(lx, surfY, lz);
                        Short mapped = (b != null) ? OVERWORLD_BIOME_IDS.get(b.getKey().toString()) : null;
                        short id = (mapped != null) ? mapped : (short) -1;
                        biomeIds[baseOff + qz * 4 + qx] = id;
                    }
                }
            }
        }
        ChunkBatchResult batch = (biomeCount > 0)
                ? eng.generateOneWithBeardAndBiomes(chunkX, chunkZ, pieces, pieceCount, biomeIds, biomeCount)
                : (pieceCount > 0
                        ? eng.generateOneWithBeard(chunkX, chunkZ, pieces, pieceCount)
                        : eng.generateOne(chunkX, chunkZ));
        if (batch == null) {
            return;
        }
        ChunkBatchResult.ChunkView view = batch.readAllViews()[0];
        DecodeScratch sc = TL_SCRATCH.get();
        World.Environment env = worldInfo.getEnvironment();
        Object[] nmsLut = nmsLutFor(env);

        int minY = view.minY();
        int maxH = chunkData.getMaxHeight();
        int sections = view.sectionCount();
        long secOff = view.firstSectionOffset();
        Object[] nmsSections = nms.isAvailable() ? nms.getSections(chunkData) : null;
        boolean tryBulk = nms.isBulkAvailable();

        for (int s = 0; s < sections; s++) {
            secOff = view.decodeSection(secOff, sc.blocks, sc.uniform, sc.palette);
            int secY = minY + (s << 4);
            if (secY >= maxH) {
                continue;
            }
            int secTop = Math.min(secY + 16, maxH);
            int yLimit = secTop - secY;

            // Fast path 1: pure-air section (~52.5% of chunk) -> zero Java calls!
            int uId = sc.uniform[0];
            if (uId == 0) {
                continue;
            }

            if (nmsSections != null && s < nmsSections.length && nmsSections[s] != null) {
                Object sec = nmsSections[s];

                // Fast path 2 (v0.21.0): bulk bit-pack straight into SimpleBitStorage long[] (0 per-block locks!)
                if (tryBulk && yLimit == 16 && nms.writeSectionBulk(sec, sc.blocks, uId, nmsLut, 0, nmsLut.length)) {
                    continue;
                }

                // Fallback 1: direct NMS LevelChunkSection#setBlockState(..., false)
                try {
                    if (uId > 0) {
                        Object st = mapNmsState(uId, env);
                        for (int ly = 0; ly < yLimit; ly++) {
                            for (int lz = 0; lz < 16; lz++) {
                                for (int lx = 0; lx < 16; lx++) {
                                    nms.setSectionBlockFast(sec, lx, ly, lz, st);
                                }
                            }
                        }
                    } else {
                        int[] blocks = sc.blocks;
                        for (int ly = 0; ly < yLimit; ly++) {
                            int yBase = ly << 8;
                            for (int lz = 0; lz < 16; lz++) {
                                int rowBase = yBase | (lz << 4);
                                for (int lx = 0; lx < 16; lx++) {
                                    int id = blocks[rowBase + lx];
                                    if (id != 0) {
                                        nms.setSectionBlockFast(sec, lx, ly, lz, mapNmsState(id, env));
                                    }
                                }
                            }
                        }
                    }
                    continue;
                } catch (Throwable ignored) {
                    // Fall through to pre-cached BlockData setRegion fallback
                }
            }

            // Fallback 2: pre-cached BlockData[] (zero Material.createBlockData()!) + X-span RLE
            if (uId > 0) {
                chunkData.setRegion(0, secY, 0, 16, secTop, 16, mapBlockData(uId, env));
                continue;
            }
            int[] blocks = sc.blocks;
            for (int ly = 0; ly < yLimit; ly++) {
                int wy = secY + ly;
                int yBase = ly << 8;
                for (int lz = 0; lz < 16; lz++) {
                    int rowBase = yBase | (lz << 4);
                    int lx = 0;
                    while (lx < 16) {
                        int id = blocks[rowBase + lx];
                        int start = lx++;
                        while (lx < 16 && blocks[rowBase + lx] == id) {
                            lx++;
                        }
                        if (id != 0) {
                            chunkData.setRegion(start, wy, lz, lx, wy + 1, lz + 1, mapBlockData(id, env));
                        }
                    }
                }
            }
        }
    }
}
