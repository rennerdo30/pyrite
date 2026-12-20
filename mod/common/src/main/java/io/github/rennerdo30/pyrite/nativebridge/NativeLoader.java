package io.github.rennerdo30.pyrite.nativebridge;

import java.io.IOException;
import java.io.InputStream;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.StandardCopyOption;
import java.security.MessageDigest;
import java.util.HexFormat;

/** Extracts the bundled native library into a content-addressed folder. */
public final class NativeLoader {
	private static final String RESOURCE = "/natives/windows-x86_64/pyrite_native.dll";

	private NativeLoader() {}

	public static Path extract(Path baseDir) throws Exception {
		String os = System.getProperty("os.name", "").toLowerCase();
		String arch = System.getProperty("os.arch", "");
		if (!os.contains("win") || !(arch.equals("amd64") || arch.equals("x86_64"))) {
			throw new UnsupportedOperationException("pyrite native is only built for windows-x86_64, not " + os + "/" + arch);
		}
		byte[] bytes;
		try (InputStream in = NativeLoader.class.getResourceAsStream(RESOURCE)) {
			if (in == null) throw new IOException("missing " + RESOURCE + " in mod jar");
			bytes = in.readAllBytes();
		}
		String hash = HexFormat.of().formatHex(MessageDigest.getInstance("SHA-256").digest(bytes)).substring(0, 16);
		Path target = baseDir.resolve(hash).resolve("pyrite_native.dll");
		if (!Files.exists(target) || Files.size(target) != bytes.length) {
			Files.createDirectories(target.getParent());
			Path tmp = Files.createTempFile(target.getParent(), "pyrite", ".tmp");
			Files.write(tmp, bytes);
			Files.move(tmp, target, StandardCopyOption.REPLACE_EXISTING, StandardCopyOption.ATOMIC_MOVE);
		}
		return target;
	}
}
