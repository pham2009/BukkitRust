# BukkitRust v1.0

A chunk generation acceleration engine for **Paper 26.3** powered by **Java 25 Foreign Function & Memory (FFM)** and a **Rust native library (`libbukkitrust.so`)**, preserving **1:1 Vanilla 26.3 parity (`0 ULP` bit-exact)**.

This project does not replace Minecraft's default world generator. Instead, a Java agent (`bukkitrust-agent.jar`) selectively transforms bytecode during `premain` to offload heavy worldgen math to Rust FFM and optimize block packing in `doFill`.

---

## Key Features

- **1:1 Vanilla 26.3 parity (`0 ULP`):** Drop-in compatible with existing Paper 26.3 worlds without configuring a custom generator.
- **Single-JAR deployment (auto-extract `.so`):** Embed `libbukkitrust.so` inside `bukkitrust-agent.jar`. On startup, the agent automatically extracts it to `./libbukkitrust.so` right next to `server.jar` if it is not already present.
- **Fast build, no Gradle required:** Build directly with `cargo` and `javac`.
- **Both `glibc` and `musl` (Alpine Linux) support:** Native builds for `aarch64-unknown-linux-gnu`, `x86_64-unknown-linux-gnu`, and `x86_64-unknown-linux-musl` (using `-crt-static`).

## Repository Layout

```text
bukkitrust/
├── Cargo.toml                  # Rust workspace
├── Cargo.lock
├── README.md
├── bukkitrust-agent/
│   ├── MANIFEST.MF             # Declares Premain-Class & Boot-Class-Path
│   └── src/dev/bukkitrust/agent/
│       ├── BukkitRustAgent.java    # ClassFileTransformer bytecode hooks for Paper 26.3
│       └── BukkitRustBridge.java   # FFM bindings, RTree batch, DoFill fast-path, auto-extract .so
├── rust-chunkgen/              # `bukkitrust` crate (cdylib -> libbukkitrust.so)
│   ├── Cargo.toml
│   └── src/
│       ├── lib.rs              # C ABI exports for Java FFM
│       ├── aquifer.rs
│       ├── beardifier.rs
│       ├── biomes_26_3.rs
│       ├── density_vm.rs
│       ├── generator.rs
│       ├── ir.rs
│       ├── json.rs
│       ├── light.rs
│       ├── material_rule.rs
│       ├── noise.rs
│       ├── palette.rs
│       ├── pool.rs
│       ├── random.rs
│       ├── vanilla_perlin.rs
│       └── bin/bench.rs
├── java-bridge/                # Standalone FFM benchmarks & smoke tests
├── paper-plugin/               # Helper plugin (diff / bench / IR export)
├── paper-chunky-bench/         # Large-radius chunk generation benchmark helper
├── bench-suite/
│   └── compare_both.py         # Compares baseline Paper vs BukkitRust
├── examples/                   # Sample worldgen IR JSONs (Overworld, Nether, The End, datapack)
└── tools/
    └── export_worldgen_ir.py
```

## Active Kernels & Optimizations

| Paper 26.3 Component | Optimization |
| --- | --- |
| `NoiseStack#addToVolume` | Rust FFM batch |
| `NoiseStack$Perlin#addToVolume` / `PerlinNoise#addToVolume` | Rust FFM |
| `NoiseStack$SmearedPerlin#addToVolume` / `SmearedPerlinNoise#addToVolume` | Rust FFM |
| `LerpFunction$Sampler#sampleVolume` | BlendedNoise fusion -> Rust FFM |
| `InterpolatedFunction$Sampler#sampleWithBlockStep` | Rust FFM |
| `NoiseFunction$ShiftedXzSampler` / `ShiftedXyzSampler` | Rust FFM |
| `MultiNoiseBiomeSource#createResolverForChunk` | 7D RTree batch + bytecode `FastBiomeResolver` + `short[]` + cached `MemorySegment` -> Rust FFM |
| `NoiseBasedChunkGenerator#doFill` | Direct 4-bit `SimpleBitStorage` `long[]` bit-pack for `STONE`, `WATER`, `LAVA` + deferred `recalcBlockCounts()` + heightmap / sky-AIR / deep-lava short-circuits + `DoFillTls` |

## Requirements

- **Paper:** `26.3`
- **Java:** OpenJDK `25` (with `java.lang.foreign` and `--enable-native-access=ALL-UNNAMED`)
- **Rust:** `1.85+` (`1.100+` recommended) with `cargo`

## Building (No Gradle Required)

### Option 1: Embed `libbukkitrust.so` inside `bukkitrust-agent.jar` (Recommended)

When the server starts, `bukkitrust-agent.jar` automatically extracts `./libbukkitrust.so` into the same directory as `server.jar`.

**On `glibc` Linux (Ubuntu/Debian, ARM64 or x86_64):**
```bash
cd ~/bukkitrust
cargo build --release -p bukkitrust

mkdir -p build/agent
cp target/release/libbukkitrust.so build/agent/libbukkitrust.so

javac -J-XX:TieredStopAtLevel=1 -J-Xms64M -J-Xmx256M \
  -cp ~/test/server.jar \
  -d build/agent \
  $(find bukkitrust-agent/src -name '*.java')

jar cfm ~/test/bukkitrust-agent.jar bukkitrust-agent/MANIFEST.MF -C build/agent .
```

**On Alpine Linux / `musl` (`x86_64-unknown-linux-musl`):**
By default, `musl` targets enable `crt-static`, causing Rust to skip emitting `cdylib`. Pass `RUSTFLAGS="-C target-feature=-crt-static"`:
```bash
cd ~/bukkitrust
RUSTFLAGS="-C target-feature=-crt-static" cargo build --release -p bukkitrust

mkdir -p build/agent
cp target/release/libbukkitrust.so build/agent/libbukkitrust.so

javac -J-XX:TieredStopAtLevel=1 -J-Xms64M -J-Xmx256M \
  -cp ~/test/server.jar \
  -d build/agent \
  $(find bukkitrust-agent/src -name '*.java')

jar cfm ~/test/bukkitrust-agent.jar bukkitrust-agent/MANIFEST.MF -C build/agent .
```

> **Note:** A `musl`-built `libbukkitrust.so` only loads on a `musl` JVM (Alpine), and a `glibc`-built `.so` only loads on a `glibc` JVM (Ubuntu/Debian). Verify your architecture and Java runtime with `uname -m && java -version`.

### Option 2: Place `libbukkitrust.so` directly beside `server.jar`

Copy the native library straight into your server directory instead of `build/agent/`:
```bash
cp target/release/libbukkitrust.so ~/test/libbukkitrust.so
```

## Running the Server

```bash
cd ~/test
java --enable-native-access=ALL-UNNAMED \
  -Dbukkitrust.rtree=true \
  -Dbukkitrust.dofill=true \
  -javaagent:bukkitrust-agent.jar \
  -Xms512M -Xmx1280M -XX:+UseG1GC -XX:MaxGCPauseMillis=100 \
  -XX:+UseStringDeduplication -XX:G1ReservePercent=15 \
  -jar server.jar --nogui
```

When using the embedded `.so`, the first launch prints:
```text
[BukkitRust] Extracted embedded native library to: /path/to/test/libbukkitrust.so
```

> When upgrading to a newer `bukkitrust-agent.jar` containing an updated `.so`, run `rm -f ~/test/libbukkitrust.so` once before restarting so the agent extracts the new library.

## JVM System Properties

| Property | Default | Description |
| --- | --- | --- |
| `-Dbukkitrust.lib=<path>` | *(auto)* | Explicit path to `libbukkitrust.so` (can also be passed via `-javaagent:bukkitrust-agent.jar=/path/to.so`) |
| `-Dbukkitrust.rtree=true` | `false` | Enables the 7D RTree biome batch resolver (Rust FFM + `FastBiomeResolver`) |
| `-Dbukkitrust.dofill=true` | `false` | Enables the `NoiseBasedChunkGenerator#doFill` fast-path (direct 4-bit `long[]` bit-pack) |
| `-Dbukkitrust.shifted=true` | `true` | Enables Rust FFM for `ShiftedXzSampler` / `ShiftedXyzSampler` |
| `-Dbukkitrust.spline=true` | `false` | Enables spline transformation via Rust FFM (optional) |
| `-Dbukkitrust.experimental.all=true` | `false` | Enables all experimental transforms (including `SimpleBitStorage#unpack`) |

## Native Library Resolution Order

`BukkitRustBridge#resolveLibPath()` locates `libbukkitrust.so` in the following order:
1. Path specified by `-Dbukkitrust.lib=...`
2. `./libbukkitrust.so` (same directory as `server.jar`)
3. `libbukkitrust.so` beside `bukkitrust-agent.jar`
4. Auto-extract `/libbukkitrust.so` or `/native/<arch>/libbukkitrust.so` embedded inside `bukkitrust-agent.jar` to `./libbukkitrust.so`
5. Legacy fallback: `plugins/BukkitRust/libbukkitrust.so`

## Recommended Paper Settings for Low-RAM Hosts (e.g., 3.6 GiB RAM)

To cut RAM usage and avoid swap while keeping `view-distance=32` and Vanilla behavior:

- **`config/paper-global.yml`:**
  ```yaml
  chunk-system:
    io-threads: 1
    worker-threads: 2
  ```
- **`config/paper-world-defaults.yml`:**
  ```yaml
  hopper:
    disable-move-event: true
  ```
- **`server.properties`:**
  ```properties
  view-distance=32
  simulation-distance=4
  ```
- **JVM Heap:** `-Xms512M -Xmx1280M` (instead of `-Xmx2048M` on a 3.6 GiB host).

## Scope & Limitations

- **What BukkitRust accelerates:** Heavy chunk generation math (noise stacks, blended noise, interpolated sampling, 7D biome RTree lookups, and `doFill` block packing).
- **Architectural limits:** Rust FFM cannot speed up `NaturalSpawner`, `ItemEntity#mergeWithNeighbours`, `HopperBlockEntity`, or `DefaultRedstoneWireEvaluator` 1:1 because they operate directly on live Java objects and fire Bukkit events on the main thread; per-call FFM boundary overhead would be slower.
- **Low-RAM / ARM64 PRoot builds:** Omit `--release 25` when running `javac` and pass `-J-XX:TieredStopAtLevel=1 -J-Xms64M -J-Xmx256M` to avoid memory pressure and swap thrashing during compilation.

## Troubleshooting

- **`cp: cannot stat 'target/release/libbukkitrust.so'` on `x86_64-unknown-linux-musl`:** Add `RUSTFLAGS="-C target-feature=-crt-static"` to your `cargo build` command.
- **`NoClassDefFoundError: dev/bukkitrust/agent/BukkitRustBridge`:** The JAR was packaged without its manifest. Always package with `jar cfm ~/test/bukkitrust-agent.jar bukkitrust-agent/MANIFEST.MF -C build/agent .` (ensuring `Boot-Class-Path: bukkitrust-agent.jar` is present in `MANIFEST.MF`).
- **`[BukkitRust] libbukkitrust.so not found; using pure Vanilla Java.`:** The `.so` was not embedded into `build/agent/` or placed beside `server.jar`. Verify with `jar tf ~/test/bukkitrust-agent.jar | grep libbukkitrust.so`.