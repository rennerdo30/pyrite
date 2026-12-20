//! Stable, version-independent data types for pyrite.
//!
//! Nothing in this crate knows about the JVM or about a specific game version.
//! Java-side adapters hand over plain data (network-encoded containers, block
//! state flag tables) and get plain data back.

pub mod masks;
pub mod section;
pub mod wire;

pub use section::{BlockStateId, PackedSection, SECTION_VOLUME};
