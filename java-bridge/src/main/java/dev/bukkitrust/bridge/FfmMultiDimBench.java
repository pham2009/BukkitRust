package dev.bukkitrust.bridge;

import java.lang.management.ManagementFactory;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.List;

/**
 * End-to-end Java 25 FFM multi-dimension benchmark measuring exact wall time,
 * CPU%, JVM heap used, and Linux native RSS/HWM across Overworld, Nether, and The End.
 */
public final class FfmMultiDimBench {

    private record Target(String name, String irPath) {}

    public static void main(String[] args) throws Exception {
        Path libPath = Path.of(args.length > 0 ? args[0] : "target/release/libbukkitrust.so");
        int count = args.length > 1 ? Integer.parseInt(args[1]) : 128;

        List<Target> targets = List.of(
                new Target("Overworld (vanilla)", "examples/vanilla_overworld_ir.json"),
                new Target("Overworld (amplified)", "examples/amplified_datapack_ir.json"),
                new Target("The Nether", "examples/nether_ir.json"),
                new Target("The End", "examples/the_end_ir.json")
        );

        int[] coords = new int[count * 2];
        int side = (int) Math.ceil(Math.sqrt(count));
        for (int i = 0; i < count; i++) {
            coords[i * 2] = (i % side) - side / 2;
            coords[i * 2 + 1] = (i / side) - side / 2;
        }

        var osBean = (com.sun.management.OperatingSystemMXBean) ManagementFactory.getOperatingSystemMXBean();
        Runtime rt = Runtime.getRuntime();

        System.out.printf("=== Java 25 FFM x Rust v0.2.0 Multi-Dimension Benchmark (%d chunks/dim) ===%n", count);
        for (Target t : targets) {
            String irJson = Files.readString(Path.of(t.irPath()));
            try (NativeChunkEngine engine = new NativeChunkEngine(libPath, irJson, 0)) {
                // Warmup JIT + FFM downcall
                engine.generateBatch(new int[]{0, 0, 1, 0});

                long cpuBefore = osBean.getProcessCpuTime();
                long t0 = System.nanoTime();
                ChunkBatchResult batch = engine.generateBatch(coords);
                long t1 = System.nanoTime();
                long cpuAfter = osBean.getProcessCpuTime();

                double wallMs = (t1 - t0) / 1_000_000.0;
                double cpuMs = (cpuAfter - cpuBefore) / 1_000_000.0;
                double cpuPct = wallMs > 0 ? (cpuMs / wallMs) * 100.0 : 0.0;
                double heapUsedMb = (rt.totalMemory() - rt.freeMemory()) / (1024.0 * 1024.0);
                double rssMb = readProcKb("VmRSS:") / 1024.0;
                double hwmMb = readProcKb("VmHWM:") / 1024.0;

                System.out.printf(
                        "%-22s | %2dT | ops=%2d | %7.2f ms | %5.3f ms/ch | %7.1f ch/s | %5.1f KB/ch | CPU~%4.0f%% | Heap %4.1f MB | RSS %5.1f MB (HWM %5.1f MB)%n",
                        t.name(),
                        engine.threadCount(),
                        engine.opCount(),
                        wallMs,
                        wallMs / count,
                        count / (wallMs / 1000.0),
                        (batch.totalBytes() / 1024.0) / batch.chunkCount(),
                        cpuPct,
                        heapUsedMb,
                        rssMb,
                        hwmMb
                );
            }
        }
    }

    private static long readProcKb(String prefix) {
        try {
            for (String line : Files.readAllLines(Path.of("/proc/self/status"))) {
                if (line.startsWith(prefix)) {
                    String[] parts = line.trim().split("\\s+");
                    if (parts.length >= 2) return Long.parseLong(parts[1]);
                }
            }
        } catch (Exception ignored) {}
        return 0;
    }
}
