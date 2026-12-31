package dev.bukkitrust.paper;

import dev.bukkitrust.bridge.NativeChunkEngine;
import org.bukkit.command.Command;
import org.bukkit.command.CommandExecutor;
import org.bukkit.command.CommandSender;
import org.bukkit.entity.Player;

/**
 * `/prcgdiff [x] [z]` — prints Rust's exact router channels (temperature, vegetation,
 * continents, erosion, ridges) and final_density at Y = [-64, -32, 0, 32, 64, 96, 128, 160]
 * so you can verify 1:1 parity against Vanilla Paper 26.3.
 */
public final class DiffCommand implements CommandExecutor {

    private static final int[] SAMPLE_YS = {-64, -32, 0, 32, 64, 96, 128, 160};
    private final BukkitRustPlugin plugin;

    public DiffCommand(BukkitRustPlugin plugin) {
        this.plugin = plugin;
    }

    @Override
    public boolean onCommand(CommandSender sender, Command command, String label, String[] args) {
        NativeChunkEngine engine = plugin.engine();
        if (engine == null) {
            sender.sendMessage("Rust chunk engine is not running.");
            return true;
        }
        int x = 0;
        int z = 0;
        if (args.length >= 2) {
            try {
                x = Integer.parseInt(args[0]);
                z = Integer.parseInt(args[1]);
            } catch (NumberFormatException e) {
                sender.sendMessage("Usage: /prcgdiff [x] [z]");
                return true;
            }
        } else if (sender instanceof Player p) {
            x = p.getLocation().getBlockX();
            z = p.getLocation().getBlockZ();
        }

        float[] v = engine.evalDebugColumn(x, z);
        if (v == null || v.length < 13) {
            sender.sendMessage("Failed to evaluate Rust column at (" + x + ", " + z + ").");
            return true;
        }

        sender.sendMessage(String.format("[BUKKITRUST v0.15.0] Column (%d, %d)", x, z));
        sender.sendMessage(String.format(
                "  temp=%.4f  veg=%.4f  cont=%.4f  eros=%.4f  ridge=%.4f",
                v[0], v[1], v[2], v[3], v[4]
        ));
        StringBuilder sb = new StringBuilder("  final_density:");
        for (int i = 0; i < SAMPLE_YS.length; i++) {
            sb.append(String.format(" Y%d=%.4f", SAMPLE_YS[i], v[5 + i]));
        }
        sender.sendMessage(sb.toString());
        return true;
    }
}
