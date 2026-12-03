//! Copy-trading mandate, settings, leader-strategy and slice-settlement instructions.
pub mod copy_config;
pub mod copy_mandate;
#[cfg(test)]
mod copy_mandate_tests;
pub mod copy_slice;
pub(crate) mod follower;
pub(crate) mod leader;
pub mod policy;
pub mod settle_copy_chunk;
pub mod settle_strategy_fill;
pub mod strategy;
