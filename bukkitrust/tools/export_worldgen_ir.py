#!/usr/bin/env python3
"""
Export real Minecraft 26.3 / Datapack worldgen JSON (noise_settings, noises, density_functions)
directly into BUKKITRUST Worldgen IR JSON — normalizing BOTH legacy (1.18-1.21) and Minecraft 26.3
schema keys (left/right, input, first/second/alpha, from_coordinate/to_coordinate, shifted noise,
base_octave/amplitude_modifiers, noise.{min_y,height}).

Usage:
  python3 tools/export_worldgen_ir.py <server-or-datapack.jar|zip> [output.json] [noise_setting]
Example (on your Paper server):
  python3 tools/export_worldgen_ir.py ~/test/versions/26.3/paper-26.3.jar \
      ~/test/plugins/BukkitRust/worldgen_ir.json overworld
Example (with Terralith datapack overlay):
  python3 tools/export_worldgen_ir.py ~/test/versions/26.3/paper-26.3.jar \
      ~/test/plugins/BukkitRust/worldgen_ir.json overworld \
      ~/test/world/datapacks/Terralith_v2.6.5+26.3.zip
"""
import json, sys, zipfile

DEFAULT_PALETTE = {
    "minecraft:air": 0,
    "minecraft:stone": 1,
    "minecraft:deepslate": 2,
    "minecraft:dirt": 3,
    "minecraft:grass_block": 4,
    "minecraft:sand": 5,
    "minecraft:sandstone": 6,
    "minecraft:snow_block": 7,
    "minecraft:gravel": 8,
    "minecraft:water": 9,
    "minecraft:lava": 10,
    "minecraft:bedrock": 11,
    "minecraft:terracotta": 12,
    "minecraft:orange_terracotta": 13,
    "minecraft:white_terracotta": 14,
    "minecraft:red_sand": 15,
    "minecraft:red_sandstone": 16,
    "minecraft:coarse_dirt": 17,
    "minecraft:podzol": 18,
    "minecraft:mycelium": 19,
    "minecraft:mud": 20,
    "minecraft:powder_snow": 21,
    "minecraft:ice": 22,
    "minecraft:packed_ice": 23,
    "minecraft:calcite": 24,
}

BINARY_OPS = {"add", "mul", "min", "max", "sub", "div"}
UNARY_OPS = {
    "abs", "square", "cube", "half_negative", "quarter_negative", "squeeze",
    "cache", "cache_2d", "flat_cache", "interpolated", "cache_once",
    "blend_density", "reciprocal",
}

def normalize_df(node):
    """Recursively normalize Minecraft 26.3 density_function keys to canonical IR keys."""
    if isinstance(node, list):
        return [normalize_df(x) for x in node]
    if not isinstance(node, dict):
        return node
    out = {k: normalize_df(v) for k, v in node.items()}
    ty_raw = out.get("type")
    if not isinstance(ty_raw, str):
        return out
    ty = ty_raw.split(":", 1)[1] if ty_raw.startswith("minecraft:") else ty_raw

    if ty in BINARY_OPS:
        if "argument1" not in out and "left" in out:
            out["argument1"] = out.pop("left")
        if "argument2" not in out and "right" in out:
            out["argument2"] = out.pop("right")
    elif ty in UNARY_OPS:
        if "argument" not in out and "input" in out:
            out["argument"] = out.pop("input")
    elif ty == "lerp":
        if "argument1" not in out and "first" in out:
            out["argument1"] = out.pop("first")
        if "argument2" not in out and "second" in out:
            out["argument2"] = out.pop("second")
    elif ty in ("gradient", "y_clamped_gradient"):
        if "from_y" not in out and "from_coordinate" in out:
            out["from_y"] = out.pop("from_coordinate")
        if "to_y" not in out and "to_coordinate" in out:
            out["to_y"] = out.pop("to_coordinate")
    elif ty == "noise" and any(k in out for k in ("shift_x", "shift_y", "shift_z")):
        out["type"] = "minecraft:shifted_noise"
        out.setdefault("shift_x", 0.0)
        out.setdefault("shift_y", 0.0)
        out.setdefault("shift_z", 0.0)
    return out

def load_worldgen_from_zip(path, noises, dfs, settings, material_rules):
    with zipfile.ZipFile(path, "r") as zf:
        for name in zf.namelist():
            if not name.startswith("data/") or not name.endswith(".json"):
                continue
            parts = name.split("/")
            if len(parts) < 5 or parts[2] != "worldgen":
                continue
            ns = parts[1]
            kind = parts[3]
            rel = "/".join(parts[4:])[:-5]
            key = f"{ns}:{rel}"
            try:
                obj = json.loads(zf.read(name).decode("utf-8"))
            except Exception:
                continue
            if kind == "noise":
                first_oct = obj.get("firstOctave", obj.get("base_octave", -7))
                amps = obj.get("amplitudes", obj.get("amplitude_modifiers", [1.0]))
                entry = {"firstOctave": first_oct, "amplitudes": amps}
                if "base_amplitude" in obj:
                    entry["base_amplitude"] = obj["base_amplitude"]
                if "octave_count" in obj:
                    entry["octave_count"] = obj["octave_count"]
                noises[key] = entry
            elif kind == "density_function":
                dfs[key] = normalize_df(obj)
            elif kind == "material_rule":
                material_rules[key] = obj
            elif kind == "noise_settings":
                if isinstance(obj.get("noise_router"), dict):
                    obj["noise_router"] = {
                        rk: normalize_df(rv) for rk, rv in obj["noise_router"].items()
                    }
                settings[key] = obj

def main():
    if len(sys.argv) < 2:
        print(__doc__.strip())
        sys.exit(1)

    base_jar = sys.argv[1]
    out_path = sys.argv[2] if len(sys.argv) > 2 else "worldgen_ir.json"
    setting_name = sys.argv[3] if len(sys.argv) > 3 else "overworld"
    if ":" not in setting_name:
        setting_name = f"minecraft:{setting_name}"
    extra_packs = sys.argv[4:]

    noises, dfs, settings, material_rules = {}, {}, {}, {}
    load_worldgen_from_zip(base_jar, noises, dfs, settings, material_rules)
    for pack in extra_packs:
        load_worldgen_from_zip(pack, noises, dfs, settings, material_rules)

    if setting_name not in settings:
        print(f"ERROR: noise_settings '{setting_name}' not found. Available: {sorted(settings.keys())[:10]}")
        sys.exit(2)

    ns_obj = settings[setting_name]
    ir = {
        "seed": 0,
        "noises": noises,
        "density_functions": dfs,
        "material_rules": material_rules,
        "noise_settings": ns_obj,
        "block_palette": DEFAULT_PALETTE,
        "source": setting_name,
    }
    with open(out_path, "w", encoding="utf-8") as f:
        json.dump(ir, f, separators=(",", ":"))
    print(f"Exported {setting_name}: noises={len(noises)}, density_functions={len(dfs)}, material_rules={len(material_rules)} -> {out_path}")

if __name__ == "__main__":
    main()
