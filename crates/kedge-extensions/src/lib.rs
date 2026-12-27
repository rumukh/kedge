//! What manages the extensions of Kedge in the host.

/// Everything that an extension can use, as TypeScript declarations.
pub const TYPES: &str = include_str!("../api/kedge.d.ts");
