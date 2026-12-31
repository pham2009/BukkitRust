package dev.bukkitrust.bridge;

import java.nio.file.Files;
import java.nio.file.Path;

public final class FfmSmokeTest {
    public static void main(String[] args) throws Exception {
        Path libPath = Path.of(args.length > 0 ? args[0] : "target/release/libbukkitrust.so");
        Path irPath = Path.of(args.length > 1 ? args[1] : "examples/vanilla_overworld_ir.json");
        int count = args.length > 2 ? Integer.parseInt(args[2]) : 64;

        String irJson = Files.readString(irPath);
        try (NativeChunkEngine engine = new NativeChunkEngine(libPath, irJson, 0)) {
            System.out.printf("Loaded Rust engine via Java 25 FFM | ops=%d | threads=%d%n",
                    engine.opCount(), engine.threadCount());

            int[] coords = new int[count * 2];
            int side = (int) Math.ceil(Math.sqrt(count));
            for (int i = 0; i < count; i++) {
                coords[i * 2] = (i % side) - side / 2;
                coords[i * 2 + 1] = (i / side) - side / 2;
            }

            // Warmup FFM call + JIT
            engine.generateBatch(new int[]{0, 0, 1, 0});

            long t0 = System.nanoTime();
            ChunkBatchResult batch = engine.generateBatch(coords);
            long t1 = System.nanoTime();

            double totalMs = (t1 - t0) / 1_000_000.0;
            double msPerChunk = totalMs / count;
            double chunksPerSec = count / (totalMs / 1000.0);

            ChunkBatchResult.ChunkView[] views = batch.readAllViews();
            ChunkBatchResult.ChunkView c0 = views[0];
            ChunkBatchResult.SectionSummary sec = c0.summarizeSection(8); // y=64..79

            System.out.printf(
                    "FFM End-to-End: %d chunks in %.2f ms | %.3f ms/chunk | %.1f chunks/sec | %.1f KB/chunk%n",
                    batch.chunkCount(), totalMs, msPerChunk, chunksPerSec,
                    (batch.totalBytes() / 1024.0) / batch.chunkCount()
            );
            System.out.printf(
                    "Sample Chunk (%d,%d): sections=%d, surface(0,0)=%d, oceanFloor(0,0)=%d, biome(s=8,0,0,0)=%d, sec8(bits=%d, nonEmpty=%d, paletteLen=%d, words=%d)%n",
                    c0.chunkX(), c0.chunkZ(), c0.sectionCount(),
                    c0.minY() + c0.worldSurfaceHeightAt(0, 0),
                    c0.minY() + c0.oceanFloorHeightAt(0, 0),
                    c0.biomeIdAt(8, 0, 0, 0),
                    sec.bitsPerEntry(), sec.nonEmptyCount(), sec.palette().length, sec.packedWordCount()
            );
        }
    }
}
