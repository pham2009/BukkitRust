package dev.bukkitrust.paper;

import dev.bukkitrust.bridge.NativeChunkEngine;
import org.bukkit.command.PluginCommand;
import org.bukkit.generator.ChunkGenerator;
import org.bukkit.plugin.java.JavaPlugin;

import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Map;
import java.util.concurrent.ConcurrentHashMap;
import java.util.logging.Level;

/**
 * BukkitRust — native Rust FFM chunk generation plugin for Paper 26.3 (Java 25).
 *
 * <p>Uses {@code load: STARTUP} so Paper invokes {@link #getDefaultWorldGenerator(String, String)}
 * before generating initial worlds. Connects directly to {@code libbukkitrust.so} via
 * Java 25 Foreign Function &amp; Memory (FFM) and writes sections in bulk through
 * {@link NmsSectionBridge}.</p>
 */
public final class BukkitRustPlugin extends JavaPlugin {

    private static final String DEFAULT_LIB_NAME = "libbukkitrust.so";
    private static final String DEFAULT_IR_NAME = "worldgen_ir.json";

    private volatile NativeChunkEngine engine;
    private volatile NmsSectionBridge nms;
    private volatile NmsBeardBridge nmsBeard;
    private volatile Path libPath;
    private volatile String worldgenIrJson;
    private volatile int numThreads;
    private volatile boolean enableDecorations;
    private volatile boolean enableStructures;

    private final Map<String, NativeChunkEngine> worldEngines = new ConcurrentHashMap<>();
    private final Object seedLock = new Object();

    @Override
    public void onLoad() {
        // Initialize native engine early so STARTUP world generation can use it immediately.
        ensureInitialized();
    }

    @Override
    public void onEnable() {
        ensureInitialized();
        registerCommand("bukkitrustbench", new BenchCommand(this));
        registerCommand("bukkitrustdiff", new DiffCommand(this));

        NativeChunkEngine eng = this.engine;
        if (eng != null) {
            getLogger().info("[BukkitRust] Ready | lib=" + libPath.getFileName()
                    + " | threads=" + eng.threadCount()
                    + " | ops=" + eng.opCount()
                    + " | seed=" + eng.seed()
                    + " | nmsBulk=" + (nms != null && nms.isBulkAvailable())
                    + " | nmsBeard=" + (nmsBeard != null && nmsBeard.isAvailable())
                    + " | decorations=" + enableDecorations
                    + " | structures=" + enableStructures);
        } else {
            getLogger().warning("[BukkitRust] Native engine did not initialize; falling back to Vanilla Paper chunk generation.");
        }
    }

    @Override
    public void onDisable() {
        synchronized (seedLock) {
            NativeChunkEngine primary = this.engine;
            this.engine = null;
            for (NativeChunkEngine e : worldEngines.values()) {
                if (e != null && e != primary) {
                    closeQuietly(e);
                }
            }
            worldEngines.clear();
            if (primary != null) {
                closeQuietly(primary);
            }
        }
        getLogger().info("[BukkitRust] Native chunk engine closed.");
    }

    @Override
    public ChunkGenerator getDefaultWorldGenerator(String worldName, String id) {
        ensureInitialized();
        NativeChunkEngine eng = this.engine;
        if (eng == null) {
            getLogger().warning("[BukkitRust] Requested generator for '" + worldName
                    + "' but native engine is unavailable; returning null (Vanilla).");
            return null;
        }
        getLogger().info("[BukkitRust] Attached RustChunkGenerator to world '" + worldName + "' (id=" + id + ").");
        return new RustChunkGenerator(this, eng, nms, nmsBeard, enableDecorations, enableStructures);
    }

    public NativeChunkEngine engine() {
        return this.engine;
    }

    /**
     * Ensures there is a {@link NativeChunkEngine} initialized with the exact seed of {@code worldName}.
     */
    public NativeChunkEngine ensureSeed(String worldName, long seed) {
        NativeChunkEngine current = worldEngines.get(worldName);
        if (current != null && current.seed() == seed) {
            return current;
        }
        NativeChunkEngine primary = this.engine;
        if (primary != null && primary.seed() == seed) {
            worldEngines.put(worldName, primary);
            return primary;
        }
        synchronized (seedLock) {
            current = worldEngines.get(worldName);
            if (current != null && current.seed() == seed) {
                return current;
            }
            if (this.libPath == null || this.worldgenIrJson == null) {
                return primary;
            }
            try {
                NativeChunkEngine created = new NativeChunkEngine(libPath, worldgenIrJson, numThreads, seed);
                worldEngines.put(worldName, created);
                if (this.engine == null) {
                    this.engine = created;
                }
                getLogger().info("[BukkitRust] Synced native engine for world '" + worldName
                        + "' to seed=" + seed + " (threads=" + created.threadCount() + ").");
                return created;
            } catch (Throwable t) {
                getLogger().log(Level.WARNING, "[BukkitRust] Failed to sync seed=" + seed
                        + " for world '" + worldName + "'; keeping existing engine.", t);
                return primary;
            }
        }
    }

    private synchronized void ensureInitialized() {
        if (this.engine != null) {
            return;
        }
        try {
            saveDefaultConfig();
        } catch (Throwable ignored) {
            // Safe to ignore during early onLoad if config already exists or jar has no default.
        }

        Path dataDir = getDataFolder().toPath();
        try {
            Files.createDirectories(dataDir);
        } catch (IOException ignored) {
        }

        String libProp = System.getProperty("bukkitrust.lib");
        Path candidateLib = (libProp != null && !libProp.isBlank())
                ? Path.of(libProp)
                : dataDir.resolve(getConfig().getString("native-lib", DEFAULT_LIB_NAME));
        this.libPath = candidateLib.toAbsolutePath().normalize();

        int configuredThreads = getConfig().getInt("threads", 0);
        int cpu = Runtime.getRuntime().availableProcessors();
        this.numThreads = configuredThreads > 0 ? configuredThreads : Math.max(2, cpu - 1);
        this.enableDecorations = getConfig().getBoolean("enable-decorations", true);
        this.enableStructures = getConfig().getBoolean("enable-structures", true);

        if (!Files.isRegularFile(this.libPath)) {
            getLogger().warning("[BukkitRust] Native library not found at: " + this.libPath);
            return;
        }

        try {
            Path irFile = dataDir.resolve(getConfig().getString("worldgen-ir", DEFAULT_IR_NAME));
            if (Files.isRegularFile(irFile)) {
                this.worldgenIrJson = Files.readString(irFile, StandardCharsets.UTF_8);
            } else {
                this.worldgenIrJson = WorldgenIrExporter.defaultOverworldIr(0L);
            }

            this.nms = NmsSectionBridge.create();
            this.nmsBeard = NmsBeardBridge.create();
            this.engine = new NativeChunkEngine(this.libPath, this.worldgenIrJson, this.numThreads);
        } catch (Throwable t) {
            getLogger().log(Level.SEVERE, "[BukkitRust] Failed to initialize native Rust chunk engine.", t);
            this.engine = null;
        }
    }

    private void registerCommand(String name, org.bukkit.command.CommandExecutor executor) {
        PluginCommand cmd = getCommand(name);
        if (cmd != null) {
            cmd.setExecutor(executor);
        }
    }

    private static void closeQuietly(NativeChunkEngine e) {
        try {
            e.close();
        } catch (Throwable ignored) {
        }
    }
}
