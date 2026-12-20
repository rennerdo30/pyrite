package io.github.rennerdo30.pyrite.core;

import io.github.rennerdo30.pyrite.nativebridge.NativeBridge;
import it.unimi.dsi.fastutil.longs.Long2IntOpenHashMap;
import it.unimi.dsi.fastutil.longs.Long2LongOpenHashMap;
import it.unimi.dsi.fastutil.longs.Long2ObjectOpenHashMap;
import it.unimi.dsi.fastutil.longs.LongOpenHashSet;
import java.lang.foreign.Arena;
import java.lang.foreign.MemorySegment;
import java.lang.foreign.ValueLayout;
import java.lang.invoke.VarHandle;
import java.util.function.LongPredicate;

import static java.lang.foreign.ValueLayout.JAVA_BYTE;
import static java.lang.foreign.ValueLayout.JAVA_INT;
import static java.lang.foreign.ValueLayout.JAVA_LONG;
import static java.lang.foreign.ValueLayout.JAVA_SHORT;

/**
 * Version-neutral client side of the section mirror. Game adapters feed it
 * network-encoded block-state containers and section coordinates; it owns the
 * native store, the result queue consumer and the bookkeeping.
 *
 * <p>Not thread-safe except {@link #markDirty}: call everything else from the client thread.
 */
public final class PyriteCore implements AutoCloseable {
	private static final VarHandle LONG = ValueLayout.JAVA_LONG.varHandle();

	private final NativeBridge nb;
	private final Arena arena = Arena.ofShared();
	private Arena wireArena = Arena.ofConfined();
	private MemorySegment wireBuf = wireArena.allocate(16 * 1024);
	private final MemorySegment store;
	private final MemorySegment queue;
	private final long queueMask;
	private final long recordSize;
	private final MemorySegment statsBuf;
	private long head;

	private final LongOpenHashSet dirty = new LongOpenHashSet();
	/** Mirrored columns: column key -> (minY << 32) | section count. */
	private final Long2LongOpenHashMap columns = new Long2LongOpenHashMap();
	/** Latest put sequence per mirrored section. */
	private final Long2IntOpenHashMap putSeq = new Long2IntOpenHashMap();
	private final Long2ObjectOpenHashMap<SectionResult> results = new Long2ObjectOpenHashMap<>();
	private final long[] recent = new long[32];
	private int recentNext;
	private int recentCount;

	private long puts;
	private long putErrors;
	private long putNanos;
	private long putMaxNanos;
	private long resultsReceived;
	private boolean closed;

	public PyriteCore(NativeBridge nb, int queueCapacity) {
		this.nb = nb;
		this.store = nb.storeNew(queueCapacity);
		MemorySegment info = arena.allocate(NativeBridge.QUEUE_INFO);
		if (store.address() == 0 || !nb.storeQueue(store, info)) {
			throw new IllegalStateException("pyrite store init failed");
		}
		long size = info.get(JAVA_LONG, 8);
		this.queue = info.get(ValueLayout.ADDRESS, 0).reinterpret(size);
		this.queueMask = info.get(JAVA_INT, 16) - 1L;
		this.recordSize = info.get(JAVA_INT, 20);
		this.statsBuf = arena.allocate(NativeBridge.STATS);
		this.putSeq.defaultReturnValue(0);
	}

	/** Packs section coordinates; same layout as the client's section position longs. */
	public static long key(int x, int y, int z) {
		return ((long) (x & 0x3FFFFF) << 42) | ((long) (z & 0x3FFFFF) << 20) | (y & 0xFFFFFL);
	}

	public static int keyX(long key) {
		return (int) (key >> 42);
	}

	public static int keyY(long key) {
		return (int) (key << 44 >> 44);
	}

	public static int keyZ(long key) {
		return (int) (key << 22 >> 42);
	}

	/**
	 * Mirrors one section from the network encoding of its block-state container.
	 *
	 * @param encodeNanos time the adapter spent producing {@code wire}, added to the copy cost
	 */
	public boolean putSection(int x, int y, int z, byte[] wire, int off, int len, int maxIndirectBits, long encodeNanos) {
		long t0 = System.nanoTime();
		if (len > wireBuf.byteSize()) {
			wireArena.close();
			wireArena = Arena.ofConfined();
			wireBuf = wireArena.allocate(Math.max(len, wireBuf.byteSize() * 2));
		}
		MemorySegment.copy(wire, off, wireBuf, JAVA_BYTE, 0, len);
		long seq = nb.sectionPutWire(store, x, y, z, wireBuf, len, maxIndirectBits);
		long dt = System.nanoTime() - t0 + encodeNanos;
		if (seq <= 0) {
			putErrors++;
			return false;
		}
		puts++;
		putNanos += dt;
		putMaxNanos = Math.max(putMaxNanos, dt);
		putSeq.put(key(x, y, z), (int) seq);
		return true;
	}

	public void removeColumn(int x, int z, int minY, int count) {
		columns.remove(columnKey(x, z));
		nb.sectionRemoveColumn(store, x, z, minY, count);
		for (int y = minY; y < minY + count; y++) {
			long k = key(x, y, z);
			putSeq.remove(k);
			results.remove(k);
		}
	}

	/** Remembers a mirrored column so {@link #pruneColumns} can drop it later. */
	public void trackColumn(int x, int z, int minY, int count) {
		columns.put(columnKey(x, z), ((long) minY << 32) | (count & 0xFFFFFFFFL));
	}

	/**
	 * Drops every mirrored column the game no longer has loaded. Unload events are not
	 * reliable on every version (for example when the client recenters its chunk
	 * cache), so adapters call this periodically. Returns how many columns were dropped.
	 */
	public int pruneColumns(ColumnPredicate loaded) {
		long[] keys = columns.keySet().toLongArray();
		int dropped = 0;
		for (long k : keys) {
			int x = (int) (k >> 32), z = (int) k;
			if (!loaded.test(x, z)) {
				long v = columns.get(k);
				removeColumn(x, z, (int) (v >> 32), (int) v);
				dropped++;
			}
		}
		return dropped;
	}

	public int columnCount() {
		return columns.size();
	}

	private static long columnKey(int x, int z) {
		return ((long) x << 32) | (z & 0xFFFFFFFFL);
	}

	@FunctionalInterface
	public interface ColumnPredicate {
		boolean test(int x, int z);
	}

	/** Thread-safe. Marks a mirrored section for re-copy on the next {@link #flushDirty}. */
	public void markDirty(long key) {
		synchronized (dirty) {
			dirty.add(key);
		}
	}

	/** Re-mirrors dirty sections through {@code remirror}. Returns how many were processed. */
	public int flushDirty(LongPredicate remirror) {
		long[] keys;
		synchronized (dirty) {
			if (dirty.isEmpty()) return 0;
			keys = dirty.toLongArray();
			dirty.clear();
		}
		for (long k : keys) {
			if (putSeq.containsKey(k) && remirror.test(k)) {
				recent[recentNext] = k;
				recentNext = (recentNext + 1) & (recent.length - 1);
				if (recentCount < recent.length) recentCount++;
			}
		}
		return keys.length;
	}

	/** Up to 32 still-mirrored sections most recently re-mirrored after block changes. */
	public long[] recentlyRemirrored() {
		int n = recentCount;
		if (n == 0) return new long[0];
		long[] tmp = new long[n];
		int count = 0;
		for (int i = 0; i < n; i++) {
			long k = recent[i];
			if (putSeq.containsKey(k)) {
				boolean dup = false;
				for (int j = 0; j < count; j++) {
					if (tmp[j] == k) {
						dup = true;
						break;
					}
				}
				if (!dup) tmp[count++] = k;
			}
		}
		return count == n ? tmp : java.util.Arrays.copyOf(tmp, count);
	}

	/** Moves finished results out of the native queue. Returns how many were read. */
	public int drain() {
		long tail = (long) LONG.getAcquire(queue, NativeBridge.QUEUE_TAIL_OFFSET);
		int n = 0;
		while (head != tail) {
			long off = NativeBridge.QUEUE_HEADER_SIZE + (head & queueMask) * recordSize;
			int x = queue.get(JAVA_INT, off);
			int y = queue.get(JAVA_INT, off + 4);
			int z = queue.get(JAVA_INT, off + 8);
			int seq = queue.get(JAVA_INT, off + 20);
			long k = key(x, y, z);
			// Keep only the result for the latest put of a still-mirrored section.
			if (putSeq.get(k) == seq) {
				results.put(k, new SectionResult(x, y, z,
						Short.toUnsignedInt(queue.get(JAVA_SHORT, off + 12)),
						Short.toUnsignedInt(queue.get(JAVA_SHORT, off + 14)),
						Byte.toUnsignedInt(queue.get(JAVA_BYTE, off + 16)),
						Byte.toUnsignedInt(queue.get(JAVA_BYTE, off + 17)),
						seq,
						queue.get(JAVA_LONG, off + 24)));
			}
			head++;
			n++;
		}
		if (n > 0) {
			LONG.setRelease(queue, NativeBridge.QUEUE_HEAD_OFFSET, head);
			resultsReceived += n;
		}
		return n;
	}

	/** Forgets every section (world change or disconnect). */
	public void clear() {
		nb.storeClear(store);
		synchronized (dirty) {
			dirty.clear();
		}
		putSeq.clear();
		results.clear();
		columns.clear();
		recentNext = 0;
		recentCount = 0;
	}

	/** Per-state flags indexed by registry id: bit 0 air, bit 1 opaque. */
	public void setStateFlags(byte[] flags) {
		try (Arena tmp = Arena.ofConfined()) {
			MemorySegment seg = flags.length == 0 ? MemorySegment.NULL : tmp.allocateFrom(JAVA_BYTE, flags);
			nb.storeSetStateFlags(store, seg, flags.length);
		}
	}

	/**
	 * Looks up block states at world positions ({@code xyz} holds x, y, z triples).
	 * Missing sections yield -1. Returns how many were found.
	 */
	public int sample(int[] xyz, int[] out) {
		int n = Math.min(xyz.length / 3, out.length);
		if (n == 0) return 0;
		try (Arena tmp = Arena.ofConfined()) {
			MemorySegment p = tmp.allocate(JAVA_INT, (long) n * 3);
			MemorySegment.copy(xyz, 0, p, JAVA_INT, 0, n * 3);
			MemorySegment o = tmp.allocate(JAVA_INT, n);
			int found = (int) nb.storeSample(store, p, n, o);
			MemorySegment.copy(o, JAVA_INT, 0, out, 0, n);
			return found;
		}
	}

	public long pending() {
		return nb.storePending(store);
	}

	/** Waits until the worker has finished every queued job, draining as it goes. */
	public boolean awaitIdle(long timeoutMillis) {
		long deadline = System.nanoTime() + timeoutMillis * 1_000_000L;
		while (true) {
			drain();
			if (pending() == 0) {
				drain();
				return true;
			}
			if (System.nanoTime() > deadline) return false;
			Thread.onSpinWait();
		}
	}

	public boolean isMirrored(long key) {
		return putSeq.containsKey(key);
	}

	public long[] mirroredKeys() {
		return putSeq.keySet().toLongArray();
	}

	/** Latest result for a section, or null when it is not current yet. */
	public SectionResult result(long key) {
		return results.get(key);
	}

	public Stats stats() {
		nb.storeStats(store, statsBuf);
		return new Stats(
				statsBuf.get(JAVA_LONG, 0), statsBuf.get(JAVA_LONG, 8), statsBuf.get(JAVA_LONG, 16),
				statsBuf.get(JAVA_LONG, 24), statsBuf.get(JAVA_LONG, 32), statsBuf.get(JAVA_LONG, 40),
				puts, putErrors, puts == 0 ? 0 : putNanos / puts, putMaxNanos, resultsReceived, results.size());
	}

	public void resetTimings() {
		puts = 0;
		putNanos = 0;
		putMaxNanos = 0;
		putErrors = 0;
	}

	@Override
	public void close() {
		if (closed) return;
		closed = true;
		nb.storeFree(store);
		wireArena.close();
		arena.close();
	}

	public record Stats(long sections, long nativeBytes, long estJavaBytes, long jobsSubmitted, long jobsCompleted,
			long queueBytes, long puts, long putErrors, long avgPutNanos, long maxPutNanos, long resultsReceived,
			long resultsHeld) {
		public long pending() {
			return jobsSubmitted - jobsCompleted;
		}
	}
}
