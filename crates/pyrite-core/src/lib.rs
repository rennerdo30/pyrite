//! Stable, version-independent data types for pyrite.
//!
//! Nothing in this crate knows about the JVM or about a specific game version.
//! Java-side adapters translate game objects into these plain types.

pub mod section;

pub use section::{BlockStateId, PackedSection, SECTION_VOLUME};
