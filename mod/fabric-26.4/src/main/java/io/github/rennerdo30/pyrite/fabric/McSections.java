package io.github.rennerdo30.pyrite.fabric;

import io.github.rennerdo30.pyrite.core.PyriteCore;
import io.netty.buffer.Unpooled;
import net.minecraft.client.multiplayer.ClientLevel;
import net.minecraft.core.IdMapper;
import net.minecraft.network.FriendlyByteBuf;
import net.minecraft.world.level.ChunkPos;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.chunk.LevelChunk;
import net.minecraft.world.level.chunk.LevelChunkSection;

/**
 * The only place that turns game objects into pyrite's plain data. Uses the
 * container's own network writer, so the bytes match the chunk packet format
 * the native side parses on every version.
 */
final class McSections {
	/** Indirect palette cut-off for block states in the network format. */
	static final int MAX_INDIRECT_BITS = 8;

	private final FriendlyByteBuf buf = new FriendlyByteBuf(Unpooled.buffer(16 * 1024));

	/** Per-state flags indexed by registry id: bit 0 air, bit 1 opaque. */
	static byte[] stateFlags() {
		IdMapper<BlockState> reg = Block.BLOCK_STATE_REGISTRY;
		byte[] flags = new byte[reg.size()];
		for (int i = 0; i < flags.length; i++) {
			BlockState s = reg.byId(i);
			if (s == null) continue;
			flags[i] = (byte) ((s.isAir() ? 1 : 0) | (s.isSolidRender() ? 2 : 0));
		}
		return flags;
	}

	static int stateId(BlockState state) {
		return Block.BLOCK_STATE_REGISTRY.getId(state);
	}

	boolean mirror(PyriteCore core, LevelChunkSection section, int x, int y, int z) {
		long t0 = System.nanoTime();
		buf.clear();
		section.getStates().write(buf);
		long encode = System.nanoTime() - t0;
		return core.putSection(x, y, z, buf.array(), buf.arrayOffset() + buf.readerIndex(), buf.readableBytes(),
				MAX_INDIRECT_BITS, encode);
	}

	void mirrorChunk(PyriteCore core, LevelChunk chunk) {
		ChunkPos pos = chunk.getPos();
		LevelChunkSection[] sections = chunk.getSections();
		int minY = chunk.getMinSectionY();
		core.trackColumn(pos.x(), pos.z(), minY, sections.length);
		for (int i = 0; i < sections.length; i++) {
			int y = minY + i;
			((SectionTag) sections[i]).pyrite$setKey(PyriteCore.key(pos.x(), y, pos.z()));
			mirror(core, sections[i], pos.x(), y, pos.z());
		}
	}

	static void dropChunk(PyriteCore core, LevelChunk chunk) {
		ChunkPos pos = chunk.getPos();
		LevelChunkSection[] sections = chunk.getSections();
		core.removeColumn(pos.x(), pos.z(), chunk.getMinSectionY(), sections.length);
		for (LevelChunkSection s : sections) {
			((SectionTag) s).pyrite$setKey(SectionTag.NONE);
		}
	}

	/** Drops mirrored columns whose chunk the client no longer holds. */
	static int prune(PyriteCore core, ClientLevel level) {
		return core.pruneColumns((x, z) -> level.getChunkSource().getChunkNow(x, z) != null);
	}

	/** Section for a mirror key, or null when it is no longer loaded. */
	static LevelChunkSection section(ClientLevel level, long key) {
		LevelChunk chunk = level.getChunkSource().getChunkNow(PyriteCore.keyX(key), PyriteCore.keyZ(key));
		if (chunk == null) return null;
		int idx = PyriteCore.keyY(key) - chunk.getMinSectionY();
		LevelChunkSection[] sections = chunk.getSections();
		if (idx < 0 || idx >= sections.length) return null;
		LevelChunkSection s = sections[idx];
		return ((SectionTag) s).pyrite$key() == key ? s : null;
	}

	boolean remirror(PyriteCore core, ClientLevel level, long key) {
		LevelChunkSection s = section(level, key);
		return s != null && mirror(core, s, PyriteCore.keyX(key), PyriteCore.keyY(key), PyriteCore.keyZ(key));
	}
}
