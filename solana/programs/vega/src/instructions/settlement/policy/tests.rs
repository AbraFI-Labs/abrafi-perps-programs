use super::*;
use crate::instructions::liquidation::configure_liquidation_policy::LIQUIDATION_STAGES_COMPLETE;

/// Liquidation applies a trader's own queued gain first (its cover,
/// insurance and loss ADL), so ordinary settlement no longer nets a loss
/// against the trader's own gain.
#[test]
fn netting_against_the_traders_own_gain_is_off() {
    assert!(!NET_LOSS_AGAINST_OWN_GAIN);
}

/// Liquidation may only be enabled in a build with netting off: with it on,
/// a loss could be written off while the trader's own gain is paid later.
#[test]
fn stages_complete_requires_netting_off() {
    assert!(!LIQUIDATION_STAGES_COMPLETE || !NET_LOSS_AGAINST_OWN_GAIN);
}
