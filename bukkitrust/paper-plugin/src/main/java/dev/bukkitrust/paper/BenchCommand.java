package dev.bukkitrust.paper;

import org.bukkit.Bukkit;
import org.bukkit.World;
import org.bukkit.command.Command;
import org.bukkit.command.CommandExecutor;
import org.bukkit.command.CommandSender;

import java.lang.management.ManagementFactory;
import java.nio.file.Files;
import java.nio.file.Path;
import java.time.Instant;
import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.CompletableFuture;

/**
 * In-server chunk-loading benchmark command: {@code /prcgbench <radius> [label]}
 *
 * <p>Asynchronously loads/generates a square grid of chunks across Overworld, Nether, and The End,
 * measuring wall time, ms/chunk, chunks/sec, CPU%, JVM Heap, and Linux native RSS/HWM, then
 * saves a JSON report under {@code plugins/BukkitRust/bench-*.json}.</p>
 */
public final class BenchCommand implements CommandExecutor {

    private final BukkitRustPlugin plugin;

    public BenchCommand(BukkitRustPlugin plugin) {
        this.plugin = plugin;
    }

    @Override
    public boolean onCommand(CommandSender sender, Command command, String label, String[] args) {
        int radius = args.length >= 1 ? Math.max(2, Math.min(32, Integer.parseInt(args[0]))) : 8;
        String runLabel = args.length >= 2 ? args[1] : (plugin.engine() != null ? "rust" : "paper");

        List<World> worlds = new ArrayList<>();
        for (World w : Bukkit.getWorlds()) {
            if (w.getEnvironment() == World.Environment.NORMAL
                    || w.getEnvironment() == World.Environment.NETHER
                    || w.getEnvironment() == World.Environment.THE_END) {
                worlds.add(w);
            }
        }
        sender.sendMessage("[BUKKITRUST Bench] Starting '" + runLabel + "' radius=" + radius + " across " + worlds.size() + " dimension(s)...");
        runSequential(sender, worlds, 0, radius, runLabel, new StringBuilder("[\n"));
        return true;
    }

    private void runSequential(CommandSender sender, List<World> worlds, int idx, int radius, String runLabel, StringBuilder json) {
        if (idx >= worlds.size()) {
            json.append("]\n");
            try {
                Path out = plugin.getDataFolder().toPath().resolve("bench-" + runLabel + "-" + System.currentTimeMillis() + ".json");
                Files.createDirectories(out.getParent());
                Files.writeString(out, json.toString());
                sender.sendMessage("[BUKKITRUST Bench] Saved report: " + out.getFileName());
            } catch (Exception e) {
                sender.sendMessage("[BUKKITRUST Bench] Failed saving report: " + e.getMessage());
            }
            return;
        }

        World w = worlds.get(idx);
        var osBean = (com.sun.management.OperatingSystemMXBean) ManagementFactory.getOperatingSystemMXBean();
        Runtime rt = Runtime.getRuntime();
        long cpu0 = osBean.getProcessCpuTime();
        long t0 = System.nanoTime();

        List<CompletableFuture<?>> futures = new ArrayList<>();
        for (int cz = -radius; cz <= radius; cz++) {
            for (int cx = -radius; cx <= radius; cx++) {
                futures.add(w.getChunkAtAsync(cx, cz, true));
            }
        }
        int totalChunks = futures.size();

        CompletableFuture.allOf(futures.toArray(new CompletableFuture[0])).whenComplete((v, err) -> {
            long t1 = System.nanoTime();
            long cpu1 = osBean.getProcessCpuTime();
            double wallMs = (t1 - t0) / 1_000_000.0;
            double cpuMs = (cpu1 - cpu0) / 1_000_000.0;
            double cpuPct = wallMs > 0 ? (cpuMs / wallMs) * 100.0 : 0.0;
            double heapMb = (rt.totalMemory() - rt.freeMemory()) / (1024.0 * 1024.0);
            double rssMb = readProcKb("VmRSS:") / 1024.0;
            double hwmMb = readProcKb("VmHWM:") / 1024.0;
            double msPerChunk = wallMs / totalChunks;
            double cps = totalChunks / (wallMs / 1000.0);

            String line = String.format(
                    "[BUKKITRUST Bench] %s | %s | %d ch | %.1f ms | %.3f ms/ch | %.1f ch/s | CPU~%.0f%% | Heap %.1f MB | RSS %.1f MB (HWM %.1f MB)",
                    runLabel, w.getName(), totalChunks, wallMs, msPerChunk, cps, cpuPct, heapMb, rssMb, hwmMb
            );
            Bukkit.getScheduler().runTask(plugin, () -> {
                sender.sendMessage(line);
                if (idx > 0) json.append(",\n");
                json.append(String.format(
                        "  {\"label\":\"%s\",\"timestamp\":\"%s\",\"world\":\"%s\",\"env\":\"%s\",\"chunks\":%d,\"wall_ms\":%.2f,\"ms_per_chunk\":%.4f,\"chunks_per_sec\":%.2f,\"cpu_pct\":%.1f,\"heap_mb\":%.1f,\"rss_mb\":%.1f,\"hwm_mb\":%.1f}",
                        runLabel, Instant.now(), w.getName(), w.getEnvironment().name(), totalChunks, wallMs, msPerChunk, cps, cpuPct, heapMb, rssMb, hwmMb
                ));
                runSequential(sender, worlds, idx + 1, radius, runLabel, json);
            });
        });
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
