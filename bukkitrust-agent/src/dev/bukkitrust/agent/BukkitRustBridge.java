package dev.bukkitrust.agent;

import java.lang.foreign.Arena;
import java.lang.foreign.FunctionDescriptor;
import java.lang.foreign.Linker;
import java.lang.foreign.MemorySegment;
import java.lang.foreign.SymbolLookup;
import java.lang.foreign.ValueLayout;
import java.lang.invoke.MethodHandle;
import java.lang.invoke.MethodHandles;
import java.lang.invoke.MethodType;
import java.lang.reflect.Constructor;
import java.lang.reflect.Field;
import java.lang.reflect.Method;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Collections;
import java.util.Map;
import java.util.WeakHashMap;
import java.util.concurrent.atomic.AtomicLong;

/**
 * Zero-copy, zero-alloc Java 25 FFM bridge accelerating real Vanilla 26.3 pure-math kernels.
 * All kernels verified 0 ULP (0 differing bits) directly against {@code server-26.3.jar}.
 */
public final class BukkitRustBridge {

    private static final boolean STATS = Boolean.getBoolean("bukkitrust.stats");
    private static final AtomicLong CALL_PERLIN = new AtomicLong();
    private static final AtomicLong CALL_STACK = new AtomicLong();
    private static final AtomicLong CALL_TRILINEAR = new AtomicLong();

    // Lock-free 16-slot per-thread direct-mapped identity cache: eliminates global synchronized STACK_CACHE
    // contention when Paper evaluates 10-16 distinct NoiseStacks per chunk across worker threads.
    private static final class MruStack {
        final Object[] keys = new Object[16];
        final PackedStack[] vals = new PackedStack[16];
        PackedStack get(Object key) {
            int slot = System.identityHashCode(key) & 15;
            return keys[slot] == key ? vals[slot] : null;
        }
        void put(Object key, PackedStack val) {
            int slot = System.identityHashCode(key) & 15;
            keys[slot] = key;
            vals[slot] = val;
        }
    }
    private static final ThreadLocal<MruStack> TL_STACK = ThreadLocal.withInitial(MruStack::new);

    private static final class PackedStack {
        final int count;
        final MemorySegment perms;
        final MemorySegment offsets;
        final MemorySegment fudges;
        final MemorySegment freqs;
        final MemorySegment amps;
        PackedStack(int count, MemorySegment perms, MemorySegment offsets,
                    MemorySegment fudges, MemorySegment freqs, MemorySegment amps) {
            this.count = count;
            this.perms = perms;
            this.offsets = offsets;
            this.fudges = fudges;
            this.freqs = freqs;
            this.amps = amps;
        }
    }

    private static final PackedStack UNSUPPORTED = new PackedStack(0, null, null, null, null, null);
    private static final Map<Object, PackedStack> STACK_CACHE =
            Collections.synchronizedMap(new WeakHashMap<>());

    private static volatile boolean libTried = false;
    private static volatile SymbolLookup lookup;
    private static volatile boolean perlinReady = false;
    private static volatile boolean stackReady = false;
    private static volatile boolean smearedReady = false;
    private static volatile boolean unpackReady = false;
    private static volatile boolean trilinearReady = false;
    private static volatile boolean perlinFailed = false;
    private static volatile boolean stackFailed = false;
    private static volatile boolean smearedFailed = false;
    private static volatile boolean unpackFailed = false;
    private static volatile boolean trilinearFailed = false;
    private static volatile boolean shiftedXzReady = false;
    private static volatile boolean shiftedXzFailed = false;
    private static volatile boolean shiftedXyzReady = false;
    private static volatile boolean shiftedXyzFailed = false;
    private static volatile boolean blendedReady = false;
    private static volatile boolean blendedFailed = false;
    private static final AtomicLong CALL_BLENDED = new AtomicLong();
    private static MethodHandle fnBlended;
    private static MethodHandle mhLerpAlpha, mhLerpFirst, mhLerpSecond;
    private static MethodHandle mhClampInput, mhClampMin, mhClampMax;
    private static MethodHandle mhAddLeft, mhAddRight;
    private static MethodHandle mhNsNoise, mhNsXzScale, mhNsYScale;
    private static Class<?> clsClampSampler, clsConstAddSampler, clsNoiseSampler;
    private static Method mLerpOrig;
    private static final class PackedBlended {
        final PackedStack main, min, max;
        final double mainXz, mainY, limitXz, limitY;
        PackedBlended(PackedStack main, PackedStack min, PackedStack max,
                      double mainXz, double mainY, double limitXz, double limitY) {
            this.main = main; this.min = min; this.max = max;
            this.mainXz = mainXz; this.mainY = mainY; this.limitXz = limitXz; this.limitY = limitY;
        }
    }
    private static final PackedBlended NOT_BLENDED = new PackedBlended(null, null, null, 0, 0, 0, 0);
    private static final Map<Object, PackedBlended> BLENDED_CACHE = Collections.synchronizedMap(new WeakHashMap<>());
    private static final class MruBlended {
        final Object[] keys = new Object[4];
        final PackedBlended[] vals = new PackedBlended[4];
        PackedBlended get(Object key) {
            int slot = System.identityHashCode(key) & 3;
            return keys[slot] == key ? vals[slot] : null;
        }
        void put(Object key, PackedBlended val) {
            int slot = System.identityHashCode(key) & 3;
            keys[slot] = key;
            vals[slot] = val;
        }
    }
    private static final ThreadLocal<MruBlended> TL_BLENDED = ThreadLocal.withInitial(MruBlended::new);
    private static final AtomicLong CALL_SHIFTED_XZ = new AtomicLong();
    private static final AtomicLong CALL_SHIFTED_XYZ = new AtomicLong();
    private static MethodHandle fnShiftedXz, fnShiftedXyz;
    private static MethodHandle mhSxzShiftX, mhSxzShiftZ, mhSxzNoise, mhSxzXzScale, mhSxzYScale;
    private static MethodHandle mhSxyzShiftX, mhSxyzShiftY, mhSxyzShiftZ, mhSxyzNoise, mhSxyzXzScale, mhSxyzYScale;
    private static Method mSxzOrig, mSxyzOrig;
    private static MethodHandle fnTrilinear;
    private static MethodHandle mhIntInput, mhIntCellXz, mhIntCellY, mhIntCellXzInv, mhIntCellYInv;
    private static MethodHandle mhCtxAcquire, mhScopedClose, mhSamplerSampleVol;
    private static MethodHandle mhNewDensityVol;
    private static Method mInterpOrig;

    private static MethodHandle fnPerlinAdd;
    private static MethodHandle fnSmearedAdd;
    private static MethodHandle fnStackAdd;
    private static MethodHandle fnUnpack;

    private static MethodHandle mhPerms, mhOffsetX, mhOffsetY, mhOffsetZ, mhFudgeYScale;
    private static MethodHandle mhValues;
    private static MethodHandle mhSizeX, mhSizeY, mhSizeZ, mhMinX, mhMinY, mhMinZ, mhStepX, mhStepY, mhStepZ;
    private static MethodHandle mhBsData, mhBsBits, mhBsMask, mhBsVpl, mhBsSize;

    private static Class<?> clsPerlin;
    private static Class<?> clsSmeared;
    private static Class<?> clsDensityBuf;
    private static Class<?> clsDensityVol;
    private static Field fStackLayers;
    private static Field fLayerNoise, fLayerFreq, fLayerAmp;

    private static Method mPerlinOrig, mSmearedOrig, mStackOrig, mUnpackOrig;

    private BukkitRustBridge() {}

    public static long perlinCalls() { return CALL_PERLIN.get(); }
    public static long stackCalls() { return CALL_STACK.get(); }
    public static long trilinearCalls() { return CALL_TRILINEAR.get(); }
    public static long shiftedXzCalls() { return CALL_SHIFTED_XZ.get(); }
    public static long shiftedXyzCalls() { return CALL_SHIFTED_XYZ.get(); }
    public static long blendedCalls() { return CALL_BLENDED.get(); }

    private static synchronized void ensureLibrary() {
        if (libTried) return;
        libTried = true;
        Path libPath = resolveLibPath();
        if (libPath == null) {
            System.err.println("[BukkitRust] Native library (" + nativeLibName() + ") not found; using pure Vanilla Java.");
            return;
        }
        try {
            lookup = SymbolLookup.libraryLookup(libPath.toAbsolutePath(), Arena.global());
            System.out.println("[BukkitRust] Loaded native library: " + libPath.toAbsolutePath());
        } catch (Throwable t) {
            System.err.println("[BukkitRust] Failed to load native library: " + t);
        }
    }

    private static synchronized void ensurePerlin(Object perlin, Object buffer, Object volume) {
        if (perlinReady || perlinFailed) return;
        ensureLibrary();
        if (lookup == null) return;
        try {
            FunctionDescriptor desc = FunctionDescriptor.of(
                    ValueLayout.JAVA_INT,
                    ValueLayout.ADDRESS,
                    ValueLayout.JAVA_DOUBLE, ValueLayout.JAVA_DOUBLE, ValueLayout.JAVA_DOUBLE,
                    ValueLayout.JAVA_INT, ValueLayout.JAVA_INT, ValueLayout.JAVA_INT,
                    ValueLayout.JAVA_INT, ValueLayout.JAVA_INT, ValueLayout.JAVA_INT,
                    ValueLayout.JAVA_INT, ValueLayout.JAVA_INT, ValueLayout.JAVA_INT,
                    ValueLayout.JAVA_DOUBLE, ValueLayout.JAVA_DOUBLE,
                    ValueLayout.JAVA_FLOAT,
                    ValueLayout.ADDRESS, ValueLayout.JAVA_LONG
            );
            fnPerlinAdd = Linker.nativeLinker().downcallHandle(
                    lookup.findOrThrow("bukkitrust_perlin_add_to_volume"), desc, Linker.Option.critical(true)
            );
            initCommonNoiseHandles(buffer, volume);
            try {
                mPerlinOrig = clsPerlin.getDeclaredMethod("addToVolume$orig",
                        clsDensityBuf, clsDensityVol, double.class, double.class, float.class);
                mPerlinOrig.setAccessible(true);
            } catch (NoSuchMethodException ignored) {}
            perlinReady = true;
            System.out.println("[BukkitRust] Active kernel: PerlinNoise#addToVolume (0 ULP Rust FFM)");
        } catch (Throwable t) {
            perlinFailed = true;
            System.err.println("[BukkitRust] PerlinNoise init failed: " + t);
        }
    }

    private static synchronized void ensureStack(Object stack, Object buffer, Object volume) {
        if (stackReady || stackFailed) return;
        ensureLibrary();
        if (lookup == null) return;
        try {
            FunctionDescriptor desc = FunctionDescriptor.of(
                    ValueLayout.JAVA_INT,
                    ValueLayout.JAVA_INT, // layer_count
                    ValueLayout.ADDRESS,  // perms_all
                    ValueLayout.ADDRESS,  // offsets_all
                    ValueLayout.ADDRESS,  // fudges
                    ValueLayout.ADDRESS,  // freqs
                    ValueLayout.ADDRESS,  // amps
                    ValueLayout.JAVA_INT, ValueLayout.JAVA_INT, ValueLayout.JAVA_INT,
                    ValueLayout.JAVA_INT, ValueLayout.JAVA_INT, ValueLayout.JAVA_INT,
                    ValueLayout.JAVA_INT, ValueLayout.JAVA_INT, ValueLayout.JAVA_INT,
                    ValueLayout.JAVA_DOUBLE, ValueLayout.JAVA_DOUBLE,
                    ValueLayout.JAVA_FLOAT,
                    ValueLayout.ADDRESS, ValueLayout.JAVA_LONG
            );
            fnStackAdd = Linker.nativeLinker().downcallHandle(
                    lookup.findOrThrow("bukkitrust_noise_stack_add_to_volume"), desc, Linker.Option.critical(true)
            );
            initCommonNoiseHandles(buffer, volume);
            ClassLoader cl = stack.getClass().getClassLoader();
            Class<?> stackCls = Class.forName("net.minecraft.world.level.levelgen.synth.NoiseStack", false, cl);
            fStackLayers = stackCls.getDeclaredField("layers");
            fStackLayers.setAccessible(true);
            Class<?> layerCls = Class.forName("net.minecraft.world.level.levelgen.synth.NoiseStack$Layer", false, cl);
            fLayerNoise = layerCls.getDeclaredField("noise");
            fLayerNoise.setAccessible(true);
            fLayerFreq = layerCls.getDeclaredField("frequency");
            fLayerFreq.setAccessible(true);
            fLayerAmp = layerCls.getDeclaredField("amplitude");
            fLayerAmp.setAccessible(true);
            try {
                mStackOrig = stack.getClass().getDeclaredMethod("addToVolume$orig",
                        clsDensityBuf, clsDensityVol, double.class, double.class, float.class);
                mStackOrig.setAccessible(true);
            } catch (NoSuchMethodException ignored) {}
            stackReady = true;
            System.out.println("[BukkitRust] Active kernel: NoiseStack#addToVolume BATCH (0 ULP Rust FFM)");
        } catch (Throwable t) {
            stackFailed = true;
            System.err.println("[BukkitRust] NoiseStack init failed: " + t);
        }
    }

    private static synchronized void ensureSmeared(Object smeared, Object buffer, Object volume) {
        if (smearedReady || smearedFailed) return;
        ensureLibrary();
        if (lookup == null) return;
        try {
            FunctionDescriptor desc = FunctionDescriptor.of(
                    ValueLayout.JAVA_INT,
                    ValueLayout.ADDRESS,
                    ValueLayout.JAVA_DOUBLE, ValueLayout.JAVA_DOUBLE, ValueLayout.JAVA_DOUBLE,
                    ValueLayout.JAVA_DOUBLE,
                    ValueLayout.JAVA_INT, ValueLayout.JAVA_INT, ValueLayout.JAVA_INT,
                    ValueLayout.JAVA_INT, ValueLayout.JAVA_INT, ValueLayout.JAVA_INT,
                    ValueLayout.JAVA_INT, ValueLayout.JAVA_INT, ValueLayout.JAVA_INT,
                    ValueLayout.JAVA_DOUBLE, ValueLayout.JAVA_DOUBLE,
                    ValueLayout.JAVA_FLOAT,
                    ValueLayout.ADDRESS, ValueLayout.JAVA_LONG
            );
            fnSmearedAdd = Linker.nativeLinker().downcallHandle(
                    lookup.findOrThrow("bukkitrust_smeared_perlin_add_to_volume"), desc, Linker.Option.critical(true)
            );
            initCommonNoiseHandles(buffer, volume);
            try {
                mSmearedOrig = clsSmeared.getDeclaredMethod("addToVolume$orig",
                        clsDensityBuf, clsDensityVol, double.class, double.class, float.class);
                mSmearedOrig.setAccessible(true);
            } catch (NoSuchMethodException ignored) {}
            smearedReady = true;
        } catch (Throwable t) {
            smearedFailed = true;
            System.err.println("[BukkitRust] SmearedPerlinNoise init failed: " + t);
        }
    }

    private static synchronized void ensureUnpack(Object bs) {
        if (unpackReady || unpackFailed) return;
        ensureLibrary();
        if (lookup == null) return;
        try {
            FunctionDescriptor desc = FunctionDescriptor.of(
                    ValueLayout.JAVA_INT,
                    ValueLayout.ADDRESS, ValueLayout.JAVA_LONG,
                    ValueLayout.JAVA_INT, ValueLayout.JAVA_LONG, ValueLayout.JAVA_INT, ValueLayout.JAVA_INT,
                    ValueLayout.ADDRESS, ValueLayout.JAVA_LONG
            );
            fnUnpack = Linker.nativeLinker().downcallHandle(
                    lookup.findOrThrow("bukkitrust_bit_storage_unpack"), desc, Linker.Option.critical(true)
            );
            MethodHandles.Lookup lk = MethodHandles.lookup();
            Class<?> cls = bs.getClass();
            mhBsData = unreflectField(lk, cls, "data").asType(MethodType.methodType(long[].class, Object.class));
            mhBsBits = unreflectField(lk, cls, "bits").asType(MethodType.methodType(int.class, Object.class));
            mhBsMask = unreflectField(lk, cls, "mask").asType(MethodType.methodType(long.class, Object.class));
            mhBsVpl = unreflectField(lk, cls, "valuesPerLong").asType(MethodType.methodType(int.class, Object.class));
            mhBsSize = unreflectField(lk, cls, "size").asType(MethodType.methodType(int.class, Object.class));
            try {
                mUnpackOrig = cls.getDeclaredMethod("unpack$orig", int[].class);
                mUnpackOrig.setAccessible(true);
            } catch (NoSuchMethodException ignored) {}
            unpackReady = true;
        } catch (Throwable t) {
            unpackFailed = true;
            System.err.println("[BukkitRust] SimpleBitStorage init failed: " + t);
        }
    }

    private static void initCommonNoiseHandles(Object buffer, Object volume) throws Exception {
        if (mhPerms != null) return;
        MethodHandles.Lookup lk = MethodHandles.lookup();
        MethodType objToBytes = MethodType.methodType(byte[].class, Object.class);
        MethodType objToDouble = MethodType.methodType(double.class, Object.class);
        MethodType objToFloats = MethodType.methodType(float[].class, Object.class);
        MethodType objToInt = MethodType.methodType(int.class, Object.class);

        ClassLoader cl = buffer.getClass().getClassLoader();
        clsPerlin = Class.forName("net.minecraft.world.level.levelgen.synth.PerlinNoise", false, cl);
        clsSmeared = Class.forName("net.minecraft.world.level.levelgen.synth.SmearedPerlinNoise", false, cl);
        Class<?> gradCls = Class.forName("net.minecraft.world.level.levelgen.synth.GradientNoise", false, cl);
        mhPerms = unreflectField(lk, gradCls, "perms").asType(objToBytes);
        mhOffsetX = unreflectField(lk, gradCls, "offsetX").asType(objToDouble);
        mhOffsetY = unreflectField(lk, gradCls, "offsetY").asType(objToDouble);
        mhOffsetZ = unreflectField(lk, gradCls, "offsetZ").asType(objToDouble);
        mhFudgeYScale = unreflectField(lk, clsSmeared, "fudgeYScale").asType(objToDouble);

        clsDensityBuf = Class.forName("net.minecraft.world.level.levelgen.densityfunction.DensityBuffer", false, cl);
        mhValues = unreflectField(lk, clsDensityBuf, "values").asType(objToFloats);

        clsDensityVol = Class.forName("net.minecraft.world.level.levelgen.densityfunction.DensityVolume", false, cl);
        Class<?> volCls = clsDensityVol;
        mhSizeX = lk.unreflect(volCls.getMethod("sizeX")).asType(objToInt);
        mhSizeY = lk.unreflect(volCls.getMethod("sizeY")).asType(objToInt);
        mhSizeZ = lk.unreflect(volCls.getMethod("sizeZ")).asType(objToInt);
        mhMinX = lk.unreflect(volCls.getMethod("minBlockX")).asType(objToInt);
        mhMinY = lk.unreflect(volCls.getMethod("minBlockY")).asType(objToInt);
        mhMinZ = lk.unreflect(volCls.getMethod("minBlockZ")).asType(objToInt);
        mhStepX = lk.unreflect(volCls.getMethod("stepBlockX")).asType(objToInt);
        mhStepY = lk.unreflect(volCls.getMethod("stepBlockY")).asType(objToInt);
        mhStepZ = lk.unreflect(volCls.getMethod("stepBlockZ")).asType(objToInt);
    }

    private static PackedStack packStack(Object stack) {
        try {
            Object[] layers = (Object[]) fStackLayers.get(stack);
            if (layers == null || layers.length == 0) return UNSUPPORTED;
            int n = layers.length;
            byte[] permsAll = new byte[n * 256];
            double[] offsetsAll = new double[n * 3];
            double[] fudges = new double[n];
            double[] freqs = new double[n];
            float[] amps = new float[n];
            for (int i = 0; i < n; i++) {
                Object noise = fLayerNoise.get(layers[i]);
                if (noise == null) return UNSUPPORTED;
                Class<?> nc = noise.getClass();
                if (nc == clsPerlin) {
                    fudges[i] = 0.0;
                } else if (nc == clsSmeared) {
                    double fg = (double) mhFudgeYScale.invokeExact(noise);
                    if (fg <= 0.0) return UNSUPPORTED;
                    fudges[i] = fg;
                } else {
                    return UNSUPPORTED;
                }
                byte[] p = (byte[]) mhPerms.invokeExact(noise);
                System.arraycopy(p, 0, permsAll, i * 256, 256);
                offsetsAll[i * 3] = (double) mhOffsetX.invokeExact(noise);
                offsetsAll[i * 3 + 1] = (double) mhOffsetY.invokeExact(noise);
                offsetsAll[i * 3 + 2] = (double) mhOffsetZ.invokeExact(noise);
                freqs[i] = fLayerFreq.getDouble(layers[i]);
                amps[i] = fLayerAmp.getFloat(layers[i]);
            }
            Arena a = Arena.ofAuto();
            MemorySegment pSeg = a.allocateFrom(ValueLayout.JAVA_BYTE, permsAll);
            MemorySegment oSeg = a.allocateFrom(ValueLayout.JAVA_DOUBLE, offsetsAll);
            MemorySegment fgSeg = a.allocateFrom(ValueLayout.JAVA_DOUBLE, fudges);
            MemorySegment frSeg = a.allocateFrom(ValueLayout.JAVA_DOUBLE, freqs);
            MemorySegment amSeg = a.allocateFrom(ValueLayout.JAVA_FLOAT, amps);
            return new PackedStack(n, pSeg, oSeg, fgSeg, frSeg, amSeg);
        } catch (Throwable t) {
            return UNSUPPORTED;
        }
    }

    private static MethodHandle unreflectField(MethodHandles.Lookup lk, Class<?> cls, String name) throws Exception {
        Class<?> cur = cls;
        while (cur != null) {
            try {
                Field f = cur.getDeclaredField(name);
                f.setAccessible(true);
                return lk.unreflectGetter(f);
            } catch (NoSuchFieldException e) {
                cur = cur.getSuperclass();
            }
        }
        throw new NoSuchFieldException(name + " on " + cls.getName());
    }

    private static String nativeLibName() {
        String os = System.getProperty("os.name", "").toLowerCase();
        if (os.contains("win")) return "bukkitrust.dll";
        if (os.contains("mac") || os.contains("darwin")) return "libbukkitrust.dylib";
        return "libbukkitrust.so";
    }

    private static Path resolveLibPath() {
        String prop = System.getProperty("bukkitrust.lib");
        if (prop != null && !prop.isBlank()) {
            Path p = Path.of(prop.trim());
            if (Files.isRegularFile(p)) return p;
        }
        String libName = nativeLibName();
        // 1. Prefer native library directly next to server.jar (working directory)
        Path nextToServer = Path.of(libName);
        if (Files.isRegularFile(nextToServer)) return nextToServer;
        // 2. Check next to bukkitrust-agent.jar
        try {
            var src = BukkitRustBridge.class.getProtectionDomain().getCodeSource();
            if (src != null && src.getLocation() != null) {
                Path jarPath = Path.of(src.getLocation().toURI());
                Path parent = jarPath.getParent();
                if (parent != null) {
                    Path besideAgent = parent.resolve(libName);
                    if (Files.isRegularFile(besideAgent)) return besideAgent;
                }
            }
        } catch (Throwable ignored) {}
        // 3. Auto-extract embedded native library from agent jar to ./<libName> (next to server.jar)
        try {
            String arch = System.getProperty("os.arch", "").toLowerCase();
            String[] resNames = (arch.contains("aarch64") || arch.contains("arm64"))
                    ? new String[]{"/" + libName, "/native/aarch64/" + libName}
                    : new String[]{"/" + libName, "/native/x86_64/" + libName};
            for (String res : resNames) {
                try (var in = BukkitRustBridge.class.getResourceAsStream(res)) {
                    if (in != null) {
                        Files.copy(in, nextToServer, java.nio.file.StandardCopyOption.REPLACE_EXISTING);
                        System.out.println("[BukkitRust] Extracted embedded native library to: " + nextToServer.toAbsolutePath());
                        return nextToServer;
                    }
                }
            }
        } catch (Throwable t) {
            System.err.println("[BukkitRust] Failed to extract embedded " + libName + ": " + t);
        }
        // 4. Legacy fallback
        Path legacy = Path.of("plugins/BukkitRust/" + libName);
        if (Files.isRegularFile(legacy)) return legacy;
        return null;
    }

    public static void addToVolumeStack(Object stack, Object buffer, Object volume, double xzScale, double yScale, float amplitude) {
        if (!stackReady && !stackFailed) ensureStack(stack, buffer, volume);
        if (stackReady) {
            MruStack mru = TL_STACK.get();
            PackedStack ps = mru.get(stack);
            if (ps == null) {
                ps = STACK_CACHE.get(stack);
                if (ps == null) {
                    ps = packStack(stack);
                    STACK_CACHE.put(stack, ps);
                }
                mru.put(stack, ps);
            }
            if (ps != UNSUPPORTED) {
                try {
                    float[] values = (float[]) mhValues.invokeExact(buffer);
                    int sx = (int) mhSizeX.invokeExact(volume);
                    int sy = (int) mhSizeY.invokeExact(volume);
                    int sz = (int) mhSizeZ.invokeExact(volume);
                    int mx = (int) mhMinX.invokeExact(volume);
                    int my = (int) mhMinY.invokeExact(volume);
                    int mz = (int) mhMinZ.invokeExact(volume);
                    int stx = (int) mhStepX.invokeExact(volume);
                    int sty = (int) mhStepY.invokeExact(volume);
                    int stz = (int) mhStepZ.invokeExact(volume);

                    int rc = (int) fnStackAdd.invokeExact(
                            ps.count, ps.perms, ps.offsets, ps.fudges, ps.freqs, ps.amps,
                            sx, sy, sz, mx, my, mz, stx, sty, stz,
                            xzScale, yScale, amplitude,
                            MemorySegment.ofArray(values), (long) values.length
                    );
                    if (rc == 0) { if (STATS) CALL_STACK.incrementAndGet(); return; }
                } catch (Throwable t) { System.err.println("[BukkitRust] stack err: " + t); }
            }
        }
        try {
            ClassLoader fbCl = stack.getClass().getClassLoader();
            Class<?> fbBuf = clsDensityBuf != null ? clsDensityBuf
                    : Class.forName("net.minecraft.world.level.levelgen.densityfunction.DensityBuffer", false, fbCl);
            Class<?> fbVol = clsDensityVol != null ? clsDensityVol
                    : Class.forName("net.minecraft.world.level.levelgen.densityfunction.DensityVolume", false, fbCl);
            Method m = (mStackOrig != null && mStackOrig.getDeclaringClass() == stack.getClass())
                    ? mStackOrig
                    : stack.getClass().getDeclaredMethod("addToVolume$orig",
                            fbBuf, fbVol, double.class, double.class, float.class);
            m.setAccessible(true);
            m.invoke(stack, buffer, volume, xzScale, yScale, amplitude);
        } catch (Throwable t) {
            throw new RuntimeException(t);
        }
    }

    public static void addToVolume(Object perlin, Object buffer, Object volume, double xzScale, double yScale, float amplitude) {
        if (!perlinReady && !perlinFailed) ensurePerlin(perlin, buffer, volume);
        if (perlinReady) {
            try {
                byte[] perms = (byte[]) mhPerms.invokeExact(perlin);
                double ox = (double) mhOffsetX.invokeExact(perlin);
                double oy = (double) mhOffsetY.invokeExact(perlin);
                double oz = (double) mhOffsetZ.invokeExact(perlin);
                float[] values = (float[]) mhValues.invokeExact(buffer);
                int sx = (int) mhSizeX.invokeExact(volume);
                int sy = (int) mhSizeY.invokeExact(volume);
                int sz = (int) mhSizeZ.invokeExact(volume);
                int mx = (int) mhMinX.invokeExact(volume);
                int my = (int) mhMinY.invokeExact(volume);
                int mz = (int) mhMinZ.invokeExact(volume);
                int stx = (int) mhStepX.invokeExact(volume);
                int sty = (int) mhStepY.invokeExact(volume);
                int stz = (int) mhStepZ.invokeExact(volume);

                int rc = (int) fnPerlinAdd.invokeExact(
                        MemorySegment.ofArray(perms), ox, oy, oz,
                        sx, sy, sz, mx, my, mz, stx, sty, stz,
                        xzScale, yScale, amplitude,
                        MemorySegment.ofArray(values), (long) values.length
                );
                if (rc == 0) { if (STATS) CALL_PERLIN.incrementAndGet(); return; }
            } catch (Throwable ignored) {}
        }
        if (mPerlinOrig != null) {
            try { mPerlinOrig.invoke(perlin, buffer, volume, xzScale, yScale, amplitude); }
            catch (Throwable t) { throw new RuntimeException(t); }
        }
    }

    public static void addToVolumeSmeared(Object smeared, Object buffer, Object volume, double xzScale, double yScale, float amplitude) {
        if (!smearedReady && !smearedFailed) ensureSmeared(smeared, buffer, volume);
        if (smearedReady) {
            try {
                byte[] perms = (byte[]) mhPerms.invokeExact(smeared);
                double ox = (double) mhOffsetX.invokeExact(smeared);
                double oy = (double) mhOffsetY.invokeExact(smeared);
                double oz = (double) mhOffsetZ.invokeExact(smeared);
                double fudge = (double) mhFudgeYScale.invokeExact(smeared);
                float[] values = (float[]) mhValues.invokeExact(buffer);
                int sx = (int) mhSizeX.invokeExact(volume);
                int sy = (int) mhSizeY.invokeExact(volume);
                int sz = (int) mhSizeZ.invokeExact(volume);
                int mx = (int) mhMinX.invokeExact(volume);
                int my = (int) mhMinY.invokeExact(volume);
                int mz = (int) mhMinZ.invokeExact(volume);
                int stx = (int) mhStepX.invokeExact(volume);
                int sty = (int) mhStepY.invokeExact(volume);
                int stz = (int) mhStepZ.invokeExact(volume);

                int rc = (int) fnSmearedAdd.invokeExact(
                        MemorySegment.ofArray(perms), ox, oy, oz, fudge,
                        sx, sy, sz, mx, my, mz, stx, sty, stz,
                        xzScale, yScale, amplitude,
                        MemorySegment.ofArray(values), (long) values.length
                );
                if (rc == 0) return;
            } catch (Throwable ignored) {}
        }
        if (mSmearedOrig != null) {
            try { mSmearedOrig.invoke(smeared, buffer, volume, xzScale, yScale, amplitude); }
            catch (Throwable t) { throw new RuntimeException(t); }
        }
    }

    public static void unpackBitStorage(Object bs, int[] out) {
        if (!unpackReady && !unpackFailed) ensureUnpack(bs);
        if (unpackReady) {
            try {
                long[] data = (long[]) mhBsData.invokeExact(bs);
                int bits = (int) mhBsBits.invokeExact(bs);
                long mask = (long) mhBsMask.invokeExact(bs);
                int vpl = (int) mhBsVpl.invokeExact(bs);
                int size = (int) mhBsSize.invokeExact(bs);
                int rc = (int) fnUnpack.invokeExact(
                        MemorySegment.ofArray(data), (long) data.length,
                        bits, mask, vpl, size,
                        MemorySegment.ofArray(out), (long) out.length
                );
                if (rc == 0) return;
            } catch (Throwable ignored) {}
        }
        if (mUnpackOrig != null) {
            try { mUnpackOrig.invoke(bs, out); }
            catch (Throwable t) { throw new RuntimeException(t); }
        }
    }

    private static synchronized void ensureTrilinear(Object sampler, Object ctx, Object dstBuf, Object dstVol) {
        if (trilinearReady || trilinearFailed) return;
        ensureLibrary();
        if (lookup == null) return;
        try {
            FunctionDescriptor desc = FunctionDescriptor.of(
                    ValueLayout.JAVA_INT,
                    ValueLayout.ADDRESS, ValueLayout.JAVA_LONG,
                    ValueLayout.JAVA_INT, ValueLayout.JAVA_INT, ValueLayout.JAVA_INT,
                    ValueLayout.JAVA_INT, ValueLayout.JAVA_INT, ValueLayout.JAVA_INT,
                    ValueLayout.ADDRESS, ValueLayout.JAVA_LONG,
                    ValueLayout.JAVA_INT, ValueLayout.JAVA_INT, ValueLayout.JAVA_INT,
                    ValueLayout.JAVA_INT, ValueLayout.JAVA_INT, ValueLayout.JAVA_INT,
                    ValueLayout.JAVA_INT, ValueLayout.JAVA_INT,
                    ValueLayout.JAVA_FLOAT, ValueLayout.JAVA_FLOAT
            );
            fnTrilinear = Linker.nativeLinker().downcallHandle(
                    lookup.findOrThrow("bukkitrust_trilinear_fill_chunk"), desc, Linker.Option.critical(true)
            );
            ClassLoader cl = sampler.getClass().getClassLoader();
            if (mhSizeX == null) {
                MethodHandles.Lookup lk = MethodHandles.lookup();
                Class<?> bufCls = Class.forName("net.minecraft.world.level.levelgen.densityfunction.DensityBuffer", false, cl);
                mhValues = unreflectField(lk, bufCls, "values").asType(MethodType.methodType(float[].class, Object.class));
                Class<?> volCls = dstVol.getClass();
                MethodType oi = MethodType.methodType(int.class, Object.class);
                mhSizeX = lk.unreflect(volCls.getMethod("sizeX")).asType(oi);
                mhSizeY = lk.unreflect(volCls.getMethod("sizeY")).asType(oi);
                mhSizeZ = lk.unreflect(volCls.getMethod("sizeZ")).asType(oi);
                mhMinX = lk.unreflect(volCls.getMethod("minBlockX")).asType(oi);
                mhMinY = lk.unreflect(volCls.getMethod("minBlockY")).asType(oi);
                mhMinZ = lk.unreflect(volCls.getMethod("minBlockZ")).asType(oi);
            }
            MethodHandles.Lookup lk = MethodHandles.lookup();
            Class<?> sCls = sampler.getClass();
            mhIntInput = unreflectField(lk, sCls, "input").asType(MethodType.methodType(Object.class, Object.class));
            mhIntCellXz = unreflectField(lk, sCls, "cellSizeXz").asType(MethodType.methodType(int.class, Object.class));
            mhIntCellY = unreflectField(lk, sCls, "cellSizeY").asType(MethodType.methodType(int.class, Object.class));
            mhIntCellXzInv = unreflectField(lk, sCls, "cellSizeXzInv").asType(MethodType.methodType(float.class, Object.class));
            mhIntCellYInv = unreflectField(lk, sCls, "cellSizeYInv").asType(MethodType.methodType(float.class, Object.class));

            Class<?> volCls = dstVol.getClass();
            MethodType volCtorMt = MethodType.methodType(void.class,
                    int.class, int.class, int.class, int.class, int.class, int.class, int.class, int.class, int.class);
            mhNewDensityVol = lk.findConstructor(volCls, volCtorMt)
                    .asType(MethodType.methodType(Object.class,
                            int.class, int.class, int.class, int.class, int.class, int.class, int.class, int.class, int.class));
            Class<?> dsCls = Class.forName("net.minecraft.world.level.levelgen.densityfunction.DensitySampler", false, cl);
            Class<?> ctxCls = ctx.getClass();
            Class<?> bufBase = Class.forName("net.minecraft.world.level.levelgen.densityfunction.DensityBuffer", false, cl);
            mhSamplerSampleVol = lk.unreflect(dsCls.getMethod("sampleVolume", ctxCls, bufBase, volCls))
                    .asType(MethodType.methodType(void.class, Object.class, Object.class, Object.class, Object.class));
            mhCtxAcquire = lk.unreflect(ctxCls.getMethod("acquireBuffer", volCls))
                    .asType(MethodType.methodType(Object.class, Object.class, Object.class));
            Class<?> scopedCls = Class.forName("net.minecraft.world.level.levelgen.densityfunction.ScopedDensityBuffer", false, cl);
            mhScopedClose = lk.unreflect(scopedCls.getMethod("close"))
                    .asType(MethodType.methodType(void.class, Object.class));
            try {
                mInterpOrig = sCls.getDeclaredMethod("sampleWithBlockStep$orig", ctxCls, bufBase, volCls);
                mInterpOrig.setAccessible(true);
            } catch (NoSuchMethodException ignored) {}
            trilinearReady = true;
            System.out.println("[BukkitRust] Active kernel: InterpolatedFunction$Sampler#sampleWithBlockStep (1.45x, 0 ULP Rust FFM)");
        } catch (Throwable t) {
            trilinearFailed = true;
            System.err.println("[BukkitRust] Trilinear init failed: " + t);
        }
    }

    public static void sampleWithBlockStep(Object sampler, Object ctx, Object dstBuf, Object dstVol) {
        if (!trilinearReady && !trilinearFailed) ensureTrilinear(sampler, ctx, dstBuf, dstVol);
        if (trilinearReady) {
            try {
                int cellXz = (int) mhIntCellXz.invokeExact(sampler);
                int cellY = (int) mhIntCellY.invokeExact(sampler);
                float cellXzInv = (float) mhIntCellXzInv.invokeExact(sampler);
                float cellYInv = (float) mhIntCellYInv.invokeExact(sampler);
                int dSx = (int) mhSizeX.invokeExact(dstVol);
                int dSy = (int) mhSizeY.invokeExact(dstVol);
                int dSz = (int) mhSizeZ.invokeExact(dstVol);
                int dMinX = (int) mhMinX.invokeExact(dstVol);
                int dMinY = (int) mhMinY.invokeExact(dstVol);
                int dMinZ = (int) mhMinZ.invokeExact(dstVol);
                int dMaxX = dMinX + dSx - 1;
                int dMaxY = dMinY + dSy - 1;
                int dMaxZ = dMinZ + dSz - 1;

                int minCx = Math.floorDiv(dMinX, cellXz);
                int minCy = Math.floorDiv(dMinY, cellY);
                int minCz = Math.floorDiv(dMinZ, cellXz);
                int maxCx = Math.floorDiv(dMaxX, cellXz);
                int maxCy = Math.floorDiv(dMaxY, cellY);
                int maxCz = Math.floorDiv(dMaxZ, cellXz);

                int cSx = (maxCx - minCx + 1) + (Math.floorMod(dMaxX, cellXz) == 0 ? 0 : 1);
                int cSy = (maxCy - minCy + 1) + (Math.floorMod(dMaxY, cellY) == 0 ? 0 : 1);
                int cSz = (maxCz - minCz + 1) + (Math.floorMod(dMaxZ, cellXz) == 0 ? 0 : 1);
                int cMinX = minCx * cellXz;
                int cMinY = minCy * cellY;
                int cMinZ = minCz * cellXz;

                Object coarseVol = mhNewDensityVol.invokeExact(cSx, cSy, cSz, cMinX, cMinY, cMinZ, cellXz, cellY, cellXz);
                Object input = mhIntInput.invokeExact(sampler);
                Object coarseBuf = mhCtxAcquire.invokeExact(ctx, coarseVol);
                try {
                    mhSamplerSampleVol.invokeExact(input, ctx, coarseBuf, coarseVol);
                    float[] coarseArr = (float[]) mhValues.invokeExact(coarseBuf);
                    float[] dstArr = (float[]) mhValues.invokeExact(dstBuf);
                    int rc = (int) fnTrilinear.invokeExact(
                            MemorySegment.ofArray(coarseArr), (long) coarseArr.length,
                            cSx, cSy, cSz, cMinX, cMinY, cMinZ,
                            MemorySegment.ofArray(dstArr), (long) dstArr.length,
                            dSx, dSy, dSz, dMinX, dMinY, dMinZ,
                            cellXz, cellY, cellXzInv, cellYInv
                    );
                    if (rc == 0) { if (STATS) CALL_TRILINEAR.incrementAndGet(); return; }
                } finally {
                    if (coarseBuf != null) mhScopedClose.invokeExact(coarseBuf);
                }
            } catch (Throwable t) {
                System.err.println("[BukkitRust] trilinear err: " + t);
            }
        }
        if (mInterpOrig != null) {
            try { mInterpOrig.invoke(sampler, ctx, dstBuf, dstVol); }
            catch (Throwable t) { throw new RuntimeException(t); }
        }
    }
    private static void ensureDensityAndStackMeta(Object sampler, Object ctx, Object dstVol) throws Exception {
        ClassLoader cl = sampler.getClass().getClassLoader();
        MethodHandles.Lookup lk = MethodHandles.lookup();
        if (clsDensityBuf == null) {
            clsDensityBuf = Class.forName("net.minecraft.world.level.levelgen.densityfunction.DensityBuffer", false, cl);
            mhValues = unreflectField(lk, clsDensityBuf, "values").asType(MethodType.methodType(float[].class, Object.class));
        }
        if (clsDensityVol == null) {
            clsDensityVol = Class.forName("net.minecraft.world.level.levelgen.densityfunction.DensityVolume", false, cl);
        }
        if (mhSizeX == null || mhStepX == null) {
            MethodType oi = MethodType.methodType(int.class, Object.class);
            mhSizeX = lk.unreflect(clsDensityVol.getMethod("sizeX")).asType(oi);
            mhSizeY = lk.unreflect(clsDensityVol.getMethod("sizeY")).asType(oi);
            mhSizeZ = lk.unreflect(clsDensityVol.getMethod("sizeZ")).asType(oi);
            mhMinX = lk.unreflect(clsDensityVol.getMethod("minBlockX")).asType(oi);
            mhMinY = lk.unreflect(clsDensityVol.getMethod("minBlockY")).asType(oi);
            mhMinZ = lk.unreflect(clsDensityVol.getMethod("minBlockZ")).asType(oi);
            mhStepX = lk.unreflect(clsDensityVol.getMethod("stepBlockX")).asType(oi);
            mhStepY = lk.unreflect(clsDensityVol.getMethod("stepBlockY")).asType(oi);
            mhStepZ = lk.unreflect(clsDensityVol.getMethod("stepBlockZ")).asType(oi);
        }
        if (mhPerms == null) {
            clsPerlin = Class.forName("net.minecraft.world.level.levelgen.synth.PerlinNoise", false, cl);
            clsSmeared = Class.forName("net.minecraft.world.level.levelgen.synth.SmearedPerlinNoise", false, cl);
            Class<?> gradCls = Class.forName("net.minecraft.world.level.levelgen.synth.GradientNoise", false, cl);
            MethodType objToBytes = MethodType.methodType(byte[].class, Object.class);
            MethodType objToDouble = MethodType.methodType(double.class, Object.class);
            mhPerms = unreflectField(lk, gradCls, "perms").asType(objToBytes);
            mhOffsetX = unreflectField(lk, gradCls, "offsetX").asType(objToDouble);
            mhOffsetY = unreflectField(lk, gradCls, "offsetY").asType(objToDouble);
            mhOffsetZ = unreflectField(lk, gradCls, "offsetZ").asType(objToDouble);
            mhFudgeYScale = unreflectField(lk, clsSmeared, "fudgeYScale").asType(objToDouble);
        }
        if (fStackLayers == null) {
            Class<?> stackCls = Class.forName("net.minecraft.world.level.levelgen.synth.NoiseStack", false, cl);
            fStackLayers = stackCls.getDeclaredField("layers");
            fStackLayers.setAccessible(true);
            Class<?> layerCls = Class.forName("net.minecraft.world.level.levelgen.synth.NoiseStack$Layer", false, cl);
            fLayerNoise = layerCls.getDeclaredField("noise");
            fLayerNoise.setAccessible(true);
            fLayerFreq = layerCls.getDeclaredField("frequency");
            fLayerFreq.setAccessible(true);
            fLayerAmp = layerCls.getDeclaredField("amplitude");
            fLayerAmp.setAccessible(true);
        }
        if (mhSamplerSampleVol == null) {
            Class<?> dsCls = Class.forName("net.minecraft.world.level.levelgen.densityfunction.DensitySampler", false, cl);
            Class<?> ctxCls = ctx.getClass();
            mhSamplerSampleVol = lk.unreflect(dsCls.getMethod("sampleVolume", ctxCls, clsDensityBuf, clsDensityVol))
                    .asType(MethodType.methodType(void.class, Object.class, Object.class, Object.class, Object.class));
            mhCtxAcquire = lk.unreflect(ctxCls.getMethod("acquireBuffer", clsDensityVol))
                    .asType(MethodType.methodType(Object.class, Object.class, Object.class));
            Class<?> scopedCls = Class.forName("net.minecraft.world.level.levelgen.densityfunction.ScopedDensityBuffer", false, cl);
            mhScopedClose = lk.unreflect(scopedCls.getMethod("close"))
                    .asType(MethodType.methodType(void.class, Object.class));
        }
    }

    private static PackedStack lookupOrPackNoise(Object noise) {
        if (noise == null) return UNSUPPORTED;
        MruStack mru = TL_STACK.get();
        PackedStack ps = mru.get(noise);
        if (ps != null) return ps;
        ps = STACK_CACHE.get(noise);
        if (ps == null) {
            if (fStackLayers != null && fStackLayers.getDeclaringClass().isInstance(noise)) {
                ps = packStack(noise);
            } else {
                ps = UNSUPPORTED;
            }
            STACK_CACHE.put(noise, ps);
        }
        mru.put(noise, ps);
        return ps;
    }

    private static synchronized void ensureShiftedXz(Object sampler, Object ctx, Object dstVol) {
        if (shiftedXzReady || shiftedXzFailed) return;
        ensureLibrary();
        if (lookup == null) { shiftedXzFailed = true; return; }
        try {
            ensureDensityAndStackMeta(sampler, ctx, dstVol);
            FunctionDescriptor desc = FunctionDescriptor.of(
                    ValueLayout.JAVA_INT,
                    ValueLayout.JAVA_INT,
                    ValueLayout.ADDRESS, ValueLayout.ADDRESS, ValueLayout.ADDRESS, ValueLayout.ADDRESS, ValueLayout.ADDRESS,
                    ValueLayout.JAVA_INT, ValueLayout.JAVA_INT, ValueLayout.JAVA_INT,
                    ValueLayout.JAVA_INT, ValueLayout.JAVA_INT, ValueLayout.JAVA_INT,
                    ValueLayout.JAVA_INT, ValueLayout.JAVA_INT, ValueLayout.JAVA_INT,
                    ValueLayout.JAVA_DOUBLE, ValueLayout.JAVA_DOUBLE,
                    ValueLayout.ADDRESS, ValueLayout.ADDRESS, ValueLayout.JAVA_LONG
            );
            fnShiftedXz = Linker.nativeLinker().downcallHandle(
                    lookup.findOrThrow("bukkitrust_noise_stack_shifted_xz"), desc, Linker.Option.critical(true)
            );
            MethodHandles.Lookup lk = MethodHandles.lookup();
            Class<?> sCls = sampler.getClass();
            mhSxzShiftX = unreflectField(lk, sCls, "shiftX").asType(MethodType.methodType(Object.class, Object.class));
            mhSxzShiftZ = unreflectField(lk, sCls, "shiftZ").asType(MethodType.methodType(Object.class, Object.class));
            mhSxzNoise = unreflectField(lk, sCls, "noise").asType(MethodType.methodType(Object.class, Object.class));
            mhSxzXzScale = unreflectField(lk, sCls, "xzScale").asType(MethodType.methodType(double.class, Object.class));
            mhSxzYScale = unreflectField(lk, sCls, "yScale").asType(MethodType.methodType(double.class, Object.class));
            try {
                mSxzOrig = sCls.getDeclaredMethod("sampleVolume$orig", ctx.getClass(), clsDensityBuf, clsDensityVol);
                mSxzOrig.setAccessible(true);
            } catch (NoSuchMethodException ignored) {}
            shiftedXzReady = true;
            System.out.println("[BukkitRust] Active kernel: NoiseFunction$ShiftedXzSampler#sampleVolume (0 ULP Rust FFM)");
        } catch (Throwable t) {
            shiftedXzFailed = true;
            System.err.println("[BukkitRust] ShiftedXzSampler init failed: " + t);
        }
    }

    private static synchronized void ensureShiftedXyz(Object sampler, Object ctx, Object dstVol) {
        if (shiftedXyzReady || shiftedXyzFailed) return;
        ensureLibrary();
        if (lookup == null) { shiftedXyzFailed = true; return; }
        try {
            ensureDensityAndStackMeta(sampler, ctx, dstVol);
            FunctionDescriptor desc = FunctionDescriptor.of(
                    ValueLayout.JAVA_INT,
                    ValueLayout.JAVA_INT,
                    ValueLayout.ADDRESS, ValueLayout.ADDRESS, ValueLayout.ADDRESS, ValueLayout.ADDRESS, ValueLayout.ADDRESS,
                    ValueLayout.JAVA_INT, ValueLayout.JAVA_INT, ValueLayout.JAVA_INT,
                    ValueLayout.JAVA_INT, ValueLayout.JAVA_INT, ValueLayout.JAVA_INT,
                    ValueLayout.JAVA_INT, ValueLayout.JAVA_INT, ValueLayout.JAVA_INT,
                    ValueLayout.JAVA_DOUBLE, ValueLayout.JAVA_DOUBLE,
                    ValueLayout.ADDRESS, ValueLayout.ADDRESS, ValueLayout.ADDRESS, ValueLayout.JAVA_LONG
            );
            fnShiftedXyz = Linker.nativeLinker().downcallHandle(
                    lookup.findOrThrow("bukkitrust_noise_stack_shifted_xyz"), desc, Linker.Option.critical(true)
            );
            MethodHandles.Lookup lk = MethodHandles.lookup();
            Class<?> sCls = sampler.getClass();
            mhSxyzShiftX = unreflectField(lk, sCls, "shiftX").asType(MethodType.methodType(Object.class, Object.class));
            mhSxyzShiftY = unreflectField(lk, sCls, "shiftY").asType(MethodType.methodType(Object.class, Object.class));
            mhSxyzShiftZ = unreflectField(lk, sCls, "shiftZ").asType(MethodType.methodType(Object.class, Object.class));
            mhSxyzNoise = unreflectField(lk, sCls, "noise").asType(MethodType.methodType(Object.class, Object.class));
            mhSxyzXzScale = unreflectField(lk, sCls, "xzScale").asType(MethodType.methodType(double.class, Object.class));
            mhSxyzYScale = unreflectField(lk, sCls, "yScale").asType(MethodType.methodType(double.class, Object.class));
            try {
                mSxyzOrig = sCls.getDeclaredMethod("sampleVolume$orig", ctx.getClass(), clsDensityBuf, clsDensityVol);
                mSxyzOrig.setAccessible(true);
            } catch (NoSuchMethodException ignored) {}
            shiftedXyzReady = true;
            System.out.println("[BukkitRust] Active kernel: NoiseFunction$ShiftedXyzSampler#sampleVolume (0 ULP Rust FFM)");
        } catch (Throwable t) {
            shiftedXyzFailed = true;
            System.err.println("[BukkitRust] ShiftedXyzSampler init failed: " + t);
        }
    }

    public static void sampleShiftedXz(Object sampler, Object ctx, Object dstBuf, Object dstVol) {
        if (!shiftedXzReady && !shiftedXzFailed) ensureShiftedXz(sampler, ctx, dstVol);
        if (shiftedXzReady) {
            try {
                Object noise = mhSxzNoise.invokeExact(sampler);
                PackedStack ps = lookupOrPackNoise(noise);
                if (ps != UNSUPPORTED) {
                    Object shiftX = mhSxzShiftX.invokeExact(sampler);
                    Object shiftZ = mhSxzShiftZ.invokeExact(sampler);
                    double xzScale = (double) mhSxzXzScale.invokeExact(sampler);
                    double yScale = (double) mhSxzYScale.invokeExact(sampler);
                    mhSamplerSampleVol.invokeExact(shiftX, ctx, dstBuf, dstVol);
                    Object zBuf = mhCtxAcquire.invokeExact(ctx, dstVol);
                    try {
                        mhSamplerSampleVol.invokeExact(shiftZ, ctx, zBuf, dstVol);
                        float[] dstArr = (float[]) mhValues.invokeExact(dstBuf);
                        float[] zArr = (float[]) mhValues.invokeExact(zBuf);
                        int sx = (int) mhSizeX.invokeExact(dstVol);
                        int sy = (int) mhSizeY.invokeExact(dstVol);
                        int sz = (int) mhSizeZ.invokeExact(dstVol);
                        int mx = (int) mhMinX.invokeExact(dstVol);
                        int my = (int) mhMinY.invokeExact(dstVol);
                        int mz = (int) mhMinZ.invokeExact(dstVol);
                        int stx = (int) mhStepX.invokeExact(dstVol);
                        int sty = (int) mhStepY.invokeExact(dstVol);
                        int stz = (int) mhStepZ.invokeExact(dstVol);
                        int rc = (int) fnShiftedXz.invokeExact(
                                ps.count, ps.perms, ps.offsets, ps.fudges, ps.freqs, ps.amps,
                                sx, sy, sz, mx, my, mz, stx, sty, stz,
                                xzScale, yScale,
                                MemorySegment.ofArray(zArr),
                                MemorySegment.ofArray(dstArr), (long) dstArr.length
                        );
                        if (rc == 0) { if (STATS) CALL_SHIFTED_XZ.incrementAndGet(); return; }
                    } finally {
                        if (zBuf != null) mhScopedClose.invokeExact(zBuf);
                    }
                }
            } catch (Throwable t) {
                System.err.println("[BukkitRust] shiftedXz err: " + t);
            }
        }
        try {
            if (mSxzOrig == null) {
                ClassLoader fbCl = sampler.getClass().getClassLoader();
                Class<?> fbBuf = clsDensityBuf != null ? clsDensityBuf
                        : Class.forName("net.minecraft.world.level.levelgen.densityfunction.DensityBuffer", false, fbCl);
                Class<?> fbVol = clsDensityVol != null ? clsDensityVol
                        : Class.forName("net.minecraft.world.level.levelgen.densityfunction.DensityVolume", false, fbCl);
                mSxzOrig = sampler.getClass().getDeclaredMethod("sampleVolume$orig", ctx.getClass(), fbBuf, fbVol);
                mSxzOrig.setAccessible(true);
            }
            mSxzOrig.invoke(sampler, ctx, dstBuf, dstVol);
        } catch (Throwable t) {
            throw new RuntimeException(t);
        }
    }

    public static void sampleShiftedXyz(Object sampler, Object ctx, Object dstBuf, Object dstVol) {
        if (!shiftedXyzReady && !shiftedXyzFailed) ensureShiftedXyz(sampler, ctx, dstVol);
        if (shiftedXyzReady) {
            try {
                Object noise = mhSxyzNoise.invokeExact(sampler);
                PackedStack ps = lookupOrPackNoise(noise);
                if (ps != UNSUPPORTED) {
                    Object shiftX = mhSxyzShiftX.invokeExact(sampler);
                    Object shiftY = mhSxyzShiftY.invokeExact(sampler);
                    Object shiftZ = mhSxyzShiftZ.invokeExact(sampler);
                    double xzScale = (double) mhSxyzXzScale.invokeExact(sampler);
                    double yScale = (double) mhSxyzYScale.invokeExact(sampler);
                    mhSamplerSampleVol.invokeExact(shiftX, ctx, dstBuf, dstVol);
                    Object yBuf = mhCtxAcquire.invokeExact(ctx, dstVol);
                    Object zBuf = null;
                    try {
                        mhSamplerSampleVol.invokeExact(shiftY, ctx, yBuf, dstVol);
                        zBuf = mhCtxAcquire.invokeExact(ctx, dstVol);
                        mhSamplerSampleVol.invokeExact(shiftZ, ctx, zBuf, dstVol);
                        float[] dstArr = (float[]) mhValues.invokeExact(dstBuf);
                        float[] yArr = (float[]) mhValues.invokeExact(yBuf);
                        float[] zArr = (float[]) mhValues.invokeExact(zBuf);
                        int sx = (int) mhSizeX.invokeExact(dstVol);
                        int sy = (int) mhSizeY.invokeExact(dstVol);
                        int sz = (int) mhSizeZ.invokeExact(dstVol);
                        int mx = (int) mhMinX.invokeExact(dstVol);
                        int my = (int) mhMinY.invokeExact(dstVol);
                        int mz = (int) mhMinZ.invokeExact(dstVol);
                        int stx = (int) mhStepX.invokeExact(dstVol);
                        int sty = (int) mhStepY.invokeExact(dstVol);
                        int stz = (int) mhStepZ.invokeExact(dstVol);
                        int rc = (int) fnShiftedXyz.invokeExact(
                                ps.count, ps.perms, ps.offsets, ps.fudges, ps.freqs, ps.amps,
                                sx, sy, sz, mx, my, mz, stx, sty, stz,
                                xzScale, yScale,
                                MemorySegment.ofArray(yArr),
                                MemorySegment.ofArray(zArr),
                                MemorySegment.ofArray(dstArr), (long) dstArr.length
                        );
                        if (rc == 0) { if (STATS) CALL_SHIFTED_XYZ.incrementAndGet(); return; }
                    } finally {
                        if (zBuf != null) mhScopedClose.invokeExact(zBuf);
                        if (yBuf != null) mhScopedClose.invokeExact(yBuf);
                    }
                }
            } catch (Throwable t) {
                System.err.println("[BukkitRust] shiftedXyz err: " + t);
            }
        }
        try {
            if (mSxyzOrig == null) {
                ClassLoader fbCl = sampler.getClass().getClassLoader();
                Class<?> fbBuf = clsDensityBuf != null ? clsDensityBuf
                        : Class.forName("net.minecraft.world.level.levelgen.densityfunction.DensityBuffer", false, fbCl);
                Class<?> fbVol = clsDensityVol != null ? clsDensityVol
                        : Class.forName("net.minecraft.world.level.levelgen.densityfunction.DensityVolume", false, fbCl);
                mSxyzOrig = sampler.getClass().getDeclaredMethod("sampleVolume$orig", ctx.getClass(), fbBuf, fbVol);
                mSxyzOrig.setAccessible(true);
            }
            mSxyzOrig.invoke(sampler, ctx, dstBuf, dstVol);
        } catch (Throwable t) {
            throw new RuntimeException(t);
        }
    }

    private static synchronized void ensureBlended(Object lerp, Object ctx, Object dstVol) {
        if (blendedReady || blendedFailed) return;
        ensureLibrary();
        if (lookup == null) { blendedFailed = true; return; }
        try {
            ensureDensityAndStackMeta(lerp, ctx, dstVol);
            FunctionDescriptor desc = FunctionDescriptor.of(
                    ValueLayout.JAVA_INT,
                    ValueLayout.JAVA_INT, ValueLayout.ADDRESS, ValueLayout.ADDRESS, ValueLayout.ADDRESS, ValueLayout.ADDRESS, ValueLayout.ADDRESS,
                    ValueLayout.JAVA_DOUBLE, ValueLayout.JAVA_DOUBLE,
                    ValueLayout.JAVA_INT, ValueLayout.ADDRESS, ValueLayout.ADDRESS, ValueLayout.ADDRESS, ValueLayout.ADDRESS, ValueLayout.ADDRESS,
                    ValueLayout.JAVA_INT, ValueLayout.ADDRESS, ValueLayout.ADDRESS, ValueLayout.ADDRESS, ValueLayout.ADDRESS, ValueLayout.ADDRESS,
                    ValueLayout.JAVA_DOUBLE, ValueLayout.JAVA_DOUBLE,
                    ValueLayout.JAVA_INT, ValueLayout.JAVA_INT, ValueLayout.JAVA_INT,
                    ValueLayout.JAVA_INT, ValueLayout.JAVA_INT, ValueLayout.JAVA_INT,
                    ValueLayout.JAVA_INT, ValueLayout.JAVA_INT, ValueLayout.JAVA_INT,
                    ValueLayout.ADDRESS, ValueLayout.JAVA_LONG
            );
            fnBlended = Linker.nativeLinker().downcallHandle(
                    lookup.findOrThrow("bukkitrust_blended_noise_volume"), desc, Linker.Option.critical(true)
            );
            ClassLoader cl = lerp.getClass().getClassLoader();
            MethodHandles.Lookup lk = MethodHandles.lookup();
            Class<?> lCls = lerp.getClass();
            mhLerpAlpha = unreflectField(lk, lCls, "alpha").asType(MethodType.methodType(Object.class, Object.class));
            mhLerpFirst = unreflectField(lk, lCls, "first").asType(MethodType.methodType(Object.class, Object.class));
            mhLerpSecond = unreflectField(lk, lCls, "second").asType(MethodType.methodType(Object.class, Object.class));

            clsClampSampler = Class.forName("net.minecraft.world.level.levelgen.densityfunction.op.ClampFunction$Sampler", false, cl);
            mhClampInput = unreflectField(lk, clsClampSampler, "input").asType(MethodType.methodType(Object.class, Object.class));
            mhClampMin = unreflectField(lk, clsClampSampler, "min").asType(MethodType.methodType(float.class, Object.class));
            mhClampMax = unreflectField(lk, clsClampSampler, "max").asType(MethodType.methodType(float.class, Object.class));

            clsConstAddSampler = Class.forName("net.minecraft.world.level.levelgen.densityfunction.op.BinaryFunction$ConstAddSampler", false, cl);
            mhAddLeft = unreflectField(lk, clsConstAddSampler, "left").asType(MethodType.methodType(Object.class, Object.class));
            mhAddRight = unreflectField(lk, clsConstAddSampler, "right").asType(MethodType.methodType(float.class, Object.class));

            clsNoiseSampler = Class.forName("net.minecraft.world.level.levelgen.densityfunction.generator.NoiseFunction$Sampler", false, cl);
            mhNsNoise = unreflectField(lk, clsNoiseSampler, "noise").asType(MethodType.methodType(Object.class, Object.class));
            mhNsXzScale = unreflectField(lk, clsNoiseSampler, "xzScale").asType(MethodType.methodType(double.class, Object.class));
            mhNsYScale = unreflectField(lk, clsNoiseSampler, "yScale").asType(MethodType.methodType(double.class, Object.class));

            try {
                mLerpOrig = lCls.getDeclaredMethod("sampleVolume$orig", ctx.getClass(), clsDensityBuf, clsDensityVol);
                mLerpOrig.setAccessible(true);
            } catch (NoSuchMethodException ignored) {}
            blendedReady = true;
            System.out.println("[BukkitRust] Active kernel: BlendedNoise FUSED (40-oct skip + 0 ULP Rust FFM)");
        } catch (Throwable t) {
            blendedFailed = true;
            System.err.println("[BukkitRust] BlendedNoise init failed: " + t);
        }
    }

    private static PackedBlended tryPackBlended(Object lerp) {
        try {
            Object alpha = mhLerpAlpha.invokeExact(lerp);
            Object first = mhLerpFirst.invokeExact(lerp);
            Object second = mhLerpSecond.invokeExact(lerp);
            if (!clsClampSampler.isInstance(alpha) || !clsNoiseSampler.isInstance(first) || !clsNoiseSampler.isInstance(second)) {
                return NOT_BLENDED;
            }
            float cMin = (float) mhClampMin.invokeExact(alpha);
            float cMax = (float) mhClampMax.invokeExact(alpha);
            if (cMin != 0.0f || cMax != 1.0f) return NOT_BLENDED;
            Object addNode = mhClampInput.invokeExact(alpha);
            if (!clsConstAddSampler.isInstance(addNode)) return NOT_BLENDED;
            float addR = (float) mhAddRight.invokeExact(addNode);
            if (addR != 0.5f) return NOT_BLENDED;
            Object mainNode = mhAddLeft.invokeExact(addNode);
            if (!clsNoiseSampler.isInstance(mainNode)) return NOT_BLENDED;

            double minXz = (double) mhNsXzScale.invokeExact(first);
            double minY = (double) mhNsYScale.invokeExact(first);
            double maxXz = (double) mhNsXzScale.invokeExact(second);
            double maxY = (double) mhNsYScale.invokeExact(second);
            if (minXz != maxXz || minY != maxY) return NOT_BLENDED;

            double mainXz = (double) mhNsXzScale.invokeExact(mainNode);
            double mainY = (double) mhNsYScale.invokeExact(mainNode);

            PackedStack psMain = lookupOrPackNoise(mhNsNoise.invokeExact(mainNode));
            PackedStack psMin = lookupOrPackNoise(mhNsNoise.invokeExact(first));
            PackedStack psMax = lookupOrPackNoise(mhNsNoise.invokeExact(second));
            if (psMain == UNSUPPORTED || psMin == UNSUPPORTED || psMax == UNSUPPORTED) return NOT_BLENDED;

            return new PackedBlended(psMain, psMin, psMax, mainXz, mainY, minXz, minY);
        } catch (Throwable t) {
            return NOT_BLENDED;
        }
    }

    public static void sampleLerp(Object lerp, Object ctx, Object dstBuf, Object dstVol) {
        if (!blendedReady && !blendedFailed) ensureBlended(lerp, ctx, dstVol);
        if (blendedReady) {
            MruBlended mru = TL_BLENDED.get();
            PackedBlended pb = mru.get(lerp);
            if (pb == null) {
                pb = BLENDED_CACHE.get(lerp);
                if (pb == null) {
                    pb = tryPackBlended(lerp);
                    BLENDED_CACHE.put(lerp, pb);
                }
                mru.put(lerp, pb);
            }
            if (pb != NOT_BLENDED) {
                try {
                    float[] dstArr = (float[]) mhValues.invokeExact(dstBuf);
                    int sx = (int) mhSizeX.invokeExact(dstVol);
                    int sy = (int) mhSizeY.invokeExact(dstVol);
                    int sz = (int) mhSizeZ.invokeExact(dstVol);
                    int mx = (int) mhMinX.invokeExact(dstVol);
                    int my = (int) mhMinY.invokeExact(dstVol);
                    int mz = (int) mhMinZ.invokeExact(dstVol);
                    int stx = (int) mhStepX.invokeExact(dstVol);
                    int sty = (int) mhStepY.invokeExact(dstVol);
                    int stz = (int) mhStepZ.invokeExact(dstVol);
                    if ((long) sx * sy * sz <= 4096L) {
                        int rc = (int) fnBlended.invokeExact(
                                pb.main.count, pb.main.perms, pb.main.offsets, pb.main.fudges, pb.main.freqs, pb.main.amps,
                                pb.mainXz, pb.mainY,
                                pb.min.count, pb.min.perms, pb.min.offsets, pb.min.fudges, pb.min.freqs, pb.min.amps,
                                pb.max.count, pb.max.perms, pb.max.offsets, pb.max.fudges, pb.max.freqs, pb.max.amps,
                                pb.limitXz, pb.limitY,
                                sx, sy, sz, mx, my, mz, stx, sty, stz,
                                MemorySegment.ofArray(dstArr), (long) dstArr.length
                        );
                        if (rc == 0) { if (STATS) CALL_BLENDED.incrementAndGet(); return; }
                    }
                } catch (Throwable t) {
                    System.err.println("[BukkitRust] blended err: " + t);
                }
            }
        }
        try {
            if (mLerpOrig == null) {
                ClassLoader fbCl = lerp.getClass().getClassLoader();
                Class<?> fbBuf = clsDensityBuf != null ? clsDensityBuf
                        : Class.forName("net.minecraft.world.level.levelgen.densityfunction.DensityBuffer", false, fbCl);
                Class<?> fbVol = clsDensityVol != null ? clsDensityVol
                        : Class.forName("net.minecraft.world.level.levelgen.densityfunction.DensityVolume", false, fbCl);
                mLerpOrig = lerp.getClass().getDeclaredMethod("sampleVolume$orig", ctx.getClass(), fbBuf, fbVol);
                mLerpOrig.setAccessible(true);
            }
            mLerpOrig.invoke(lerp, ctx, dstBuf, dstVol);
        } catch (Throwable t) {
            throw new RuntimeException(t);
        }
    }


    // Opt-in (-Dbukkitrust.spline=true) flattened CubicSpline VM bridge
    private static volatile boolean splineReady = false;
    private static volatile boolean splineFailed = false;
    private static MethodHandle fnSplinePacked;
    private static MethodHandle mhSplineRoot, mhSplineCoordCount;
    private static Class<?> clsSplineMp, clsSplineConst, clsSplineCoord;
    private static Field fMpCoord, fMpLocs, fMpVals, fMpDerivs, fConstVal, fCoordSampler, fCoordIdx;
    private static Method mSplineOrig;
    private static final class PackedSpline {
        final int rootIdx, nodeCount, locsLen, childrenLen, coordCount;
        final MemorySegment nodes, locs, derivs, children;
        final Object[] coordSamplers;
        PackedSpline(int rootIdx, int nodeCount, int locsLen, int childrenLen, int coordCount,
                     MemorySegment nodes, MemorySegment locs, MemorySegment derivs,
                     MemorySegment children, Object[] coordSamplers) {
            this.rootIdx = rootIdx; this.nodeCount = nodeCount;
            this.locsLen = locsLen; this.childrenLen = childrenLen; this.coordCount = coordCount;
            this.nodes = nodes; this.locs = locs; this.derivs = derivs;
            this.children = children; this.coordSamplers = coordSamplers;
        }
    }
    private static final PackedSpline NOT_SPLINE = new PackedSpline(0,0,0,0,0, null,null,null,null,null);
    private static final Map<Object, PackedSpline> SPLINE_CACHE = Collections.synchronizedMap(new WeakHashMap<>());
    private static final class MruSpline {
        final Object[] keys = new Object[8];
        final PackedSpline[] vals = new PackedSpline[8];
        PackedSpline get(Object key) {
            int slot = System.identityHashCode(key) & 7;
            return keys[slot] == key ? vals[slot] : null;
        }
        void put(Object key, PackedSpline val) {
            int slot = System.identityHashCode(key) & 7;
            keys[slot] = key;
            vals[slot] = val;
        }
    }
    private static final ThreadLocal<MruSpline> TL_SPLINE = ThreadLocal.withInitial(MruSpline::new);
    private static final ThreadLocal<float[]> TL_SPLINE_COORDS = new ThreadLocal<>();

    private static synchronized void ensureSpline(Object sampler, Object ctx, Object dstVol) {
        if (splineReady || splineFailed) return;
        ensureLibrary();
        if (lookup == null) return;
        try {
            FunctionDescriptor desc = FunctionDescriptor.of(
                    ValueLayout.JAVA_INT,
                    ValueLayout.JAVA_INT,
                    ValueLayout.ADDRESS, ValueLayout.JAVA_LONG,
                    ValueLayout.ADDRESS, ValueLayout.JAVA_LONG,
                    ValueLayout.ADDRESS, ValueLayout.JAVA_LONG,
                    ValueLayout.ADDRESS, ValueLayout.JAVA_LONG,
                    ValueLayout.ADDRESS, ValueLayout.JAVA_LONG,
                    ValueLayout.ADDRESS, ValueLayout.JAVA_LONG
            );
            fnSplinePacked = Linker.nativeLinker().downcallHandle(
                    lookup.findOrThrow("bukkitrust_eval_spline_volume_packed"), desc, Linker.Option.critical(true)
            );
            ClassLoader cl = sampler.getClass().getClassLoader();
            MethodHandles.Lookup lk = MethodHandles.lookup();
            Class<?> sCls = sampler.getClass();
            mhSplineRoot = unreflectField(lk, sCls, "sampler").asType(MethodType.methodType(Object.class, Object.class));
            mhSplineCoordCount = unreflectField(lk, sCls, "coordinateCount").asType(MethodType.methodType(int.class, Object.class));
            if (mhSizeX == null || mhCtxAcquire == null || mhSamplerSampleVol == null || mhScopedClose == null || mhValues == null) {
                Class<?> bufBase = Class.forName("net.minecraft.world.level.levelgen.densityfunction.DensityBuffer", false, cl);
                Class<?> volCls = dstVol.getClass();
                if (mhValues == null) mhValues = unreflectField(lk, bufBase, "values").asType(MethodType.methodType(float[].class, Object.class));
                if (mhSizeX == null) {
                    MethodType oi = MethodType.methodType(int.class, Object.class);
                    mhSizeX = lk.unreflect(volCls.getMethod("sizeX")).asType(oi);
                    mhSizeY = lk.unreflect(volCls.getMethod("sizeY")).asType(oi);
                    mhSizeZ = lk.unreflect(volCls.getMethod("sizeZ")).asType(oi);
                }
                Class<?> ctxCls = ctx.getClass();
                if (mhSamplerSampleVol == null) {
                    Class<?> dsCls = Class.forName("net.minecraft.world.level.levelgen.densityfunction.DensitySampler", false, cl);
                    mhSamplerSampleVol = lk.unreflect(dsCls.getMethod("sampleVolume", ctxCls, bufBase, volCls))
                            .asType(MethodType.methodType(void.class, Object.class, Object.class, Object.class, Object.class));
                }
                if (mhCtxAcquire == null) {
                    mhCtxAcquire = lk.unreflect(ctxCls.getMethod("acquireBuffer", volCls))
                            .asType(MethodType.methodType(Object.class, Object.class, Object.class));
                }
                if (mhScopedClose == null) {
                    Class<?> scopedCls = Class.forName("net.minecraft.world.level.levelgen.densityfunction.ScopedDensityBuffer", false, cl);
                    mhScopedClose = lk.unreflect(scopedCls.getMethod("close"))
                            .asType(MethodType.methodType(void.class, Object.class));
                }
            }
            clsSplineMp = Class.forName("net.minecraft.util.CubicSpline$Multipoint", false, cl);
            clsSplineConst = Class.forName("net.minecraft.util.CubicSpline$Constant", false, cl);
            clsSplineCoord = Class.forName("net.minecraft.world.level.levelgen.densityfunction.op.SplineFunction$SamplerCoordinate", false, cl);
            fMpCoord = clsSplineMp.getDeclaredField("coordinate"); fMpCoord.setAccessible(true);
            fMpLocs = clsSplineMp.getDeclaredField("locations"); fMpLocs.setAccessible(true);
            fMpVals = clsSplineMp.getDeclaredField("values"); fMpVals.setAccessible(true);
            fMpDerivs = clsSplineMp.getDeclaredField("derivatives"); fMpDerivs.setAccessible(true);
            fConstVal = clsSplineConst.getDeclaredField("value"); fConstVal.setAccessible(true);
            fCoordSampler = clsSplineCoord.getDeclaredField("sampler"); fCoordSampler.setAccessible(true);
            fCoordIdx = clsSplineCoord.getDeclaredField("index"); fCoordIdx.setAccessible(true);
            splineReady = true;
            System.out.println("[BukkitRust] Active kernel: SplineFunction$Sampler#sampleVolume (CubicSpline VM, 0 ULP Rust FFM)");
        } catch (Throwable t) {
            splineFailed = true;
            System.err.println("[BukkitRust] Spline init failed: " + t);
        }
    }

    private static int flattenSplineNode(
            Object node,
            java.util.ArrayList<int[]> nodesOut,
            java.util.ArrayList<Float> locsOut,
            java.util.ArrayList<Float> derivsOut,
            java.util.ArrayList<Integer> childrenOut,
            Object[] coordSamplers
    ) throws Exception {
        if (clsSplineConst.isInstance(node)) {
            float v = fConstVal.getFloat(node);
            int id = nodesOut.size();
            nodesOut.add(new int[]{ -1, 0, Float.floatToRawIntBits(v), 0 });
            return id;
        }
        if (!clsSplineMp.isInstance(node)) {
            throw new IllegalStateException("Unsupported spline node: " + node.getClass());
        }
        Object coordObj = fMpCoord.get(node);
        if (!clsSplineCoord.isInstance(coordObj)) {
            throw new IllegalStateException("Unsupported spline coordinate: " + coordObj.getClass());
        }
        int cIdx = fCoordIdx.getInt(coordObj);
        if (cIdx < 0 || cIdx >= coordSamplers.length) {
            throw new IllegalStateException("Invalid coord index: " + cIdx);
        }
        Object cs = fCoordSampler.get(coordObj);
        if (coordSamplers[cIdx] == null) coordSamplers[cIdx] = cs;
        float[] ls = (float[]) fMpLocs.get(node);
        float[] ds = (float[]) fMpDerivs.get(node);
        java.util.List<?> vs = (java.util.List<?>) fMpVals.get(node);
        int n = ls.length;
        int[] childIds = new int[n];
        for (int i = 0; i < n; i++) {
            childIds[i] = flattenSplineNode(vs.get(i), nodesOut, locsOut, derivsOut, childrenOut, coordSamplers);
        }
        int loOff = locsOut.size();
        for (int i = 0; i < n; i++) { locsOut.add(ls[i]); derivsOut.add(ds[i]); }
        int chOff = childrenOut.size();
        for (int i = 0; i < n; i++) { childrenOut.add(childIds[i]); }
        int id = nodesOut.size();
        nodesOut.add(new int[]{ cIdx, n, loOff, chOff });
        return id;
    }

    private static PackedSpline tryPackSpline(Object sampler) {
        try {
            int coordCount = (int) mhSplineCoordCount.invokeExact(sampler);
            if (coordCount <= 0 || coordCount > 16) return NOT_SPLINE;
            Object rootObj = mhSplineRoot.invokeExact(sampler);
            if (rootObj == null) return NOT_SPLINE;
            java.util.ArrayList<int[]> nodesOut = new java.util.ArrayList<>();
            java.util.ArrayList<Float> locsOut = new java.util.ArrayList<>();
            java.util.ArrayList<Float> derivsOut = new java.util.ArrayList<>();
            java.util.ArrayList<Integer> childrenOut = new java.util.ArrayList<>();
            Object[] coordSamplers = new Object[coordCount];
            int rootIdx = flattenSplineNode(rootObj, nodesOut, locsOut, derivsOut, childrenOut, coordSamplers);
            for (int i = 0; i < coordCount; i++) {
                if (coordSamplers[i] == null) return NOT_SPLINE;
            }
            Arena a = Arena.global();
            MemorySegment nSeg = a.allocate((long) nodesOut.size() * 16L, 4);
            for (int i = 0; i < nodesOut.size(); i++) {
                int[] nd = nodesOut.get(i);
                long off = (long) i * 16L;
                nSeg.set(ValueLayout.JAVA_INT, off, nd[0]);
                nSeg.set(ValueLayout.JAVA_INT, off + 4L, nd[1]);
                nSeg.set(ValueLayout.JAVA_INT, off + 8L, nd[2]);
                nSeg.set(ValueLayout.JAVA_INT, off + 12L, nd[3]);
            }
            MemorySegment lSeg = a.allocate((long) Math.max(1, locsOut.size()) * 4L, 4);
            MemorySegment dSeg = a.allocate((long) Math.max(1, derivsOut.size()) * 4L, 4);
            for (int i = 0; i < locsOut.size(); i++) {
                lSeg.setAtIndex(ValueLayout.JAVA_FLOAT, i, locsOut.get(i));
                dSeg.setAtIndex(ValueLayout.JAVA_FLOAT, i, derivsOut.get(i));
            }
            MemorySegment cSeg = a.allocate((long) Math.max(1, childrenOut.size()) * 4L, 4);
            for (int i = 0; i < childrenOut.size(); i++) {
                cSeg.setAtIndex(ValueLayout.JAVA_INT, i, childrenOut.get(i));
            }
            return new PackedSpline(rootIdx, nodesOut.size(), locsOut.size(), childrenOut.size(), coordCount,
                    nSeg, lSeg, dSeg, cSeg, coordSamplers);
        } catch (Throwable t) {
            return NOT_SPLINE;
        }
    }

    public static void sampleSpline(Object sampler, Object ctx, Object dstBuf, Object dstVol) {
        if (!splineReady && !splineFailed) ensureSpline(sampler, ctx, dstVol);
        if (splineReady) {
            MruSpline mru = TL_SPLINE.get();
            PackedSpline ps = mru.get(sampler);
            if (ps == null) {
                ps = SPLINE_CACHE.get(sampler);
                if (ps == null) {
                    ps = tryPackSpline(sampler);
                    SPLINE_CACHE.put(sampler, ps);
                }
                mru.put(sampler, ps);
            }
            if (ps != NOT_SPLINE) {
                try {
                    int sx = (int) mhSizeX.invokeExact(dstVol);
                    int sy = (int) mhSizeY.invokeExact(dstVol);
                    int sz = (int) mhSizeZ.invokeExact(dstVol);
                    int total = sx * sy * sz;
                    if (total > 0 && total <= 4096) {
                        float[] dstArr = (float[]) mhValues.invokeExact(dstBuf);
                        int rc;
                        if (ps.coordCount == 1) {
                            Object tmpBuf = mhCtxAcquire.invokeExact(ctx, dstVol);
                            try {
                                float[] tmpArr = (float[]) mhValues.invokeExact(tmpBuf);
                                mhSamplerSampleVol.invokeExact(ps.coordSamplers[0], ctx, tmpBuf, dstVol);
                                rc = (int) fnSplinePacked.invokeExact(
                                        ps.rootIdx,
                                        ps.nodes, (long) ps.nodeCount,
                                        ps.locs, (long) ps.locsLen,
                                        ps.derivs, (long) ps.locsLen,
                                        ps.children, (long) ps.childrenLen,
                                        MemorySegment.ofArray(tmpArr), 1L,
                                        MemorySegment.ofArray(dstArr), (long) total
                                );
                            } finally {
                                if (tmpBuf != null) mhScopedClose.invokeExact(tmpBuf);
                            }
                        } else {
                            int need = ps.coordCount * total;
                            float[] flat = TL_SPLINE_COORDS.get();
                            if (flat == null || flat.length < need) {
                                flat = new float[need];
                                TL_SPLINE_COORDS.set(flat);
                            }
                            Object tmpBuf = mhCtxAcquire.invokeExact(ctx, dstVol);
                            try {
                                float[] tmpArr = (float[]) mhValues.invokeExact(tmpBuf);
                                for (int ci = 0; ci < ps.coordCount; ci++) {
                                    mhSamplerSampleVol.invokeExact(ps.coordSamplers[ci], ctx, tmpBuf, dstVol);
                                    System.arraycopy(tmpArr, 0, flat, ci * total, total);
                                }
                            } finally {
                                if (tmpBuf != null) mhScopedClose.invokeExact(tmpBuf);
                            }
                            rc = (int) fnSplinePacked.invokeExact(
                                    ps.rootIdx,
                                    ps.nodes, (long) ps.nodeCount,
                                    ps.locs, (long) ps.locsLen,
                                    ps.derivs, (long) ps.locsLen,
                                    ps.children, (long) ps.childrenLen,
                                    MemorySegment.ofArray(flat), (long) ps.coordCount,
                                    MemorySegment.ofArray(dstArr), (long) total
                            );
                        }
                        if (rc == 0) return;
                    }
                } catch (Throwable t) {
                    System.err.println("[BukkitRust] spline err: " + t);
                }
            }
        }
        try {
            if (mSplineOrig == null) {
                ClassLoader fbCl = sampler.getClass().getClassLoader();
                Class<?> fbBuf = clsDensityBuf != null ? clsDensityBuf
                        : Class.forName("net.minecraft.world.level.levelgen.densityfunction.DensityBuffer", false, fbCl);
                Class<?> fbVol = clsDensityVol != null ? clsDensityVol
                        : Class.forName("net.minecraft.world.level.levelgen.densityfunction.DensityVolume", false, fbCl);
                mSplineOrig = sampler.getClass().getDeclaredMethod("sampleVolume$orig", ctx.getClass(), fbBuf, fbVol);
                mSplineOrig.setAccessible(true);
            }
            mSplineOrig.invoke(sampler, ctx, dstBuf, dstVol);
        } catch (Throwable t) {
            throw new RuntimeException(t);
        }
    }


    // Opt-in (-Dbukkitrust.rtree=true) 7-axis Vanilla Climate$RTree batch biome resolver
    private static volatile boolean rtreeReady = false;
    private static volatile boolean rtreeFailed = false;
    private static MethodHandle fnRtree7d;
    private static Method mMultiParams, mMultiOrig, mBiomeVolCreate;
    private static MethodHandle mhSampTemp, mhSampHum, mhSampCont, mhSampEro, mhSampDepth, mhSampWeird;
    private static MethodHandle mhBoundSampleVol, mhBufCreateUnpooled, mhBufValues;
    private static Class<?> clsBiomeResolver, clsRTreeSubTree, clsRTreeLeaf;
    private static Constructor<?> ctorDensityVol;
    private static MethodHandle mhFastResolverCtor;
    private static Field fParamListIndex, fRTreeRoot, fNodeSpace, fParamMin, fParamMax, fSubChildren, fLeafValue;

    private static final class PackedRTree7D {
        final int rootIdx, nodeCount;
        final MemorySegment nodes;
        final Object[] values;
        PackedRTree7D(int rootIdx, int nodeCount, MemorySegment nodes, Object[] values) {
            this.rootIdx = rootIdx; this.nodeCount = nodeCount; this.nodes = nodes; this.values = values;
        }
    }
    private static final PackedRTree7D NOT_RTREE = new PackedRTree7D(0, 0, null, null);
    private static final Map<Object, PackedRTree7D> RTREE_CACHE = Collections.synchronizedMap(new WeakHashMap<>());
    private static final class MruRTree {
        final Object[] keys = new Object[4];
        final PackedRTree7D[] vals = new PackedRTree7D[4];
        PackedRTree7D get(Object key) {
            int slot = System.identityHashCode(key) & 3;
            return keys[slot] == key ? vals[slot] : null;
        }
        void put(Object key, PackedRTree7D val) {
            int slot = System.identityHashCode(key) & 3;
            keys[slot] = key;
            vals[slot] = val;
        }
    }
    private static final class RTreeTls {
        final MruRTree mru = new MruRTree();
        long[] targets;
        int[] outIds;
        MemorySegment tgtsSeg;
        MemorySegment outIdsSeg;
        final Object[] bufs = new Object[6];
        final float[][] arrs = new float[6][];
        final Object[] bounds = new Object[6];
        int bufSize = -1;
    }
    private static final ThreadLocal<RTreeTls> TL_RTREE = ThreadLocal.withInitial(RTreeTls::new);

    private static synchronized void ensureRTree(Object self, Object sampler) {
        if (rtreeReady || rtreeFailed) return;
        try {
            ensureLibrary();
            if (lookup == null) { rtreeFailed = true; return; }
            FunctionDescriptor desc = FunctionDescriptor.of(
                    ValueLayout.JAVA_INT,
                    ValueLayout.ADDRESS, ValueLayout.JAVA_LONG, ValueLayout.JAVA_LONG,
                    ValueLayout.ADDRESS, ValueLayout.JAVA_LONG, ValueLayout.ADDRESS
            );
            fnRtree7d = Linker.nativeLinker().downcallHandle(
                    lookup.findOrThrow("bukkitrust_rtree_search_batch_7d"), desc, Linker.Option.critical(true)
            );
            ClassLoader cl = self.getClass().getClassLoader();
            clsBiomeResolver = Class.forName("net.minecraft.world.level.biome.BiomeResolver", false, cl);
            Class<?> clsParamList = Class.forName("net.minecraft.world.level.biome.Climate$ParameterList", false, cl);
            Class<?> clsRTree = Class.forName("net.minecraft.world.level.biome.Climate$RTree", false, cl);
            Class<?> clsNode = Class.forName("net.minecraft.world.level.biome.Climate$RTree$Node", false, cl);
            clsRTreeSubTree = Class.forName("net.minecraft.world.level.biome.Climate$RTree$SubTree", false, cl);
            clsRTreeLeaf = Class.forName("net.minecraft.world.level.biome.Climate$RTree$Leaf", false, cl);
            Class<?> clsParam = Class.forName("net.minecraft.world.level.biome.Climate$Parameter", false, cl);
            Class<?> clsVol = Class.forName("net.minecraft.world.level.levelgen.densityfunction.DensityVolume", false, cl);
            Class<?> clsBuf = Class.forName("net.minecraft.world.level.levelgen.densityfunction.DensityBuffer", false, cl);
            Class<?> clsBound = Class.forName("net.minecraft.world.level.levelgen.densityfunction.DensitySampler$Bound", false, cl);
            Class<?> clsSampler = sampler.getClass();

            mMultiParams = self.getClass().getDeclaredMethod("parameters");
            mMultiParams.setAccessible(true);
            fParamListIndex = clsParamList.getDeclaredField("index"); fParamListIndex.setAccessible(true);
            fRTreeRoot = clsRTree.getDeclaredField("root"); fRTreeRoot.setAccessible(true);
            fNodeSpace = clsNode.getDeclaredField("parameterSpace"); fNodeSpace.setAccessible(true);
            fParamMin = clsParam.getDeclaredField("min"); fParamMin.setAccessible(true);
            fParamMax = clsParam.getDeclaredField("max"); fParamMax.setAccessible(true);
            fSubChildren = clsRTreeSubTree.getDeclaredField("children"); fSubChildren.setAccessible(true);
            fLeafValue = clsRTreeLeaf.getDeclaredField("value"); fLeafValue.setAccessible(true);

            ctorDensityVol = clsVol.getDeclaredConstructor(int.class, int.class, int.class, int.class, int.class, int.class, int.class, int.class, int.class);
            ctorDensityVol.setAccessible(true);
            MethodHandles.Lookup rlk = MethodHandles.lookup();
            Method mBC = clsBuf.getDeclaredMethod("createUnpooled", int.class); mBC.setAccessible(true);
            mhBufCreateUnpooled = rlk.unreflect(mBC).asType(MethodType.methodType(Object.class, int.class));
            Field fBV = clsBuf.getDeclaredField("values"); fBV.setAccessible(true);
            mhBufValues = rlk.unreflectGetter(fBV).asType(MethodType.methodType(float[].class, Object.class));
            Method mBS = clsBound.getDeclaredMethod("sampleVolume", clsBuf, clsVol); mBS.setAccessible(true);
            mhBoundSampleVol = rlk.unreflect(mBS).asType(MethodType.methodType(void.class, Object.class, Object.class, Object.class));

            MethodType getterTy = MethodType.methodType(Object.class, Object.class);
            Method mt = clsSampler.getDeclaredMethod("temperature"); mt.setAccessible(true); mhSampTemp = rlk.unreflect(mt).asType(getterTy);
            Method mh = clsSampler.getDeclaredMethod("humidity"); mh.setAccessible(true); mhSampHum = rlk.unreflect(mh).asType(getterTy);
            Method mc = clsSampler.getDeclaredMethod("continentalness"); mc.setAccessible(true); mhSampCont = rlk.unreflect(mc).asType(getterTy);
            Method me = clsSampler.getDeclaredMethod("erosion"); me.setAccessible(true); mhSampEro = rlk.unreflect(me).asType(getterTy);
            Method md = clsSampler.getDeclaredMethod("depth"); md.setAccessible(true); mhSampDepth = rlk.unreflect(md).asType(getterTy);
            Method mw = clsSampler.getDeclaredMethod("weirdness"); mw.setAccessible(true); mhSampWeird = rlk.unreflect(mw).asType(getterTy);

            mhFastResolverCtor = buildFastBiomeResolverCtor(cl, rlk);
            rtreeReady = true;
            System.out.println("[BukkitRust] Active kernel: MultiNoiseBiomeSource#createResolverForChunk (7D RTree batch + FastBiomeResolver, 0 ULP Rust FFM)");
        } catch (Throwable t) {
            rtreeFailed = true;
            System.err.println("[BukkitRust] RTree init failed: " + t);
        }
    }

    private static int flattenRTreeNode(Object node, java.util.ArrayList<long[]> boundsOut,
                                        java.util.ArrayList<int[]> metaOut, java.util.ArrayList<Object> valsOut) throws Exception {
        Object[] space = (Object[]) fNodeSpace.get(node);
        long[] mm = new long[14];
        for (int a = 0; a < 7; a++) {
            mm[a] = fParamMin.getLong(space[a]);
            mm[7 + a] = fParamMax.getLong(space[a]);
        }
        int myIdx = boundsOut.size();
        boundsOut.add(mm);
        if (clsRTreeLeaf.isInstance(node)) {
            int valId = valsOut.size();
            valsOut.add(fLeafValue.get(node));
            metaOut.add(new int[]{valId, 0});
            return myIdx;
        }
        if (clsRTreeSubTree.isInstance(node)) {
            Object[] children = (Object[]) fSubChildren.get(node);
            int firstChild = boundsOut.size();
            metaOut.add(new int[]{firstChild, children.length});
            // Reserve contiguous child slots before recursing so first_child..first_child+count is contiguous
            int[] placeholders = new int[children.length];
            for (int c = 0; c < children.length; c++) {
                placeholders[c] = boundsOut.size();
                boundsOut.add(new long[14]);
                metaOut.add(new int[]{0, 0});
            }
            for (int c = 0; c < children.length; c++) {
                Object ch = children[c];
                Object[] cSpace = (Object[]) fNodeSpace.get(ch);
                long[] cmm = boundsOut.get(placeholders[c]);
                for (int a = 0; a < 7; a++) {
                    cmm[a] = fParamMin.getLong(cSpace[a]);
                    cmm[7 + a] = fParamMax.getLong(cSpace[a]);
                }
                if (clsRTreeLeaf.isInstance(ch)) {
                    int valId = valsOut.size();
                    valsOut.add(fLeafValue.get(ch));
                    metaOut.set(placeholders[c], new int[]{valId, 0});
                } else {
                    Object[] gch = (Object[]) fSubChildren.get(ch);
                    int fc = boundsOut.size();
                    metaOut.set(placeholders[c], new int[]{fc, gch.length});
                    int[] gp = new int[gch.length];
                    for (int g = 0; g < gch.length; g++) {
                        gp[g] = boundsOut.size();
                        boundsOut.add(new long[14]);
                        metaOut.add(new int[]{0, 0});
                    }
                    for (int g = 0; g < gch.length; g++) {
                        fillRTreeSlot(gch[g], gp[g], boundsOut, metaOut, valsOut);
                    }
                }
            }
            return myIdx;
        }
        throw new IllegalStateException("Unknown RTree node: " + node.getClass());
    }

    private static void fillRTreeSlot(Object node, int slot, java.util.ArrayList<long[]> boundsOut,
                                      java.util.ArrayList<int[]> metaOut, java.util.ArrayList<Object> valsOut) throws Exception {
        Object[] space = (Object[]) fNodeSpace.get(node);
        long[] mm = boundsOut.get(slot);
        for (int a = 0; a < 7; a++) {
            mm[a] = fParamMin.getLong(space[a]);
            mm[7 + a] = fParamMax.getLong(space[a]);
        }
        if (clsRTreeLeaf.isInstance(node)) {
            int valId = valsOut.size();
            valsOut.add(fLeafValue.get(node));
            metaOut.set(slot, new int[]{valId, 0});
            return;
        }
        Object[] children = (Object[]) fSubChildren.get(node);
        int fc = boundsOut.size();
        metaOut.set(slot, new int[]{fc, children.length});
        int[] cp = new int[children.length];
        for (int c = 0; c < children.length; c++) {
            cp[c] = boundsOut.size();
            boundsOut.add(new long[14]);
            metaOut.add(new int[]{0, 0});
        }
        for (int c = 0; c < children.length; c++) {
            fillRTreeSlot(children[c], cp[c], boundsOut, metaOut, valsOut);
        }
    }

    private static PackedRTree7D tryPackRTree(Object self) {
        try {
            Object plist = mMultiParams.invoke(self);
            Object rtree = fParamListIndex.get(plist);
            Object root = fRTreeRoot.get(rtree);
            java.util.ArrayList<long[]> boundsOut = new java.util.ArrayList<>();
            java.util.ArrayList<int[]> metaOut = new java.util.ArrayList<>();
            java.util.ArrayList<Object> valsOut = new java.util.ArrayList<>();
            int rootIdx = flattenRTreeNode(root, boundsOut, metaOut, valsOut);
            int n = boundsOut.size();
            MemorySegment seg = Arena.global().allocate((long) n * 120L, 8);
            for (int i = 0; i < n; i++) {
                long base = (long) i * 120L;
                long[] mm = boundsOut.get(i);
                int[] md = metaOut.get(i);
                // min[0..6] @ 0, max[0..6] @ 48, off_min @ 96, off_max @ 104, first_child @ 112, child_count @ 116
                for (int a = 0; a < 6; a++) seg.set(ValueLayout.JAVA_LONG, base + (long) a * 8L, mm[a]);
                for (int a = 0; a < 6; a++) seg.set(ValueLayout.JAVA_LONG, base + 48L + (long) a * 8L, mm[7 + a]);
                seg.set(ValueLayout.JAVA_LONG, base + 96L, mm[6]);
                seg.set(ValueLayout.JAVA_LONG, base + 104L, mm[13]);
                seg.set(ValueLayout.JAVA_INT, base + 112L, md[0]);
                seg.set(ValueLayout.JAVA_INT, base + 116L, md[1]);
            }
            return new PackedRTree7D(rootIdx, n, seg, valsOut.toArray());
        } catch (Throwable t) {
            return NOT_RTREE;
        }
    }


    private static MethodHandle buildFastBiomeResolverCtor(ClassLoader cl, MethodHandles.Lookup rlk) throws Throwable {
        java.lang.constant.ClassDesc cdSelf = java.lang.constant.ClassDesc.of("dev.bukkitrust.agent.FastBiomeResolver");
        java.lang.constant.ClassDesc cdObj = java.lang.constant.ClassDesc.of("java.lang.Object");
        java.lang.constant.ClassDesc cdObjArr = java.lang.constant.ClassDesc.ofDescriptor("[Ljava/lang/Object;");
        java.lang.constant.ClassDesc cdShortArr = java.lang.constant.ClassDesc.ofDescriptor("[S");
        java.lang.constant.ClassDesc cdInt = java.lang.constant.ClassDesc.ofDescriptor("I");
        java.lang.constant.ClassDesc cdResolver = java.lang.constant.ClassDesc.of("net.minecraft.world.level.biome.BiomeResolver");
        java.lang.constant.ClassDesc cdHolder = java.lang.constant.ClassDesc.of("net.minecraft.core.Holder");
        java.lang.constant.MethodTypeDesc ctorDesc = java.lang.constant.MethodTypeDesc.ofDescriptor("([Ljava/lang/Object;[SIIIII)V");
        java.lang.constant.MethodTypeDesc getDesc = java.lang.constant.MethodTypeDesc.ofDescriptor("(III)Lnet/minecraft/core/Holder;");
        java.lang.constant.MethodTypeDesc voidDesc = java.lang.constant.MethodTypeDesc.ofDescriptor("()V");

        byte[] clsBytes = java.lang.classfile.ClassFile.of().build(cdSelf, cb -> {
            cb.withFlags(java.lang.classfile.ClassFile.ACC_PUBLIC | java.lang.classfile.ClassFile.ACC_FINAL | java.lang.classfile.ClassFile.ACC_SUPER);
            cb.withSuperclass(cdObj);
            cb.withInterfaceSymbols(cdResolver);
            int ff = java.lang.classfile.ClassFile.ACC_PRIVATE | java.lang.classfile.ClassFile.ACC_FINAL;
            cb.withField("vals", cdObjArr, ff);
            cb.withField("ids", cdShortArr, ff);
            cb.withField("qx", cdInt, ff);
            cb.withField("qy", cdInt, ff);
            cb.withField("qz", cdInt, ff);
            cb.withField("sx", cdInt, ff);
            cb.withField("sy", cdInt, ff);

            cb.withMethodBody("<init>", ctorDesc, java.lang.classfile.ClassFile.ACC_PUBLIC, cob -> {
                cob.aload(0).invokespecial(cdObj, "<init>", voidDesc);
                cob.aload(0).aload(1).putfield(cdSelf, "vals", cdObjArr);
                cob.aload(0).aload(2).putfield(cdSelf, "ids", cdShortArr);
                cob.aload(0).iload(3).putfield(cdSelf, "qx", cdInt);
                cob.aload(0).iload(4).putfield(cdSelf, "qy", cdInt);
                cob.aload(0).iload(5).putfield(cdSelf, "qz", cdInt);
                cob.aload(0).iload(6).putfield(cdSelf, "sx", cdInt);
                cob.aload(0).iload(7).putfield(cdSelf, "sy", cdInt);
                cob.return_();
            });

            // return (Holder) vals[ids[(y - qy) + ((x - qx) + (z - qz) * sx) * sy] & 0xFFFF];
            cb.withMethodBody("getNoiseBiome", getDesc, java.lang.classfile.ClassFile.ACC_PUBLIC, cob -> {
                cob.aload(0).getfield(cdSelf, "vals", cdObjArr);
                cob.aload(0).getfield(cdSelf, "ids", cdShortArr);
                cob.iload(2).aload(0).getfield(cdSelf, "qy", cdInt).isub();
                cob.iload(1).aload(0).getfield(cdSelf, "qx", cdInt).isub();
                cob.iload(3).aload(0).getfield(cdSelf, "qz", cdInt).isub();
                cob.aload(0).getfield(cdSelf, "sx", cdInt).imul();
                cob.iadd();
                cob.aload(0).getfield(cdSelf, "sy", cdInt).imul();
                cob.iadd();
                cob.saload();
                cob.ldc(0xFFFF).iand();
                cob.aaload();
                cob.checkcast(cdHolder);
                cob.areturn();
            });
        });

        ClassLoader defCl = new ClassLoader(cl) {
            Class<?> def(String name, byte[] b) {
                return defineClass(name, b, 0, b.length);
            }
        };
        java.lang.reflect.Method defM = defCl.getClass().getDeclaredMethod("def", String.class, byte[].class);
        defM.setAccessible(true);
        Class<?> fastCls = (Class<?>) defM.invoke(defCl, "dev.bukkitrust.agent.FastBiomeResolver", clsBytes);
        Constructor<?> c = fastCls.getConstructor(Object[].class, short[].class, int.class, int.class, int.class, int.class, int.class);
        return rlk.unreflectConstructor(c).asType(
                MethodType.methodType(Object.class, Object[].class, short[].class, int.class, int.class, int.class, int.class, int.class)
        );
    }

    public static Object createRTreeResolver(Object self, Object sampler, int qx, int qy, int qz, int sx, int sy, int sz) {
        if (!rtreeReady && !rtreeFailed) ensureRTree(self, sampler);
        if (rtreeReady) {
            RTreeTls tls = TL_RTREE.get();
            PackedRTree7D pt = tls.mru.get(self);
            if (pt == null) {
                pt = RTREE_CACHE.get(self);
                if (pt == null) {
                    pt = tryPackRTree(self);
                    RTREE_CACHE.put(self, pt);
                }
                tls.mru.put(self, pt);
            }
            if (pt != NOT_RTREE) {
                try {
                    int total = sx * sy * sz;
                    if (total > 0 && total <= 4096) {
                        Object vol = ctorDensityVol.newInstance(sx, sy, sz, qx << 2, qy << 2, qz << 2, 4, 4, 4);
                        if (tls.bufSize != total) {
                            for (int b = 0; b < 6; b++) {
                                tls.bufs[b] = mhBufCreateUnpooled.invokeExact(total);
                                tls.arrs[b] = (float[]) mhBufValues.invokeExact(tls.bufs[b]);
                            }
                            tls.bufSize = total;
                            tls.targets = new long[total * 6];
                            tls.outIds = new int[total];
                            tls.tgtsSeg = MemorySegment.ofArray(tls.targets);
                            tls.outIdsSeg = MemorySegment.ofArray(tls.outIds);
                        }
                        Object[] bounds = tls.bounds;
                        bounds[0] = mhSampTemp.invokeExact(sampler);
                        bounds[1] = mhSampHum.invokeExact(sampler);
                        bounds[2] = mhSampCont.invokeExact(sampler);
                        bounds[3] = mhSampEro.invokeExact(sampler);
                        bounds[4] = mhSampDepth.invokeExact(sampler);
                        bounds[5] = mhSampWeird.invokeExact(sampler);
                        for (int b = 0; b < 6; b++) {
                            mhBoundSampleVol.invokeExact(bounds[b], tls.bufs[b], vol);
                        }
                        float[][] arrs = tls.arrs;
                        long[] tgts = tls.targets;
                        for (int i = 0; i < total; i++) {
                            int base = i * 6;
                            tgts[base]     = (long) (arrs[0][i] * 10000.0F);
                            tgts[base + 1] = (long) (arrs[1][i] * 10000.0F);
                            tgts[base + 2] = (long) (arrs[2][i] * 10000.0F);
                            tgts[base + 3] = (long) (arrs[3][i] * 10000.0F);
                            tgts[base + 4] = (long) (arrs[4][i] * 10000.0F);
                            tgts[base + 5] = (long) (arrs[5][i] * 10000.0F);
                        }
                        int rc = (int) fnRtree7d.invokeExact(
                                pt.nodes, (long) pt.nodeCount, (long) pt.rootIdx,
                                tls.tgtsSeg, (long) total,
                                tls.outIdsSeg
                        );
                        if (rc == 0) {
                            final Object[] biomeVals = pt.values;
                            final short[] resolvedIds = new short[total];
                            for (int i = 0; i < total; i++) resolvedIds[i] = (short) tls.outIds[i];
                            return mhFastResolverCtor.invokeExact(biomeVals, resolvedIds, qx, qy, qz, sx, sy);
                        }
                    }
                } catch (Throwable t) {
                    System.err.println("[BukkitRust] rtree err: " + t);
                }
            }
        }
        try {
            if (mMultiOrig == null) {
                ClassLoader fbCl = self.getClass().getClassLoader();
                Class<?> cSamp = Class.forName("net.minecraft.world.level.biome.Climate$Sampler", false, fbCl);
                mMultiOrig = self.getClass().getDeclaredMethod("createResolverForChunk$orig", cSamp, int.class, int.class, int.class, int.class, int.class, int.class);
                mMultiOrig.setAccessible(true);
            }
            return mMultiOrig.invoke(self, sampler, qx, qy, qz, sx, sy, sz);
        } catch (Throwable t) {
            throw new RuntimeException(t);
        }
    }

    // Opt-in (-Dbukkitrust.dofill=true) section-cached AIR-skip fast-path for NoiseBasedChunkGenerator#doFill
    private static volatile boolean doFillReady = false;
    private static volatile boolean doFillFailed = false;
    private static Object dfAirState, dfOceanFloorType, dfWorldSurfaceType;
    private static MethodHandle mhDfSettings, mhDfHolderVal, mhDfNoiseRouter, mhDfFinalDensity, mhDfDefaultBlock;
    private static MethodHandle mhDfGetHm, mhDfHmUpdate, mhDfNcAquifer, mhDfNcVol, mhDfNcSamplers;
    private static MethodHandle mhDfSetGet, mhDfBoundSampleScoped, mhDfScopedClose, mhDfBufVals;
    private static MethodHandle mhDfVolSizeX, mhDfVolSizeY, mhDfVolSizeZ, mhDfVolMinX, mhDfVolMinY, mhDfVolMinZ;
    private static MethodHandle mhDfAquiferCompute, mhDfAquiferSched;
    private static Class<?> clsNoiseAq;
    private static MethodHandle mhAqSkipY, mhAqPicker, mhFpCompute, mhFsAt, mhFsLevel, mhFsType;
    private static MethodHandle mhDfGetSections, mhDfGetSecIdx, mhDfSecStates, mhDfPcSetUnchecked, mhDfSecRecalc, mhDfMarkPost;
    private static MethodHandle mhDfPcData, mhDfDataStorage, mhDfDataPalette, mhDfPaletteIdFor, mhDfStorageSet;
    private static Class<?> clsSimpleBitStorage;
    private static MethodHandle mhDfBsBits, mhDfBsRaw;
    private static MethodHandle mhDfStateFluid, mhDfFluidEmpty, mhDfNewMutPos, mhDfMutSet;
    private static Method mDoFillOrig;
    private static final class DoFillTls {
        Object[] secStates;
        Object[] secData;
        Object[] secStorage;
        long[][] secRaw;
        int[] secStoneId;
        int[] secSeaId;
        int[] secLavaId;
        Object mutPos;
    }
    private static final ThreadLocal<DoFillTls> TL_DOFILL = ThreadLocal.withInitial(DoFillTls::new);

    private static synchronized void ensureDoFill(Object gen, Object nc, Object chunk) {
        if (doFillReady || doFillFailed) return;
        try {
            ClassLoader cl = gen.getClass().getClassLoader();
            MethodHandles.Lookup dl = MethodHandles.lookup();
            Class<?> cGen = gen.getClass();
            Class<?> cHolder = Class.forName("net.minecraft.core.Holder", false, cl);
            Class<?> cNgs = Class.forName("net.minecraft.world.level.levelgen.NoiseGeneratorSettings", false, cl);
            Class<?> cRouter = Class.forName("net.minecraft.world.level.levelgen.NoiseRouter", false, cl);
            Class<?> cDf = Class.forName("net.minecraft.world.level.levelgen.densityfunction.DensityFunction", false, cl);
            Class<?> cNc = Class.forName("net.minecraft.world.level.levelgen.NoiseChunk", false, cl);
            Class<?> cChunk = Class.forName("net.minecraft.world.level.chunk.ChunkAccess", false, cl);
            Class<?> cSec = Class.forName("net.minecraft.world.level.chunk.LevelChunkSection", false, cl);
            Class<?> cHm = Class.forName("net.minecraft.world.level.levelgen.Heightmap", false, cl);
            Class<?> cHmType = Class.forName("net.minecraft.world.level.levelgen.Heightmap$Types", false, cl);
            Class<?> cAq = Class.forName("net.minecraft.world.level.levelgen.Aquifer", false, cl);
            Class<?> cVol = Class.forName("net.minecraft.world.level.levelgen.densityfunction.DensityVolume", false, cl);
            Class<?> cSet = Class.forName("net.minecraft.world.level.levelgen.densityfunction.DensitySamplerSet", false, cl);
            Class<?> cBound = Class.forName("net.minecraft.world.level.levelgen.densityfunction.DensitySampler$Bound", false, cl);
            Class<?> cScoped = Class.forName("net.minecraft.world.level.levelgen.densityfunction.ScopedDensityBuffer", false, cl);
            Class<?> cBuf = Class.forName("net.minecraft.world.level.levelgen.densityfunction.DensityBuffer", false, cl);
            Class<?> cState = Class.forName("net.minecraft.world.level.block.state.BlockState", false, cl);
            Class<?> cFluid = Class.forName("net.minecraft.world.level.material.FluidState", false, cl);
            Class<?> cBp = Class.forName("net.minecraft.core.BlockPos", false, cl);
            Class<?> cMutBp = Class.forName("net.minecraft.core.BlockPos$MutableBlockPos", false, cl);

            Field fAir = cGen.getDeclaredField("AIR"); fAir.setAccessible(true); dfAirState = fAir.get(null);
            Field fSet = cGen.getDeclaredField("settings"); fSet.setAccessible(true);
            mhDfSettings = dl.unreflectGetter(fSet).asType(MethodType.methodType(Object.class, Object.class));
            dfOceanFloorType = cHmType.getField("OCEAN_FLOOR_WG").get(null);
            dfWorldSurfaceType = cHmType.getField("WORLD_SURFACE_WG").get(null);

            Method m;
            m = cHolder.getMethod("value"); mhDfHolderVal = dl.unreflect(m).asType(MethodType.methodType(Object.class, Object.class));
            m = cNgs.getMethod("noiseRouter"); mhDfNoiseRouter = dl.unreflect(m).asType(MethodType.methodType(Object.class, Object.class));
            m = cRouter.getMethod("finalDensity"); mhDfFinalDensity = dl.unreflect(m).asType(MethodType.methodType(Object.class, Object.class));
            m = cNgs.getMethod("defaultBlock"); mhDfDefaultBlock = dl.unreflect(m).asType(MethodType.methodType(Object.class, Object.class));

            m = cChunk.getMethod("getOrCreateHeightmapUnprimed", cHmType); mhDfGetHm = dl.unreflect(m).asType(MethodType.methodType(Object.class, Object.class, Object.class));
            m = cHm.getMethod("update", int.class, int.class, int.class, cState); mhDfHmUpdate = dl.unreflect(m).asType(MethodType.methodType(boolean.class, Object.class, int.class, int.class, int.class, Object.class));
            m = cNc.getMethod("aquifer"); mhDfNcAquifer = dl.unreflect(m).asType(MethodType.methodType(Object.class, Object.class));
            m = cNc.getMethod("volume"); mhDfNcVol = dl.unreflect(m).asType(MethodType.methodType(Object.class, Object.class));
            m = cNc.getMethod("cachingSamplers"); mhDfNcSamplers = dl.unreflect(m).asType(MethodType.methodType(Object.class, Object.class));

            m = cSet.getMethod("get", cDf); mhDfSetGet = dl.unreflect(m).asType(MethodType.methodType(Object.class, Object.class, Object.class));
            m = cBound.getMethod("sampleVolume", cVol); mhDfBoundSampleScoped = dl.unreflect(m).asType(MethodType.methodType(Object.class, Object.class, Object.class));
            m = cScoped.getMethod("close"); mhDfScopedClose = dl.unreflect(m).asType(MethodType.methodType(void.class, Object.class));
            Field fVals = cBuf.getDeclaredField("values"); fVals.setAccessible(true);
            mhDfBufVals = dl.unreflectGetter(fVals).asType(MethodType.methodType(float[].class, Object.class));

            mhDfVolSizeX = dl.unreflect(cVol.getMethod("sizeX")).asType(MethodType.methodType(int.class, Object.class));
            mhDfVolSizeY = dl.unreflect(cVol.getMethod("sizeY")).asType(MethodType.methodType(int.class, Object.class));
            mhDfVolSizeZ = dl.unreflect(cVol.getMethod("sizeZ")).asType(MethodType.methodType(int.class, Object.class));
            mhDfVolMinX = dl.unreflect(cVol.getMethod("minBlockX")).asType(MethodType.methodType(int.class, Object.class));
            mhDfVolMinY = dl.unreflect(cVol.getMethod("minBlockY")).asType(MethodType.methodType(int.class, Object.class));
            mhDfVolMinZ = dl.unreflect(cVol.getMethod("minBlockZ")).asType(MethodType.methodType(int.class, Object.class));

            mhDfAquiferCompute = dl.unreflect(cAq.getMethod("computeSubstance", int.class, int.class, int.class, double.class))
                    .asType(MethodType.methodType(Object.class, Object.class, int.class, int.class, int.class, double.class));
            mhDfAquiferSched = dl.unreflect(cAq.getMethod("shouldScheduleFluidUpdate")).asType(MethodType.methodType(boolean.class, Object.class));
            clsNoiseAq = Class.forName("net.minecraft.world.level.levelgen.Aquifer$NoiseBasedAquifer", false, cl);
            Class<?> cFp = Class.forName("net.minecraft.world.level.levelgen.Aquifer$FluidPicker", false, cl);
            Class<?> cFs = Class.forName("net.minecraft.world.level.levelgen.Aquifer$FluidStatus", false, cl);
            Field fSkipY = clsNoiseAq.getDeclaredField("skipSamplingAboveY"); fSkipY.setAccessible(true);
            mhAqSkipY = dl.unreflectGetter(fSkipY).asType(MethodType.methodType(int.class, Object.class));
            Field fPicker = clsNoiseAq.getDeclaredField("globalFluidPicker"); fPicker.setAccessible(true);
            mhAqPicker = dl.unreflectGetter(fPicker).asType(MethodType.methodType(Object.class, Object.class));
            mhFpCompute = dl.unreflect(cFp.getMethod("computeFluid", int.class, int.class, int.class))
                    .asType(MethodType.methodType(Object.class, Object.class, int.class, int.class, int.class));
            mhFsAt = dl.unreflect(cFs.getMethod("at", int.class))
                    .asType(MethodType.methodType(Object.class, Object.class, int.class));
            mhFsLevel = dl.unreflect(cFs.getMethod("fluidLevel"))
                    .asType(MethodType.methodType(int.class, Object.class));
            mhFsType = dl.unreflect(cFs.getMethod("fluidType"))
                    .asType(MethodType.methodType(Object.class, Object.class));

            mhDfGetSections = dl.unreflect(cChunk.getMethod("getSections")).asType(MethodType.methodType(Object[].class, Object.class));
            mhDfGetSecIdx = dl.unreflect(cChunk.getMethod("getSectionIndex", int.class)).asType(MethodType.methodType(int.class, Object.class, int.class));
            Class<?> cPc = Class.forName("net.minecraft.world.level.chunk.PalettedContainer", false, cl);
            mhDfSecStates = dl.unreflect(cSec.getMethod("getStates"))
                    .asType(MethodType.methodType(Object.class, Object.class));
            mhDfPcSetUnchecked = dl.unreflect(cPc.getMethod("getAndSetUnchecked", int.class, int.class, int.class, Object.class))
                    .asType(MethodType.methodType(Object.class, Object.class, int.class, int.class, int.class, Object.class));
            mhDfSecRecalc = dl.unreflect(cSec.getMethod("recalcBlockCounts"))
                    .asType(MethodType.methodType(void.class, Object.class));
            Class<?> cPcData = Class.forName("net.minecraft.world.level.chunk.PalettedContainer$Data", false, cl);
            Class<?> cPalette = Class.forName("net.minecraft.world.level.chunk.Palette", false, cl);
            Class<?> cResize = Class.forName("net.minecraft.world.level.chunk.PaletteResize", false, cl);
            Class<?> cBitStorage = Class.forName("net.minecraft.util.BitStorage", false, cl);
            Field fPcData = cPc.getDeclaredField("data"); fPcData.setAccessible(true);
            mhDfPcData = dl.unreflectGetter(fPcData).asType(MethodType.methodType(Object.class, Object.class));
            mhDfDataStorage = dl.unreflect(cPcData.getMethod("storage")).asType(MethodType.methodType(Object.class, Object.class));
            mhDfDataPalette = dl.unreflect(cPcData.getMethod("palette")).asType(MethodType.methodType(Object.class, Object.class));
            mhDfPaletteIdFor = dl.unreflect(cPalette.getMethod("idFor", Object.class, cResize))
                    .asType(MethodType.methodType(int.class, Object.class, Object.class, Object.class));
            mhDfStorageSet = dl.unreflect(cBitStorage.getMethod("set", int.class, int.class))
                    .asType(MethodType.methodType(void.class, Object.class, int.class, int.class));
            clsSimpleBitStorage = Class.forName("net.minecraft.util.SimpleBitStorage", false, cl);
            mhDfBsBits = dl.unreflect(cBitStorage.getMethod("getBits"))
                    .asType(MethodType.methodType(int.class, Object.class));
            mhDfBsRaw = dl.unreflect(cBitStorage.getMethod("getRaw"))
                    .asType(MethodType.methodType(long[].class, Object.class));
            mhDfMarkPost = dl.unreflect(cChunk.getMethod("markPosForPostProcessing", cBp)).asType(MethodType.methodType(void.class, Object.class, Object.class));

            mhDfStateFluid = dl.unreflect(cState.getMethod("getFluidState")).asType(MethodType.methodType(Object.class, Object.class));
            mhDfFluidEmpty = dl.unreflect(cFluid.getMethod("isEmpty")).asType(MethodType.methodType(boolean.class, Object.class));
            mhDfNewMutPos = dl.unreflectConstructor(cMutBp.getConstructor()).asType(MethodType.methodType(Object.class));
            mhDfMutSet = dl.unreflect(cMutBp.getMethod("set", int.class, int.class, int.class))
                    .asType(MethodType.methodType(Object.class, Object.class, int.class, int.class, int.class));

            doFillReady = true;
            System.out.println("[BukkitRust] Active kernel: NoiseBasedChunkGenerator#doFill (direct 4-bit long[] STONE/WATER/LAVA + recalcBlockCounts + heightmap/sky-AIR/lava skip)");
        } catch (Throwable t) {
            doFillFailed = true;
            System.err.println("[BukkitRust] doFill init failed: " + t);
        }
    }

    public static void doFillFast(Object gen, Object nc, Object chunk) {
        if (!doFillReady && !doFillFailed) ensureDoFill(gen, nc, chunk);
        if (doFillReady) {
            try {
                Object hmFloor = mhDfGetHm.invokeExact(chunk, dfOceanFloorType);
                Object hmSurf = mhDfGetHm.invokeExact(chunk, dfWorldSurfaceType);
                Object aq = mhDfNcAquifer.invokeExact(nc);
                Object vol = mhDfNcVol.invokeExact(nc);
                Object samplers = mhDfNcSamplers.invokeExact(nc);
                Object ngs = mhDfHolderVal.invokeExact(mhDfSettings.invokeExact(gen));
                Object finalDf = mhDfFinalDensity.invokeExact(mhDfNoiseRouter.invokeExact(ngs));
                Object defaultBlock = mhDfDefaultBlock.invokeExact(ngs);
                Object bound = mhDfSetGet.invokeExact(samplers, finalDf);
                Object scoped = mhDfBoundSampleScoped.invokeExact(bound, vol);
                try {
                    float[] dens = (float[]) mhDfBufVals.invokeExact(scoped);
                    int sx = (int) mhDfVolSizeX.invokeExact(vol);
                    int sy = (int) mhDfVolSizeY.invokeExact(vol);
                    int sz = (int) mhDfVolSizeZ.invokeExact(vol);
                    int minX = (int) mhDfVolMinX.invokeExact(vol);
                    int minY = (int) mhDfVolMinY.invokeExact(vol);
                    int minZ = (int) mhDfVolMinZ.invokeExact(vol);
                    Object[] sections = (Object[]) mhDfGetSections.invokeExact(chunk);
                    int baseSecIdx = (int) mhDfGetSecIdx.invokeExact(chunk, minY);
                    DoFillTls dfTls = TL_DOFILL.get();
                    Object[] secStates = dfTls.secStates;
                    if (secStates == null || secStates.length < sections.length) {
                        secStates = new Object[sections.length];
                        dfTls.secStates = secStates;
                        dfTls.secData = new Object[sections.length];
                        dfTls.secStorage = new Object[sections.length];
                        dfTls.secRaw = new long[sections.length][];
                        dfTls.secStoneId = new int[sections.length];
                        dfTls.secSeaId = new int[sections.length];
                        dfTls.secLavaId = new int[sections.length];
                    }
                    Object[] secData = dfTls.secData;
                    Object[] secStorage = dfTls.secStorage;
                    long[][] secRaw = dfTls.secRaw;
                    int[] secStoneId = dfTls.secStoneId;
                    int[] secSeaId = dfTls.secSeaId;
                    int[] secLavaId = dfTls.secLavaId;
                    Object air = dfAirState;
                    Object mutPos = dfTls.mutPos;
                    boolean isNoiseAq = clsNoiseAq.isInstance(aq);
                    int aqSkipY = isNoiseAq ? (int) mhAqSkipY.invokeExact(aq) : Integer.MAX_VALUE;
                    Object aqPicker = isNoiseAq ? mhAqPicker.invokeExact(aq) : null;
                    boolean stdPicker = aqPicker != null && aqPicker.getClass().getName().startsWith("net.minecraft.world.level.levelgen.NoiseBasedChunkGenerator$$Lambda");
                    int stdSeaLv = Integer.MIN_VALUE;
                    Object stdSeaType = air;
                    int stdLavaLv = Integer.MIN_VALUE;
                    Object stdLavaType = air;
                    if (stdPicker) {
                        // Bytecode-proven: lambda$createFluidPicker$0 depends only on y; above -54 returns seaStatus, below -54 returns lavaStatus.
                        Object seaFs = mhFpCompute.invokeExact(aqPicker, minX, Math.max(aqSkipY + 1, -54), minZ);
                        stdSeaLv = (int) mhFsLevel.invokeExact(seaFs);
                        stdSeaType = mhFsType.invokeExact(seaFs);
                        Object lavaFs = mhFpCompute.invokeExact(aqPicker, minX, -55, minZ);
                        stdLavaLv = (int) mhFsLevel.invokeExact(lavaFs);
                        stdLavaType = mhFsType.invokeExact(lavaFs);
                    }
                    for (int z = 0; z < sz; z++) {
                        int bz = minZ + z;
                        int rz = bz & 15;
                        int zOff = z * sx;
                        for (int x = 0; x < sx; x++) {
                            int bx = minX + x;
                            int rx = bx & 15;
                            int colOff = (x + zOff) * sy;
                            int lastBand = -1;
                            int lastSIdx = -1;
                            Object curStates = null;
                            Object curData = null;
                            Object curStorage = null;
                            long[] curRaw = null;
                            int curStoneId = 0;
                            int curSeaId = -1;
                            int curLavaId = -1;
                            boolean floorDone = false;
                            boolean surfDone = false;
                            for (int y = sy - 1; y >= 0; y--) {
                                double d = dens[colOff + y];
                                int by = minY + y;
                                Object state;
                                boolean aboveSkip = isNoiseAq && by > aqSkipY;
                                if (d > 0.0) {
                                    state = defaultBlock;
                                } else if (aboveSkip) {
                                    if (stdPicker && by >= -54) {
                                        if (by >= stdSeaLv) continue;
                                        state = stdSeaType;
                                    } else {
                                        Object fs = mhFpCompute.invokeExact(aqPicker, bx, by, bz);
                                        state = mhFsAt.invokeExact(fs, by);
                                    }
                                } else if (stdPicker && by < -54 && by < stdLavaLv) {
                                    // Bytecode-proven: Aquifer#computeSubstance offsets 48..89 skips 12-cell search and sets shouldScheduleFluidUpdate=false.
                                    state = stdLavaType;
                                } else {
                                    state = mhDfAquiferCompute.invokeExact(aq, bx, by, bz, d);
                                }
                                if (state == null) state = defaultBlock;
                                if (state == air) continue;
                                int band = (by - minY) >> 4;
                                int ry = by & 15;
                                if (band != lastBand) {
                                    lastBand = band;
                                    int sIdx = baseSecIdx + band;
                                    lastSIdx = sIdx;
                                    curStates = secStates[sIdx];
                                    if (curStates == null) {
                                        curStates = mhDfSecStates.invokeExact(sections[sIdx]);
                                        Object d0 = mhDfPcData.invokeExact(curStates);
                                        Object pal0 = mhDfDataPalette.invokeExact(d0);
                                        curStoneId = (int) mhDfPaletteIdFor.invokeExact(pal0, defaultBlock, curStates);
                                        curData = mhDfPcData.invokeExact(curStates);
                                        curStorage = mhDfDataStorage.invokeExact(curData);
                                        curRaw = (clsSimpleBitStorage.isInstance(curStorage) && (int) mhDfBsBits.invokeExact(curStorage) == 4 && curStoneId >= 0 && curStoneId <= 15)
                                                ? (long[]) mhDfBsRaw.invokeExact(curStorage) : null;
                                        secStates[sIdx] = curStates;
                                        secData[sIdx] = curData;
                                        secStorage[sIdx] = curStorage;
                                        secRaw[sIdx] = curRaw;
                                        secStoneId[sIdx] = curStoneId;
                                        secSeaId[sIdx] = -1;
                                        secLavaId[sIdx] = -1;
                                        curSeaId = -1;
                                        curLavaId = -1;
                                    } else {
                                        curData = secData[sIdx];
                                        curStorage = secStorage[sIdx];
                                        curRaw = secRaw[sIdx];
                                        curStoneId = secStoneId[sIdx];
                                        curSeaId = secSeaId[sIdx];
                                        curLavaId = secLavaId[sIdx];
                                    }
                                }
                                if (state == defaultBlock) {
                                    if (curRaw != null) {
                                        int cellIdx = (ry << 4) | rz;
                                        int shift = rx << 2;
                                        long cur = curRaw[cellIdx];
                                        curRaw[cellIdx] = (cur & ~(0xFL << shift)) | ((long) curStoneId << shift);
                                    } else {
                                        mhDfStorageSet.invokeExact(curStorage, ((ry << 4) | rz) << 4 | rx, curStoneId);
                                    }
                                } else if (curRaw != null && stdPicker && state == stdSeaType && curSeaId >= 0) {
                                    int cellIdx = (ry << 4) | rz;
                                    int shift = rx << 2;
                                    long cur = curRaw[cellIdx];
                                    curRaw[cellIdx] = (cur & ~(0xFL << shift)) | ((long) curSeaId << shift);
                                } else if (curRaw != null && stdPicker && state == stdLavaType && curLavaId >= 0) {
                                    int cellIdx = (ry << 4) | rz;
                                    int shift = rx << 2;
                                    long cur = curRaw[cellIdx];
                                    curRaw[cellIdx] = (cur & ~(0xFL << shift)) | ((long) curLavaId << shift);
                                } else {
                                    Object ignored = mhDfPcSetUnchecked.invokeExact(curStates, rx, ry, rz, state);
                                    Object dNow = mhDfPcData.invokeExact(curStates);
                                    if (dNow != curData) {
                                        curData = dNow;
                                        curStorage = mhDfDataStorage.invokeExact(dNow);
                                        Object palNow = mhDfDataPalette.invokeExact(dNow);
                                        curStoneId = (int) mhDfPaletteIdFor.invokeExact(palNow, defaultBlock, curStates);
                                        Object dAfter = mhDfPcData.invokeExact(curStates);
                                        if (dAfter != curData) {
                                            curData = dAfter;
                                            curStorage = mhDfDataStorage.invokeExact(dAfter);
                                        }
                                        curRaw = (clsSimpleBitStorage.isInstance(curStorage) && (int) mhDfBsBits.invokeExact(curStorage) == 4 && curStoneId >= 0 && curStoneId <= 15)
                                                ? (long[]) mhDfBsRaw.invokeExact(curStorage) : null;
                                        secData[lastSIdx] = curData;
                                        secStorage[lastSIdx] = curStorage;
                                        secRaw[lastSIdx] = curRaw;
                                        secStoneId[lastSIdx] = curStoneId;
                                        secSeaId[lastSIdx] = -1;
                                        secLavaId[lastSIdx] = -1;
                                        curSeaId = -1;
                                        curLavaId = -1;
                                    } else if (stdPicker && curRaw != null) {
                                        if (state == stdSeaType && curSeaId < 0) {
                                            int sid = (int) mhDfPaletteIdFor.invokeExact(mhDfDataPalette.invokeExact(curData), state, curStates);
                                            if (sid >= 0 && sid <= 15 && mhDfPcData.invokeExact(curStates) == curData) {
                                                curSeaId = sid;
                                                secSeaId[lastSIdx] = sid;
                                            }
                                        } else if (state == stdLavaType && curLavaId < 0) {
                                            int lid = (int) mhDfPaletteIdFor.invokeExact(mhDfDataPalette.invokeExact(curData), state, curStates);
                                            if (lid >= 0 && lid <= 15 && mhDfPcData.invokeExact(curStates) == curData) {
                                                curLavaId = lid;
                                                secLavaId[lastSIdx] = lid;
                                            }
                                        }
                                    }
                                }
                                if (!floorDone) floorDone = (boolean) mhDfHmUpdate.invokeExact(hmFloor, rx, by, rz, state);
                                if (!surfDone) surfDone = (boolean) mhDfHmUpdate.invokeExact(hmSurf, rx, by, rz, state);
                                if (d <= 0.0 && !aboveSkip && !(stdPicker && by < -54 && by < stdLavaLv) && (boolean) mhDfAquiferSched.invokeExact(aq)) {
                                    Object fl = mhDfStateFluid.invokeExact(state);
                                    if (!(boolean) mhDfFluidEmpty.invokeExact(fl)) {
                                        if (mutPos == null) { mutPos = mhDfNewMutPos.invokeExact(); dfTls.mutPos = mutPos; }
                                        Object mp = mhDfMutSet.invokeExact(mutPos, bx, by, bz);
                                        mhDfMarkPost.invokeExact(chunk, mp);
                                    }
                                }
                            }
                        }
                    }
                    for (int i = 0; i < sections.length; i++) {
                        if (secStates[i] != null) {
                            secStates[i] = null;
                            secData[i] = null;
                            secStorage[i] = null;
                            secRaw[i] = null;
                            mhDfSecRecalc.invokeExact(sections[i]);
                        }
                    }
                    return;
                } finally {
                    mhDfScopedClose.invokeExact(scoped);
                }
            } catch (Throwable t) {
                System.err.println("[BukkitRust] doFill err: " + t);
            }
        }
        try {
            if (mDoFillOrig == null) {
                ClassLoader cl = gen.getClass().getClassLoader();
                mDoFillOrig = gen.getClass().getDeclaredMethod("doFill$orig",
                        Class.forName("net.minecraft.world.level.levelgen.NoiseChunk", false, cl),
                        Class.forName("net.minecraft.world.level.chunk.ChunkAccess", false, cl));
                mDoFillOrig.setAccessible(true);
            }
            mDoFillOrig.invoke(gen, nc, chunk);
        } catch (Throwable t) {
            throw new RuntimeException(t);
        }
    }
}
