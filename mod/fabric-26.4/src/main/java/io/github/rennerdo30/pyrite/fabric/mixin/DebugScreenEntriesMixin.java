package io.github.rennerdo30.pyrite.fabric.mixin;

import io.github.rennerdo30.pyrite.fabric.PyriteDebugEntry;
import net.minecraft.client.gui.components.debug.DebugScreenEntries;
import net.minecraft.client.gui.components.debug.DebugScreenEntry;
import net.minecraft.core.Registry;
import net.minecraft.core.WritableRegistry;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

/** Registers the pyrite line in the F3 debug entry registry. */
@Mixin(DebugScreenEntries.class)
abstract class DebugScreenEntriesMixin {
	@Inject(method = "bootstrap", at = @At("TAIL"))
	private static void pyrite$register(WritableRegistry<DebugScreenEntry> registry, CallbackInfo ci) {
		Registry.register(registry, PyriteDebugEntry.KEY, new PyriteDebugEntry());
	}
}
