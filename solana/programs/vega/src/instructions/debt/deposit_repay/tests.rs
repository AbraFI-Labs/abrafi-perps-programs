use super::*;

const S: i128 = BASE_SCALE;

#[test]
fn repayable_atoms_takes_only_positive_whole_cash_and_the_deposit() {
    // Cash was a 3-atom loss; a 10-atom deposit leaves 7.
    assert_eq!(repayable_atoms(10, 7 * S, 0).unwrap(), 7);
    // Cash was positive: the whole deposit can repay.
    assert_eq!(repayable_atoms(10, 25 * S, 0).unwrap(), 10);
    // Still a loss after the deposit: nothing.
    assert_eq!(repayable_atoms(10, -S, 0).unwrap(), 0);
    assert_eq!(repayable_atoms(10, 0, 0).unwrap(), 0);
    // Part atoms are kept as free cash.
    assert_eq!(repayable_atoms(10, 7 * S + S / 2, 0).unwrap(), 7);
    // A negative carry holds back one cash unit, so exactly 7 atoms of
    // cash with a negative carry can repay only 6.
    assert_eq!(repayable_atoms(10, 7 * S, -1).unwrap(), 6);
    assert_eq!(repayable_atoms(10, 7 * S + 1, -1).unwrap(), 7);
}

fn error_code(r: Result<()>) -> u32 {
    match r.expect_err("must refuse") {
        anchor_lang::error::Error::AnchorError(e) => e.error_code_number,
        other => panic!("unexpected error: {other:?}"),
    }
}

#[test]
fn repay_effects_must_match_exactly_what_was_asked() {
    let mismatch = u32::from(SettlementError::RepayMismatch);
    assert_eq!(mismatch, 9119);
    // The vault: exactly `pay` left and no allowance remains.
    require_vault_repaid(100, 70, false, 30).unwrap();
    for (after, delegate) in [(71, false), (69, false), (70, true), (100, false)] {
        assert_eq!(
            error_code(require_vault_repaid(100, after, delegate, 30)),
            mismatch,
            "{after} {delegate}"
        );
    }
    assert_eq!(
        error_code(require_vault_repaid(10, 0, false, 11)),
        u32::from(VegaError::MathOverflow)
    );
    // The record: exactly `pay` less, a full repayment included.
    require_debt_repaid(50, 20, 30).unwrap();
    require_debt_repaid(30, 0, 30).unwrap();
    for after in [21, 19, 50] {
        assert_eq!(
            error_code(require_debt_repaid(50, after, 30)),
            mismatch,
            "{after}"
        );
    }
    assert_eq!(
        error_code(require_debt_repaid(20, 0, 30)),
        mismatch,
        "pay above the debt"
    );
    // The split: fee, interest and principal add up to exactly `pay`.
    require_repay_split(5, 10, 15, 30).unwrap();
    require_repay_split(0, 10, 20, 30).unwrap();
    require_repay_split(30, 0, 0, 30).unwrap();
    for (fee, interest, principal) in [
        (0, 10, 19),
        (1, 10, 20),
        (0, 0, 0),
        (u64::MAX, 1, 0),
        (1, u64::MAX, 0),
    ] {
        assert_eq!(
            error_code(require_repay_split(fee, interest, principal, 30)),
            mismatch,
            "{fee} {interest} {principal}"
        );
    }
}

/// The deposit's waterfall, Vega's part (`repay_amount`) followed by
/// vega-liquidity's split (`split_line_repayment`): a new loss first, then
/// the reservation fee, interest and principal, then free cash. Each stage
/// is paid only once the one before it is clear.
#[test]
fn the_waterfall_pays_each_stage_only_after_the_one_before() {
    const LOSS: i128 = 500;
    const FEE: u64 = 30;
    const INTEREST: u64 = 100;
    const PRINCIPAL: u64 = 4_000;
    let owed = FEE + INTEREST + PRINCIPAL;
    // (deposit, loss covered, fee, interest, principal, free), atoms.
    let stage = |deposit: u64| {
        let cash_after = (i128::from(deposit) - LOSS) * S;
        let pay = repay_amount(deposit, cash_after, 0, owed).unwrap();
        let (fee, interest, principal) =
            vega_liquidity::math::split_line_repayment(pay, FEE, INTEREST, PRINCIPAL).unwrap();
        let covered = u64::try_from(LOSS).unwrap().min(deposit);
        let free = deposit - covered - pay;
        (covered, fee, interest, principal, free)
    };
    // Loss only: part of it, then exactly all of it.
    assert_eq!(stage(300), (300, 0, 0, 0, 0));
    assert_eq!(stage(500), (500, 0, 0, 0, 0));
    // Loss and part of the fee.
    assert_eq!(stage(520), (500, 20, 0, 0, 0));
    // Fee and part of the interest.
    assert_eq!(stage(570), (500, 30, 40, 0, 0));
    // Interest and part of the principal.
    assert_eq!(stage(1_630), (500, 30, 100, 1_000, 0));
    // One atom short of clearing the fee, the interest, the principal.
    assert_eq!(stage(529), (500, 29, 0, 0, 0));
    assert_eq!(stage(629), (500, 30, 99, 0, 0));
    assert_eq!(stage(4_629), (500, 30, 100, 3_999, 0));
    // Everything paid, the rest free.
    assert_eq!(stage(4_630), (500, 30, 100, 4_000, 0));
    assert_eq!(stage(5_000), (500, 30, 100, 4_000, 370));
    // Nothing owed: everything after the loss is free.
    assert_eq!(repay_amount(800, 300 * S, 0, 0).unwrap(), 0);
    // A sub-atom loss left by a negative carry keeps one atom back.
    assert_eq!(repay_amount(10, 10 * S, -1, owed).unwrap(), 9);
}
