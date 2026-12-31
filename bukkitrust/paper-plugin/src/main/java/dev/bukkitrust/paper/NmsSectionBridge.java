package dev.bukkitrust.paper;

import org.bukkit.block.data.BlockData;
import org.bukkit.generator.ChunkGenerator;

import java.lang.invoke.MethodHandle;
import java.lang.invoke.MethodHandles;
import java.lang.invoke.MethodType;
import java.lang.reflect.Field;
import java.lang.reflect.Method;
import java.util.Arrays;

/**
 * Paper 26.3 zero-lock bulk section writer (v0.15.0).
 *
 * <p>Paper 26.3 wraps {@code PalettedContainer#getAndSet/set} in {@code synchronized},
 * meaning per-block {@code setBlockState} acquires up to 40,000+ monitor locks per chunk!
 * {@link #writeSectionBulk} bypasses ALL per-block locks and reflective calls by:</p>
 * <ol>
 *   <li>Pre-registering only the unique block states in the section palette (<= 13 calls/section)</li>
 *   <li>Bit-packing directly into the {@code SimpleBitStorage#getRaw()} {@code long[]} array (0 locks!)</li>
 *   <li>Calling {@code LevelChunkSection#recalcBlockCounts()} ONCE per non-air section</li>
 * </ol>
 * Falls back cleanly to {@code setBlockState(x, y, z, state, false)} or Bukkit {@code setRegion}.
 */
public final class NmsSectionBridge {

    private static final ThreadLocal<int[]> TL_PAL_MAP = ThreadLocal.withInitial(() -> new int[32]);

    private final boolean available;
    private final boolean bulkAvailable;
    private final MethodHandle fnGetHandle;
    private final MethodHandle fnGetSections;
    private final MethodHandle fnGetBlockState;
    private final MethodHandle fnSetBlockState;

    // Bulk PalettedContainer handles (zero per-block locks!)
    private final Method fnGetStates;
    private final Field fldContainerData;
    private final Field fldDataPalette;
    private final Field fldDataStorage;
    private final Method fnPaletteIdFor;
    private final Method fnGetBits;
    private final Method fnGetRaw;
    private final Method fnOnResize;
    private final Method fnRecalcBlockCounts;
    private final Object noResizeSentinel;

    private NmsSectionBridge(
            boolean available,
            boolean bulkAvailable,
            MethodHandle fnGetHandle,
            MethodHandle fnGetSections,
            MethodHandle fnGetBlockState,
            MethodHandle fnSetBlockState,
            Method fnGetStates,
            Field fldContainerData,
            Field fldDataPalette,
            Field fldDataStorage,
            Method fnPaletteIdFor,
            Method fnGetBits,
            Method fnGetRaw,
            Method fnOnResize,
            Method fnRecalcBlockCounts,
            Object noResizeSentinel
    ) {
        this.available = available;
        this.bulkAvailable = bulkAvailable;
        this.fnGetHandle = fnGetHandle;
        this.fnGetSections = fnGetSections;
        this.fnGetBlockState = fnGetBlockState;
        this.fnSetBlockState = fnSetBlockState;
        this.fnGetStates = fnGetStates;
        this.fldContainerData = fldContainerData;
        this.fldDataPalette = fldDataPalette;
        this.fldDataStorage = fldDataStorage;
        this.fnPaletteIdFor = fnPaletteIdFor;
        this.fnGetBits = fnGetBits;
        this.fnGetRaw = fnGetRaw;
        this.fnOnResize = fnOnResize;
        this.fnRecalcBlockCounts = fnRecalcBlockCounts;
        this.noResizeSentinel = noResizeSentinel;
    }

    public static NmsSectionBridge create() {
        MethodHandle getHandle = null, getSections = null, getState = null, setBlockState = null;
        boolean baseOk = false;
        try {
            MethodHandles.Lookup lookup = MethodHandles.publicLookup();
            Class<?> craftChunkData = Class.forName("org.bukkit.craftbukkit.generator.CraftChunkData");
            Class<?> craftBlockData = Class.forName("org.bukkit.craftbukkit.block.data.CraftBlockData");
            Class<?> chunkAccess = Class.forName("net.minecraft.world.level.chunk.ChunkAccess");
            Class<?> levelChunkSection = Class.forName("net.minecraft.world.level.chunk.LevelChunkSection");
            Class<?> blockState = Class.forName("net.minecraft.world.level.block.state.BlockState");

            getHandle = lookup.findVirtual(craftChunkData, "getHandle", MethodType.methodType(chunkAccess));
            getSections = lookup.findVirtual(chunkAccess, "getSections", MethodType.methodType(levelChunkSection.arrayType()));
            getState = lookup.findVirtual(craftBlockData, "getState", MethodType.methodType(blockState));
            setBlockState = lookup.findVirtual(
                    levelChunkSection,
                    "setBlockState",
                    MethodType.methodType(blockState, int.class, int.class, int.class, blockState, boolean.class)
            );
            baseOk = true;
        } catch (Throwable ignored) {
        }

        boolean bulkOk = false;
        Method mGetStates = null, mPaletteIdFor = null, mGetBits = null, mGetRaw = null, mOnResize = null, mRecalc = null;
        Field fData = null, fPal = null, fStor = null;
        Object noResize = null;
        if (baseOk) {
            try {
                Class<?> lcs = Class.forName("net.minecraft.world.level.chunk.LevelChunkSection");
                Class<?> pc = Class.forName("net.minecraft.world.level.chunk.PalettedContainer");
                Class<?> pcData = Class.forName("net.minecraft.world.level.chunk.PalettedContainer$Data");
                Class<?> palette = Class.forName("net.minecraft.world.level.chunk.Palette");
                Class<?> paletteResize = Class.forName("net.minecraft.world.level.chunk.PaletteResize");
                Class<?> bitStorage = Class.forName("net.minecraft.util.BitStorage");

                mGetStates = lcs.getMethod("getStates");
                mRecalc = lcs.getMethod("recalcBlockCounts");

                fData = pc.getDeclaredField("data");
                fData.setAccessible(true);
                fPal = pcData.getDeclaredField("palette");
                fPal.setAccessible(true);
                fStor = pcData.getDeclaredField("storage");
                fStor.setAccessible(true);

                mPaletteIdFor = palette.getMethod("idFor", Object.class, paletteResize);
                mGetBits = bitStorage.getMethod("getBits");
                mGetRaw = bitStorage.getMethod("getRaw");
                mOnResize = pc.getMethod("onResize", int.class, Object.class);
                Method mNoResize = paletteResize.getMethod("noResizeExpected");
                noResize = mNoResize.invoke(null);
                bulkOk = true;
            } catch (Throwable ignored) {
                bulkOk = false;
            }
        }

        return new NmsSectionBridge(
                baseOk, bulkOk,
                getHandle, getSections, getState, setBlockState,
                mGetStates, fData, fPal, fStor, mPaletteIdFor, mGetBits, mGetRaw, mOnResize, mRecalc, noResize
        );
    }

    public boolean isAvailable() {
        return available;
    }

    public boolean isBulkAvailable() {
        return bulkAvailable;
    }

    public Object toNmsState(BlockData data) {
        if (!available || data == null) return null;
        try {
            return fnGetBlockState.invoke(data);
        } catch (Throwable t) {
            return null;
        }
    }

    public Object[] getSections(ChunkGenerator.ChunkData chunkData) {
        if (!available) return null;
        try {
            Object chunkAccess = fnGetHandle.invoke(chunkData);
            return (Object[]) fnGetSections.invoke(chunkAccess);
        } catch (Throwable t) {
            return null;
        }
    }

    public void setSectionBlockFast(Object section, int lx, int ly, int lz, Object nmsState) throws Throwable {
        fnSetBlockState.invoke(section, lx, ly, lz, nmsState, false);
    }

    /**
     * Writes an entire 16x16x16 section directly into {@code SimpleBitStorage}'s raw {@code long[]}
     * backing array with ZERO per-block {@code synchronized} locks and 1 {@code recalcBlockCounts()} call!
     * Returns {@code true} on success, {@code false} to trigger safe fallback.
     */
    public boolean writeSectionBulk(Object section, int[] blocks4096, int uniformId, Object[] nmsLut, int airId, int maxLut) {
        if (!bulkAvailable) return false;
        try {
            Object container = fnGetStates.invoke(section);

            if (uniformId > 0) {
                Object state = (uniformId < nmsLut.length) ? nmsLut[uniformId] : nmsLut[1];
                // Ensure container has a palette capable of holding at least 1 solid state (4-bit SimpleBitStorage)
                Object data = fldContainerData.get(container);
                Object storage = fldDataStorage.get(data);
                int bits = (int) fnGetBits.invoke(storage);
                if (bits == 0) {
                    // Upgrade 0-bit SingleValuePalette safely to 4-bit LinearPalette, then fill all 4096 entries
                    fnOnResize.invoke(container, 4, state);
                    data = fldContainerData.get(container);
                    Object pal = fldDataPalette.get(data);
                    int pId = (int) fnPaletteIdFor.invoke(pal, state, container);
                    data = fldContainerData.get(container);
                    storage = fldDataStorage.get(data);
                    bits = (int) fnGetBits.invoke(storage);
                    long[] raw = (long[]) fnGetRaw.invoke(storage);
                    if (bits > 0 && raw != null) {
                        int epw = 64 / bits;
                        long word = 0L;
                        long pLong = pId;
                        for (int k = 0; k < epw; k++) {
                            word |= pLong << (k * bits);
                        }
                        Arrays.fill(raw, word);
                    }
                } else {
                    Object pal = fldDataPalette.get(data);
                    int pId = (int) fnPaletteIdFor.invoke(pal, state, container);
                    // Refresh data/storage after potential resize
                    data = fldContainerData.get(container);
                    storage = fldDataStorage.get(data);
                    bits = (int) fnGetBits.invoke(storage);
                    long[] raw = (long[]) fnGetRaw.invoke(storage);
                    if (bits > 0 && raw != null) {
                        int epw = 64 / bits;
                        long word = 0L;
                        long pLong = pId;
                        for (int k = 0; k < epw; k++) {
                            word |= pLong << (k * bits);
                        }
                        Arrays.fill(raw, word);
                    }
                }
                fnRecalcBlockCounts.invoke(section);
                return true;
            }

            // Mixed section: pre-map our compact block IDs (0..maxLut-1) -> container palette IDs
            int[] palMap = TL_PAL_MAP.get();
            if (palMap.length < maxLut) {
                palMap = new int[maxLut];
                TL_PAL_MAP.set(palMap);
            }
            Arrays.fill(palMap, 0, maxLut, -1);
            // Always register air first
            Object airState = nmsLut[airId];
            Object data = fldContainerData.get(container);
            Object storage = fldDataStorage.get(data);
            int bits = (int) fnGetBits.invoke(storage);
            if (bits < 4) {
                fnOnResize.invoke(container, 4, airState);
                data = fldContainerData.get(container);
            }
            Object pal = fldDataPalette.get(data);
            palMap[airId] = (int) fnPaletteIdFor.invoke(pal, airState, container);

            for (int i = 0; i < 4096; i++) {
                int id = blocks4096[i];
                int mappedId = (id >= 0 && id < maxLut) ? id : 1;
                if (palMap[mappedId] == -1) {
                    Object st = nmsLut[mappedId];
                    data = fldContainerData.get(container);
                    pal = fldDataPalette.get(data);
                    int pid = (int) fnPaletteIdFor.invoke(pal, st, container);
                    // If container resized mid-way, refresh all previously cached IDs once
                    Object newData = fldContainerData.get(container);
                    if (newData != data) {
                        data = newData;
                        pal = fldDataPalette.get(data);
                        for (int m = 0; m < maxLut; m++) {
                            if (palMap[m] != -1) {
                                palMap[m] = (int) fnPaletteIdFor.invoke(pal, nmsLut[m], noResizeSentinel);
                            }
                        }
                    }
                    palMap[mappedId] = pid;
                }
            }

            // Grab final raw long[] backing array and bit-pack ALL 4096 blocks with ZERO locks!
            data = fldContainerData.get(container);
            storage = fldDataStorage.get(data);
            bits = (int) fnGetBits.invoke(storage);
            long[] raw = (long[]) fnGetRaw.invoke(storage);
            if (bits <= 0 || raw == null) return false;

            int epw = 64 / bits;
            int idx = 0;
            for (int w = 0; w < raw.length && idx < 4096; w++) {
                long word = 0L;
                for (int k = 0; k < epw && idx < 4096; k++) {
                    int id = blocks4096[idx++];
                    int pId = (id >= 0 && id < maxLut) ? palMap[id] : palMap[1];
                    word |= ((long) pId) << (k * bits);
                }
                raw[w] = word;
            }
            fnRecalcBlockCounts.invoke(section);
            return true;
        } catch (Throwable t) {
            return false;
        }
    }
}
