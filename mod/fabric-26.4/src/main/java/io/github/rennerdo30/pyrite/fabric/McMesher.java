package io.github.rennerdo30.pyrite.fabric;

import com.mojang.blaze3d.vertex.MeshData;
import com.mojang.blaze3d.vertex.QuadInstance;
import com.mojang.blaze3d.vertex.SectionBufferBuilder;
import com.mojang.blaze3d.vertex.VertexSorting;
import com.mojang.renderpearl.api.pipeline.PrimitiveTopology;
import io.github.rennerdo30.pyrite.core.MeshBuffers;
import io.github.rennerdo30.pyrite.core.PyriteCore;
import io.github.rennerdo30.pyrite.nativebridge.NativeBridge;
import java.lang.foreign.MemorySegment;
import java.util.EnumMap;
import java.util.Map;
import net.minecraft.client.color.block.BlockColors;
import net.minecraft.client.color.block.BlockTintSource;
import net.minecraft.client.renderer.SectionBufferBuilderPack;
import net.minecraft.client.renderer.block.BlockStateModelSet;
import net.minecraft.client.renderer.block.FluidRenderer;
import net.minecraft.client.renderer.block.FluidStateModelSet;
import net.minecraft.client.renderer.block.ModelBlockRenderer;
import net.minecraft.client.renderer.block.BlockModelLighter;
import net.minecraft.client.renderer.chunk.ChunkSectionLayer;
import net.minecraft.client.renderer.chunk.RenderSectionRegion;
import net.minecraft.client.renderer.chunk.SectionCompiler;
import net.minecraft.client.renderer.chunk.VisibilitySet;
import net.minecraft.client.resources.model.geometry.BakedQuad;
import net.minecraft.core.BlockPos;
import net.minecraft.core.Direction;
import net.minecraft.core.IdMapper;
import net.minecraft.core.SectionPos;
import net.minecraft.world.level.CardinalLighting;
import net.minecraft.world.level.LightLayer;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.RenderShape;
import net.minecraft.world.level.block.entity.BlockEntity;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.chunk.DataLayer;
import net.minecraft.world.level.lighting.LayerLightEventListener;
import net.minecraft.world.level.lighting.LevelLightEngine;
import net.minecraft.world.level.material.FluidState;

import static java.lang.foreign.ValueLayout.JAVA_INT;
import static java.lang.foreign.ValueLayout.JAVA_LONG;
import static java.lang.foreign.ValueLayout.JAVA_SHORT;

/**
 * Thread-safe bridge between Minecraft's {@link SectionCompiler} and Rust's
 * {@code pyrite_mesh_section}. Emits surviving visible quads into vanilla's
 * {@link SectionBufferBuilder}, falling back to vanilla only for non-fast blocks
 * (fluids, offset plants, multipart models, partial-face AO).
 */
public final class McMesher {
	private static final long VIS_ALL = (1L << 36) - 1L;
	private static final ChunkSectionLayer[] LAYERS = ChunkSectionLayer.values();
	private static final Direction[] DIRS = Direction.values();
	private static final long MESH_QUAD_SIZE = NativeBridge.MESH_QUAD.byteSize();

	private static final ThreadLocal<Boolean> BYPASS = ThreadLocal.withInitial(() -> Boolean.FALSE);
	private static final ThreadLocal<Scratch> SCRATCH = ThreadLocal.withInitial(Scratch::new);

	private McMesher() {}

	public static boolean isBypassed() {
		return BYPASS.get();
	}

	/** Runs vanilla {@code SectionCompiler.compile} without Pyrite intercepting. */
	public static SectionCompiler.Results compileVanilla(SectionCompiler compiler, SectionPos pos,
			RenderSectionRegion region, VertexSorting sorting, SectionBufferBuilderPack buffers) {
		BYPASS.set(Boolean.TRUE);
		try {
			return compiler.compile(pos, region, sorting, buffers);
		} finally {
			BYPASS.set(Boolean.FALSE);
		}
	}

	public static SectionCompiler.Results compile(
			boolean ambientOcclusion,
			boolean cutoutLeaves,
			BlockStateModelSet blockModelSet,
			FluidStateModelSet fluidModelSet,
			BlockColors blockColors,
			SectionPos pos,
			RenderSectionRegion region,
			VertexSorting sorting,
			SectionBufferBuilderPack buffers) {
		PyriteCore core = PyriteClient.core();
		McModels.Snapshot snap = McModels.current();
		if (core == null || snap == null) return null;

		int sx = pos.getX(), sy = pos.getY(), sz = pos.getZ();
		if (core.isDirtyNear(sx, sy, sz)) return null;

		MeshBuffers bufs = core.meshBuffers();
		LevelLightEngine lightEngine = region.getLightEngine();
		fillLight(lightEngine.getLayerListener(LightLayer.BLOCK), sx, sy, sz, 0, bufs);
		fillLight(lightEngine.getLayerListener(LightLayer.SKY), sx, sy, sz, 27, bufs);

		Scratch sc = SCRATCH.get();
		CardinalLighting cl = region.cardinalLighting();
		sc.cardinal[0] = cl.down();
		sc.cardinal[1] = cl.up();
		sc.cardinal[2] = cl.north();
		sc.cardinal[3] = cl.south();
		sc.cardinal[4] = cl.west();
		sc.cardinal[5] = cl.east();

		PyriteCore.MeshResult mr = core.meshSection(sx, sy, sz, ambientOcclusion, cutoutLeaves, sc.cardinal, bufs);
		if (mr == null || McModels.current() != snap) return null;

		long emitStart = System.nanoTime();
		SectionCompiler.Results results = new SectionCompiler.Results();
		EnumMap<ChunkSectionLayer, SectionBufferBuilder> builders = new EnumMap<>(ChunkSectionLayer.class);
		BakedQuad[] bakedQuads = snap.bakedQuads();
		IdMapper<BlockState> reg = Block.BLOCK_STATE_REGISTRY;
		int ox = pos.minBlockX(), oy = pos.minBlockY(), oz = pos.minBlockZ();
		QuadInstance qi = sc.qi;
		BlockPos.MutableBlockPos bp = sc.pos;

		// 1. Emit Rust-culled, Rust-lit quads.
		MemorySegment qSeg = bufs.quads();
		for (int i = 0; i < mr.quadCount(); i++) {
			long off = i * MESH_QUAD_SIZE;
			int posLayer = qSeg.get(JAVA_INT, off);
			int qHandle = qSeg.get(JAVA_INT, off + 4);
			int stateId = qSeg.get(JAVA_INT, off + 8);
			int colorRgb = qSeg.get(JAVA_INT, off + 12);
			int brightness = qSeg.get(JAVA_INT, off + 16);
			long lightPacked = qSeg.get(JAVA_LONG, off + 24);

			int lx = posLayer & 15;
			int ly = (posLayer >>> 4) & 15;
			int lz = (posLayer >>> 8) & 15;
			int layerOrd = (posLayer >>> 12) & 3;
			ChunkSectionLayer layer = LAYERS[layerOrd];

			if ((colorRgb >>> 24) != 0) {
				BlockState st = reg.byId(stateId);
				BlockTintSource src = st != null ? blockColors.getTintSource(st, colorRgb & 0x00FF_FFFF) : null;
				if (src != null) {
					bp.set(ox + lx, oy + ly, oz + lz);
					qi.setColor(src.colorInWorld(st, region, bp));
				} else {
					qi.setColor(-1);
				}
			} else {
				qi.setColor(0xFF00_0000 | colorRgb);
			}

			for (int v = 0; v < 4; v++) {
				qi.setBrightness(v, (short) ((brightness >>> (v * 8)) & 0xFF));
				int c = (int) ((lightPacked >>> (v * 16)) & 0xFFFF);
				int expanded = (c & 0xFF) | ((c & 0xFF00) << 8);
				qi.setLightCoords(v, expanded);
			}

			SectionBufferBuilder builder = getOrBeginLayer(builders, buffers, layer);
			builder.addQuad(lx, ly, lz, bakedQuads[qHandle], qi);
		}

		// 2. Collect block entities.
		MemorySegment eSeg = bufs.entities();
		for (int i = 0; i < mr.entityCount(); i++) {
			int idx = Short.toUnsignedInt(eSeg.getAtIndex(JAVA_SHORT, i));
			bp.set(ox + (idx & 15), oy + ((idx >>> 8) & 15), oz + ((idx >>> 4) & 15));
			BlockEntity be = region.getBlockEntity(bp);
			if (be != null) results.blockEntities.add(be);
		}

		// 3. Fallback blocks (fluids, offset plants, multipart, partial-face AO).
		if (mr.fallbackCount() > 0) {
			ModelBlockRenderer modelRenderer = new ModelBlockRenderer(ambientOcclusion, true, blockColors);
			FluidRenderer fluidRenderer = new FluidRenderer(fluidModelSet);
			MemorySegment fSeg = bufs.fallbacks();
			BlockModelLighter.enableCaching();
			try {
				for (int i = 0; i < mr.fallbackCount(); i++) {
					int idx = Short.toUnsignedInt(fSeg.getAtIndex(JAVA_SHORT, i));
					int lx = idx & 15;
					int ly = (idx >>> 8) & 15;
					int lz = (idx >>> 4) & 15;
					bp.set(ox + lx, oy + ly, oz + lz);
					BlockState st = region.getBlockState(bp);
					FluidState fs = st.getFluidState();
					if (!fs.isEmpty()) {
						fluidRenderer.tesselate(region, bp, (layer, x, y, z, quad, color, bright, light) ->
								getOrBeginLayer(builders, buffers, layer).addFluidQuad(x, y, z, quad, color, bright, light),
								st, fs);
					}
					if (st.getRenderShape() == RenderShape.MODEL) {
						boolean forceOpaque = ModelBlockRenderer.forceOpaque(cutoutLeaves, st);
						modelRenderer.tesselateBlock(
								(x, y, z, quad, inst) -> {
									ChunkSectionLayer target = forceOpaque ? ChunkSectionLayer.SOLID : quad.materialInfo().layer();
									getOrBeginLayer(builders, buffers, target).addQuad(x, y, z, quad, inst);
								},
								lx, ly, lz, region, bp, st, blockModelSet.get(st), st.getSeed(bp));
					}
				}
			} finally {
				BlockModelLighter.clearCache();
			}
		}

		// 4. Finalize layer buffers + translucency sorting.
		for (Map.Entry<ChunkSectionLayer, SectionBufferBuilder> e : builders.entrySet()) {
			ChunkSectionLayer layer = e.getKey();
			MeshData meshData = e.getValue().build();
			if (meshData != null) {
				if (layer == ChunkSectionLayer.TRANSLUCENT) {
					results.transparencyState = meshData.sortQuads(buffers.buffer(layer), sorting, layer);
				}
				results.renderedLayers.put(layer, meshData);
			}
		}

		// 5. Visibility set from Rust's opaque bitset.
		long vis = mr.visibility();
		VisibilitySet vs = new VisibilitySet();
		if (vis == VIS_ALL) {
			vs.setAll(true);
		} else if (vis != 0) {
			for (int a = 0; a < 6; a++) {
				for (int b = 0; b < 6; b++) {
					if ((vis & Long.rotateLeft(1L, a + b * 6)) != 0) {
						vs.set(DIRS[a], DIRS[b], true);
					}
				}
			}
		}
		results.visibilitySet = vs;

		core.recordEmitNanos(System.nanoTime() - emitStart);
		return results;
	}

	private static SectionBufferBuilder getOrBeginLayer(Map<ChunkSectionLayer, SectionBufferBuilder> map,
			SectionBufferBuilderPack pack, ChunkSectionLayer layer) {
		SectionBufferBuilder b = map.get(layer);
		if (b == null) {
			b = new SectionBufferBuilder(pack.buffer(layer), PrimitiveTopology.QUADS, layer);
			map.put(layer, b);
		}
		return b;
	}

	private static void fillLight(LayerLightEventListener listener, int sx, int sy, int sz, int baseSlot,
			MeshBuffers bufs) {
		int slot = baseSlot;
		for (int dy = -1; dy <= 1; dy++) {
			for (int dz = -1; dz <= 1; dz++) {
				for (int dx = -1; dx <= 1; dx++) {
					DataLayer dl = listener.getDataLayerData(SectionPos.of(sx + dx, sy + dy, sz + dz));
					if (dl == null) {
						bufs.setUniformLight(slot, 0);
					} else if (dl.isDefinitelyHomogenous()) {
						bufs.setUniformLight(slot, dl.get(0, 0, 0));
					} else {
						bufs.setNibbleLight(slot, dl.getData());
					}
					slot++;
				}
			}
		}
	}

	private static final class Scratch {
		final float[] cardinal = new float[6];
		final QuadInstance qi = new QuadInstance();
		final BlockPos.MutableBlockPos pos = new BlockPos.MutableBlockPos();
	}
}
