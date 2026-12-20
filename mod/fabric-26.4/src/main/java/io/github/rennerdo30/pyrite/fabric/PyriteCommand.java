package io.github.rennerdo30.pyrite.fabric;

import com.mojang.brigadier.CommandDispatcher;
import com.mojang.brigadier.arguments.IntegerArgumentType;
import com.mojang.blaze3d.vertex.MeshData;
import com.mojang.blaze3d.vertex.VertexSorting;
import io.github.rennerdo30.pyrite.core.PyriteCore;
import io.github.rennerdo30.pyrite.core.SectionResult;
import java.nio.ByteBuffer;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.HashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.concurrent.ThreadLocalRandom;
import net.fabricmc.fabric.api.client.command.v2.FabricClientCommandSource;
import net.minecraft.client.Minecraft;
import net.minecraft.client.multiplayer.ClientLevel;
import net.minecraft.client.renderer.SectionBufferBuilderPack;
import net.minecraft.client.renderer.chunk.ChunkSectionLayer;
import net.minecraft.client.renderer.chunk.RenderSectionRegion;
import net.minecraft.client.renderer.chunk.SectionCompiler;
import net.minecraft.client.renderer.chunk.SectionCopy;
import net.minecraft.client.renderer.chunk.VisGraph;
import net.minecraft.client.renderer.chunk.VisibilitySet;
import net.minecraft.core.BlockPos;
import net.minecraft.core.Direction;
import net.minecraft.core.SectionPos;
import net.minecraft.network.chat.Component;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.chunk.LevelChunk;
import net.minecraft.world.level.chunk.LevelChunkSection;

import static net.fabricmc.fabric.api.client.command.v2.ClientCommands.argument;
import static net.fabricmc.fabric.api.client.command.v2.ClientCommands.literal;

/**
 * {@code /pyrite verify [samples]}, {@code /pyrite verify mesh [sections]},
 * {@code /pyrite bench mesh [sections]}, {@code /pyrite mesher [on|off|status]},
 * {@code /pyrite stats}, {@code /pyrite reset}.
 */
final class PyriteCommand {
	private static final int DEFAULT_SAMPLES = 20_000;
	private static final int MASK_SECTIONS = 64;
	private static final int DEFAULT_MESH_VERIFY = 32;
	private static final int DEFAULT_MESH_BENCH = 64;

	private PyriteCommand() {}

	static void register(CommandDispatcher<FabricClientCommandSource> d) {
		d.register(literal("pyrite")
				.then(literal("verify")
						.executes(c -> verify(c.getSource(), DEFAULT_SAMPLES))
						.then(literal("mesh")
								.executes(c -> verifyMesh(c.getSource(), DEFAULT_MESH_VERIFY))
								.then(argument("sections", IntegerArgumentType.integer(1, 256))
										.executes(c -> verifyMesh(c.getSource(), IntegerArgumentType.getInteger(c, "sections")))))
						.then(argument("samples", IntegerArgumentType.integer(1, 1_000_000))
								.executes(c -> verify(c.getSource(), IntegerArgumentType.getInteger(c, "samples")))))
				.then(literal("bench")
						.then(literal("mesh")
								.executes(c -> benchMesh(c.getSource(), DEFAULT_MESH_BENCH))
								.then(argument("sections", IntegerArgumentType.integer(1, 512))
										.executes(c -> benchMesh(c.getSource(), IntegerArgumentType.getInteger(c, "sections"))))))
				.then(literal("mesher")
						.executes(c -> {
							c.getSource().sendFeedback(Component.literal("pyrite mesher: " + PyriteClient.mesherMode()));
							return 1;
						})
						.then(literal("status").executes(c -> {
							c.getSource().sendFeedback(Component.literal("pyrite mesher: " + PyriteClient.mesherMode()));
							return 1;
						}))
						.then(literal("on").executes(c -> setMesher(c.getSource(), true)))
						.then(literal("off").executes(c -> setMesher(c.getSource(), false))))
				.then(literal("stats").executes(c -> {
					c.getSource().sendFeedback(Component.literal(PyriteClient.debugLine()));
					return 1;
				}))
				.then(literal("reset").executes(c -> {
					PyriteCore core = PyriteClient.core();
					if (core != null) {
						core.resetTimings();
						core.resetMeshStats();
					}
					c.getSource().sendFeedback(Component.literal("pyrite: timings reset"));
					return 1;
				})));
	}

	private static int setMesher(FabricClientCommandSource src, boolean on) {
		PyriteClient.setMesherEnabled(on);
		Minecraft mc = Minecraft.getInstance();
		if (PyriteClient.isSodiumLoaded()) {
			src.sendFeedback(Component.literal("pyrite: Sodium owns chunk rendering; staying in shadow mode (use /pyrite verify mesh or /pyrite bench mesh)"));
			return 1;
		}
		if (mc.level != null) {
			mc.levelRenderer.invalidateCompiledGeometry(mc.level, mc.options, mc.gameRenderer.mainCamera(), mc.getBlockColors());
		}
		src.sendFeedback(Component.literal("pyrite mesher: " + PyriteClient.mesherMode()));
		return 1;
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

		long[] keys = core.mirroredKeys();
		if (keys.length == 0) {
			src.sendError(Component.literal("pyrite: nothing mirrored yet"));
			return 0;
		}
		ThreadLocalRandom rnd = ThreadLocalRandom.current();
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

	private static int verifyMesh(FabricClientCommandSource src, int limit) {
		PyriteCore core = PyriteClient.core();
		Minecraft mc = Minecraft.getInstance();
		ClientLevel level = mc.level;
		if (core == null || level == null || mc.player == null) {
			src.sendError(Component.literal("pyrite: not active or no world"));
			return 0;
		}
		PyriteClient.sync(mc);
		if (McModels.current() == null) {
			McModels.export(mc.getModelManager(), mc.getBlockColors(), core);
		}
		List<SectionPos> targets = collectNonEmptySections(level, mc.player.blockPosition(), limit);
		if (targets.isEmpty()) {
			src.sendError(Component.literal("pyrite verify mesh: no non-empty sections near player"));
			return 0;
		}

		boolean ao = mc.options.ambientOcclusion().get();
		boolean cutoutLeaves = mc.options.cutoutLeaves().get();
		SectionCompiler vanilla = new SectionCompiler(ao, cutoutLeaves,
				mc.getModelManager().getBlockStateModelSet(), mc.getModelManager().getFluidStateModelSet(),
				mc.getBlockColors());

		int checked = 0, skipped = 0, visBad = 0, beBad = 0, layerBad = 0, quadBad = 0;
		List<String> examples = new ArrayList<>();

		try (SectionBufferBuilderPack vPack = new SectionBufferBuilderPack();
				SectionBufferBuilderPack pPack = new SectionBufferBuilderPack()) {
			for (SectionPos sp : targets) {
				RenderSectionRegion region = buildRegion(level, sp);
				if (region == null) {
					skipped++;
					continue;
				}
				vPack.clearAll();
				pPack.clearAll();
				SectionCompiler.Results vr = McMesher.compileVanilla(vanilla, sp, region, VertexSorting.DISTANCE_TO_ORIGIN, vPack);
				SectionCompiler.Results pr = McMesher.compile(ao, cutoutLeaves,
						mc.getModelManager().getBlockStateModelSet(), mc.getModelManager().getFluidStateModelSet(),
						mc.getBlockColors(), sp, region, VertexSorting.DISTANCE_TO_ORIGIN, pPack);
				try {
					if (pr == null) {
						skipped++;
						continue;
					}
					checked++;
					if (!visEqual(vr.visibilitySet, pr.visibilitySet)) {
						visBad++;
						if (examples.size() < 5) examples.add("vis " + sp.toShortString());
					}
					if (vr.blockEntities.size() != pr.blockEntities.size()) {
						beBad++;
						if (examples.size() < 5) examples.add("be " + sp.toShortString() + " v=" + vr.blockEntities.size() + " p=" + pr.blockEntities.size());
					}
					for (ChunkSectionLayer layer : ChunkSectionLayer.values()) {
						MeshData vm = vr.renderedLayers.get(layer);
						MeshData pm = pr.renderedLayers.get(layer);
						if ((vm == null) != (pm == null)) {
							layerBad++;
							if (examples.size() < 5) examples.add("layer " + layer + " " + sp.toShortString() + " v=" + (vm != null) + " p=" + (pm != null));
							continue;
						}
						if (vm == null) continue;
						int vc = vm.drawState().vertexCount();
						int pc = pm.drawState().vertexCount();
						if (vc != pc) {
							layerBad++;
							if (examples.size() < 5) examples.add("verts " + layer + " " + sp.toShortString() + " v=" + vc + " p=" + pc);
							continue;
						}
						if (!facesMatch(vm, pm, layer)) {
							quadBad++;
							if (examples.size() < 5) examples.add("faces " + layer + " " + sp.toShortString());
						}
					}
				} finally {
					vr.release();
					if (pr != null) pr.release();
				}
			}
		}

		boolean ok = checked > 0 && visBad == 0 && beBad == 0 && layerBad == 0 && quadBad == 0;
		String msg = String.format(Locale.ROOT,
				"pyrite verify mesh %s: %d checked (%d skipped), visBad=%d, beBad=%d, layerBad=%d, quadBad=%d",
				ok ? "OK" : "FAILED", checked, skipped, visBad, beBad, layerBad, quadBad);
		PyriteClient.LOG.info(msg);
		if (ok) {
			src.sendFeedback(Component.literal(msg));
		} else {
			src.sendError(Component.literal(msg));
			examples.forEach(e -> {
				src.sendError(Component.literal("  " + e));
				PyriteClient.LOG.warn("verify mesh: {}", e);
			});
		}
		return ok ? 1 : 0;
	}

	private static int benchMesh(FabricClientCommandSource src, int limit) {
		PyriteCore core = PyriteClient.core();
		Minecraft mc = Minecraft.getInstance();
		ClientLevel level = mc.level;
		if (core == null || level == null || mc.player == null) {
			src.sendError(Component.literal("pyrite: not active or no world"));
			return 0;
		}
		PyriteClient.sync(mc);
		if (McModels.current() == null) {
			McModels.export(mc.getModelManager(), mc.getBlockColors(), core);
		}
		List<SectionPos> positions = collectNonEmptySections(level, mc.player.blockPosition(), limit);
		List<RenderSectionRegion> regions = new ArrayList<>(positions.size());
		List<SectionPos> validPos = new ArrayList<>(positions.size());
		for (SectionPos sp : positions) {
			RenderSectionRegion r = buildRegion(level, sp);
			if (r != null) {
				validPos.add(sp);
				regions.add(r);
			}
		}
		if (validPos.isEmpty()) {
			src.sendError(Component.literal("pyrite bench mesh: no valid sections"));
			return 0;
		}

		boolean ao = mc.options.ambientOcclusion().get();
		boolean cutoutLeaves = mc.options.cutoutLeaves().get();
		var modelSet = mc.getModelManager().getBlockStateModelSet();
		var fluidSet = mc.getModelManager().getFluidStateModelSet();
		var blockColors = mc.getBlockColors();
		SectionCompiler vanilla = new SectionCompiler(ao, cutoutLeaves, modelSet, fluidSet, blockColors);

		long vNanos = 0, pNanos = 0;
		int count = validPos.size();
		try (SectionBufferBuilderPack pack = new SectionBufferBuilderPack()) {
			// 1 warm-up pass
			for (int i = 0; i < count; i++) {
				pack.clearAll();
				McMesher.compileVanilla(vanilla, validPos.get(i), regions.get(i), VertexSorting.DISTANCE_TO_ORIGIN, pack).release();
				pack.clearAll();
				SectionCompiler.Results pr = McMesher.compile(ao, cutoutLeaves, modelSet, fluidSet, blockColors,
						validPos.get(i), regions.get(i), VertexSorting.DISTANCE_TO_ORIGIN, pack);
				if (pr != null) pr.release();
			}
			core.resetMeshStats();
			int passes = 3;
			for (int pass = 0; pass < passes; pass++) {
				long t0 = System.nanoTime();
				for (int i = 0; i < count; i++) {
					pack.clearAll();
					McMesher.compileVanilla(vanilla, validPos.get(i), regions.get(i), VertexSorting.DISTANCE_TO_ORIGIN, pack).release();
				}
				vNanos += System.nanoTime() - t0;

				long t1 = System.nanoTime();
				for (int i = 0; i < count; i++) {
					pack.clearAll();
					SectionCompiler.Results pr = McMesher.compile(ao, cutoutLeaves, modelSet, fluidSet, blockColors,
							validPos.get(i), regions.get(i), VertexSorting.DISTANCE_TO_ORIGIN, pack);
					if (pr != null) pr.release();
				}
				pNanos += System.nanoTime() - t1;
			}
			double vUs = (vNanos / (double) (count * passes)) / 1000.0;
			double pUs = (pNanos / (double) (count * passes)) / 1000.0;
			PyriteCore.MeshStats ms = core.meshStats();
			String msg = String.format(Locale.ROOT,
					"pyrite bench mesh (%d sections, ao=%s): vanilla %.1f us/sec | pyrite %.1f us/sec (rust %.1f + emit %.1f) | %.2fx",
					count, ao, vUs, pUs, ms.avgRustNanos() / 1000.0, ms.avgEmitNanos() / 1000.0,
					pUs > 0 ? vUs / pUs : 0.0);
			PyriteClient.LOG.info(msg);
			src.sendFeedback(Component.literal(msg));
		}
		return 1;
	}

	private static List<SectionPos> collectNonEmptySections(ClientLevel level, BlockPos center, int limit) {
		List<SectionPos> out = new ArrayList<>(limit);
		int pcx = center.getX() >> 4, pcy = center.getY() >> 4, pcz = center.getZ() >> 4;
		for (int r = 0; r <= 6 && out.size() < limit; r++) {
			for (int dx = -r; dx <= r && out.size() < limit; dx++) {
				for (int dz = -r; dz <= r && out.size() < limit; dz++) {
					if (Math.max(Math.abs(dx), Math.abs(dz)) != r) continue;
					LevelChunk chunk = level.getChunkSource().getChunkNow(pcx + dx, pcz + dz);
					if (chunk == null) continue;
					int minY = chunk.getMinSectionY();
					LevelChunkSection[] secs = chunk.getSections();
					for (int dy = -2; dy <= 2 && out.size() < limit; dy++) {
						int sy = pcy + dy;
						int idx = sy - minY;
						if (idx < 0 || idx >= secs.length || secs[idx].hasOnlyAir()) continue;
						out.add(SectionPos.of(pcx + dx, sy, pcz + dz));
					}
				}
			}
		}
		return out;
	}

	private static RenderSectionRegion buildRegion(ClientLevel level, SectionPos sp) {
		int minX = sp.getX() - 1, minY = sp.getY() - 1, minZ = sp.getZ() - 1;
		SectionCopy[] copies = new SectionCopy[27];
		for (int sy = minY; sy <= minY + 2; sy++) {
			for (int sz = minZ; sz <= minZ + 2; sz++) {
				for (int sx = minX; sx <= minX + 2; sx++) {
					LevelChunk chunk = level.getChunkSource().getChunkNow(sx, sz);
					if (chunk == null) return null;
					int idx = sy - chunk.getMinSectionY();
					copies[RenderSectionRegion.index(minX, minY, minZ, sx, sy, sz)] = new SectionCopy(chunk, idx);
				}
			}
		}
		return new RenderSectionRegion(level, minX, minY, minZ, copies);
	}

	private static boolean visEqual(VisibilitySet a, VisibilitySet b) {
		for (Direction da : Direction.values()) {
			for (Direction db : Direction.values()) {
				if (a.visibilityBetween(da, db) != b.visibilityBetween(da, db)) return false;
			}
		}
		return true;
	}

	/**
	 * Compares decoded per-face records (ignoring baked-quad table order so
	 * fallback block interleaving differences don't trigger false mismatches).
	 */
	private static boolean facesMatch(MeshData a, MeshData b, ChunkSectionLayer layer) {
		int faceCount = a.drawState().vertexCount() / 4;
		int faceSize = layer.vertexBufferFaceSize();
		int bakedSize = layer.vertexBufferBakedFaceSize();
		ByteBuffer ba = a.vertexBuffer();
		ByteBuffer bb = b.vertexBuffer();
		if (ba.remaining() == bb.remaining() && ba.equals(bb)) return true;

		Map<FaceKey, Integer> counts = new HashMap<>(faceCount * 2);
		for (int i = 0; i < faceCount; i++) {
			FaceKey k = readFaceKey(ba, i, faceCount, faceSize, bakedSize);
			counts.merge(k, 1, Integer::sum);
		}
		for (int i = 0; i < faceCount; i++) {
			FaceKey k = readFaceKey(bb, i, faceCount, faceSize, bakedSize);
			Integer prev = counts.get(k);
			if (prev == null) return false;
			if (prev == 1) counts.remove(k);
			else counts.put(k, prev - 1);
		}
		return counts.isEmpty();
	}

	private static FaceKey readFaceKey(ByteBuffer buf, int i, int faceCount, int faceSize, int bakedSize) {
		int base = buf.position() + i * faceSize;
		int pos = buf.getInt(base);
		int rgb = (buf.getInt(base + 5) & 0x00FF_FFFF);
		int bright = buf.getInt(base + 8);
		long light = buf.getLong(base + 12);
		int quadIdx = buf.getInt(base + 20);
		int qBase = buf.position() + faceCount * faceSize + quadIdx * bakedSize;
		byte[] baked = new byte[4 * 20];
		for (int v = 0; v < 4; v++) {
			buf.get(qBase + v * 32, baked, v * 20, 20);
		}
		return new FaceKey(pos, rgb, bright, light, baked);
	}

	private record FaceKey(int pos, int rgb, int bright, long light, byte[] baked) {
		@Override
		public boolean equals(Object o) {
			return o instanceof FaceKey f
					&& pos == f.pos && rgb == f.rgb && bright == f.bright && light == f.light
					&& Arrays.equals(baked, f.baked);
		}

		@Override
		public int hashCode() {
			int h = pos;
			h = 31 * h + rgb;
			h = 31 * h + bright;
			h = 31 * h + Long.hashCode(light);
			h = 31 * h + Arrays.hashCode(baked);
			return h;
		}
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
