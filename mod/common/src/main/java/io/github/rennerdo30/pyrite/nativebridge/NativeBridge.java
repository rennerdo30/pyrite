package io.github.rennerdo30.pyrite.nativebridge;

import java.lang.foreign.Arena;
import java.lang.foreign.FunctionDescriptor;
import java.lang.foreign.Linker;
import java.lang.foreign.MemoryLayout;
import java.lang.foreign.MemorySegment;
import java.lang.foreign.StructLayout;
import java.lang.foreign.SymbolLookup;
import java.lang.invoke.MethodHandle;
import java.nio.charset.StandardCharsets;
import java.nio.file.Path;

import static java.lang.foreign.ValueLayout.ADDRESS;
import static java.lang.foreign.ValueLayout.JAVA_BOOLEAN;
import static java.lang.foreign.ValueLayout.JAVA_BYTE;
import static java.lang.foreign.ValueLayout.JAVA_INT;
import static java.lang.foreign.ValueLayout.JAVA_LONG;

/**
 * Hand-written FFM bindings for {@code include/pyrite.h}. Game-independent.
 *
 * <p>Only short, non-blocking calls use {@link Linker.Option#critical(boolean)}.
 */
public final class NativeBridge {
	/** Must equal PYRITE_ABI_VERSION in crates/pyrite-native. */
	public static final int EXPECTED_ABI = 2;

	public static final long ERR_ARG = -1;
	public static final long ERR_WIRE = -2;

	public static final long QUEUE_TAIL_OFFSET = 0;
	public static final long QUEUE_HEAD_OFFSET = 64;
	public static final long QUEUE_HEADER_SIZE = 128;

	/** {@code PyriteStats}. */
	public static final StructLayout STATS = MemoryLayout.structLayout(
			JAVA_LONG.withName("sections"),
			JAVA_LONG.withName("native_bytes"),
			JAVA_LONG.withName("est_java_bytes"),
			JAVA_LONG.withName("jobs_submitted"),
			JAVA_LONG.withName("jobs_completed"),
			JAVA_LONG.withName("queue_bytes"));

	/** {@code PyriteQueueInfo}. */
	public static final StructLayout QUEUE_INFO = MemoryLayout.structLayout(
			ADDRESS.withName("base"),
			JAVA_LONG.withName("byte_size"),
			JAVA_INT.withName("capacity"),
			JAVA_INT.withName("record_size"));

	private static final Linker LINKER = Linker.nativeLinker();
	private static final Linker.Option CRITICAL = Linker.Option.critical(false);

	private final MethodHandle abiVersion;
	private final MethodHandle version;
	private final MethodHandle noop;
	private final MethodHandle noopCritical;
	private final MethodHandle sumI64;
	private final MethodHandle storeNew;
	private final MethodHandle storeFree;
	private final MethodHandle storeQueue;
	private final MethodHandle storeSetStateFlags;
	private final MethodHandle sectionPutWire;
	private final MethodHandle sectionRemoveColumn;
	private final MethodHandle storeClear;
	private final MethodHandle storeSample;
	private final MethodHandle storePending;
	private final MethodHandle storeStats;

	private NativeBridge(SymbolLookup lib) {
		abiVersion = bind(lib, "pyrite_abi_version", FunctionDescriptor.of(JAVA_INT));
		version = bind(lib, "pyrite_version", FunctionDescriptor.of(JAVA_LONG, ADDRESS, JAVA_LONG));
		noop = bind(lib, "pyrite_noop", FunctionDescriptor.ofVoid());
		noopCritical = bind(lib, "pyrite_noop", FunctionDescriptor.ofVoid(), CRITICAL);
		sumI64 = bind(lib, "pyrite_sum_i64", FunctionDescriptor.of(JAVA_LONG, ADDRESS, JAVA_LONG), CRITICAL);
		storeNew = bind(lib, "pyrite_store_new", FunctionDescriptor.of(ADDRESS, JAVA_INT));
		storeFree = bind(lib, "pyrite_store_free", FunctionDescriptor.ofVoid(ADDRESS));
		storeQueue = bind(lib, "pyrite_store_queue", FunctionDescriptor.of(JAVA_BOOLEAN, ADDRESS, ADDRESS));
		storeSetStateFlags = bind(lib, "pyrite_store_set_state_flags",
				FunctionDescriptor.ofVoid(ADDRESS, ADDRESS, JAVA_LONG));
		sectionPutWire = bind(lib, "pyrite_section_put_wire",
				FunctionDescriptor.of(JAVA_LONG, ADDRESS, JAVA_INT, JAVA_INT, JAVA_INT, ADDRESS, JAVA_LONG, JAVA_INT));
		sectionRemoveColumn = bind(lib, "pyrite_section_remove_column",
				FunctionDescriptor.ofVoid(ADDRESS, JAVA_INT, JAVA_INT, JAVA_INT, JAVA_INT));
		storeClear = bind(lib, "pyrite_store_clear", FunctionDescriptor.of(JAVA_INT, ADDRESS));
		storeSample = bind(lib, "pyrite_store_sample",
				FunctionDescriptor.of(JAVA_LONG, ADDRESS, ADDRESS, JAVA_LONG, ADDRESS));
		storePending = bind(lib, "pyrite_store_pending", FunctionDescriptor.of(JAVA_LONG, ADDRESS), CRITICAL);
		storeStats = bind(lib, "pyrite_store_stats", FunctionDescriptor.of(JAVA_BOOLEAN, ADDRESS, ADDRESS));
	}

	/** Loads the library for the JVM lifetime and checks the ABI handshake. */
	public static NativeBridge load(Path library) {
		NativeBridge b = new NativeBridge(SymbolLookup.libraryLookup(library, Arena.global()));
		int abi = b.abiVersion();
		if (abi != EXPECTED_ABI) {
			throw new IllegalStateException("pyrite native ABI " + abi + ", expected " + EXPECTED_ABI);
		}
		return b;
	}

	private static MethodHandle bind(SymbolLookup lib, String name, FunctionDescriptor fd, Linker.Option... opts) {
		MemorySegment sym = lib.find(name).orElseThrow(() -> new UnsatisfiedLinkError("missing symbol " + name));
		return LINKER.downcallHandle(sym, fd, opts);
	}

	public int abiVersion() {
		try {
			return (int) abiVersion.invokeExact();
		} catch (Throwable t) {
			throw rethrow(t);
		}
	}

	public String version() {
		try (Arena a = Arena.ofConfined()) {
			MemorySegment buf = a.allocate(64);
			long n = (long) version.invokeExact(buf, 64L);
			return new String(buf.asSlice(0, Math.min(n, 64)).toArray(JAVA_BYTE), StandardCharsets.UTF_8);
		} catch (Throwable t) {
			throw rethrow(t);
		}
	}

	public void noop() {
		try {
			noop.invokeExact();
		} catch (Throwable t) {
			throw rethrow(t);
		}
	}

	public void noopCritical() {
		try {
			noopCritical.invokeExact();
		} catch (Throwable t) {
			throw rethrow(t);
		}
	}

	/** Sums {@code len} longs of an off-heap segment. */
	public long sumI64(MemorySegment seg, long len) {
		try {
			return (long) sumI64.invokeExact(seg, len);
		} catch (Throwable t) {
			throw rethrow(t);
		}
	}

	public MemorySegment storeNew(int queueCapacity) {
		try {
			return (MemorySegment) storeNew.invokeExact(queueCapacity);
		} catch (Throwable t) {
			throw rethrow(t);
		}
	}

	public void storeFree(MemorySegment store) {
		try {
			storeFree.invokeExact(store);
		} catch (Throwable t) {
			throw rethrow(t);
		}
	}

	public boolean storeQueue(MemorySegment store, MemorySegment outInfo) {
		try {
			return (boolean) storeQueue.invokeExact(store, outInfo);
		} catch (Throwable t) {
			throw rethrow(t);
		}
	}

	public void storeSetStateFlags(MemorySegment store, MemorySegment flags, long len) {
		try {
			storeSetStateFlags.invokeExact(store, flags, len);
		} catch (Throwable t) {
			throw rethrow(t);
		}
	}

	/** Returns the put sequence (&gt; 0) or an {@code ERR_*} code. */
	public long sectionPutWire(MemorySegment store, int x, int y, int z, MemorySegment bytes, long len, int maxIndirectBits) {
		try {
			return (long) sectionPutWire.invokeExact(store, x, y, z, bytes, len, maxIndirectBits);
		} catch (Throwable t) {
			throw rethrow(t);
		}
	}

	public void sectionRemoveColumn(MemorySegment store, int x, int z, int minY, int count) {
		try {
			sectionRemoveColumn.invokeExact(store, x, z, minY, count);
		} catch (Throwable t) {
			throw rethrow(t);
		}
	}

	public int storeClear(MemorySegment store) {
		try {
			return (int) storeClear.invokeExact(store);
		} catch (Throwable t) {
			throw rethrow(t);
		}
	}

	public long storeSample(MemorySegment store, MemorySegment xyz, long n, MemorySegment out) {
		try {
			return (long) storeSample.invokeExact(store, xyz, n, out);
		} catch (Throwable t) {
			throw rethrow(t);
		}
	}

	public long storePending(MemorySegment store) {
		try {
			return (long) storePending.invokeExact(store);
		} catch (Throwable t) {
			throw rethrow(t);
		}
	}

	public boolean storeStats(MemorySegment store, MemorySegment out) {
		try {
			return (boolean) storeStats.invokeExact(store, out);
		} catch (Throwable t) {
			throw rethrow(t);
		}
	}

	private static RuntimeException rethrow(Throwable t) {
		if (t instanceof RuntimeException r) return r;
		if (t instanceof Error e) throw e;
		return new RuntimeException(t);
	}
}
