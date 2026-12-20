package io.github.rennerdo30.pyrite.fabric.mixin;

import io.github.rennerdo30.pyrite.fabric.PyriteClient;
import io.github.rennerdo30.pyrite.fabric.SectionTag;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.chunk.LevelChunkSection;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.Unique;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfoReturnable;

/**
 * Tags client sections with their mirror key and reports block changes. Only
 * sections the mirror tagged report anything, so integrated-server sections
 * are ignored without any side check.
 */
@Mixin(LevelChunkSection.class)
abstract class LevelChunkSectionMixin implements SectionTag {
	@Unique
	private volatile long pyrite$key = SectionTag.NONE;

	@Override
	public long pyrite$key() {
		return pyrite$key;
	}

	@Override
	public void pyrite$setKey(long key) {
		pyrite$key = key;
	}

	@Inject(
			method = "setBlockState(IIILnet/minecraft/world/level/block/state/BlockState;Z)Lnet/minecraft/world/level/block/state/BlockState;",
			at = @At("RETURN"))
	private void pyrite$onSetBlockState(CallbackInfoReturnable<BlockState> cir) {
		long key = pyrite$key;
		if (key != SectionTag.NONE) {
			PyriteClient.markDirty(key);
		}
	}
}
