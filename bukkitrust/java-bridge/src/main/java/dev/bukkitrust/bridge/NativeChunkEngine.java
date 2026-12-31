package dev.bukkitrust.bridge;

import java.lang.foreign.*;
import java.lang.invoke.MethodHandle;
import java.nio.charset.StandardCharsets;
import java.nio.file.Path;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicInteger;

/**
 * Zero-copy Java 25 FFM (Project Panama) binding for {@code libbukkitrust.so}.
 * Paper runs on Java 25 with {@code --enable-native-access=ALL-UNNAMED}.
 */
public final class NativeChunkEngine implements AutoCloseable {

    private static final Linker LINKER = Linker.nativeLinker();

    private final SymbolLookup lookup;
    private final MethodHandle fnCreate;
    private final MethodHandle fnCreateWithSeed;
    private final MethodHandle fnEngineSeed;
    private final MethodHandle fnFree;
    private final MethodHandle fnGenerateBatch;
    private final MethodHandle fnGenerateOne;
    private final MethodHandle fnGenerateOneWithBeard;
    private final MethodHandle fnGenerateOneWithBeardAndBiomes;
    private final MethodHandle fnGenerateRingWave;
    private final MethodHandle fnOpCount;
    private final MethodHandle fnEvalDebug;
    private final MethodHandle fnThreadCount;
    private final MethodHandle fnLastError;

    private volatile MemorySegment engineHandle;
    private final AtomicBoolean shuttingDown = new AtomicBoolean(false);
    private final AtomicInteger inFlight = new AtomicInteger(0);
    // Per-thread scratch buffer (256 KiB default) — eliminates data races AND cuts RAM from 24 MiB shared to tiny thread-local slices!
    private final ThreadLocal<MemorySegment> tlBiomeBuf =
            ThreadLocal.withInitial(() -> Arena.ofAuto().allocate(24L * 64 * 2, 2));
    private final ThreadLocal<MemorySegment> tlPieceBuf =
            ThreadLocal.withInitial(() -> Arena.ofAuto().allocate(64L * 8 * 4, 4));
    private final ThreadLocal<MemorySegment> tlScratchOut =
            ThreadLocal.withInitial(() -> Arena.ofAuto().allocate(256L * 1024, 16));

    public NativeChunkEngine(Path nativeLibPath, String worldgenIrJson, int numThreads) {
        this(nativeLibPath, worldgenIrJson, numThreads, null);
    }

    public NativeChunkEngine(Path nativeLibPath, String worldgenIrJson, int numThreads, Long seedOverride) {
        this.lookup = SymbolLookup.libraryLookup(nativeLibPath.toAbsolutePath(), Arena.global());

        this.fnCreate = LINKER.downcallHandle(
                lookup.findOrThrow("bukkitrust_create_engine"),
                FunctionDescriptor.of(ValueLayout.ADDRESS, ValueLayout.ADDRESS, ValueLayout.JAVA_LONG, ValueLayout.JAVA_LONG)
        );
        this.fnCreateWithSeed = LINKER.downcallHandle(
                lookup.findOrThrow("bukkitrust_create_engine_with_seed"),
                FunctionDescriptor.of(
                        ValueLayout.ADDRESS,
                        ValueLayout.ADDRESS,
                        ValueLayout.JAVA_LONG,
                        ValueLayout.JAVA_LONG,
                        ValueLayout.JAVA_LONG,
                        ValueLayout.JAVA_INT
                )
        );
        this.fnEngineSeed = LINKER.downcallHandle(
                lookup.findOrThrow("bukkitrust_engine_seed"),
                FunctionDescriptor.of(ValueLayout.JAVA_LONG, ValueLayout.ADDRESS)
        );
        this.fnFree = LINKER.downcallHandle(
                lookup.findOrThrow("bukkitrust_free_engine"),
                FunctionDescriptor.ofVoid(ValueLayout.ADDRESS)
        );
        this.fnGenerateBatch = LINKER.downcallHandle(
                lookup.findOrThrow("bukkitrust_generate_batch"),
                FunctionDescriptor.of(
                        ValueLayout.JAVA_LONG,
                        ValueLayout.ADDRESS,
                        ValueLayout.ADDRESS,
                        ValueLayout.JAVA_LONG,
                        ValueLayout.ADDRESS,
                        ValueLayout.JAVA_LONG
                )
        );
        this.fnGenerateOne = LINKER.downcallHandle(
                lookup.findOrThrow("bukkitrust_generate_one"),
                FunctionDescriptor.of(
                        ValueLayout.JAVA_LONG,
                        ValueLayout.ADDRESS,
                        ValueLayout.JAVA_INT,
                        ValueLayout.JAVA_INT,
                        ValueLayout.ADDRESS,
                        ValueLayout.JAVA_LONG
                )
        );
        this.fnGenerateOneWithBeard = LINKER.downcallHandle(
                lookup.findOrThrow("bukkitrust_generate_one_with_beard"),
                FunctionDescriptor.of(
                        ValueLayout.JAVA_LONG,
                        ValueLayout.ADDRESS,
                        ValueLayout.JAVA_INT,
                        ValueLayout.JAVA_INT,
                        ValueLayout.ADDRESS,
                        ValueLayout.JAVA_LONG,
                        ValueLayout.ADDRESS,
                        ValueLayout.JAVA_LONG
                )
        );
        this.fnGenerateOneWithBeardAndBiomes = lookup.find("bukkitrust_generate_one_with_beard_and_biomes")
                .map(sym -> LINKER.downcallHandle(
                        sym,
                        FunctionDescriptor.of(
                                ValueLayout.JAVA_LONG,
                                ValueLayout.ADDRESS,
                                ValueLayout.JAVA_INT,
                                ValueLayout.JAVA_INT,
                                ValueLayout.ADDRESS,
                                ValueLayout.JAVA_LONG,
                                ValueLayout.ADDRESS,
                                ValueLayout.JAVA_LONG,
                                ValueLayout.ADDRESS,
                                ValueLayout.JAVA_LONG
                        )
                )).orElse(null);
        this.fnGenerateRingWave = LINKER.downcallHandle(
                lookup.findOrThrow("bukkitrust_generate_ring_wave"),
                FunctionDescriptor.of(
                        ValueLayout.JAVA_LONG,
                        ValueLayout.ADDRESS,
                        ValueLayout.JAVA_INT,
                        ValueLayout.JAVA_INT,
                        ValueLayout.JAVA_INT,
                        ValueLayout.ADDRESS,
                        ValueLayout.JAVA_LONG
                )
        );
        this.fnOpCount = LINKER.downcallHandle(
                lookup.findOrThrow("bukkitrust_op_count"),
                FunctionDescriptor.of(ValueLayout.JAVA_INT, ValueLayout.ADDRESS)
        );
        this.fnEvalDebug = LINKER.downcallHandle(
                lookup.findOrThrow("bukkitrust_eval_debug_column"),
                FunctionDescriptor.of(
                        ValueLayout.JAVA_INT,
                        ValueLayout.ADDRESS,
                        ValueLayout.JAVA_INT,
                        ValueLayout.JAVA_INT,
                        ValueLayout.ADDRESS,
                        ValueLayout.JAVA_LONG
                )
        );
        this.fnThreadCount = LINKER.downcallHandle(
                lookup.findOrThrow("bukkitrust_thread_count"),
                FunctionDescriptor.of(ValueLayout.JAVA_INT, ValueLayout.ADDRESS)
        );
        this.fnLastError = LINKER.downcallHandle(
                lookup.findOrThrow("bukkitrust_last_error"),
                FunctionDescriptor.of(ValueLayout.JAVA_LONG, ValueLayout.ADDRESS, ValueLayout.JAVA_LONG)
        );

        byte[] irBytes = worldgenIrJson.getBytes(StandardCharsets.UTF_8);
        try (Arena arena = Arena.ofConfined()) {
            MemorySegment irSeg = arena.allocateFrom(ValueLayout.JAVA_BYTE, irBytes);
            if (seedOverride != null) {
                this.engineHandle = (MemorySegment) fnCreateWithSeed.invokeExact(
                        irSeg, (long) irBytes.length, (long) numThreads, seedOverride.longValue(), 1
                );
            } else {
                this.engineHandle = (MemorySegment) fnCreate.invokeExact(irSeg, (long) irBytes.length, (long) numThreads);
            }
        } catch (Throwable t) {
            throw new RuntimeException("Failed invoking bukkitrust_create_engine", t);
        }

        if (this.engineHandle.equals(MemorySegment.NULL)) {
            throw new IllegalStateException("Rust engine init failed: " + readLastError());
        }
        // Scratch buffers are allocated lazily per worker thread (256 KiB each).
    }

    /**
     * Generates one chunk applying optional Vanilla Beardifier rigid pieces.
     * Each piece is 8 consecutive ints: [minX, minY, minZ, maxX, maxY, maxZ, groundYDelta, terrainAdapt].
     */
    public ChunkBatchResult generateOneWithBeard(int chunkX, int chunkZ, int[] rigidPieces8) {
        return generateOneWithBeard(chunkX, chunkZ, rigidPieces8, rigidPieces8 == null ? 0 : rigidPieces8.length / 8);
    }

    public ChunkBatchResult generateOneWithBeard(int chunkX, int chunkZ, int[] rigidPieces8, int pieceCount) {
        if (shuttingDown.get()) return null;
        inFlight.incrementAndGet();
        try {
            MemorySegment h = this.engineHandle;
            if (shuttingDown.get() || h == null || h.equals(MemorySegment.NULL)) return null;
            MemorySegment out = tlScratchOut.get();
            long written;
            if (pieceCount <= 0 || rigidPieces8 == null) {
                written = (long) fnGenerateOne.invokeExact(h, chunkX, chunkZ, out, out.byteSize());
            } else {
                int intsNeeded = pieceCount * 8;
                long bytesNeeded = (long) intsNeeded * 4L;
                MemorySegment pSeg = tlPieceBuf.get();
                if (pSeg.byteSize() < bytesNeeded) {
                    pSeg = Arena.ofAuto().allocate(bytesNeeded, 4);
                    tlPieceBuf.set(pSeg);
                }
                MemorySegment.copy(rigidPieces8, 0, pSeg, ValueLayout.JAVA_INT, 0, intsNeeded);
                written = (long) fnGenerateOneWithBeard.invokeExact(
                        h, chunkX, chunkZ, pSeg, (long) pieceCount, out, out.byteSize()
                );
            }
            if (written < 0) return null;
            return new ChunkBatchResult(out.asSlice(0, written));
        } catch (Throwable t) {
            throw new RuntimeException("bukkitrust_generate_one_with_beard failed", t);
        } finally {
            inFlight.decrementAndGet();
        }
    }

    /**
     * Generates one chunk applying optional Vanilla Beardifier rigid pieces AND exact
     * Paper BiomeSource 3D quarter-resolution biome IDs ({@code sectionCount * 64} shorts,
     * {@code -1} ({@code u16::MAX}) sentinel falls back to Rust's classifier).
     */
    public ChunkBatchResult generateOneWithBeardAndBiomes(
            int chunkX, int chunkZ,
            int[] rigidPieces8, int pieceCount,
            short[] biomeIds, int biomeCount
    ) {
        if (fnGenerateOneWithBeardAndBiomes == null || biomeIds == null || biomeCount <= 0) {
            return generateOneWithBeard(chunkX, chunkZ, rigidPieces8, pieceCount);
        }
        if (shuttingDown.get()) return null;
        inFlight.incrementAndGet();
        try {
            MemorySegment h = this.engineHandle;
            if (shuttingDown.get() || h == null || h.equals(MemorySegment.NULL)) return null;
            MemorySegment out = tlScratchOut.get();

            MemorySegment pSeg = MemorySegment.NULL;
            long pCount = 0L;
            if (pieceCount > 0 && rigidPieces8 != null) {
                int intsNeeded = pieceCount * 8;
                long bytesNeeded = (long) intsNeeded * 4L;
                pSeg = tlPieceBuf.get();
                if (pSeg.byteSize() < bytesNeeded) {
                    pSeg = Arena.ofAuto().allocate(bytesNeeded, 4);
                    tlPieceBuf.set(pSeg);
                }
                MemorySegment.copy(rigidPieces8, 0, pSeg, ValueLayout.JAVA_INT, 0, intsNeeded);
                pCount = pieceCount;
            }

            long bBytes = (long) biomeCount * 2L;
            MemorySegment bSeg = tlBiomeBuf.get();
            if (bSeg.byteSize() < bBytes) {
                bSeg = Arena.ofAuto().allocate(bBytes, 2);
                tlBiomeBuf.set(bSeg);
            }
            MemorySegment.copy(biomeIds, 0, bSeg, ValueLayout.JAVA_SHORT, 0, biomeCount);

            long written = (long) fnGenerateOneWithBeardAndBiomes.invokeExact(
                    h, chunkX, chunkZ, pSeg, pCount, bSeg, (long) biomeCount, out, out.byteSize()
            );
            if (written < 0) return null;
            return new ChunkBatchResult(out.asSlice(0, written));
        } catch (Throwable t) {
            throw new RuntimeException("bukkitrust_generate_one_with_beard_and_biomes failed", t);
        } finally {
            inFlight.decrementAndGet();
        }
    }

    public long seed() {
        try {
            MemorySegment h = this.engineHandle;
            if (h == null || h.equals(MemorySegment.NULL)) return 0L;
            return (long) fnEngineSeed.invokeExact(h);
        } catch (Throwable t) {
            return 0L;
        }
    }

    public int opCount() {
        try {
            return (int) fnOpCount.invokeExact(engineHandle);
        } catch (Throwable t) {
            throw new RuntimeException(t);
        }
    }

    public int threadCount() {
        try {
            return (int) fnThreadCount.invokeExact(engineHandle);
        } catch (Throwable t) {
            throw new RuntimeException(t);
        }
    }

    /**
     * Generates a batch of chunks into a reused native {@link MemorySegment}.
     *
     * @param interleavedCoords {@code [x0, z0, x1, z1, ...]}
     * @return Zero-copy view over the BUKKITRUST binary batch buffer.
     */
    public ChunkBatchResult generateBatch(int[] interleavedCoords) {
        if ((interleavedCoords.length & 1) != 0) {
            throw new IllegalArgumentException("coords array length must be even");
        }
        int chunkCount = interleavedCoords.length / 2;
        MemorySegment outBuf = tlScratchOut.get();
        long estBytes = Math.max(256L * 1024, (long) chunkCount * 72L * 1024);
        if (outBuf.byteSize() < estBytes) {
            outBuf = Arena.ofAuto().allocate(estBytes, 16);
            tlScratchOut.set(outBuf);
        }
        try (Arena arena = Arena.ofConfined()) {
            MemorySegment coordSeg = arena.allocateFrom(ValueLayout.JAVA_INT, interleavedCoords);
            long written = (long) fnGenerateBatch.invokeExact(
                    engineHandle,
                    coordSeg,
                    (long) chunkCount,
                    outBuf,
                    outBuf.byteSize()
            );
            if (written < -1) {
                long needed = -written;
                long newCap = Math.max(needed, outBuf.byteSize() * 2);
                outBuf = Arena.ofAuto().allocate(newCap, 16);
                tlScratchOut.set(outBuf);
                written = (long) fnGenerateBatch.invokeExact(
                        engineHandle,
                        coordSeg,
                        (long) chunkCount,
                        outBuf,
                        outBuf.byteSize()
                );
            }
            if (written < 0) {
                throw new IllegalStateException("Rust generate_batch failed: " + readLastError());
            }
            return new ChunkBatchResult(outBuf.asSlice(0, written));
        } catch (Throwable t) {
            throw new RuntimeException("Failed invoking bukkitrust_generate_batch", t);
        }
    }

    /**
     * Fast zero-alloc single-chunk generation directly on the calling thread
     * (skips Rust thread-pool wake-up when invoked from Paper's worldgen executor).
     */
    public ChunkBatchResult generateOne(int chunkX, int chunkZ) {
        if (shuttingDown.get()) {
            return null;
        }
        inFlight.incrementAndGet();
        try {
            MemorySegment handle = engineHandle;
            if (shuttingDown.get() || handle == null || handle.equals(MemorySegment.NULL)) {
                return null;
            }
            MemorySegment outBuf = tlScratchOut.get();
            long written = (long) fnGenerateOne.invokeExact(
                    handle, chunkX, chunkZ, outBuf, outBuf.byteSize()
            );
            if (written < -1) {
                long newCap = Math.max(-written, outBuf.byteSize() * 2);
                outBuf = Arena.ofAuto().allocate(newCap, 16);
                tlScratchOut.set(outBuf);
                written = (long) fnGenerateOne.invokeExact(
                        handle, chunkX, chunkZ, outBuf, outBuf.byteSize()
                );
            }
            if (written < 0) {
                throw new IllegalStateException("Rust generate_one failed: " + readLastError());
            }
            return new ChunkBatchResult(outBuf.asSlice(0, written));
        } catch (Throwable t) {
            if (shuttingDown.get()) {
                return null;
            }
            throw new RuntimeException("Failed invoking bukkitrust_generate_one", t);
        } finally {
            inFlight.decrementAndGet();
        }
    }

    /**
     * Evaluate Rust router channels + final_density at Y = [-64, -32, 0, 32, 64, 96, 128, 160].
     * Returns float[13] or null if shutting down / failed.
     */
    public float[] evalDebugColumn(int wx, int wz) {
        if (shuttingDown.get()) return null;
        inFlight.incrementAndGet();
        try (Arena a = Arena.ofConfined()) {
            if (shuttingDown.get()) return null;
            MemorySegment buf = a.allocate(ValueLayout.JAVA_FLOAT, 13);
            int n = (int) fnEvalDebug.invokeExact(engineHandle, wx, wz, buf, 13L);
            if (n < 13) return null;
            float[] res = new float[13];
            for (int i = 0; i < 13; i++) {
                res[i] = buf.getAtIndex(ValueLayout.JAVA_FLOAT, i);
            }
            return res;
        } catch (Throwable t) {
            return null;
        } finally {
            inFlight.decrementAndGet();
        }
    }

    public boolean isShuttingDown() {
        return shuttingDown.get();
    }

    /**
     * Generates a square ring of chunks centered at (centerX, centerZ) sorted outward
     * ring-by-ring by Chebyshev distance.
     */
    public ChunkBatchResult generateRingWave(int centerX, int centerZ, int radius) {
        MemorySegment outBuf = tlScratchOut.get();
        try {
            long written = (long) fnGenerateRingWave.invokeExact(
                    engineHandle, centerX, centerZ, radius, outBuf, outBuf.byteSize()
            );
            if (written < -1) {
                long newCap = Math.max(-written, outBuf.byteSize() * 2);
                outBuf = Arena.ofAuto().allocate(newCap, 16);
                tlScratchOut.set(outBuf);
                written = (long) fnGenerateRingWave.invokeExact(
                        engineHandle, centerX, centerZ, radius, outBuf, outBuf.byteSize()
                );
            }
            if (written < 0) {
                throw new IllegalStateException("Rust generate_ring_wave failed: " + readLastError());
            }
            return new ChunkBatchResult(outBuf.asSlice(0, written));
        } catch (Throwable t) {
            throw new RuntimeException("Failed invoking bukkitrust_generate_ring_wave", t);
        }
    }

    private String readLastError() {
        try (Arena arena = Arena.ofConfined()) {
            MemorySegment buf = arena.allocate(1024);
            long len = (long) fnLastError.invokeExact(buf, buf.byteSize());
            byte[] copy = new byte[(int) len];
            MemorySegment.copy(buf, ValueLayout.JAVA_BYTE, 0, copy, 0, (int) len);
            return new String(copy, StandardCharsets.UTF_8);
        } catch (Throwable t) {
            return "unknown native error: " + t.getMessage();
        }
    }

    @Override
    public synchronized void close() {
        shuttingDown.set(true);
        // Wait up to 3 seconds for any in-flight Paper worldgen workers to exit Rust safely.
        long deadline = System.currentTimeMillis() + 3000L;
        while (inFlight.get() > 0 && System.currentTimeMillis() < deadline) {
            Thread.onSpinWait();
        }
        if (inFlight.get() == 0 && engineHandle != null && !engineHandle.equals(MemorySegment.NULL)) {
            try {
                fnFree.invokeExact(engineHandle);
            } catch (Throwable t) {
                throw new RuntimeException(t);
            } finally {
                engineHandle = MemorySegment.NULL;
            }
        }
    }
}
