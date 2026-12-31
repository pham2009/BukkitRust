package dev.bukkitrust.paper;

import java.lang.reflect.Method;
import java.util.Collection;
import java.util.Collections;
import java.util.HashSet;
import java.util.IdentityHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;
import org.bukkit.generator.ChunkGenerator;

/**
 * Zero-allocation reflection bridge to Paper 26.3's {@code StructureStart} / {@code StructurePiece}
 * list inside {@code CraftChunkData.getHandle()}, following {@code ChunkAccess.getAllReferences()}
 * (matching Vanilla 26.3 {@code Beardifier.forStructuresInChunk}) plus a non-blocking ±1 fallback.
 */
final class NmsBeardBridge {
    private final boolean available;
    private final Method chunkDataGetHandle;
    private final Method chunkGetAllStarts;
    private final Method chunkGetAllReferences;
    private final Method startGetPieces;
    private final Method pieceGetBoundingBox;
    private final Method boxMinX;
    private final Method boxMinY;
    private final Method boxMinZ;
    private final Method boxMaxX;
    private final Method boxMaxY;
    private final Method boxMaxZ;
    private final Method startGetStructure;
    private final Method structureTerrainAdapt;
    private final Method pieceGetGroundLevelDelta;
    private final Method pieceGetJunctions;
    private final Method junctionSourceX;
    private final Method junctionSourceGroundY;
    private final Method junctionSourceZ;
    private final Method chunkGetLevel;
    private volatile Method levelGetChunkNow;
    private volatile Method levelGetChunkStatus;
    private volatile Object statusStructureStarts;
    private volatile boolean levelMethodsChecked = false;

    private final ThreadLocal<int[]> tlPieces = ThreadLocal.withInitial(() -> new int[16 * 8]);
    private final ThreadLocal<Set<Long>> tlChunks = ThreadLocal.withInitial(() -> new HashSet<>(16));
    private static final java.util.concurrent.atomic.AtomicBoolean LOGGED_NO_LEVEL = new java.util.concurrent.atomic.AtomicBoolean(false);
    private static final java.util.concurrent.atomic.AtomicBoolean LOGGED_ERR = new java.util.concurrent.atomic.AtomicBoolean(false);
    private final ThreadLocal<Set<Object>> tlSeenStarts =
            ThreadLocal.withInitial(() -> Collections.newSetFromMap(new IdentityHashMap<>(16)));

    private NmsBeardBridge(
            boolean available,
            Method chunkDataGetHandle,
            Method chunkGetAllStarts,
            Method chunkGetAllReferences,
            Method startGetPieces,
            Method pieceGetBoundingBox,
            Method boxMinX,
            Method boxMinY,
            Method boxMinZ,
            Method boxMaxX,
            Method boxMaxY,
            Method boxMaxZ,
            Method startGetStructure,
            Method structureTerrainAdapt,
            Method pieceGetGroundLevelDelta,
            Method pieceGetJunctions,
            Method junctionSourceX,
            Method junctionSourceGroundY,
            Method junctionSourceZ,
            Method chunkGetLevel,
            Method levelGetChunkNow,
            Method levelGetChunkStatus,
            Object statusStructureStarts
    ) {
        this.available = available;
        this.chunkDataGetHandle = chunkDataGetHandle;
        this.chunkGetAllStarts = chunkGetAllStarts;
        this.chunkGetAllReferences = chunkGetAllReferences;
        this.startGetPieces = startGetPieces;
        this.pieceGetBoundingBox = pieceGetBoundingBox;
        this.boxMinX = boxMinX;
        this.boxMinY = boxMinY;
        this.boxMinZ = boxMinZ;
        this.boxMaxX = boxMaxX;
        this.boxMaxY = boxMaxY;
        this.boxMaxZ = boxMaxZ;
        this.startGetStructure = startGetStructure;
        this.structureTerrainAdapt = structureTerrainAdapt;
        this.pieceGetGroundLevelDelta = pieceGetGroundLevelDelta;
        this.pieceGetJunctions = pieceGetJunctions;
        this.junctionSourceX = junctionSourceX;
        this.junctionSourceGroundY = junctionSourceGroundY;
        this.junctionSourceZ = junctionSourceZ;
        this.chunkGetLevel = chunkGetLevel;
        this.levelGetChunkNow = levelGetChunkNow;
        this.levelGetChunkStatus = levelGetChunkStatus;
        this.statusStructureStarts = statusStructureStarts;
    }

    public static NmsBeardBridge create() {
        try {
            Class<?> craftChunkData = Class.forName("org.bukkit.craftbukkit.generator.CraftChunkData");
            Method getHandle = craftChunkData.getMethod("getHandle");
            Class<?> chunkAccess = getHandle.getReturnType();
            Method getAllStarts = findMethodNoArg(chunkAccess, "getAllStarts", "getStarts");
            if (getAllStarts == null) {
                return unavailable();
            }
            Method getAllReferences = findMethodNoArg(chunkAccess, "getAllReferences");

            Class<?> startCls = Class.forName("net.minecraft.world.level.levelgen.structure.StructureStart");
            Method getPieces = findMethodNoArg(startCls, "getPieces");
            Method getStructure = findMethodNoArg(startCls, "getStructure");

            Class<?> pieceCls = Class.forName("net.minecraft.world.level.levelgen.structure.StructurePiece");
            Method getBox = findMethodNoArg(pieceCls, "getBoundingBox");
            Method getGroundDelta = findMethodNoArg(pieceCls, "getGroundLevelDelta");

            Class<?> poolPieceCls = safeClass("net.minecraft.world.level.levelgen.structure.PoolElementStructurePiece");
            Method getJunctions = poolPieceCls != null ? findMethodNoArg(poolPieceCls, "getJunctions") : null;
            Class<?> junctionCls = safeClass("net.minecraft.world.level.levelgen.structure.pools.JigsawJunction");
            Method jSourceX = junctionCls != null ? findMethodNoArg(junctionCls, "getSourceX") : null;
            Method jSourceGroundY = junctionCls != null ? findMethodNoArg(junctionCls, "getSourceGroundY") : null;
            Method jSourceZ = junctionCls != null ? findMethodNoArg(junctionCls, "getSourceZ") : null;
            if (getGroundDelta == null && poolPieceCls != null) {
                getGroundDelta = findMethodNoArg(poolPieceCls, "getGroundLevelDelta");
            }

            Class<?> boxCls = Class.forName("net.minecraft.world.level.levelgen.structure.BoundingBox");
            Method minX = findMethodNoArg(boxCls, "minX");
            Method minY = findMethodNoArg(boxCls, "minY");
            Method minZ = findMethodNoArg(boxCls, "minZ");
            Method maxX = findMethodNoArg(boxCls, "maxX");
            Method maxY = findMethodNoArg(boxCls, "maxY");
            Method maxZ = findMethodNoArg(boxCls, "maxZ");

            Class<?> structCls = Class.forName("net.minecraft.world.level.levelgen.structure.Structure");
            Method terrainAdapt = findMethodNoArg(structCls, "terrainAdaptation");

            if (getPieces == null || getBox == null || minX == null || maxZ == null) {
                return unavailable();
            }

            Method getLevel = findMethodNoArg(chunkAccess, "getLevel");
            Method getChunkNow = null;
            Method getChunkStatus = null;
            Object structureStartsStatus = null;
            if (getLevel != null) {
                Class<?> levelCls = getLevel.getReturnType();
                try {
                    getChunkNow = levelCls.getMethod("getChunkNow", int.class, int.class);
                    getChunkNow.setAccessible(true);
                } catch (Throwable ignored) {
                }
                try {
                    Class<?> statusCls = Class.forName("net.minecraft.world.level.chunk.status.ChunkStatus");
                    structureStartsStatus = statusCls.getField("STRUCTURE_STARTS").get(null);
                    getChunkStatus = levelCls.getMethod("getChunk", int.class, int.class, statusCls, boolean.class);
                    getChunkStatus.setAccessible(true);
                } catch (Throwable ignored) {
                }
            }

            return new NmsBeardBridge(
                    true, getHandle, getAllStarts, getAllReferences, getPieces, getBox,
                    minX, minY, minZ, maxX, maxY, maxZ,
                    getStructure, terrainAdapt, getGroundDelta, getJunctions, jSourceX, jSourceGroundY, jSourceZ,
                    getLevel, getChunkNow, getChunkStatus, structureStartsStatus
            );
        } catch (Throwable ignored) {
            return unavailable();
        }
    }

    private static NmsBeardBridge unavailable() {
        return new NmsBeardBridge(false, null, null, null, null, null, null, null, null, null, null, null, null, null, null, null, null, null, null, null, null, null, null);
    }

    private static Class<?> safeClass(String name) {
        try {
            return Class.forName(name);
        } catch (Throwable ignored) {
            return null;
        }
    }

    private static Method findMethodNoArg(Class<?> cls, String... names) {
        for (String n : names) {
            try {
                Method m = cls.getMethod(n);
                m.setAccessible(true);
                return m;
            } catch (NoSuchMethodException ignored) {
            }
        }
        return null;
    }

    private static long packChunkPos(int cx, int cz) {
        return ((long) cx & 0xFFFFFFFFL) | (((long) cz & 0xFFFFFFFFL) << 32);
    }

    private boolean jSourceValid() {
        return junctionSourceX != null && junctionSourceGroundY != null && junctionSourceZ != null;
    }

    public boolean isAvailable() {
        return available;
    }

    /**
     * Collects rigid structure pieces overlapping chunk {@code (chunkX, chunkZ)} into a packed
     * thread-local {@code int[]} (8 ints per piece) and returns the piece count (0 if none).
     */
    public Object resolveNmsLevel(String worldName) {
        try {
            org.bukkit.World w = org.bukkit.Bukkit.getWorld(worldName);
            if (w == null) return null;
            Method gh = w.getClass().getMethod("getHandle");
            Object nmsLevel = gh.invoke(w);
            if (nmsLevel != null) ensureLevelMethods(nmsLevel.getClass());
            return nmsLevel;
        } catch (Throwable ignored) {
            return null;
        }
    }

    private void ensureLevelMethods(Class<?> levelCls) {
        if (levelMethodsChecked || levelCls == null) return;
        synchronized (this) {
            if (levelMethodsChecked) return;
            if (levelGetChunkNow == null) {
                try {
                    Method m = levelCls.getMethod("getChunkNow", int.class, int.class);
                    m.setAccessible(true);
                    levelGetChunkNow = m;
                } catch (Throwable ignored) {}
            }
            if (levelGetChunkStatus == null || statusStructureStarts == null) {
                try {
                    Class<?> statusCls = Class.forName("net.minecraft.world.level.chunk.status.ChunkStatus");
                    Object st = statusCls.getField("STRUCTURE_STARTS").get(null);
                    Method m = levelCls.getMethod("getChunk", int.class, int.class, statusCls, boolean.class);
                    m.setAccessible(true);
                    statusStructureStarts = st;
                    levelGetChunkStatus = m;
                } catch (Throwable ignored) {}
            }
            levelMethodsChecked = true;
        }
    }

    public int collectPieces(ChunkGenerator.ChunkData chunkData, int chunkX, int chunkZ, int[][] outBuf) {
        return collectPieces(chunkData, null, chunkX, chunkZ, outBuf);
    }

    public int collectPieces(ChunkGenerator.ChunkData chunkData, Object fallbackLevel, int chunkX, int chunkZ, int[][] outBuf) {
        if (!available) return 0;
        try {
            Object handle = chunkDataGetHandle.invoke(chunkData);
            if (handle == null) return 0;
            int minChunkX = (chunkX << 4) - 12;
            int minChunkZ = (chunkZ << 4) - 12;
            int maxChunkX = (chunkX << 4) + 15 + 12;
            int maxChunkZ = (chunkZ << 4) + 15 + 12;

            Set<Long> targetChunks = tlChunks.get();
            targetChunks.clear();
            Set<Object> seenStarts = tlSeenStarts.get();
            seenStarts.clear();

            // 1. Always include self and ±1 fallback neighbors
            for (int dz = -1; dz <= 1; dz++) {
                for (int dx = -1; dx <= 1; dx++) {
                    targetChunks.add(packChunkPos(chunkX + dx, chunkZ + dz));
                }
            }

            // 2. Follow exact ChunkAccess.getAllReferences() origin chunks (matching Beardifier.forStructuresInChunk)
            if (chunkGetAllReferences != null) {
                try {
                    Object refsObj = chunkGetAllReferences.invoke(handle);
                    if (refsObj instanceof Map<?, ?> refs && !refs.isEmpty()) {
                        for (Object longSetObj : refs.values()) {
                            if (longSetObj instanceof Collection<?> longs) {
                                for (Object posObj : longs) {
                                    if (posObj instanceof Number n) {
                                        targetChunks.add(n.longValue());
                                    }
                                }
                            }
                        }
                    }
                } catch (Throwable ignored) {
                }
            }

            Object level = null;
            if (chunkGetLevel != null) {
                try {
                    level = chunkGetLevel.invoke(handle);
                } catch (Throwable ignored) {
                }
            }
            if (level == null && fallbackLevel != null) {
                level = fallbackLevel;
                ensureLevelMethods(level.getClass());
            }
            if (level == null && LOGGED_NO_LEVEL.compareAndSet(false, true)) {
                java.util.logging.Logger.getLogger("BukkitRust").warning(
                    "[NmsBeardBridge] chunk.getLevel() is null/unavailable on " + handle.getClass().getName()
                    + " — neighbor chunks cannot be queried for Beardifier; cross-chunk structures may clip!"
                );
            }

            int[] buf = tlPieces.get();
            int count = 0;

            for (long packed : targetChunks) {
                int rx = (int) packed;
                int rz = (int) (packed >>> 32);
                Object targetChunk = (rx == chunkX && rz == chunkZ) ? handle : null;
                if (targetChunk == null && level != null) {
                    if (levelGetChunkNow != null) {
                        try {
                            targetChunk = levelGetChunkNow.invoke(level, rx, rz);
                        } catch (Throwable ignored) {
                        }
                    }
                    if (targetChunk == null && levelGetChunkStatus != null && statusStructureStarts != null) {
                        try {
                            targetChunk = levelGetChunkStatus.invoke(level, rx, rz, statusStructureStarts, false);
                        } catch (Throwable ignored) {
                        }
                    }
                }
                if (targetChunk == null) continue;

                Object startsObj = chunkGetAllStarts.invoke(targetChunk);
                if (!(startsObj instanceof Map<?, ?> starts) || starts.isEmpty()) {
                    continue;
                }
                for (Object start : starts.values()) {
                    if (start == null || !seenStarts.add(start)) continue;
                    int adapt = 0; // Safe default: NONE
                    if (startGetStructure != null && structureTerrainAdapt != null) {
                        Object st = startGetStructure.invoke(start);
                        if (st != null) {
                            Object ta = structureTerrainAdapt.invoke(st);
                            if (ta != null) {
                                String name = ta.toString().toUpperCase(Locale.ROOT);
                                adapt = switch (name) {
                                    case "NONE" -> 0;
                                    case "BEARD_THIN" -> 1;
                                    case "BEARD_BOX" -> 2;
                                    case "BURY" -> 3;
                                    case "ENCAPSULATE" -> 4;
                                    default -> 0;
                                };
                            }
                        }
                    }
                    if (adapt == 0) continue;

                    Object piecesObj = startGetPieces.invoke(start);
                    if (!(piecesObj instanceof List<?> pieces)) continue;
                    for (Object piece : pieces) {
                        if (piece == null) continue;
                        Object box = pieceGetBoundingBox.invoke(piece);
                        if (box == null) continue;
                        int pMinX = (int) boxMinX.invoke(box);
                        int pMinZ = (int) boxMinZ.invoke(box);
                        int pMaxX = (int) boxMaxX.invoke(box);
                        int pMaxZ = (int) boxMaxZ.invoke(box);
                        if (pMaxX < minChunkX || pMinX > maxChunkX || pMaxZ < minChunkZ || pMinZ > maxChunkZ) {
                            continue;
                        }
                        int pMinY = (int) boxMinY.invoke(box);
                        int pMaxY = (int) boxMaxY.invoke(box);
                        int delta = 0;
                        if (pieceGetGroundLevelDelta != null && pieceGetGroundLevelDelta.getDeclaringClass().isInstance(piece)) {
                            delta = (int) pieceGetGroundLevelDelta.invoke(piece);
                        }
                        if ((count + 1) * 8 > buf.length) {
                            int[] grown = new int[buf.length * 2];
                            System.arraycopy(buf, 0, grown, 0, buf.length);
                            buf = grown;
                            tlPieces.set(buf);
                        }
                        int off = count * 8;
                        buf[off] = pMinX;
                        buf[off + 1] = pMinY;
                        buf[off + 2] = pMinZ;
                        buf[off + 3] = pMaxX;
                        buf[off + 4] = pMaxY;
                        buf[off + 5] = pMaxZ;
                        buf[off + 6] = delta;
                        buf[off + 7] = adapt;
                        count++;
                        if (pieceGetJunctions != null && jSourceValid() && pieceGetJunctions.getDeclaringClass().isInstance(piece)) {
                            Object jObj = pieceGetJunctions.invoke(piece);
                            if (jObj instanceof Collection<?> jList) {
                                for (Object jun : jList) {
                                    if (jun == null) continue;
                                    int sx = (int) junctionSourceX.invoke(jun);
                                    int sz = (int) junctionSourceZ.invoke(jun);
                                    if (sx < minChunkX || sx > maxChunkX || sz < minChunkZ || sz > maxChunkZ) {
                                        continue;
                                    }
                                    int sy = (int) junctionSourceGroundY.invoke(jun);
                                    if ((count + 1) * 8 > buf.length) {
                                        int[] grown = new int[buf.length * 2];
                                        System.arraycopy(buf, 0, grown, 0, buf.length);
                                        buf = grown;
                                        tlPieces.set(buf);
                                    }
                                    int joff = count * 8;
                                    buf[joff] = sx;
                                    buf[joff + 1] = sy;
                                    buf[joff + 2] = sz;
                                    buf[joff + 3] = sx;
                                    buf[joff + 4] = sy;
                                    buf[joff + 5] = sz;
                                    buf[joff + 6] = 0;
                                    buf[joff + 7] = 5; // JIGSAW_JUNCTION
                                    count++;
                                }
                            }
                        }
                    }
                }
            }
            if (count > 0) {
                outBuf[0] = buf;
            }
            return count;
        } catch (Throwable t) {
            if (LOGGED_ERR.compareAndSet(false, true)) {
                java.util.logging.Logger.getLogger("BukkitRust").warning(
                    "[NmsBeardBridge] collectPieces error: " + t.getClass().getSimpleName() + ": " + t.getMessage()
                );
            }
            return 0;
        }
    }
}
