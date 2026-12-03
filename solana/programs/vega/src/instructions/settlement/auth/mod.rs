//! Signed-order authentication for settlement: the signed order encoding and its
//! checks (`order`), the canonical order message and digest
//! (`order_message`), the fill checks and the agent cancel watermark
//! (`settle_order`), authentication and admission (`admission`), the fill wire
//! and the prior Ed25519 instruction (`signed_fill`) and agent permissions
//! (`agent`).
pub mod admission;
pub mod agent;
pub mod order;
pub(crate) mod order_message;
pub mod settle_order;
pub mod signed_fill;
