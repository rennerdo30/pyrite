package io.github.rennerdo30.pyrite.fabric;

import com.mojang.brigadier.CommandDispatcher;
import com.mojang.brigadier.arguments.IntegerArgumentType;
import io.github.rennerdo30.pyrite.core.PyriteCore;
import io.github.rennerdo30.pyrite.core.SectionResult;
import java.util.ArrayList;
import java.util.List;
import java.util.Locale;
import java.util.concurrent.ThreadLocalRandom;
import net.fabricmc.fabric.api.client.command.v2.FabricClientCommandSource;
import net.minecraft.client.Minecraft;
import net.minecraft.client.multiplayer.ClientLevel;
import net.minecraft.client.renderer.chunk.VisGraph;
import net.minecraft.client.renderer.chunk.VisibilitySet;
import net.minecraft.core.BlockPos;
import net.minecraft.core.Direction;
import net.minecraft.network.chat.Component;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.chunk.LevelChunk;
import net.minecraft.world.level.chunk.LevelChunkSection;

import static net.fabricmc.fabric.api.client.command.v2.ClientCommands.argument;
import static net.fabricmc.fabric.api.client.command.v2.ClientCommands.literal;

/** {@code /pyrite verify [samples]}, {@code /pyrite stats}, {@code /pyrite reset}. */
final class PyriteCommand {
	private static final int DEFAULT_SAMPLES = 20_000;
	private static final int MASK_SECTIONS = 64;

	private PyriteCommand() {}

	static void register(CommandDispatcher<FabricClientCommandSource> d) {
		d.register(literal("pyrite")
				.then(literal("verify")
						.executes(c -> verify(c.getSource(), DEFAULT_SAMPLES))
						.then(argument("samples", IntegerArgumentType.integer(1, 1_000_000))
								.executes(c -> verify(c.getSource(), IntegerArgumentType.getInteger(c, "samples")))))
				.then(literal("stats").executes(c -> {
					c.getSource().sendFeedback(Component.literal(PyriteClient.debugLine()));
					return 1;
				}))
				.then(literal("reset").executes(c -> {
					PyriteCore core = PyriteClient.core();
					if (core != null) core.resetTimings();
					c.getSource().sendFeedback(Component.literal("pyrite: copy timings reset"));
					return 1;
				})));
	}

	private static int verify(FabricClientCommandSource src, int samples) {
		PyriteCore core = PyriteClient.core();
		Minecraft mc = Minecraft.getInstance();
		ClientLevel level = mc.level;
		if (core == null || level == null || mc.player == null) {
			src.sendError(Component.literal("pyrite: not active or no world"));
			return 0;
		}
		long t0 = System.nanoTime();
		PyriteClient.sync(mc);
		boolean idle = core.awaitIdle(2000);

		// 1. Coverage: every loaded section near the player must be mirrored.
		int view = mc.options.getEffectiveRenderDistance();
		BlockPos p = mc.player.blockPosition();
		int pcx = p.getX() >> 4, pcz = p.getZ() >> 4;
		int loadedSections = 0, unmirrored = 0;
		for (int cx = pcx - view; cx <= pcx + view; cx++) {
			for (int cz = pcz - view; cz <= pcz + view; cz++) {
				LevelChunk chunk = level.getChunkSource().getChunkNow(cx, cz);
				if (chunk == null) continue;
				int minY = chunk.getMinSectionY();
				for (int i = 0; i < chunk.getSections().length; i++) {
					loadedSections++;
					if (!core.isMirrored(PyriteCore.key(cx, minY + i, cz))) unmirrored++;
				}
			}
		}

		// 2. Blocks: random positions in mirrored sections, Rust vs Java.
		long[] keys = core.mirroredKeys();
		if (keys.length == 0) {
			src.sendError(Component.literal("pyrite: nothing mirrored yet"));
			return 0;
		}
		ThreadLocalRandom rnd = ThreadLocalRandom.current();
		// Every block of recently changed sections, then random blocks of all sections.
		long[] recent = core.recentlyRemirrored();
		int full = recent.length * 4096;
		int total = full + samples;
		int[] xyz = new int[total * 3];
		for (int r = 0; r < recent.length; r++) {
			for (int i = 0; i < 4096; i++) {
				int o = (r * 4096 + i) * 3;
				xyz[o] = PyriteCore.keyX(recent[r]) * 16 + (i & 15);
				xyz[o + 1] = PyriteCore.keyY(recent[r]) * 16 + ((i >> 8) & 15);
				xyz[o + 2] = PyriteCore.keyZ(recent[r]) * 16 + ((i >> 4) & 15);
			}
		}
		for (int i = full; i < total; i++) {
			long k = keys[rnd.nextInt(keys.length)];
			xyz[i * 3] = PyriteCore.keyX(k) * 16 + rnd.nextInt(16);
			xyz[i * 3 + 1] = PyriteCore.keyY(k) * 16 + rnd.nextInt(16);
			xyz[i * 3 + 2] = PyriteCore.keyZ(k) * 16 + rnd.nextInt(16);
		}
		int[] rust = new int[total];
		core.sample(xyz, rust);
		int mismatches = 0, missing = 0;
		List<String> examples = new ArrayList<>();
		BlockPos.MutableBlockPos pos = new BlockPos.MutableBlockPos();
		for (int i = 0; i < total; i++) {
			pos.set(xyz[i * 3], xyz[i * 3 + 1], xyz[i * 3 + 2]);
			int java = McSections.stateId(level.getBlockState(pos));
			if (rust[i] == -1) {
				missing++;
			} else if (rust[i] != java) {
				mismatches++;
				if (examples.size() < 3) examples.add(pos.toShortString() + " rust=" + rust[i] + " java=" + java);
			}
		}

		// 3. Masks: native worker results vs vanilla's own visibility graph.
		int maskChecked = 0, maskMissing = 0, maskBad = 0;
		for (int n = 0; n < MASK_SECTIONS; n++) {
			long k = keys[rnd.nextInt(keys.length)];
			LevelChunkSection s = McSections.section(level, k);
			if (s == null) continue;
			SectionResult r = core.result(k);
			if (r == null) {
				maskMissing++;
				continue;
			}
			maskChecked++;
			if (!masksMatch(s, r)) {
				maskBad++;
				if (examples.size() < 5) examples.add("masks " + PyriteCore.keyX(k) + "," + PyriteCore.keyY(k) + "," + PyriteCore.keyZ(k));
			}
		}

		long ms = (System.nanoTime() - t0) / 1_000_000;
		boolean ok = mismatches == 0 && missing == 0 && unmirrored == 0 && maskBad == 0 && maskMissing == 0 && idle;
		String msg = String.format(Locale.ROOT,
				"pyrite verify %s: blocks %,d checked (%d changed sections in full), %d mismatches, %d missing | sections %,d loaded, %d unmirrored"
						+ " | masks %d checked, %d wrong, %d missing | %d ms",
				ok ? "OK" : "FAILED", total, recent.length, mismatches, missing, loadedSections, unmirrored, maskChecked, maskBad,
				maskMissing, ms);
		PyriteClient.LOG.info(msg);
		if (ok) {
			src.sendFeedback(Component.literal(msg));
		} else {
			src.sendError(Component.literal(msg));
			examples.forEach(e -> {
				src.sendError(Component.literal("  " + e));
				PyriteClient.LOG.warn("verify: {}", e);
			});
		}
		src.sendFeedback(Component.literal(PyriteClient.debugLine()));
		return ok ? 1 : 0;
	}

	private static boolean masksMatch(LevelChunkSection s, SectionResult r) {
		VisGraph graph = new VisGraph();
		int air = 0, opaque = 0;
		BlockPos.MutableBlockPos pos = new BlockPos.MutableBlockPos();
		for (int y = 0; y < 16; y++) {
			for (int z = 0; z < 16; z++) {
				for (int x = 0; x < 16; x++) {
					BlockState st = s.getBlockState(x, y, z);
					if (st.isAir()) air++;
					if (st.isSolidRender()) {
						opaque++;
						graph.setOpaque(pos.set(x, y, z));
					}
				}
			}
		}
		VisibilitySet vis = graph.resolve();
		long bits = 0;
		for (Direction a : Direction.values()) {
			for (Direction b : Direction.values()) {
				if (vis.visibilityBetween(a, b)) bits |= Long.rotateLeft(1L, a.ordinal() + b.ordinal() * 6);
			}
		}
		int faceFull = 0;
		for (Direction d : Direction.values()) {
			boolean all = true;
			for (int a = 0; a < 16 && all; a++) {
				for (int b = 0; b < 16; b++) {
					BlockState st = switch (d) {
						case DOWN -> s.getBlockState(a, 0, b);
						case UP -> s.getBlockState(a, 15, b);
						case NORTH -> s.getBlockState(a, b, 0);
						case SOUTH -> s.getBlockState(a, b, 15);
						case WEST -> s.getBlockState(0, b, a);
						case EAST -> s.getBlockState(15, b, a);
					};
					if (!st.isSolidRender()) {
						all = false;
						break;
					}
				}
			}
			if (all) faceFull |= Integer.rotateLeft(1, d.ordinal());
		}
		return air == r.air()
				&& opaque == r.opaque()
				&& bits == r.visibility()
				&& faceFull == r.faceFull()
				&& (air == 4096) == r.empty()
				&& (opaque == 4096) == r.full();
	}
}
