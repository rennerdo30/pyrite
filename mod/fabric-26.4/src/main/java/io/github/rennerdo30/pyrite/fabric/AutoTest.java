package io.github.rennerdo30.pyrite.fabric;

import java.util.ArrayDeque;
import java.util.Deque;
import net.minecraft.client.Minecraft;

/**
 * Development-only scripted run, enabled with {@code -Dpyrite.autotest=<hops>}:
 * waits for chunks, verifies, teleports 500 blocks east, repeats, then quits.
 * Needs a server where the player may use /gamemode and /tp.
 */
final class AutoTest {
	private static final int SETTLE_TICKS = 300;
	private static final int HOP_BLOCKS = 500;

	private final Deque<Runnable> steps = new ArrayDeque<>();
	private int wait = -1;

	static AutoTest fromSystemProperty() {
		String v = System.getProperty("pyrite.autotest");
		if (v == null) return null;
		int hops = Integer.parseInt(v.trim());
		AutoTest t = new AutoTest();
		t.steps.add(() -> command("gamemode spectator"));
		for (int i = 0; i <= hops; i++) {
			t.steps.add(t.settle());
			// Exercise the block-change path: edits land in already mirrored sections.
			t.steps.add(() -> command("fill ~-3 ~-12 ~-3 ~3 ~-6 ~3 minecraft:glass"));
			t.steps.add(() -> t.wait = 40);
			t.steps.add(() -> {
				Minecraft mc = Minecraft.getInstance();
				PyriteClient.LOG.info("autotest at {}", mc.player.blockPosition().toShortString());
				mc.player.connection.sendCommand("pyrite verify");
			});
			if (i < hops) t.steps.add(() -> command("tp @s ~" + HOP_BLOCKS + " 200 ~"));
		}
		t.steps.add(() -> {
			PyriteClient.LOG.info("autotest done: {}", PyriteClient.debugLine());
			Minecraft.getInstance().stop();
		});
		PyriteClient.LOG.info("autotest armed: {} hops of {} blocks", hops, HOP_BLOCKS);
		return t;
	}

	private Runnable settle() {
		return () -> wait = SETTLE_TICKS;
	}

	private static void command(String cmd) {
		Minecraft.getInstance().player.connection.sendCommand(cmd);
	}

	void tick(Minecraft mc) {
		if (mc.player == null || mc.level == null) return;
		if (wait > 0) {
			wait--;
			return;
		}
		Runnable next = steps.poll();
		if (next != null) next.run();
	}
}
