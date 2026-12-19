package io.github.rennerdo30.pyrite.nativebridge;

import java.lang.foreign.Arena;
import java.lang.foreign.FunctionDescriptor;
import java.lang.foreign.Linker;
import java.lang.foreign.MemorySegment;
import java.lang.foreign.SymbolLookup;
import java.lang.foreign.ValueLayout;
import java.lang.invoke.MethodHandle;
import java.nio.charset.StandardCharsets;
import java.nio.file.Path;

/**
 * FFM bindings for include/pyrite.h. Game-independent so it can be benchmarked
 * without the game on the classpath.
 */
public final class NativeBridge {
	/** Must equal PYRITE_ABI_VERSION in crates/pyrite-native. */
	public static final int EXPECTED_ABI = 1;

	private static final Linker LINKER = Linker.nativeLinker();
	private static final Linker.Option CRITICAL = Linker.Option.critical(false);

	private final MethodHandle abiVersion;
	private final MethodHandle version;
	private final MethodHandle noop;
	private final MethodHandle noopCritical;
	private final MethodHandle sumI64;

	private NativeBridge(SymbolLookup lib) {
		abiVersion = bind(lib, "pyrite_abi_version", FunctionDescriptor.of(ValueLayout.JAVA_INT));
		version = bind(lib, "pyrite_version",
				FunctionDescriptor.of(ValueLayout.JAVA_LONG, ValueLayout.ADDRESS, ValueLayout.JAVA_LONG));
		noop = bind(lib, "pyrite_noop", FunctionDescriptor.ofVoid());
		noopCritical = bind(lib, "pyrite_noop", FunctionDescriptor.ofVoid(), CRITICAL);
		sumI64 = bind(lib, "pyrite_sum_i64",
				FunctionDescriptor.of(ValueLayout.JAVA_LONG, ValueLayout.ADDRESS, ValueLayout.JAVA_LONG), CRITICAL);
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
			return new String(buf.asSlice(0, Math.min(n, 64)).toArray(ValueLayout.JAVA_BYTE), StandardCharsets.UTF_8);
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

	/** Sums {@code len} longs of an off-heap or heap segment (critical call, heap access allowed off). */
	public long sumI64(MemorySegment seg, long len) {
		try {
			return (long) sumI64.invokeExact(seg, len);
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
