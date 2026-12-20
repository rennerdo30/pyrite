package io.github.rennerdo30.pyrite.fabric;

import net.minecraft.client.core.registries.ClientRegistries;
import net.minecraft.client.gui.components.debug.DebugScreenDisplayer;
import net.minecraft.client.gui.components.debug.DebugScreenEntry;
import net.minecraft.resources.Identifier;
import net.minecraft.resources.ResourceKey;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.chunk.LevelChunk;

/** F3 line with mirror size, memory and copy cost. */
public final class PyriteDebugEntry implements DebugScreenEntry {
	public static final ResourceKey<DebugScreenEntry> KEY =
			ResourceKey.create(ClientRegistries.DEBUG_SCREEN_ENTRY, Identifier.fromNamespaceAndPath("pyrite", "stats"));

	@Override
	public void display(DebugScreenDisplayer displayer, Level level, LevelChunk clientChunk, LevelChunk serverChunk) {
		displayer.addPriorityLine(PyriteClient.debugLine());
	}
}
