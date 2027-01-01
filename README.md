# BukkitRust

A chunk generation acceleration engine for **Paper 26.3** (and compatible Paper-based forks using Java 25) powered by **Java 25 Foreign Function & Memory (FFM)** and a **Rust native library** (`libbukkitrust.so` on Linux, `bukkitrust.dll` on Windows, `libbukkitrust.dylib` on macOS), preserving **1:1 Vanilla 26.3 parity (`0 ULP` bit-exact)**.

This project does not replace Minecraft's default world generator. Instead, a Java agent (`bukkitrust-agent.jar`) selectively transforms bytecode during `premain` to offload heavy worldgen math to Rust FFM and optimize block packing in `doFill`.

## Key Features

* **1:1 Vanilla 26.3 parity (`0 ULP`):** Drop-in compatible with existing Paper 26.3 worlds without configuring a custom generator.

* **Single-JAR deployment (auto-extract native library):** Embed `libbukkitrust.so` (Linux) or `bukkitrust.dll` (Windows) inside `bukkitrust-agent.jar`. On startup, the agent automatically extracts it right next to `server.jar` if it is not already present.

* **Cross-platform native lookup:** Automatically resolves `bukkitrust.dll` (Windows), `libbukkitrust.so` (Linux `glibc` & Alpine `musl`), or `libbukkitrust.dylib` (macOS).

* **Fast build, no Gradle required:** Build directly with `cargo` and `javac`.

## Repository Layout

```
bukkitrust/
├── Cargo.toml                  # Rust workspace
├── Cargo.lock
├── README.md
├── bukkitrust-agent/
│   ├── MANIFEST.MF             # Declares Premain-Class & Boot-Class-Path
│   └── src/dev/bukkitrust/agent/
│       ├── BukkitRustAgent.java    # ClassFileTransformer bytecode hooks for Paper 26.3
│       └── BukkitRustBridge.java   # FFM bindings, RTree batch, DoFill fast-path, auto-extract native lib
├── rust-chunkgen/              # `bukkitrust` crate (cdylib -> libbukkitrust.so / bukkitrust.dll)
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
└── tools/
    └── export_worldgen_ir.py

```

## Active Kernels & Optimizations

| Paper 26.3 Component | Optimization | 
| ----- | ----- | 
| `NoiseStack#addToVolume` | Rust FFM batch | 
| `NoiseStack$Perlin#addToVolume` / `PerlinNoise#addToVolume` | Rust FFM | 
| `NoiseStack$SmearedPerlin#addToVolume` / `SmearedPerlinNoise#addToVolume` | Rust FFM | 
| `LerpFunction$Sampler#sampleVolume` | BlendedNoise fusion -> Rust FFM | 
| `InterpolatedFunction$Sampler#sampleWithBlockStep` | Rust FFM | 
| `NoiseFunction$ShiftedXzSampler` / `ShiftedXyzSampler` | Rust FFM | 
| `MultiNoiseBiomeSource#createResolverForChunk` | 7D RTree batch + bytecode `FastBiomeResolver` + `short[]` + cached `MemorySegment` -> Rust FFM | 
| `NoiseBasedChunkGenerator#doFill` | Direct 4-bit `SimpleBitStorage` `long[]` bit-pack for `STONE`, `WATER`, `LAVA` + deferred `recalcBlockCounts()` + heightmap / sky-AIR / deep-lava short-circuits + `DoFillTls` | 

## Requirements

* **Server:** Paper `26.3` (and compatible Paper-based forks running Java 25)

* **Java:** OpenJDK `25` (with `java.lang.foreign` and `--enable-native-access=ALL-UNNAMED`)

* **Rust:** `1.85+` (`1.100+` recommended) with `cargo`

* **Windows only:** Visual Studio Build Tools (**Desktop development with C++**) for the MSVC Rust toolchain

## Setup & Build on Linux (No Gradle Required)

### Option 1: Embed `libbukkitrust.so` inside `bukkitrust-agent.jar` (Recommended)

When the server starts, `bukkitrust-agent.jar` automatically extracts `./libbukkitrust.so` into the same directory as `server.jar`.

**On `glibc` Linux (Ubuntu/Debian, ARM64 or x86_64):**

```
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

```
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

> **Note:** A `musl`-built `libbukkitrust.so` only loads on a `musl` JVM (Alpine), and a `glibc`-built `.so` only loads on a `glibc` JVM (Ubuntu/Debian). Verify with `uname -m && java -version`.

### Option 2: Place `libbukkitrust.so` directly beside `server.jar`

Copy the native library straight into your server directory instead of `build/agent/`:

```
cp target/release/libbukkitrust.so ~/test/libbukkitrust.so

```

### Run on Linux

```
cd ~/test
java --enable-native-access=ALL-UNNAMED "-Dbukkitrust.rtree=true" "-Dbukkitrust.dofill=true" "-javaagent:bukkitrust-agent.jar" -Xms512M -Xmx1280M -XX:+UseG1GC -XX:MaxGCPauseMillis=100 -XX:+UseStringDeduplication -XX:G1ReservePercent=15 -jar server.jar --nogui

```

## Setup, Build & Run on Windows (PowerShell)

### 1. Create the server folder and extract BukkitRust

Assume your server is in `E:\minecraft-server` and `bukkitrust-v1.0.zip` is in `E:\`:

```
New-Item -ItemType Directory -Force -Path "E:\minecraft-server"
Expand-Archive -Path "E:\bukkitrust-v1.0.zip" -DestinationPath "E:\bukkitrust-src" -Force

```

Place your Paper 26.3 JAR at `E:\minecraft-server\server.jar`.

### 2. Verify Java 25 and Rust

```
java -version
javac -version
cargo --version

```

### 3. Build `bukkitrust.dll` and embed it into `bukkitrust-agent.jar`

```
cd "E:\bukkitrust-src\bukkitrust"

# Build Windows native library (target\release\bukkitrust.dll)
cargo build --release -p bukkitrust

# Prepare agent build folder and embed bukkitrust.dll
Remove-Item -Recurse -Force "build\agent" -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force -Path "build\agent" | Out-Null
Copy-Item "target\release\bukkitrust.dll" "build\agent\bukkitrust.dll" -Force

# Compile agent Java sources
$sources = Get-ChildItem -Path "bukkitrust-agent\src" -Recurse -Filter "*.java" | ForEach-Object { $_.FullName }
javac -J-XX:TieredStopAtLevel=1 -J-Xms64M -J-Xmx256M `
  -cp "E:\minecraft-server\server.jar" `
  -d "build\agent" `
  $sources

# Package JAR with Boot-Class-Path manifest
jar cfm "E:\minecraft-server\bukkitrust-agent.jar" "bukkitrust-agent\MANIFEST.MF" -C "build\agent" .

```

> **Optional:** To place `bukkitrust.dll` next to `server.jar` manually instead of embedding it:
> `Copy-Item "target\release\bukkitrust.dll" "E:\minecraft-server\bukkitrust.dll" -Force`

### 4. Run directly in PowerShell

In **PowerShell**, wrap `-D...` arguments containing dots in double quotes `""` (otherwise PowerShell splits `-Dbukkitrust.rtree=true` at the `.` and fails with `Could not find or load main class .rtree=true`):

```
cd "E:\minecraft-server"
java --enable-native-access=ALL-UNNAMED "-Dbukkitrust.rtree=true" "-Dbukkitrust.dofill=true" "-javaagent:bukkitrust-agent.jar" -Xms512M -Xmx1280M -XX:+UseG1GC -XX:MaxGCPauseMillis=100 -XX:+UseStringDeduplication -XX:G1ReservePercent=15 -jar server.jar --nogui

```

On first launch with the embedded DLL, you will see:

```
[BukkitRust] Extracted embedded native library to: E:\minecraft-server\bukkitrust.dll

```

### 5. Create a reusable `start.bat` or `start.ps1`

**Create `E:\minecraft-server\start.bat` (run this whole block to create the file, then double-click `start.bat` — do not paste the `java ...` + `pause` lines directly into PowerShell):**

```
@'
@echo off
cd /d "%~dp0"
java --enable-native-access=ALL-UNNAMED "-Dbukkitrust.rtree=true" "-Dbukkitrust.dofill=true" "-javaagent:bukkitrust-agent.jar" -Xms512M -Xmx1280M -XX:+UseG1GC -XX:MaxGCPauseMillis=100 -XX:+UseStringDeduplication -XX:G1ReservePercent=15 -jar server.jar --nogui
pause
'@ | Set-Content -Path "E:\minecraft-server\start.bat" -Encoding ASCII

```

**Or create `E:\minecraft-server\start.ps1`:**

```
@'
Set-Location $PSScriptRoot
java --enable-native-access=ALL-UNNAMED "-Dbukkitrust.rtree=true" "-Dbukkitrust.dofill=true" "-javaagent:bukkitrust-agent.jar" -Xms512M -Xmx1280M -XX:+UseG1GC -XX:MaxGCPauseMillis=100 -XX:+UseStringDeduplication -XX:G1ReservePercent=15 -jar server.jar --nogui
'@ | Set-Content -Path "E:\minecraft-server\start.ps1" -Encoding UTF8

```

> Accept the Minecraft EULA by creating `eula.txt`:
> `Set-Content -Path "E:\minecraft-server\eula.txt" -Value "eula=true" -Encoding ASCII`

> **Upgrading note:** When replacing `bukkitrust-agent.jar` with a newer build containing an updated native library, delete the previously extracted `libbukkitrust.so` (Linux) or `bukkitrust.dll` (Windows) once before starting the server.

## JVM System Properties

| Property | Default | Description | 
| ----- | ----- | ----- | 
| `-Dbukkitrust.lib=<path>` | *(auto)* | Explicit path to `libbukkitrust.so` / `bukkitrust.dll` (can also be passed via `-javaagent:bukkitrust-agent.jar=/path/to/lib`) | 
| `-Dbukkitrust.rtree=true` | `false` | Enables the 7D RTree biome batch resolver (Rust FFM + `FastBiomeResolver`) | 
| `-Dbukkitrust.dofill=true` | `false` | Enables the `NoiseBasedChunkGenerator#doFill` fast-path (direct 4-bit `long[]` bit-pack) | 
| `-Dbukkitrust.shifted=true` | `true` | Enables Rust FFM for `ShiftedXzSampler` / `ShiftedXyzSampler` | 
| `-Dbukkitrust.spline=true` | `false` | Enables spline transformation via Rust FFM (optional) | 
| `-Dbukkitrust.experimental.all=true` | `false` | Enables all experimental transforms (including `SimpleBitStorage#unpack`) | 

## Native Library Resolution Order

`BukkitRustBridge#resolveLibPath()` selects the filename by OS (`bukkitrust.dll` on Windows, `libbukkitrust.dylib` on macOS, `libbukkitrust.so` on Linux) and checks in order:

1. Path specified by `-Dbukkitrust.lib=...`

2. `./<libName>` (same directory as `server.jar`)

3. `<libName>` beside `bukkitrust-agent.jar`

4. Auto-extract `/<libName>` or `/native/<arch>/<libName>` embedded inside `bukkitrust-agent.jar` to `./<libName>`

5. Legacy fallback: `plugins/BukkitRust/<libName>`

## Recommended Paper Settings for Low-RAM Hosts (e.g., 3.6 GiB RAM)

To cut RAM usage and avoid swap while keeping `view-distance=32` and Vanilla behavior:

* **`config/paper-global.yml`:**

  ```
  chunk-system:
    io-threads: 1
    worker-threads: 2
  
  ```

* **`config/paper-world-defaults.yml`:**

  ```
  hopper:
    disable-move-event: true
  
  ```

* **`server.properties`:**

  ```
  view-distance=32
  simulation-distance=4
  
  ```

* **JVM Heap:** `-Xms512M -Xmx1280M` (instead of `-Xmx2048M` on a 3.6 GiB host).

## Compatibility & Limitations

* **Verified runtime:** Paper `26.3-278` (Java 25). Compatible Paper-based forks usually work when NMS / Moonrise signatures are unchanged. On Spigot `26.3`, agent bytecode hooks match at startup; running Spigot on an existing Paper world directory fails due to the missing `paper` datapack (use a separate world directory with `--world <name>`).

* **Architectural limits:** Rust FFM accelerates chunk generation math (noise stacks, blended noise, interpolated sampling, 7D biome RTree lookups, and `doFill` block packing). It cannot speed up `NaturalSpawner`, `ItemEntity#mergeWithNeighbours`, `HopperBlockEntity`, or `DefaultRedstoneWireEvaluator` 1:1 because they operate directly on live Java objects and fire Bukkit events on the main thread.

* **Low-RAM / ARM64 PRoot builds:** Omit `--release 25` when running `javac` and pass `-J-XX:TieredStopAtLevel=1 -J-Xms64M -J-Xmx256M` to avoid memory pressure and swap thrashing during compilation.

## Troubleshooting

* **PowerShell: `Error: Could not find or load main class .rtree=true`:** Wrap `-D` flags in double quotes (`"-Dbukkitrust.rtree=true" "-Dbukkitrust.dofill=true" "-javaagent:bukkitrust-agent.jar"`).

* **Windows: `Native library (bukkitrust.dll) not found`:** Linux `.so` files do not work on Windows. Build `bukkitrust.dll` natively on Windows with `cargo build --release -p bukkitrust` and embed it into `build\agent\` before running `jar cfm`.

* **Alpine / `musl`: `cp: cannot stat 'target/release/libbukkitrust.so'`:** Add `RUSTFLAGS="-C target-feature=-crt-static"` to your `cargo build` command.

* **`NoClassDefFoundError: dev/bukkitrust/agent/BukkitRustBridge`:** The JAR was packaged without its manifest. Always package with `jar cfm ... bukkitrust-agent/MANIFEST.MF -C build/agent .` (ensuring `Boot-Class-Path: bukkitrust-agent.jar` is present).

* **`Failed to load datapacks ... Overworld settings missing` when switching server software:** Do not reuse a Paper `./world` folder directly with Spigot; pass `--world spigot_world` or move the old world aside.
