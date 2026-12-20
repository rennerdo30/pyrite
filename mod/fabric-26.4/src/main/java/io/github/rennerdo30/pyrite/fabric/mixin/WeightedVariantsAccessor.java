package io.github.rennerdo30.pyrite.fabric.mixin;

import net.minecraft.client.renderer.block.dispatch.BlockStateModel;
import net.minecraft.client.renderer.block.dispatch.WeightedVariants;
import net.minecraft.util.random.WeightedList;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.gen.Accessor;

/** Exposes weighted model variants so the exporter can flatten them once per reload. */
@Mixin(WeightedVariants.class)
public interface WeightedVariantsAccessor {
	@Accessor("list")
	WeightedList<BlockStateModel> pyrite$list();
}
