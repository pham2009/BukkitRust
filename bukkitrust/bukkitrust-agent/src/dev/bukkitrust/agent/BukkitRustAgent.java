package dev.bukkitrust.agent;

import java.lang.classfile.ClassFile;
import java.lang.classfile.ClassModel;
import java.lang.classfile.MethodModel;
import java.lang.constant.ClassDesc;
import java.lang.constant.MethodTypeDesc;
import java.lang.instrument.ClassFileTransformer;
import java.lang.instrument.Instrumentation;
import java.security.ProtectionDomain;

/**
 * Pure JDK 25 zero-dependency Java Agent (uses built-in java.lang.classfile).
 * Defaults to the verified-faster, 0-ULP (diff=0 bits) Rust FFM kernels:
 * <ul>
 *   <li>{@code NoiseStack} / {@code $Perlin} / {@code $SmearedPerlin}#addToVolume (2.52x - 2.78x)</li>
 *   <li>{@code PerlinNoise#addToVolume} (2.40x)</li>
 *   <li>{@code SmearedPerlinNoise#addToVolume} (3.37x)</li>
 *   <li>{@code InterpolatedFunction$Sampler#sampleWithBlockStep} (1.45x trilinear fill)</li>
 * </ul>
 * {@code SimpleBitStorage#unpack} (0.82x) stays opt-in via {@code -Dbukkitrust.experimental.all=true}.
 */
public final class BukkitRustAgent {

    private static final String C_STACK = "net/minecraft/world/level/levelgen/synth/NoiseStack";
    private static final String C_STACK_PERLIN = "net/minecraft/world/level/levelgen/synth/NoiseStack$Perlin";
    private static final String C_STACK_SMEARED = "net/minecraft/world/level/levelgen/synth/NoiseStack$SmearedPerlin";
    private static final String C_PERLIN = "net/minecraft/world/level/levelgen/synth/PerlinNoise";
    private static final String C_SMEARED = "net/minecraft/world/level/levelgen/synth/SmearedPerlinNoise";
    private static final String C_INTERP = "net/minecraft/world/level/levelgen/densityfunction/op/InterpolatedFunction$Sampler";
    private static final String C_LERP = "net/minecraft/world/level/levelgen/densityfunction/op/LerpFunction$Sampler";
    private static final String C_SHIFTED_XZ = "net/minecraft/world/level/levelgen/densityfunction/generator/NoiseFunction$ShiftedXzSampler";
    private static final String C_SHIFTED_XYZ = "net/minecraft/world/level/levelgen/densityfunction/generator/NoiseFunction$ShiftedXyzSampler";
    private static final String C_BIT_STORAGE = "net/minecraft/util/SimpleBitStorage";
    private static final String C_SPLINE = "net/minecraft/world/level/levelgen/densityfunction/op/SplineFunction$Sampler";
    private static final String C_MULTI_NOISE = "net/minecraft/world/level/biome/MultiNoiseBiomeSource";
    private static final String C_NOISE_GEN = "net/minecraft/world/level/levelgen/NoiseBasedChunkGenerator";
    private static final String DESC_DO_FILL = "(Lnet/minecraft/world/level/levelgen/NoiseChunk;Lnet/minecraft/world/level/chunk/ChunkAccess;)V";
    private static final String DESC_CREATE_RESOLVER = "(Lnet/minecraft/world/level/biome/Climate$Sampler;IIIIII)Lnet/minecraft/world/level/biome/BiomeResolver;";

    private static final String DESC_ADD_VOL =
            "(Lnet/minecraft/world/level/levelgen/densityfunction/DensityBuffer;"
            + "Lnet/minecraft/world/level/levelgen/densityfunction/DensityVolume;DDF)V";
    private static final String DESC_SAMPLE_BLOCK =
            "(Lnet/minecraft/world/level/levelgen/densityfunction/SamplerContext;"
            + "Lnet/minecraft/world/level/levelgen/densityfunction/DensityBuffer;"
            + "Lnet/minecraft/world/level/levelgen/densityfunction/DensityVolume;)V";
    private static final String DESC_UNPACK = "([I)V";

    private BukkitRustAgent() {}

    public static void premain(String agentArgs, Instrumentation inst) {
        if (agentArgs != null && !agentArgs.isBlank()) {
            System.setProperty("bukkitrust.lib", agentArgs.trim());
        }
        final boolean expAll = Boolean.getBoolean("bukkitrust.experimental.all");
        final boolean enableShifted = expAll || Boolean.parseBoolean(System.getProperty("bukkitrust.shifted", "true"));
        final boolean enableSpline = expAll || Boolean.getBoolean("bukkitrust.spline");
        final boolean enableRtree = expAll || Boolean.getBoolean("bukkitrust.rtree");
        final boolean enableDoFill = expAll || Boolean.getBoolean("bukkitrust.dofill");
        inst.addTransformer(new ClassFileTransformer() {
            @Override
            public byte[] transform(
                    Module module, ClassLoader loader, String className,
                    Class<?> classBeingRedefined, ProtectionDomain pd, byte[] buf
            ) {
                if (className == null || !className.startsWith("net/minecraft/")) return null;
                boolean isStack = C_STACK.equals(className) || C_STACK_PERLIN.equals(className) || C_STACK_SMEARED.equals(className);
                boolean isPerlin = C_PERLIN.equals(className);
                boolean isSmeared = C_SMEARED.equals(className);
                boolean isInterp = C_INTERP.equals(className);
                boolean isLerp = C_LERP.equals(className);
                boolean isShiftedXz = enableShifted && C_SHIFTED_XZ.equals(className);
                boolean isShiftedXyz = enableShifted && C_SHIFTED_XYZ.equals(className);
                boolean isSpline = enableSpline && C_SPLINE.equals(className);
                boolean isMultiNoise = enableRtree && C_MULTI_NOISE.equals(className);
                boolean isDoFill = enableDoFill && C_NOISE_GEN.equals(className);
                boolean isBs = expAll && C_BIT_STORAGE.equals(className);
                if (!isStack && !isPerlin && !isSmeared && !isInterp && !isLerp && !isShiftedXz && !isShiftedXyz && !isSpline && !isMultiNoise && !isDoFill && !isBs) {
                    return null;
                }
                try {
                    ClassFile cf = ClassFile.of();
                    ClassModel model = cf.parse(buf);
                    ClassDesc bridge = ClassDesc.of("dev.bukkitrust.agent.BukkitRustBridge");

                    if (isStack || isPerlin || isSmeared) {
                        String targetBridge = isStack ? "addToVolumeStack"
                                : (isSmeared ? "addToVolumeSmeared" : "addToVolume");
                        MethodTypeDesc bDesc = MethodTypeDesc.ofDescriptor(
                                "(Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;DDF)V"
                        );
                        byte[] out = cf.transformClass(model, (cb, ce) -> {
                            if (ce instanceof MethodModel mm
                                    && mm.methodName().equalsString("addToVolume")
                                    && mm.methodType().equalsString(DESC_ADD_VOL)) {
                                cb.withMethodBody("addToVolume$orig", mm.methodTypeSymbol(), ClassFile.ACC_PRIVATE,
                                        code -> mm.code().ifPresent(orig -> orig.forEach(code::with)));
                                cb.withMethodBody("addToVolume", mm.methodTypeSymbol(), mm.flags().flagsMask(),
                                        code -> {
                                            code.aload(0); code.aload(1); code.aload(2);
                                            code.dload(3); code.dload(5); code.fload(7);
                                            code.invokestatic(bridge, targetBridge, bDesc);
                                            code.return_();
                                        });
                            } else {
                                cb.with(ce);
                            }
                        });
                        System.out.println("[BukkitRust] Transformed " + className + "#addToVolume -> Rust FFM.");
                        return out;
                    } else if (isShiftedXz || isShiftedXyz) {
                        String targetBridge = isShiftedXz ? "sampleShiftedXz" : "sampleShiftedXyz";
                        MethodTypeDesc bDesc = MethodTypeDesc.ofDescriptor(
                                "(Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;)V"
                        );
                        byte[] out = cf.transformClass(model, (cb, ce) -> {
                            if (ce instanceof MethodModel mm
                                    && mm.methodName().equalsString("sampleVolume")
                                    && mm.methodType().equalsString(DESC_SAMPLE_BLOCK)) {
                                cb.withMethodBody("sampleVolume$orig", mm.methodTypeSymbol(), ClassFile.ACC_PRIVATE,
                                        code -> mm.code().ifPresent(orig -> orig.forEach(code::with)));
                                cb.withMethodBody("sampleVolume", mm.methodTypeSymbol(), mm.flags().flagsMask(),
                                        code -> {
                                            code.aload(0); code.aload(1); code.aload(2); code.aload(3);
                                            code.invokestatic(bridge, targetBridge, bDesc);
                                            code.return_();
                                        });
                            } else {
                                cb.with(ce);
                            }
                        });
                        System.out.println("[BukkitRust] Transformed " + className + "#sampleVolume -> Rust FFM.");
                        return out;
                    } else if (isSpline) {
                        MethodTypeDesc bDesc = MethodTypeDesc.ofDescriptor(
                                "(Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;)V"
                        );
                        byte[] out = cf.transformClass(model, (cb, ce) -> {
                            if (ce instanceof MethodModel mm
                                    && mm.methodName().equalsString("sampleVolume")
                                    && mm.methodType().equalsString(DESC_SAMPLE_BLOCK)) {
                                cb.withMethodBody("sampleVolume$orig", mm.methodTypeSymbol(), ClassFile.ACC_PRIVATE,
                                        code -> mm.code().ifPresent(orig -> orig.forEach(code::with)));
                                cb.withMethodBody("sampleVolume", mm.methodTypeSymbol(), mm.flags().flagsMask(),
                                        code -> {
                                            code.aload(0); code.aload(1); code.aload(2); code.aload(3);
                                            code.invokestatic(bridge, "sampleSpline", bDesc);
                                            code.return_();
                                        });
                            } else {
                                cb.with(ce);
                            }
                        });
                        System.out.println("[BukkitRust] Transformed " + className + "#sampleVolume (CubicSpline VM) -> Rust FFM.");
                        return out;
                    } else if (isLerp) {
                        MethodTypeDesc bDesc = MethodTypeDesc.ofDescriptor(
                                "(Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;)V"
                        );
                        byte[] out = cf.transformClass(model, (cb, ce) -> {
                            if (ce instanceof MethodModel mm
                                    && mm.methodName().equalsString("sampleVolume")
                                    && mm.methodType().equalsString(DESC_SAMPLE_BLOCK)) {
                                cb.withMethodBody("sampleVolume$orig", mm.methodTypeSymbol(), ClassFile.ACC_PRIVATE,
                                        code -> mm.code().ifPresent(orig -> orig.forEach(code::with)));
                                cb.withMethodBody("sampleVolume", mm.methodTypeSymbol(), mm.flags().flagsMask(),
                                        code -> {
                                            code.aload(0); code.aload(1); code.aload(2); code.aload(3);
                                            code.invokestatic(bridge, "sampleLerp", bDesc);
                                            code.return_();
                                        });
                            } else {
                                cb.with(ce);
                            }
                        });
                        System.out.println("[BukkitRust] Transformed " + className + "#sampleVolume (BlendedNoise fusion) -> Rust FFM.");
                        return out;
                    } else if (isInterp) {
                        MethodTypeDesc bDesc = MethodTypeDesc.ofDescriptor(
                                "(Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;)V"
                        );
                        byte[] out = cf.transformClass(model, (cb, ce) -> {
                            if (ce instanceof MethodModel mm
                                    && mm.methodName().equalsString("sampleWithBlockStep")
                                    && mm.methodType().equalsString(DESC_SAMPLE_BLOCK)) {
                                cb.withMethodBody("sampleWithBlockStep$orig", mm.methodTypeSymbol(), ClassFile.ACC_PRIVATE,
                                        code -> mm.code().ifPresent(orig -> orig.forEach(code::with)));
                                cb.withMethodBody("sampleWithBlockStep", mm.methodTypeSymbol(), mm.flags().flagsMask(),
                                        code -> {
                                            code.aload(0); code.aload(1); code.aload(2); code.aload(3);
                                            code.invokestatic(bridge, "sampleWithBlockStep", bDesc);
                                            code.return_();
                                        });
                            } else {
                                cb.with(ce);
                            }
                        });
                        System.out.println("[BukkitRust] Transformed " + className + "#sampleWithBlockStep -> Rust FFM.");
                        return out;
                    } else if (isMultiNoise) {
                        return transformMultiNoise(buf);
                    } else if (isDoFill) {
                        return transformDoFill(buf);
                    } else if (isBs) {
                        MethodTypeDesc bDesc = MethodTypeDesc.ofDescriptor("(Ljava/lang/Object;[I)V");
                        byte[] out = cf.transformClass(model, (cb, ce) -> {
                            if (ce instanceof MethodModel mm
                                    && mm.methodName().equalsString("unpack")
                                    && mm.methodType().equalsString(DESC_UNPACK)) {
                                cb.withMethodBody("unpack$orig", mm.methodTypeSymbol(), ClassFile.ACC_PRIVATE,
                                        code -> mm.code().ifPresent(orig -> orig.forEach(code::with)));
                                cb.withMethodBody("unpack", mm.methodTypeSymbol(), mm.flags().flagsMask(),
                                        code -> {
                                            code.aload(0); code.aload(1);
                                            code.invokestatic(bridge, "unpackBitStorage", bDesc);
                                            code.return_();
                                        });
                            } else {
                                cb.with(ce);
                            }
                        });
                        System.out.println("[BukkitRust] Transformed " + className + "#unpack -> Rust FFM.");
                        return out;
                    }
                    return null;
                } catch (Throwable t) {
                    System.err.println("[BukkitRust] Failed to transform " + className + ": " + t);
                    return null;
                }
            }
        }, false);
    }

    private static byte[] transformMultiNoise(byte[] bytes) {
        var cf = ClassFile.of();
        var model = cf.parse(bytes);
        var mt = MethodTypeDesc.ofDescriptor(DESC_CREATE_RESOLVER);
        var bridgeCls = ClassDesc.of("dev.bukkitrust.agent.BukkitRustBridge");
        var bridgeDesc = MethodTypeDesc.ofDescriptor("(Ljava/lang/Object;Ljava/lang/Object;IIIIII)Ljava/lang/Object;");
        var out = cf.transformClass(model, (cb, ce) -> {
            if (ce instanceof MethodModel mm
                    && mm.methodName().equalsString("createResolverForChunk")
                    && mm.methodType().equalsString(DESC_CREATE_RESOLVER)) {
                cb.withMethod(mm.methodName(), mm.methodType(), mm.flags().flagsMask(), mb ->
                        mb.withCode(cob -> {
                            cob.aload(0);
                            cob.aload(1);
                            cob.iload(2);
                            cob.iload(3);
                            cob.iload(4);
                            cob.iload(5);
                            cob.iload(6);
                            cob.iload(7);
                            cob.invokestatic(bridgeCls, "createRTreeResolver", bridgeDesc);
                            cob.checkcast(ClassDesc.of("net.minecraft.world.level.biome.BiomeResolver"));
                            cob.areturn();
                        }));
                cb.withMethod("createResolverForChunk$orig", mm.methodTypeSymbol(),
                        ClassFile.ACC_PRIVATE, mb -> mb.withCode(cob -> {
                            var code = mm.code().orElseThrow();
                            code.forEach(cob::with);
                        }));
                System.out.println("[BukkitRust] Transformed " + C_MULTI_NOISE + "#createResolverForChunk (7D RTree batch) -> Rust FFM.");
            } else {
                cb.with(ce);
            }
        });
        return out;
    }

    private static byte[] transformDoFill(byte[] bytes) {
        var cf = ClassFile.of();
        var model = cf.parse(bytes);
        var bridgeCls = ClassDesc.of("dev.bukkitrust.agent.BukkitRustBridge");
        var bridgeDesc = MethodTypeDesc.ofDescriptor("(Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;)V");
        return cf.transformClass(model, (cb, ce) -> {
            if (ce instanceof MethodModel mm
                    && mm.methodName().equalsString("doFill")
                    && mm.methodType().equalsString(DESC_DO_FILL)) {
                cb.withMethod(mm.methodName(), mm.methodType(), mm.flags().flagsMask(), mb ->
                        mb.withCode(cob -> {
                            cob.aload(0);
                            cob.aload(1);
                            cob.aload(2);
                            cob.invokestatic(bridgeCls, "doFillFast", bridgeDesc);
                            cob.return_();
                        }));
                cb.withMethod("doFill$orig", mm.methodTypeSymbol(), ClassFile.ACC_PRIVATE, mb ->
                        mb.withCode(cob -> {
                            var code = mm.code().orElseThrow();
                            code.forEach(cob::with);
                        }));
                System.out.println("[BukkitRust] Transformed " + C_NOISE_GEN + "#doFill (section-cache + AIR skip) -> fast-path.");
            } else {
                cb.with(ce);
            }
        });
    }
}
