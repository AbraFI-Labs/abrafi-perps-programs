use super::*;
use crate::instructions::auction::restore_recovered_collateral::tests::event_at;

#[test]
fn the_hold_is_the_whole_escape_delay_and_zero_never_releases() {
    let last = 1_000;
    assert!(!hold_over(last, 0, last + 10_000_000), "delay 0: never");
    assert!(!hold_over(last, 600, last + 599));
    assert!(hold_over(last, 600, last + 600));
    assert!(hold_over(last, 600, last + 601));
    assert!(
        !hold_over(last, 600, last - 1),
        "a clock behind the last progress"
    );
    assert!(!hold_over(i64::MIN, 600, i64::MAX), "overflow is not over");
}

fn paid_event(from: LiquidationStage) -> LiquidationEvent {
    let mut e = event_at(from);
    e.recovered_value = 900;
    e.backing_records = 2;
    e.totals.backing_released = 5;
    e.totals.insurance_paid = 1_000;
    e.totals.loss_adl_taken = 300;
    e.totals.lender_loss_recorded = 81;
    e.totals.lender_loss_recovered = 1;
    e
}

#[test]
fn a_release_drops_every_backing_and_moves_to_insurance() {
    for from in [
        LiquidationStage::Sale,
        LiquidationStage::Insurance,
        LiquidationStage::LossAdl,
        LiquidationStage::LenderLoss,
    ] {
        let mut e = paid_event(from);
        release_on_event(&mut e, 400, 77).unwrap();
        assert_eq!(e.recovered_value, 0, "the loan part leaves the backing too");
        assert_eq!(e.totals.backing_released, 405);
        assert_eq!(
            (e.backing_records, e.recovery_released),
            (0, RECOVERY_RELEASED_BACKED)
        );
        assert_eq!(
            (e.stage, e.last_progress_ts),
            (LiquidationStage::Insurance, 77)
        );
        // Every insurance payment and ADL cover so far is claimed, those
        // toward the unbacked part of the loss included.
        assert_eq!(
            (
                e.totals.released_insured,
                e.totals.released_adl,
                e.totals.lender_claim_released
            ),
            (1_000, 300, 80)
        );
    }
}

#[test]
fn a_release_with_no_backed_loss_keeps_the_stage_and_claims_what_was_paid() {
    for from in [
        LiquidationStage::Sale,
        LiquidationStage::Insurance,
        LiquidationStage::LossAdl,
        LiquidationStage::LenderLoss,
    ] {
        let mut e = paid_event(from);
        release_on_event(&mut e, 0, 77).unwrap();
        assert_eq!((e.recovered_value, e.backing_records), (0, 0));
        assert_eq!(e.recovery_released, RECOVERY_RELEASED_UNBACKED);
        assert_eq!(e.totals.backing_released, 5);
        assert_eq!(
            (e.totals.released_insured, e.totals.released_adl),
            (1_000, 300)
        );
        assert_eq!((e.stage, e.last_progress_ts), (from, 77));
        assert_eq!(
            e.toward_released_claims(55),
            55,
            "every later payment counts"
        );
    }
}

#[test]
fn the_held_claim_starts_from_the_event_totals() {
    let mut e = paid_event(LiquidationStage::Sale);
    release_on_event(&mut e, 400, 77).unwrap();
    let t = Pubkey::new_unique();
    let p = Pubkey::new_unique();
    let c = held_claim_at_release(&e, t, p, 2, 254, Pubkey::new_unique(), 77);
    assert_eq!(
        (c.version, c.bump, c.trader_account, c.pool, c.event_seq),
        (HELD_CLAIM_VERSION, 254, t, p, e.event_seq)
    );
    assert_eq!(
        (c.kind, c.released_ts, c.records_left, c.records_created),
        (RECOVERY_RELEASED_BACKED, 77, 2, 2)
    );
    assert_eq!(
        (
            c.insurance_owed,
            c.lender_owed,
            c.lender_loss_share,
            c.adl_owed
        ),
        (1_000, 80, 80, 300)
    );
    assert_eq!(
        (
            c.insurance_repaid,
            c.lenders_repaid,
            c.adl_repaid,
            c.trader_paid
        ),
        (0, 0, 0, 0)
    );
}

/// What a liquidation lot of restored units already paid back to the
/// insurance fund is not claimed again: the held claim starts net of it.
#[test]
fn a_release_claims_only_what_no_lot_paid_back() {
    let mut e = paid_event(LiquidationStage::Insurance);
    e.totals.insurance_repaid = 400;
    e.totals.adl_repaid = 300;
    release_on_event(&mut e, 400, 77).unwrap();
    assert_eq!((e.totals.released_insured, e.totals.released_adl), (600, 0));
    let c = held_claim_at_release(
        &e,
        Pubkey::new_unique(),
        Pubkey::new_unique(),
        1,
        254,
        Pubkey::new_unique(),
        77,
    );
    assert_eq!(
        (
            c.insurance_owed,
            c.adl_owed,
            c.insurance_repaid,
            c.adl_repaid
        ),
        (600, 0, 0, 0),
        "the claim is owed only the unpaid part, nothing counted as repaid by it"
    );
}
