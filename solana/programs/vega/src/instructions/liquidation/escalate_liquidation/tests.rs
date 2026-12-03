use super::*;

#[test]
fn escape_is_due_only_after_the_whole_delay() {
    let delay = 604_800u32;
    let last = 1_000_000i64;
    let code = |r: Result<i64>| match r {
        Err(Error::AnchorError(e)) => e.error_code_number,
        other => panic!("{other:?}"),
    };
    let not_due = u32::from(LiquidationError::EscapeNotDue);
    // Disabled.
    assert_eq!(
        code(escape_due(last, 0, last + 10 * i64::from(delay))),
        not_due
    );
    // Within the delay, and one second short of it.
    assert_eq!(code(escape_due(last, delay, last)), not_due);
    assert_eq!(
        code(escape_due(last, delay, last + i64::from(delay) - 1)),
        not_due
    );
    // Exactly the delay, and after it.
    assert_eq!(
        escape_due(last, delay, last + i64::from(delay)).unwrap(),
        i64::from(delay)
    );
    assert_eq!(
        escape_due(last, delay, last + i64::from(delay) + 1).unwrap(),
        i64::from(delay) + 1
    );
    // A clock behind the last progress is never due.
    assert_eq!(code(escape_due(last, delay, last - 1)), not_due);
}

#[test]
fn only_price_reasons_count_as_unusable() {
    assert!(price_unusable(&LiquidationError::PriceInvalid.into()));
    assert!(price_unusable(&LiquidationError::SafetyDivergence.into()));
    assert!(price_unusable(&VegaError::MarketNotActive.into()));
    // A substituted account keeps its own error.
    assert!(!price_unusable(&ClearingError::Binding.into()));
    assert!(!price_unusable(
        &LiquidationError::RoundAccountMismatch.into()
    ));
}

#[test]
fn action_tags_are_the_borsh_tags() {
    for (a, tag) in [
        (EscalateAction::CloseStranded, 0u8),
        (
            EscalateAction::ReleaseMarket {
                market: Pubkey::new_unique(),
            },
            1,
        ),
    ] {
        assert_eq!(a.tag(), tag);
        assert_eq!(a.try_to_vec().unwrap()[0], tag);
    }
}

/// The escape keeps every per-fill fee the event accrued and did not
/// collect: it joins the junior fee the account already owed.
#[test]
fn escape_carries_the_uncollected_fill_fee_into_the_fee_owed() {
    use crate::state::liquidation_event::EventTotals;
    let totals = |accrued| EventTotals {
        fees_accrued: accrued,
        ..EventTotals::default()
    };
    assert_eq!(fee_due_after_event(0, &totals(540)).unwrap(), 540);
    assert_eq!(fee_due_after_event(100, &totals(540)).unwrap(), 640);
    assert_eq!(fee_due_after_event(7, &totals(0)).unwrap(), 7);
    assert_eq!(fee_due_after_event(u64::MAX, &totals(0)).unwrap(), u64::MAX);
    // A sum past u64: refused, never wrapped.
    assert!(fee_due_after_event(u64::MAX, &totals(1)).is_err());
}

/// `CloseStranded` waits under the finish's own condition: at Sale, with
/// restored collateral still owing the fund, loss ADL or the lenders, and
/// units left to pay them. Insurance paid 600 and loss ADL 100, the units
/// came back by a restore and the event is at Sale again: the escape waits.
#[test]
#[cfg(feature = "borrow-auction")]
fn the_escape_waits_for_restored_claims_as_the_finish_does() {
    use crate::instructions::auction::restore_recovered_collateral::tests::event_at;
    use crate::state::LiquidationStage;
    let mint = Pubkey::new_from_array([3; 32]);
    let holding = |amount| FundingCollateral {
        version: crate::state::FUNDING_COLLATERAL_VERSION,
        epoch: 1,
        pool: Pubkey::default(),
        trader_account: Pubkey::default(),
        bump: 0,
        has_debt: false,
        balances: vec![crate::state::FundingCollateralBalance {
            mint,
            amount,
            ..Default::default()
        }],
    };
    let mut e = event_at(LiquidationStage::Sale);
    assert!(
        !stranded_close_waits_for_restored_claims(&e, &holding(5)).unwrap(),
        "nothing paid"
    );
    e.totals.insurance_paid = 600;
    e.totals.loss_adl_taken = 100;
    assert!(stranded_close_waits_for_restored_claims(&e, &holding(5)).unwrap());
    assert!(
        !stranded_close_waits_for_restored_claims(&e, &holding(0)).unwrap(),
        "no units left to pay them"
    );
    // A written-off loan alone holds it too (the recorded figure: the
    // escape reads no line).
    let mut lenders = event_at(LiquidationStage::Sale);
    lenders.totals.lender_loss_recorded = 70;
    assert!(stranded_close_waits_for_restored_claims(&lenders, &holding(5)).unwrap());
    // Paid back in full: free to escape.
    e.totals.insurance_repaid = 600;
    e.totals.adl_repaid = 100;
    assert!(!stranded_close_waits_for_restored_claims(&e, &holding(5)).unwrap());
    // Only at Sale, as the finish.
    let mut ins = event_at(LiquidationStage::Insurance);
    ins.totals.insurance_paid = 600;
    assert!(!stranded_close_waits_for_restored_claims(&ins, &holding(5)).unwrap());
}
