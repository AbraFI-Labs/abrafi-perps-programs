//! Settlement choices that are owner policy rather than invariants. Each is
//! one switch holding the current ruling, so the code that depends on a
//! choice reads it here and a later decision changes one place.

/// Whether a trader's pending loss is paid from that trader's own gain that
/// free USDaf does not back yet: in a fill's Phase 1 (a newly realised gain
/// pays the trader's cross pending loss before it is queued), in Phase 2
/// (the loss is netted against the trader's queued gains, newest first), in
/// `cover_pending_loss` before the borrow, and in `claim_pending_gain`
/// against the head entry the trader holds.
///
/// Off (the ruling in force): such a gain is never used to fund the
/// trader's earlier loss. It stays queued and is paid only in FIFO order
/// from free USDaf, and the loss is covered by the trader's USDaf, then by
/// a debt-pool borrow within the standing consent, or stays pending (and a
/// loss the line cannot cover goes to a forced sale). Liquidation is the
/// one place that still applies the trader's own queued gain first: the
/// event's cover, insurance and loss ADL take it before any lender, the
/// fund or a winner pays, so a loss is never written off while the same
/// trader's gain is paid later.
///
/// On (the interim setting before liquidation applied the own gain): the
/// loss was netted against the trader's own gain in each of those steps.
/// `LIQUIDATION_STAGES_COMPLETE` may only be true with this off.
///
/// Either way, paying the trader's own head entry from free USDaf during a
/// later fill is ordinary FIFO payment, and a gain clearing its own isolated
/// compartment's debt is that position's own cash (it may not close or
/// release below zero); neither depends on this switch.
pub const NET_LOSS_AGAINST_OWN_GAIN: bool = false;

#[cfg(test)]
mod tests;
