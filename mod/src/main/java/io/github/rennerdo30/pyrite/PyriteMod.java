package io.github.rennerdo30.pyrite;

import io.github.rennerdo30.pyrite.nativebridge.NativeBridge;
import net.fabricmc.api.ClientModInitializer;
import net.fabricmc.loader.api.FabricLoader;
import org.slf4j.Logger;
import org.slf4j.LoggerFactory;

public final class PyriteMod implements ClientModInitializer {
	public static final Logger LOG = LoggerFactory.getLogger("pyrite");
	private static NativeBridge bridge;

	@Override
	public void onInitializeClient() {
		try {
			var dir = FabricLoader.getInstance().getGameDir().resolve(".pyrite").resolve("natives");
			bridge = NativeBridge.load(NativeLoader.extract(dir));
			LOG.info("pyrite native v{} ok (abi {})", bridge.version(), bridge.abiVersion());
		} catch (Throwable t) {
			bridge = null;
			LOG.error("pyrite native unavailable; mod stays inactive", t);
		}
	}

	/** The loaded bridge, or null when native loading failed. */
	public static NativeBridge bridge() {
		return bridge;
	}
}
