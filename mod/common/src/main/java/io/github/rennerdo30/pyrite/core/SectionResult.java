package io.github.rennerdo30.pyrite.core;

/**
 * One mask result from the native worker.
 *
 * @param flags bit 0 empty (all air), bit 1 full (all opaque), bit 2 computed without a state table
 * @param visibility face-to-face visibility, bit {@code a + b * 6} with faces down, up, north, south, west, east
 */
public record SectionResult(int x, int y, int z, int air, int opaque, int faceFull, int flags, int seq, long visibility) {
	public boolean empty() {
		return (flags & 1) != 0;
	}

	public boolean full() {
		return (flags & 2) != 0;
	}

	public boolean visible(int faceA, int faceB) {
		return (visibility & (1L << (faceA + faceB * 6))) != 0;
	}
}
