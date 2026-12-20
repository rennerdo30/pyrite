package io.github.rennerdo30.pyrite.fabric.mixin;

import com.mojang.blaze3d.vertex.VertexSorting;
import io.github.rennerdo30.pyrite.fabric.McMesher;
import io.github.rennerdo30.pyrite.fabric.PyriteClient;
import net.minecraft.client.color.block.BlockColors;
import net.minecraft.client.renderer.SectionBufferBuilderPack;
import net.minecraft.client.renderer.block.BlockStateModelSet;
import net.minecraft.client.renderer.block.FluidStateModelSet;
import net.minecraft.client.renderer.chunk.RenderSectionRegion;
import net.minecraft.client.renderer.chunk.SectionCompiler;
import net.minecraft.core.SectionPos;
import org.spongepowered.asm.mixin.Final;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.Shadow;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfoReturnable;

/**
 * Intercepts vanilla {@link SectionCompiler#compile} when Sodium is absent and
 * the Rust mesher is enabled. Returning normally falls straight back to vanilla.
 */
@Mixin(SectionCompiler.class)
abstract class SectionCompilerMixin {
	@Shadow
	@Final
	private boolean ambientOcclusion;

	@Shadow
	@Final
	private boolean cutoutLeaves;

	@Shadow
	@Final
	private BlockStateModelSet blockModelSet;

	@Shadow
	@Final
	private FluidStateModelSet fluidModelSet;

	@Shadow
	@Final
	private BlockColors blockColors;

	@Inject(method = "compile", at = @At("HEAD"), cancellable = true)
	private void pyrite$compile(SectionPos pos, RenderSectionRegion region, VertexSorting sorting,
			SectionBufferBuilderPack buffers, CallbackInfoReturnable<SectionCompiler.Results> cir) {
		if (McMesher.isBypassed() || !PyriteClient.useRustMesher()) return;
		SectionCompiler.Results res = McMesher.compile(ambientOcclusion, cutoutLeaves, blockModelSet, fluidModelSet,
				blockColors, pos, region, sorting, buffers);
		if (res != null) {
			cir.setReturnValue(res);
		}
	}
}
