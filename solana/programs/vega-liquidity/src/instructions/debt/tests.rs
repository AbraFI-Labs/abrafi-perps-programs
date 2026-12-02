//! Borsh tags of the instruction enums Vega and off-chain clients encode.
//! They are append-only: a new variant goes last, an old one keeps its tag.
use super::*;
use anchor_lang::AnchorSerialize;

fn tag<T: AnchorSerialize>(v: T) -> Vec<u8> {
    v.try_to_vec().unwrap()
}

#[test]
fn reserve_reason_tags_are_pinned() {
    assert_eq!(tag(ReserveReason::PreTrade), vec![0]);
    assert_eq!(tag(ReserveReason::SettlementReassessment), vec![1]);
}

#[test]
fn draw_reason_tags_are_pinned() {
    assert_eq!(tag(DrawReason::SettlementLoss), vec![0]);
    assert_eq!(tag(DrawReason::LiquidationLoss), vec![1]);
}

#[test]
fn repay_source_tags_are_pinned() {
    assert_eq!(tag(RepaySource::TraderUsdaf), vec![0]);
    assert_eq!(tag(RepaySource::SettlementGain), vec![1]);
    assert_eq!(tag(RepaySource::Liquidation), vec![2]);
}
