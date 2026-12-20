package io.github.rennerdo30.pyrite.fabric;

import io.github.rennerdo30.pyrite.core.PyriteCore;
import io.github.rennerdo30.pyrite.nativebridge.NativeBridge;
import io.github.rennerdo30.pyrite.nativebridge.NativeLoader;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Locale;
import net.fabricmc.api.ClientModInitializer;
import net.fabricmc.fabric.api.client.command.v2.ClientCommandRegistrationCallback;
import net.fabricmc.fabric.api.client.event.lifecycle.v1.ClientChunkEvents;
import net.fabricmc.fabric.api.client.event.lifecycle.v1.ClientLevelEvents;
import net.fabricmc.fabric.api.client.event.lifecycle.v1.ClientLifecycleEvents;
import net.fabricmc.fabric.api.client.event.lifecycle.v1.ClientTickEvents;
import net.fabricmc.loader.api.FabricLoader;
import net.minecraft.client.Minecraft;
import net.minecraft.client.gui.components.debug.DebugScreenEntryStatus;
import net.minecraft.client.resources.model.ModelManager;
import org.slf4j.Logger;
import org.slf4j.LoggerFactory;

/** Fabric 26.4 entrypoint: wires game events to the version-neutral core. */
public final class PyriteClient implements ClientModInitializer {
	public static final Logger LOG = LoggerFactory.getLogger("pyrite");
	private static final int QUEUE_CAPACITY = 1 << 16;
	private static final int PRUNE_INTERVAL_TICKS = 20;
	private static int tickCount;

	private static volatile PyriteCore core;
	private static volatile boolean sodiumLoaded;
	private static volatile boolean mesherEnabled;
	private static AutoTest autoTest;
	private static final McSections sections = new McSections();
	private static String nativeVersion = "?";

	@Override
	public void onInitializeClient() {
		sodiumLoaded = FabricLoader.getInstance().isModLoaded("sodium");
		String prop = System.getProperty("pyrite.mesher");
		mesherEnabled = prop != null ? prop.equalsIgnoreCase("on") || prop.equalsIgnoreCase("rust") : !sodiumLoaded;

		Path dir = FabricLoader.getInstance().getGameDir().resolve(".pyrite");
		try {
			NativeBridge bridge = NativeBridge.load(NativeLoader.extract(dir.resolve("natives")));
			nativeVersion = bridge.version();
			core = new PyriteCore(bridge, QUEUE_CAPACITY);
			LOG.info("pyrite native v{} ok (abi {}, sodium={}, mesher={})",
					nativeVersion, bridge.abiVersion(), sodiumLoaded, mesherMode());
		} catch (Throwable t) {
			core = null;
			LOG.error("pyrite native unavailable; mod stays inactive", t);
			return;
		}

		ClientLevelEvents.AFTER_CLIENT_LEVEL_CHANGE.register((client, level) -> {
			core.clear();
			core.setStateFlags(McSections.stateFlags());
			if (!core.modelsLoaded() && client.getModelManager() != null) {
				McModels.export(client.getModelManager(), client.getBlockColors(), core);
			}
		});
		ClientChunkEvents.CHUNK_LOAD.register((level, chunk) -> sections.mirrorChunk(core, chunk));
		ClientChunkEvents.CHUNK_UNLOAD.register((level, chunk) -> McSections.dropChunk(core, chunk));
		ClientTickEvents.END_CLIENT_TICK.register(PyriteClient::tick);
		autoTest = AutoTest.fromSystemProperty();
		ClientCommandRegistrationCallback.EVENT.register((dispatcher, ctx) -> PyriteCommand.register(dispatcher));
		ClientLifecycleEvents.CLIENT_STARTED.register(client -> {
			enableDebugLineOnce(client, dir);
			if (core != null && !core.modelsLoaded()) {
				McModels.export(client.getModelManager(), client.getBlockColors(), core);
			}
		});
		ClientLifecycleEvents.CLIENT_STOPPING.register(client -> {
			PyriteCore c = core;
			core = null;
			if (c != null) c.close();
		});
	}

	/** Invoked from {@code ModelManagerMixin} after baked models swap in. */
	public static void onModelsReloaded(ModelManager manager) {
		PyriteCore c = core;
		Minecraft mc = Minecraft.getInstance();
		if (c != null && mc != null && mc.getBlockColors() != null) {
			McModels.export(manager, mc.getBlockColors(), c);
		}
	}

	public static boolean isSodiumLoaded() {
		return sodiumLoaded;
	}

	public static boolean useRustMesher() {
		return mesherEnabled && !sodiumLoaded && core != null && core.modelsLoaded();
	}

	public static void setMesherEnabled(boolean enabled) {
		mesherEnabled = enabled;
	}

	public static String mesherMode() {
		if (sodiumLoaded) return "shadow(sodium)";
		return mesherEnabled ? "rust" : "vanilla";
	}

	private static void tick(Minecraft client) {
		if (core == null) return;
		if (client.level != null) {
			flush(client);
			if (++tickCount % PRUNE_INTERVAL_TICKS == 0) McSections.prune(core, client.level);
		}
		core.drain();
		if (autoTest != null) autoTest.tick(client);
	}

	static void flush(Minecraft client) {
		if (core != null && client.level != null) {
			core.flushDirty(key -> sections.remirror(core, client.level, key));
		}
	}

	/** Flush plus prune, so verification sees exactly what the client has. */
	static void sync(Minecraft client) {
		flush(client);
		if (core != null && client.level != null) McSections.prune(core, client.level);
	}

	/** Turns the F3 line on the first time pyrite runs; later user choices stick. */
	private static void enableDebugLineOnce(Minecraft client, Path dir) {
		Path marker = dir.resolve("f3-line-enabled");
		try {
			if (Files.exists(marker)) return;
			client.debugEntries.setStatus(PyriteDebugEntry.KEY, DebugScreenEntryStatus.IN_OVERLAY);
			Files.createDirectories(dir);
			Files.writeString(marker, "pyrite turned its F3 line on once; delete to repeat\n");
		} catch (Exception e) {
			LOG.warn("could not enable pyrite F3 line", e);
		}
	}

	/** Called from the section mixin, possibly off-thread. */
	public static void markDirty(long key) {
		PyriteCore c = core;
		if (c != null) c.markDirty(key);
	}

	static PyriteCore core() {
		return core;
	}

	static McSections sections() {
		return sections;
	}

	public static String debugLine() {
		PyriteCore c = core;
		if (c == null) return "pyrite: inactive (native not loaded)";
		PyriteCore.Stats s = c.stats();
		PyriteCore.MeshStats m = c.meshStats();
		McModels.Snapshot snap = McModels.current();
		String meshPart = snap != null
				? String.format(Locale.ROOT, " | mesh %s %.0f+%.0f us (%d/%d fast)",
						mesherMode(), m.avgRustNanos() / 1000.0, m.avgEmitNanos() / 1000.0,
						snap.fastStates(), snap.totalStates())
				: "";
		return String.format(Locale.ROOT,
				"pyrite %s: %,d sections, native %.1f MiB (java est %.1f MiB), copy %.2f us/section (max %.0f), masks %,d (%d pending)%s",
				nativeVersion, s.sections(), mib(s.nativeBytes()), mib(s.estJavaBytes()), s.avgPutNanos() / 1000.0,
				s.maxPutNanos() / 1000.0, s.resultsHeld(), s.pending(), meshPart);
	}

	static double mib(long bytes) {
		return bytes / (1024.0 * 1024.0);
	}
}
