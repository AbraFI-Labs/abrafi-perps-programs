//! Instruction contexts and handlers, grouped by domain. `lib.rs` keeps the entrypoints, which delegate here, and glob-imports the contexts that Anchor's generated code expects at the crate root.
pub mod admin;
pub mod auction;
pub mod collateral;
pub mod copy;
pub mod debt;
pub mod liquidation;
pub mod settlement;
