package io.github.rennerdo30.pyrite.fabric.mixin;

import io.github.rennerdo30.pyrite.fabric.PyriteClient;
import net.minecraft.client.resources.model.ModelManager;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

/** Re-exports the flat model table whenever resource packs reload. */
@Mixin(ModelManager.class)
abstract class ModelManagerMixin {
	@Inject(method = "apply", at = @At("TAIL"))
	private void pyrite$onApply(CallbackInfo ci) {
		PyriteClient.onModelsReloaded((ModelManager) (Object) this);
	}
}
