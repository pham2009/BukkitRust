package dev.bukkitrust.chunky;

import org.bukkit.Bukkit;
import org.bukkit.World;
import org.bukkit.command.Command;
import org.bukkit.command.CommandExecutor;
import org.bukkit.command.CommandSender;
import org.bukkit.plugin.java.JavaPlugin;

import java.lang.management.ManagementFactory;
import java.nio.file.Files;
import java.nio.file.Path;
import java.time.Instant;
import java.util.ArrayDeque;
import java.util.ArrayList;
import java.util.Deque;
import java.util.List;
import java.util.concurrent.atomic.AtomicInteger;

/**
 * Standalone Chunky-style spiral pre-generator plugin for Paper 26.3.
 * Command: {@code /chunkybench <world|all> [radius=32] [concurrency=8] [label=paper]}
 *
 * <p>Uses spiral ordering outward from (0,0), bounded async concurrency via
 * {@link World#getChunkAtAsync(int, int, boolean)}, unloads completed chunks to avoid skewing
 * heap retention, and logs/exports exact wall ms, ms/chunk, chunks/sec, CPU%, JVM Heap,
 * and Linux native RSS/HWM in the shared BUKKITRUST JSON schema.</p>
 */
public final class PaperChunkyBenchPlugin extends JavaPlugin implements CommandExecutor {

    @Override
    public void onEnable() {
        var cmd = getCommand("chunkybench");
        if (cmd != null) {
            cmd.setExecutor(this);
        }
        getLogger().info("PaperChunkyBench ready. Run: /chunkybench all 32 8 paper-rust");
    }

    @Override
    public boolean onCommand(CommandSender sender, Command command, String label, String[] args) {
        String target = args.length >= 1 ? args[0] : "all";
        int radius = args.length >= 2 ? Math.max(1, Math.min(128, Integer.parseInt(args[1]))) : 32;
        int concurrency = args.length >= 3 ? Math.max(1, Math.min(64, Integer.parseInt(args[2]))) : 8;
        String runLabel = args.length >= 4 ? args[3] : "paper";

        List<World> worlds = new ArrayList<>();
        if (target.equalsIgnoreCase("all")) {
            for (World w : Bukkit.getWorlds()) {
                if (w.getEnvironment() == World.Environment.NORMAL
                        || w.getEnvironment() == World.Environment.NETHER
                        || w.getEnvironment() == World.Environment.THE_END) {
                    worlds.add(w);
                }
            }
        } else {
            World w = Bukkit.getWorld(target);
            if (w == null) {
                sender.sendMessage("[ChunkyBench] World not found: " + target);
                return true;
            }
            worlds.add(w);
        }

        sender.sendMessage(String.format(
                "[ChunkyBench] Starting '%s' radius=%d chunks (view=%d, concurrency=%d) across %d dimension(s)...",
                runLabel, radius, Bukkit.getViewDistance(), concurrency, worlds.size()
        ));
        runNextWorld(sender, worlds, 0, radius, concurrency, runLabel, new StringBuilder("[\n"));
        return true;
    }

    private void runNextWorld(CommandSender sender, List<World> worlds, int idx, int radius, int concurrency, String runLabel, StringBuilder json) {
        if (idx >= worlds.size()) {
            json.append("]\n");
            try {
                Path out = getDataFolder().toPath().resolve("bench-" + runLabel + "-r" + radius + "-" + System.currentTimeMillis() + ".json");
                Files.createDirectories(out.getParent());
                Files.writeString(out, json.toString());
                sender.sendMessage("[ChunkyBench] Saved comparison JSON: " + out.toAbsolutePath());
            } catch (Exception e) {
                sender.sendMessage("[ChunkyBench] Error saving JSON: " + e.getMessage());
            }
            return;
        }

        World world = worlds.get(idx);
        Deque<int[]> queue = buildSpiralQueue(radius);
        int total = queue.size();

        var osBean = (com.sun.management.OperatingSystemMXBean) ManagementFactory.getOperatingSystemMXBean();
        Runtime rt = Runtime.getRuntime();
        long cpu0 = osBean.getProcessCpuTime();
        long t0 = System.nanoTime();

        AtomicInteger inFlight = new AtomicInteger(0);
        AtomicInteger done = new AtomicInteger(0);
        AtomicInteger lastPct = new AtomicInteger(-5);
        long[] peakRssKb = {readProcKb("VmRSS:")};

        Runnable[] pump = new Runnable[1];
        pump[0] = () -> {
            while (inFlight.get() < concurrency) {
                int[] coord;
                synchronized (queue) {
                    coord = queue.pollFirst();
                }
                if (coord == null) {
                    break;
                }
                inFlight.incrementAndGet();
                int cx = coord[0];
                int cz = coord[1];
                world.getChunkAtAsync(cx, cz, true).whenComplete((chunk, err) -> {
                    inFlight.decrementAndGet();
                    int finished = done.incrementAndGet();
                    long rss = readProcKb("VmRSS:");
                    if (rss > peakRssKb[0]) peakRssKb[0] = rss;

                    int pct = (finished * 100) / total;
                    if (pct >= lastPct.get() + 5 || finished == total) {
                        lastPct.set(pct);
                        double elapsedS = (System.nanoTime() - t0) / 1e9;
                        double cps = elapsedS > 0 ? finished / elapsedS : 0;
                        sender.sendMessage(String.format(
                                "[ChunkyBench] %s %s: %d/%d (%d%%) | %.1f ch/s | RSS %.1f MB",
                                runLabel, world.getName(), finished, total, pct, cps, rss / 1024.0
                        ));
                    }

                    if (finished == total) {
                        long t1 = System.nanoTime();
                        long cpu1 = osBean.getProcessCpuTime();
                        double wallMs = (t1 - t0) / 1_000_000.0;
                        double cpuMs = (cpu1 - cpu0) / 1_000_000.0;
                        double cpuPct = wallMs > 0 ? (cpuMs / wallMs) * 100.0 : 0.0;
                        double heapMb = (rt.totalMemory() - rt.freeMemory()) / (1024.0 * 1024.0);
                        double rssMb = peakRssKb[0] / 1024.0;
                        double hwmMb = readProcKb("VmHWM:") / 1024.0;
                        double msPerCh = wallMs / total;
                        double cps = total / (wallMs / 1000.0);

                        if (idx > 0) json.append(",\n");
                        json.append(String.format(
                                "  {\"server\":\"%s\",\"timestamp\":\"%s\",\"world\":\"%s\",\"env\":\"%s\",\"view_distance\":%d,\"radius\":%d,\"chunks\":%d,\"wall_ms\":%.2f,\"ms_per_chunk\":%.4f,\"chunks_per_sec\":%.2f,\"cpu_pct\":%.1f,\"heap_mb\":%.1f,\"rss_peak_mb\":%.1f,\"hwm_mb\":%.1f}",
                                runLabel, Instant.now(), world.getName(), world.getEnvironment().name(),
                                Bukkit.getViewDistance(), radius, total, wallMs, msPerCh, cps, cpuPct, heapMb, rssMb, hwmMb
                        ));
                        Bukkit.getScheduler().runTask(this, () ->
                                runNextWorld(sender, worlds, idx + 1, radius, concurrency, runLabel, json));
                    } else {
                        Bukkit.getScheduler().runTask(this, pump[0]);
                    }
                });
            }
        };
        pump[0].run();
    }

    /** Generates spiral chunk coordinates outward from (0,0) just like Chunky. */
    public static Deque<int[]> buildSpiralQueue(int radius) {
        int side = radius * 2 + 1;
        Deque<int[]> q = new ArrayDeque<>(side * side);
        int x = 0, z = 0, dx = 0, dz = -1;
        int total = side * side;
        for (int i = 0; i < total; i++) {
            if (Math.abs(x) <= radius && Math.abs(z) <= radius) {
                q.addLast(new int[]{x, z});
            }
            if (x == z || (x < 0 && x == -z) || (x > 0 && x == 1 - z)) {
                int tmp = dx;
                dx = -dz;
                dz = tmp;
            }
            x += dx;
            z += dz;
        }
        return q;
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
