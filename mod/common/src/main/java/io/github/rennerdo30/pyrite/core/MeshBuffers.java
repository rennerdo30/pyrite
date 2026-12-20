package io.github.rennerdo30.pyrite.core;

import io.github.rennerdo30.pyrite.nativebridge.NativeBridge;
import java.lang.foreign.Arena;
import java.lang.foreign.MemorySegment;

import static java.lang.foreign.ValueLayout.JAVA_BYTE;
import static java.lang.foreign.ValueLayout.JAVA_INT;
import static java.lang.foreign.ValueLayout.JAVA_SHORT;

/**
 * Per-thread reusable off-heap buffers for {@link PyriteCore#meshSection}.
 * Backed by {@link Arena#ofAuto()} so exited worker threads reclaim native
 * memory automatically without cross-thread close hazards.
 */
public final class MeshBuffers {
	public static final int LIGHT_SECTION_COUNT = 54; // 27 block + 27 sky
	public static final int LIGHT_SECTION_BYTES = 2048;

	private final Arena arena = Arena.ofAuto();
	public final MemorySegment params = arena.allocate(NativeBridge.MESH_PARAMS);
	public final MemorySegment lightLayers = arena.allocate(NativeBridge.LIGHT_LAYER, LIGHT_SECTION_COUNT);
	public final MemorySegment lightBytes = arena.allocate(JAVA_BYTE, LIGHT_SECTION_COUNT * LIGHT_SECTION_BYTES);
	public final MemorySegment bufDesc = arena.allocate(NativeBridge.MESH_BUFFERS);
	public final MemorySegment outDesc = arena.allocate(NativeBridge.MESH_OUT);

	private MemorySegment quads;
	private int quadsCap;
	private MemorySegment fallbacks;
	private int fallbacksCap;
	private MemorySegment entities;
	private int entitiesCap;

	public MeshBuffers() {
		allocQuads(4096);
		allocFallbacks(4096);
		allocEntities(1024);
	}

	private void allocQuads(int cap) {
		quadsCap = cap;
		quads = arena.allocate(NativeBridge.MESH_QUAD, cap);
		bufDesc.set(java.lang.foreign.ValueLayout.ADDRESS, 0, quads);
		bufDesc.set(JAVA_INT, 8, cap);
	}

	private void allocFallbacks(int cap) {
		fallbacksCap = cap;
		fallbacks = arena.allocate(JAVA_SHORT, cap);
		bufDesc.set(java.lang.foreign.ValueLayout.ADDRESS, 16, fallbacks);
		bufDesc.set(JAVA_INT, 24, cap);
	}

	private void allocEntities(int cap) {
		entitiesCap = cap;
		entities = arena.allocate(JAVA_SHORT, cap);
		bufDesc.set(java.lang.foreign.ValueLayout.ADDRESS, 32, entities);
		bufDesc.set(JAVA_INT, 40, cap);
	}

	/** Grows any buffer smaller than the required counts and returns true if resized. */
	boolean ensureCapacity(int needQuads, int needFallbacks, int needEntities) {
		boolean grew = false;
		if (needQuads > quadsCap) {
			allocQuads(Math.max(needQuads, quadsCap * 2));
			grew = true;
		}
		if (needFallbacks > fallbacksCap) {
			allocFallbacks(Math.max(needFallbacks, fallbacksCap * 2));
			grew = true;
		}
		if (needEntities > entitiesCap) {
			allocEntities(Math.max(needEntities, entitiesCap * 2));
			grew = true;
		}
		return grew;
	}

	public void setUniformLight(int slot, int level) {
		long off = slot * NativeBridge.LIGHT_LAYER.byteSize();
		lightLayers.set(JAVA_BYTE, off, (byte) (level & 15));
		lightLayers.set(JAVA_BYTE, off + 1, (byte) 0);
		lightLayers.set(JAVA_INT, off + 4, 0);
	}

	public void setNibbleLight(int slot, byte[] nibbles) {
		long off = slot * NativeBridge.LIGHT_LAYER.byteSize();
		int byteOff = slot * LIGHT_SECTION_BYTES;
		MemorySegment.copy(nibbles, 0, lightBytes, JAVA_BYTE, byteOff, LIGHT_SECTION_BYTES);
		lightLayers.set(JAVA_BYTE, off, (byte) 0);
		lightLayers.set(JAVA_BYTE, off + 1, (byte) 1);
		lightLayers.set(JAVA_INT, off + 4, byteOff);
	}

	public MemorySegment quads() {
		return quads;
	}

	public MemorySegment fallbacks() {
		return fallbacks;
	}

	public MemorySegment entities() {
		return entities;
	}
}
