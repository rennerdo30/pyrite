package io.github.rennerdo30.pyrite.fabric;

import io.github.rennerdo30.pyrite.core.PyriteCore;
import io.github.rennerdo30.pyrite.fabric.mixin.WeightedVariantsAccessor;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.util.ArrayList;
import java.util.IdentityHashMap;
import java.util.List;
import java.util.Map;
import java.util.concurrent.atomic.AtomicInteger;
import net.minecraft.client.color.block.BlockColors;
import net.minecraft.client.renderer.block.BlockStateModelSet;
import net.minecraft.client.renderer.block.dispatch.BlockStateModel;
import net.minecraft.client.renderer.block.dispatch.BlockStateModelPart;
import net.minecraft.client.renderer.block.dispatch.SingleVariant;
import net.minecraft.client.renderer.block.dispatch.WeightedVariants;
import net.minecraft.client.resources.model.ModelManager;
import net.minecraft.client.resources.model.geometry.BakedQuad;
import net.minecraft.core.BlockPos;
import net.minecraft.core.Direction;
import net.minecraft.core.IdMapper;
import net.minecraft.util.random.Weighted;
import net.minecraft.world.level.EmptyBlockGetter;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.HalfTransparentBlock;
import net.minecraft.world.level.block.IceBlock;
import net.minecraft.world.level.block.IronBarsBlock;
import net.minecraft.world.level.block.LeavesBlock;
import net.minecraft.world.level.block.MangroveRootsBlock;
import net.minecraft.world.level.block.PowderSnowBlock;
import net.minecraft.world.level.block.RenderShape;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.phys.shapes.Shapes;
import net.minecraft.world.phys.shapes.VoxelShape;
import org.joml.Vector3fc;

/**
 * Exports MC 26.4.1 baked block-state models into flat POD tables consumed by
 * {@code pyrite_native}. All game types stay here; Rust only sees opaque quad
 * handles referencing {@link Snapshot#bakedQuads()}.
 */
final class McModels {
	private static final int BLOCK_AIR = 1;
	private static final int BLOCK_OPAQUE = 2;
	private static final int BLOCK_FAST_MESH = 4;
	private static final int BLOCK_USE_AO = 8;
	private static final int BLOCK_EMISSIVE = 16;
	private static final int BLOCK_LIGHT_PERMEABLE = 32;
	private static final int BLOCK_OCCLUDE_SHIFT = 6;
	private static final int BLOCK_FORCE_OPAQUE_LAYER = 1 << 12;
	private static final int BLOCK_HAS_ENTITY = 1 << 13;
	private static final int BLOCK_ALL_CUBIC_FACES = 1 << 14;
	private static final int FACE_NONE = 6;
	private static final int TINT_DYNAMIC_MASK = 0xFF00_0000;

	private static final int BLOCK_INFO_BYTES = 16;
	private static final int MODEL_VARIANT_BYTES = 8;
	private static final int MODEL_QUAD_BYTES = 12;

	private static final Direction[] DIRS = Direction.values();
	private static final Direction[] QUAD_SLOTS = {
		Direction.DOWN, Direction.UP, Direction.NORTH, Direction.SOUTH, Direction.WEST, Direction.EAST, null
	};
	private static final AtomicInteger NEXT_GEN = new AtomicInteger(1);

	private static volatile Snapshot current;

	record Snapshot(BakedQuad[] bakedQuads, int fastStates, int totalStates, int generation) {}

	private McModels() {}

	static Snapshot current() {
		return current;
	}

	static Snapshot export(ModelManager modelManager, BlockColors blockColors, PyriteCore core) {
		BlockStateModelSet modelSet = modelManager.getBlockStateModelSet();
		if (modelSet == null) return null;

		IdMapper<BlockState> reg = Block.BLOCK_STATE_REGISTRY;
		int stateCount = reg.size();
		ByteBuffer blocksBuf = ByteBuffer.allocate(stateCount * BLOCK_INFO_BYTES).order(ByteOrder.nativeOrder());
		ByteBuffer variantsBuf = ByteBuffer.allocate(Math.max(1024, stateCount * 2) * MODEL_VARIANT_BYTES)
				.order(ByteOrder.nativeOrder());
		ByteBuffer quadsBuf = ByteBuffer.allocate(Math.max(4096, stateCount * 6) * MODEL_QUAD_BYTES)
				.order(ByteOrder.nativeOrder());

		List<BakedQuad> quadHandles = new ArrayList<>(Math.max(4096, stateCount * 4));
		Map<BakedQuad, Integer> quadIndex = new IdentityHashMap<>();
		Map<Block, Integer> skipGroups = new IdentityHashMap<>();
		int nextSkipGroup = 1;
		int variantCount = 0;
		int quadCount = 0;
		int fastStates = 0;

		List<FlatVariant> scratchVars = new ArrayList<>(16);

		for (int id = 0; id < stateCount; id++) {
			BlockState st = reg.byId(id);
			int vStart = 0, vLen = 0, flags = 0, lightEm = 0, shadeB = 255, skipGroup = 0, totalWeight = 0;
			if (st != null) {
				if (st.isAir()) flags |= BLOCK_AIR;
				boolean solidRender = st.isSolidRender();
				if (solidRender) flags |= BLOCK_OPAQUE;
				if (st.emissiveRendering()) flags |= BLOCK_EMISSIVE;
				if (!solidRender || st.getLightDampening() == 0) flags |= BLOCK_LIGHT_PERMEABLE;
				if (st.hasBlockEntity()) flags |= BLOCK_HAS_ENTITY;
				if (st.getBlock() instanceof LeavesBlock) flags |= BLOCK_FORCE_OPAQUE_LAYER;
				boolean hasPartialFace = false;
				for (int d = 0; d < 6; d++) {
					VoxelShape faceShape = st.getFaceOcclusionShape(DIRS[d]);
					if (faceShape == Shapes.block()) {
						flags |= Integer.rotateLeft(1, BLOCK_OCCLUDE_SHIFT + d);
					} else if (faceShape != Shapes.empty()) {
						hasPartialFace = true;
					}
				}
				lightEm = Math.clamp(st.getLightEmission(), 0, 15);
				float sb = st.getShadeBrightness(EmptyBlockGetter.INSTANCE, BlockPos.ZERO);
				shadeB = Math.clamp(Math.round(sb * 255.0f), 0, 255);

				Block block = st.getBlock();
				if (block instanceof HalfTransparentBlock && !(block instanceof IceBlock)) {
					Integer g = skipGroups.get(block);
					if (g == null) {
						g = nextSkipGroup++;
						skipGroups.put(block, g);
					}
					skipGroup = g;
				}

				if (!hasPartialFace && canConsiderFast(st, block)) {
					scratchVars.clear();
					BlockStateModel model = modelSet.get(st);
					if (flattenModel(model, 1, scratchVars) && !scratchVars.isEmpty()) {
						boolean allOk = true;
						boolean allCubic = true;
						boolean firstAo = scratchVars.getFirst().part().useAmbientOcclusion();
						boolean useAo = lightEm == 0 && firstAo;
						long sumWeight = 0;
						for (FlatVariant fv : scratchVars) {
							int w = fv.weight();
							if (w < 1 || w > 0xFFFF) {
								allOk = false;
								break;
							}
							sumWeight += w;
							if (fv.part().useAmbientOcclusion() != firstAo || !checkPartQuads(fv.part())) {
								allOk = false;
								break;
							}
							if (useAo && !areAllCubicFaces(fv.part())) {
								allCubic = false;
							}
						}
						if (allOk && sumWeight > 0 && sumWeight <= 0xFFFF_FFFFL && scratchVars.size() <= 0xFFFF) {
							int vBase = variantCount;
							boolean committed = true;
							int savedQCount = quadCount;
							int savedHandles = quadHandles.size();
							int savedVPos = variantsBuf.position();
							int savedQPos = quadsBuf.position();

							for (FlatVariant fv : scratchVars) {
								int qBase = quadCount;
								BlockStateModelPart part = fv.part();
								for (Direction slot : QUAD_SLOTS) {
									List<BakedQuad> list = part.getQuads(slot);
									if (list == null || list.isEmpty()) continue;
									for (BakedQuad q : list) {
										BakedQuad.MaterialInfo mi = q.materialInfo();
										if (mi == null || q.direction() == null) {
											committed = false;
											break;
										}
										Integer handle = quadIndex.get(q);
										if (handle == null) {
											handle = quadHandles.size();
											quadHandles.add(q);
											quadIndex.put(q, handle);
										}
										int cullFace = slot == null ? FACE_NONE : slot.ordinal();
										int dir = q.direction().ordinal();
										int shadeFace = mi.shadeDirectionOverride() != null
												? mi.shadeDirectionOverride().ordinal()
												: dir;
										int layer = mi.layer().ordinal();
										boolean cubic = isFullCubicFace(q, q.direction());
										int qEm = Math.clamp(mi.lightEmission(), 0, 15);
										int layerAndFlags = (layer & 3) | (cubic ? 4 : 0) | ((qEm & 15) << 3);
										int tintRgb = 0x00FF_FFFF;
										if (mi.tintIndex() != -1 && blockColors.getTintSource(st, mi.tintIndex()) != null) {
											tintRgb = TINT_DYNAMIC_MASK | (mi.tintIndex() & 0x00FF_FFFF);
										}
										quadsBuf = ensureCap(quadsBuf, MODEL_QUAD_BYTES);
										quadsBuf.putInt(handle);
										quadsBuf.put((byte) cullFace);
										quadsBuf.put((byte) dir);
										quadsBuf.put((byte) shadeFace);
										quadsBuf.put((byte) layerAndFlags);
										quadsBuf.putInt(tintRgb);
										quadCount++;
									}
									if (!committed) break;
								}
								if (!committed || (quadCount - qBase) > 0xFFFF) {
									committed = false;
									break;
								}
								variantsBuf = ensureCap(variantsBuf, MODEL_VARIANT_BYTES);
								variantsBuf.putInt(qBase);
								variantsBuf.putShort((short) (quadCount - qBase));
								variantsBuf.putShort((short) Math.clamp(fv.weight(), 1, 0xFFFF));
								variantCount++;
							}

							if (committed) {
								vStart = vBase;
								vLen = scratchVars.size();
								totalWeight = (int) sumWeight;
								flags |= BLOCK_FAST_MESH;
								if (useAo) flags |= BLOCK_USE_AO;
								if (allCubic) flags |= BLOCK_ALL_CUBIC_FACES;
								fastStates++;
							} else {
								variantCount = vBase;
								quadCount = savedQCount;
								variantsBuf.position(savedVPos);
								quadsBuf.position(savedQPos);
								while (quadHandles.size() > savedHandles) {
									BakedQuad removed = quadHandles.removeLast();
									quadIndex.remove(removed);
								}
							}
						}
					}
				}
			}

			blocksBuf.putInt(vStart);
			blocksBuf.putShort((short) vLen);
			blocksBuf.putShort((short) flags);
			blocksBuf.put((byte) lightEm);
			blocksBuf.put((byte) shadeB);
			blocksBuf.putShort((short) skipGroup);
			blocksBuf.putInt(totalWeight);
		}

		current = null;
		boolean ok = core.setModels(
				blocksBuf.array(), stateCount,
				variantsBuf.array(), variantCount,
				quadsBuf.array(), quadCount);
		if (!ok) {
			PyriteClient.LOG.error("pyrite model export rejected by native store ({} states, {} variants, {} quads)",
					stateCount, variantCount, quadCount);
			return null;
		}
		Snapshot snap = new Snapshot(quadHandles.toArray(BakedQuad[]::new), fastStates, stateCount,
				NEXT_GEN.getAndIncrement());
		current = snap;
		PyriteClient.LOG.info("pyrite exported {}/{} fast block states ({} variants, {} unique quads)",
				fastStates, stateCount, variantCount, quadCount);
		return snap;
	}

	private static boolean canConsiderFast(BlockState st, Block block) {
		return !st.isAir()
				&& st.getRenderShape() == RenderShape.MODEL
				&& st.getFluidState().isEmpty()
				&& !st.hasOffsetFunction()
				&& !(block instanceof IceBlock)
				&& !(block instanceof PowderSnowBlock)
				&& !(block instanceof MangroveRootsBlock)
				&& !(block instanceof IronBarsBlock);
	}

	private static boolean flattenModel(BlockStateModel model, int weight, List<FlatVariant> out) {
		if (model instanceof SingleVariant sv) {
			// SingleVariant has a single BlockStateModelPart; collectParts ignores RandomSource.
			List<BlockStateModelPart> single = new ArrayList<>(1);
			sv.collectParts(null, single);
			if (single.size() != 1) return false;
			out.add(new FlatVariant(single.getFirst(), weight));
			return true;
		}
		if (model instanceof WeightedVariants wv) {
			List<Weighted<BlockStateModel>> items = ((WeightedVariantsAccessor) wv).pyrite$list().unwrap();
			if (items.isEmpty()) return false;
			for (Weighted<BlockStateModel> w : items) {
				if (!(w.value() instanceof SingleVariant)) return false;
				if (!flattenModel(w.value(), w.weight(), out)) return false;
			}
			return true;
		}
		return false;
	}

	private static boolean checkPartQuads(BlockStateModelPart part) {
		for (Direction slot : QUAD_SLOTS) {
			List<BakedQuad> list = part.getQuads(slot);
			if (list == null) continue;
			for (BakedQuad q : list) {
				if (q.materialInfo() == null || q.direction() == null) return false;
				// Matches prepareQuadFlat's faceCubic check for culled quads.
				if (slot != null && !isFullCubicFace(q, q.direction())) return false;
			}
		}
		return true;
	}

	private static boolean areAllCubicFaces(BlockStateModelPart part) {
		for (Direction slot : QUAD_SLOTS) {
			List<BakedQuad> list = part.getQuads(slot);
			if (list == null) continue;
			for (BakedQuad q : list) {
				if (slot == null || !isFullCubicFace(q, q.direction())) return false;
			}
		}
		return true;
	}

	private static boolean isFullCubicFace(BakedQuad q, Direction dir) {
		final float eps = 1.0e-4f;
		float minX = 1, minY = 1, minZ = 1, maxX = 0, maxY = 0, maxZ = 0;
		for (int i = 0; i < 4; i++) {
			Vector3fc p = q.position(i);
			float x = p.x(), y = p.y(), z = p.z();
			if (x < -eps || x > 1 + eps || y < -eps || y > 1 + eps || z < -eps || z > 1 + eps) return false;
			if (x < minX) minX = x;
			if (y < minY) minY = y;
			if (z < minZ) minZ = z;
			if (x > maxX) maxX = x;
			if (y > maxY) maxY = y;
			if (z > maxZ) maxZ = z;
		}
		return switch (dir) {
			case DOWN -> maxY < eps && minY < eps && minX < eps && maxX > 1 - eps && minZ < eps && maxZ > 1 - eps;
			case UP -> minY > 1 - eps && maxY > 1 - eps && minX < eps && maxX > 1 - eps && minZ < eps && maxZ > 1 - eps;
			case NORTH -> maxZ < eps && minZ < eps && minX < eps && maxX > 1 - eps && minY < eps && maxY > 1 - eps;
			case SOUTH -> minZ > 1 - eps && maxZ > 1 - eps && minX < eps && maxX > 1 - eps && minY < eps && maxY > 1 - eps;
			case WEST -> maxX < eps && minX < eps && minY < eps && maxY > 1 - eps && minZ < eps && maxZ > 1 - eps;
			case EAST -> minX > 1 - eps && maxX > 1 - eps && minY < eps && maxY > 1 - eps && minZ < eps && maxZ > 1 - eps;
		};
	}

	private static ByteBuffer ensureCap(ByteBuffer buf, int need) {
		if (buf.remaining() >= need) return buf;
		ByteBuffer grown = ByteBuffer.allocate(Math.max(buf.capacity() * 2, buf.position() + need))
				.order(ByteOrder.nativeOrder());
		buf.flip();
		grown.put(buf);
		return grown;
	}

	private record FlatVariant(BlockStateModelPart part, int weight) {}
}
