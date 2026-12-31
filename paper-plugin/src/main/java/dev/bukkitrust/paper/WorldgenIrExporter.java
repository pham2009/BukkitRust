package dev.bukkitrust.paper;

/**
 * Exports vanilla + datapack worldgen parameters into the BUKKITRUST Worldgen IR JSON schema.
 *
 * <p>To export live datapack definitions (Terralith, Tectonic, Amplified, custom noise_settings)
 * at server startup, read {@code RegistryAccess.registryOrThrow(Registries.NOISE_SETTINGS)}
 * and serialize {@code DensityFunction} codecs from Paperweight NMS into the same JSON format.</p>
 */
public final class WorldgenIrExporter {
    private WorldgenIrExporter() {}

    public static String defaultOverworldIr(long seed) {
        return """
                {
                  "seed": %d,
                  "noises": {
                    "minecraft:continentalness": { "firstOctave": -9, "amplitudes": [1.0, 1.0, 2.0, 2.0, 2.0, 1.0, 1.0, 1.0, 1.0] },
                    "minecraft:erosion": { "firstOctave": -9, "amplitudes": [1.0, 1.0, 0.0, 1.0, 1.0] },
                    "minecraft:ridge": { "firstOctave": -7, "amplitudes": [1.0, 2.0, 1.0, 0.0, 0.0, 0.0] },
                    "minecraft:temperature": { "firstOctave": -10, "amplitudes": [1.5, 0.0, 1.0, 0.0, 0.0, 0.0] },
                    "minecraft:vegetation": { "firstOctave": -8, "amplitudes": [1.0, 1.0, 0.0, 0.0, 0.0, 0.0] },
                    "minecraft:cave_cheese": { "firstOctave": -8, "amplitudes": [0.5, 1.0, 2.0, 1.0, 2.0, 1.0, 0.0, 2.0, 0.0] },
                    "minecraft:spaghetti_2d": { "firstOctave": -7, "amplitudes": [1.0, 0.5] },
                    "minecraft:surface": { "firstOctave": -6, "amplitudes": [1.0, 1.0, 1.0] }
                  },
                  "density_functions": {
                    "overworld/base_depth": { "type": "minecraft:y_clamped_gradient", "from_y": -64, "to_y": 240, "from_value": 1.5, "to_value": -1.5 },
                    "overworld/continents": { "type": "minecraft:noise", "noise": "minecraft:continentalness", "xz_scale": 0.25, "y_scale": 0.0 },
                    "overworld/erosion": { "type": "minecraft:noise", "noise": "minecraft:erosion", "xz_scale": 0.25, "y_scale": 0.0 },
                    "overworld/ridges": { "type": "minecraft:noise", "noise": "minecraft:ridge", "xz_scale": 0.25, "y_scale": 0.0 },
                    "overworld/terrain_offset": {
                      "type": "minecraft:spline",
                      "spline": {
                        "coordinate": "overworld/continents",
                        "points": [
                          { "location": -1.0, "value": -0.55, "derivative": 0.0 },
                          { "location": -0.35, "value": -0.22, "derivative": 0.8 },
                          { "location": -0.1, "value": 0.05, "derivative": 0.4 },
                          { "location": 0.25, "value": 0.16, "derivative": 0.2 },
                          { "location": 0.65, "value": 0.42, "derivative": 0.5 },
                          { "location": 1.0, "value": 0.65, "derivative": 0.2 }
                        ]
                      }
                    }
                  },
                  "noise_settings": {
                    "min_y": -64,
                    "height": 384,
                    "sea_level": 63,
                    "lava_level": -54,
                    "size_horizontal": 1,
                    "size_vertical": 2,
                    "enable_caves": true,
                    "noise_router": {
                      "continents": "overworld/continents",
                      "erosion": "overworld/erosion",
                      "ridges": "overworld/ridges",
                      "depth": "overworld/base_depth",
                      "temperature": { "type": "minecraft:noise", "noise": "minecraft:temperature", "xz_scale": 0.25, "y_scale": 0.0 },
                      "vegetation": { "type": "minecraft:noise", "noise": "minecraft:vegetation", "xz_scale": 0.25, "y_scale": 0.0 },
                      "cave_cheese": { "type": "minecraft:noise", "noise": "minecraft:cave_cheese", "xz_scale": 1.0, "y_scale": 0.666 },
                      "cave_spaghetti": { "type": "minecraft:noise", "noise": "minecraft:spaghetti_2d", "xz_scale": 1.0, "y_scale": 1.0 },
                      "final_density": {
                        "type": "minecraft:add",
                        "argument1": { "type": "minecraft:add", "argument1": "overworld/base_depth", "argument2": "overworld/terrain_offset" },
                        "argument2": {
                          "type": "minecraft:mul",
                          "argument1": 0.45,
                          "argument2": {
                            "type": "minecraft:add",
                            "argument1": { "type": "minecraft:noise", "noise": "minecraft:surface", "xz_scale": 1.0, "y_scale": 0.5 },
                            "argument2": { "type": "minecraft:mul", "argument1": 0.35, "argument2": { "type": "minecraft:abs", "argument": "overworld/ridges" } }
                          }
                        }
                      }
                    }
                  }
                }
                """.formatted(seed);
    }
}
