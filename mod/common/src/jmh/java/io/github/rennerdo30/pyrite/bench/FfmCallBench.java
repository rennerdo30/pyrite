package io.github.rennerdo30.pyrite.bench;

import io.github.rennerdo30.pyrite.nativebridge.NativeBridge;
import java.lang.foreign.Arena;
import java.lang.foreign.MemorySegment;
import java.lang.foreign.ValueLayout;
import java.nio.file.Path;
import java.util.concurrent.TimeUnit;
import org.openjdk.jmh.annotations.*;

/** Measures FFM downcall cost into pyrite_native. */
@State(Scope.Benchmark)
@BenchmarkMode(Mode.AverageTime)
@OutputTimeUnit(TimeUnit.NANOSECONDS)
public class FfmCallBench {
	@Param({"0", "64", "4096"})
	public int longs;

	private NativeBridge bridge;
	private Arena arena;
	private MemorySegment seg;
	private long[] heap;

	@Setup
	public void setup() {
		bridge = NativeBridge.load(Path.of(System.getProperty("pyrite.native")));
		arena = Arena.ofShared();
		seg = arena.allocate(ValueLayout.JAVA_LONG, Math.max(1, longs));
		heap = new long[Math.max(1, longs)];
		for (int i = 0; i < longs; i++) {
			seg.setAtIndex(ValueLayout.JAVA_LONG, i, i);
			heap[i] = i;
		}
	}

	@TearDown
	public void teardown() {
		arena.close();
	}

	@Benchmark
	public void noop() {
		bridge.noop();
	}

	@Benchmark
	public void noopCritical() {
		bridge.noopCritical();
	}

	@Benchmark
	public long sumOffHeap() {
		return bridge.sumI64(seg, longs);
	}

	@Benchmark
	public long sumJava() {
		long s = 0;
		for (int i = 0; i < longs; i++) s += heap[i];
		return s;
	}
}
