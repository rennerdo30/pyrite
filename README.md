# pyrite

Rust + JVM hybrid for the Minecraft: Java Edition client. The vanilla client and Java mods (Fabric/NeoForge) keep running in the JVM, while performance-critical subsystems (chunk storage, meshing, lighting) move into a Rust native library over Java FFM.

Status: early design / Phase 1 proof of concept.

Not affiliated with Mojang or Microsoft.

