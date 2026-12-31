package dev.bukkitrust.bridge;

import java.lang.foreign.MemorySegment;
import java.lang.foreign.ValueLayout;
import java.nio.ByteOrder;

/**
 * Zero-copy reader for the BUKKITRUST v1 binary chunk batch format produced by Rust.
 */
public final class ChunkBatchResult {

    public static final int MAGIC_BUKKITRUST = 0x50524347; // "BUKKITRUST"
    private static final ValueLayout.OfInt I32_LE = ValueLayout.JAVA_INT_UNALIGNED.withOrder(ByteOrder.LITTLE_ENDIAN);
    private static final ValueLayout.OfShort I16_LE = ValueLayout.JAVA_SHORT_UNALIGNED.withOrder(ByteOrder.LITTLE_ENDIAN);
    private static final ValueLayout.OfLong I64_LE = ValueLayout.JAVA_LONG_UNALIGNED.withOrder(ByteOrder.LITTLE_ENDIAN);

    private final MemorySegment segment;
    private final int version;
    private final int chunkCount;
    private final int totalBytes;

    public ChunkBatchResult(MemorySegment segment) {
        this.segment = segment;
        int magic = segment.get(I32_LE, 0);
        if (magic != MAGIC_BUKKITRUST) {
            throw new IllegalStateException(String.format("Invalid BUKKITRUST magic: 0x%08X", magic));
        }
        this.version = segment.get(I32_LE, 4);
        this.chunkCount = segment.get(I32_LE, 8);
        this.totalBytes = segment.get(I32_LE, 12);
    }

    public int version() { return version; }
    public int chunkCount() { return chunkCount; }
    public int totalBytes() { return totalBytes; }
    public MemorySegment segment() { return segment; }

    public ChunkView[] readAllViews() {
        ChunkView[] views = new ChunkView[chunkCount];
        long offset = 16;
        for (int i = 0; i < chunkCount; i++) {
            int cx = segment.get(I32_LE, offset);
            int cz = segment.get(I32_LE, offset + 4);
            short minY = segment.get(I16_LE, offset + 8);
            int sections = Short.toUnsignedInt(segment.get(I16_LE, offset + 10));
            int payloadBytes = segment.get(I32_LE, offset + 12);
            long payloadOff = offset + 16;
            views[i] = new ChunkView(segment, cx, cz, minY, sections, payloadOff);
            offset = payloadOff + payloadBytes;
        }
        return views;
    }

    public record ChunkView(
            MemorySegment seg,
            int chunkX,
            int chunkZ,
            int minY,
            int sectionCount,
            long payloadOffset
    ) {
        public int worldSurfaceHeightAt(int localX, int localZ) {
            return Short.toUnsignedInt(seg.get(I16_LE, payloadOffset + (long) (localZ * 16 + localX) * 2L));
        }

        public int oceanFloorHeightAt(int localX, int localZ) {
            return Short.toUnsignedInt(seg.get(I16_LE, payloadOffset + 512L + (long) (localZ * 16 + localX) * 2L));
        }

        public int biomeIdAt(int sectionIdx, int bx, int by, int bz) {
            long biomeBase = payloadOffset + 1536L; // 3 heightmaps * 512 bytes
            long cellIdx = (long) sectionIdx * 64L + (long) by * 16L + (long) bz * 4L + bx;
            return Short.toUnsignedInt(seg.get(I16_LE, biomeBase + cellIdx * 2L));
        }


        /** Returns byte offset of section 0 header. */
        public long firstSectionOffset() {
            return payloadOffset + 1536L + (long) sectionCount * 64L * 2L;
        }

        /**
         * Decodes one section starting at {@code secOffset} directly into {@code dst4096}
         * (zero heap allocation). Returns the byte offset of the NEXT section.
         * If {@code uniformOut[0] >= 0}, the entire 16x16x16 section is a single block ID
         * and {@code dst4096} is NOT written (caller can fast-fill or skip air!).
         */
        public long decodeSection(long secOffset, int[] dst4096, int[] uniformOut, int[] palScratch) {
            int bits = Byte.toUnsignedInt(seg.get(ValueLayout.JAVA_BYTE, secOffset));
            int paletteLen = Short.toUnsignedInt(seg.get(I16_LE, secOffset + 4));
            long palOff = secOffset + 6;
            long wordsLenOff = palOff + (long) paletteLen * 4L;
            int wordsLen = Short.toUnsignedInt(seg.get(I16_LE, wordsLenOff));
            long wordsOff = wordsLenOff + 2;
            long skylightOff = wordsOff + (long) wordsLen * 8L;

            if (bits == 0) {
                uniformOut[0] = paletteLen > 0 ? seg.get(I32_LE, palOff) : 0;
                return skylightOff + 2048L;
            }
            uniformOut[0] = -1;

            if (bits == 15) {
                long mask = (1L << 15) - 1L;
                int idx = 0;
                for (int w = 0; w < wordsLen && idx < 4096; w++) {
                    long word = seg.get(I64_LE, wordsOff + (long) w * 8L);
                    dst4096[idx++] = (int) (word & mask);
                    if (idx < 4096) dst4096[idx++] = (int) ((word >>> 15) & mask);
                    if (idx < 4096) dst4096[idx++] = (int) ((word >>> 30) & mask);
                    if (idx < 4096) dst4096[idx++] = (int) ((word >>> 45) & mask);
                }
                return skylightOff + 2048L;
            }

            int pLen = Math.min(paletteLen, palScratch.length);
            for (int p = 0; p < pLen; p++) {
                palScratch[p] = seg.get(I32_LE, palOff + (long) p * 4L);
            }
            int entriesPerWord = 64 / bits;
            long mask = (1L << bits) - 1L;
            int idx = 0;
            for (int w = 0; w < wordsLen && idx < 4096; w++) {
                long word = seg.get(I64_LE, wordsOff + (long) w * 8L);
                for (int k = 0; k < entriesPerWord && idx < 4096; k++) {
                    int pIdx = (int) ((word >>> (k * bits)) & mask);
                    dst4096[idx++] = pIdx < pLen ? palScratch[pIdx] : 0;
                }
            }
            return skylightOff + 2048L;
        }

        public SectionSummary summarizeSection(int targetSection) {
            long off = payloadOffset + 1536L + (long) sectionCount * 64L * 2L;
            for (int s = 0; s < sectionCount; s++) {
                int bits = Byte.toUnsignedInt(seg.get(ValueLayout.JAVA_BYTE, off));
                int nonEmpty = Short.toUnsignedInt(seg.get(I16_LE, off + 1));
                int paletteLen = Short.toUnsignedInt(seg.get(I16_LE, off + 4));
                long palOff = off + 6;
                long wordsLenOff = palOff + (long) paletteLen * 4L;
                int wordsLen = Short.toUnsignedInt(seg.get(I16_LE, wordsLenOff));
                long wordsOff = wordsLenOff + 2;
                long skylightOff = wordsOff + (long) wordsLen * 8L;
                if (s == targetSection) {
                    int[] palette = new int[paletteLen];
                    for (int p = 0; p < paletteLen; p++) {
                        palette[p] = seg.get(I32_LE, palOff + (long) p * 4L);
                    }
                    long firstWord = wordsLen > 0 ? seg.get(I64_LE, wordsOff) : 0L;
                    return new SectionSummary(bits, nonEmpty, palette, wordsLen, firstWord, skylightOff);
                }
                off = skylightOff + 2048L;
            }
            throw new IndexOutOfBoundsException("section " + targetSection);
        }
    }

    public record SectionSummary(
            int bitsPerEntry,
            int nonEmptyCount,
            int[] palette,
            int packedWordCount,
            long firstPackedWord,
            long skylightOffset
    ) {}
}
