//! The leader's slice sequence.
use super::*;
use crate::instructions::debt::debt_margin::LineMargin;
use crate::math::share_ledger::{split_par, PAR};

fn code<T: std::fmt::Debug>(r: Result<T>) -> u32 {
    match r.expect_err("must refuse") {
        anchor_lang::error::Error::AnchorError(e) => e.error_code_number,
        other => panic!("unexpected error: {other:?}"),
    }
}

fn leader_record() -> CopyLeader {
    CopyLeader {
        version: 0,
        vega_state: Pubkey::default(),
        leader_trader_account: Pubkey::default(),
        last_sequence: 0,
        bump: 0,
        reserved: [0; crate::state::copy::COPY_LEADER_RESERVED],
    }
}

#[test]
fn the_leader_sequence_starts_at_one_and_only_grows() {
    let (root, leader) = (Pubkey::new_unique(), Pubkey::new_unique());
    let mut c = leader_record();
    assert_eq!(next_sequence(&mut c, root, leader, 254).unwrap(), 1);
    assert_eq!(
        (c.version, c.vega_state, c.leader_trader_account, c.bump),
        (COPY_LEADER_VERSION, root, leader, 254)
    );
    assert_eq!(next_sequence(&mut c, root, leader, 254).unwrap(), 2);
    let before = c.last_sequence;
    for (r, l, b) in [
        (Pubkey::new_unique(), leader, 254),
        (root, Pubkey::new_unique(), 254),
        (root, leader, 253),
    ] {
        let mut x = CopyLeader { ..c };
        assert_eq!(
            code(next_sequence(&mut x, r, l, b)),
            u32::from(CopyError::RecordBinding)
        );
        assert_eq!(x.last_sequence, before, "a refused record does not advance");
    }
    c.last_sequence = u64::MAX;
    assert_eq!(
        code(next_sequence(&mut c, root, leader, 254)),
        u32::from(VegaError::MathOverflow)
    );
}

// ── Leader equity by side ──

use crate::math::collateral::CollateralValue;

/// A flat version-2 portfolio, as funded accounts hold one.
fn flat_portfolio() -> FundingPortfolio {
    let data = vec![0u8; crate::state::funding::FundingPortfolio::LEN];
    let mut slice = &data[8..];
    let mut p: FundingPortfolio = AnchorDeserialize::deserialize(&mut slice).unwrap();
    p.version = 2;
    p.state.version = 1;
    p.state.margin_version = 1;
    p.state.isolated_version = 1;
    p.state.history_version = crate::clearing_lifecycle::HISTORY_VERSION;
    p
}

/// A cash account holding `cash` at par: the positive part as shares, the
/// negative part as a USD loss.
fn cash_of(cash: i128) -> FundingCash {
    let b = split_par(cash);
    bucket_cash(b.shares, b.usd)
}

fn bucket_cash(shares: i128, usd: i128) -> FundingCash {
    FundingCash {
        version: crate::state::funding::FUNDING_CASH_VERSION,
        units: 1,
        epoch: 7,
        pool: Pubkey::default(),
        trader_account: Pubkey::default(),
        usd_cash: usd,
        shares,
        carry: 0,
        bump: 0,
        ..Default::default()
    }
}

/// The maker (0) and the taker (1) of one fill hold different collateral and
/// debt: `side` picks the leader's own, never the counterparty's.
#[test]
fn leader_equity_reads_the_leaders_own_collateral_and_debt() {
    let p = flat_portfolio();
    let cash = cash_of(1_000);
    let margin = FillCollateral {
        mints: vec![],
        balances: Default::default(),
        // The maker holds collateral worth 500 at a full share; the taker
        // holds 200 at a 10% share of its base.
        values: [
            vec![CollateralValue {
                value: 500,
                share_bps: 10_000,
            }],
            vec![CollateralValue {
                value: 200,
                share_bps: 1_000,
            }],
        ],
        line_read: [false, true],
        recognition: 0,
        line: [
            LineMargin::none(0),
            LineMargin {
                debt: 300,
                principal: 0,
                reserved: 0,
                recognition: 0,
            },
        ],
    };
    // Maker: 1,000 cash + 500 credit, no debt.
    assert_eq!(
        leader_equity(&p, &cash, PAR, &margin, 0, &[], &[]).unwrap(),
        1_500
    );
    // Taker: 1,000 cash + min(200, 10% of (200 + own cash 700)) = 90
    // credit − 300 debt.
    assert_eq!(
        leader_equity(&p, &cash, PAR, &margin, 1, &[], &[]).unwrap(),
        790
    );
    // No third side.
    assert_eq!(
        code(leader_equity(&p, &cash, PAR, &margin, 2, &[], &[])),
        u32::from(ClearingError::Dependencies)
    );
}

#[test]
fn leader_equity_counts_only_the_collateral_its_line_recognizes() {
    let p = flat_portfolio();
    let cash = cash_of(1_000);
    let unit = crate::clearing::BASE_SCALE as u128;
    let mut margin = FillCollateral {
        mints: vec![],
        balances: Default::default(),
        values: [
            vec![CollateralValue {
                value: 500 * unit,
                share_bps: 10_000,
            }],
            vec![],
        ],
        line_read: [true, false],
        recognition: 1,
        line: [
            LineMargin {
                debt: 100 * unit,
                principal: 100,
                reserved: 150,
                recognition: 1,
            },
            LineMargin::none(1),
        ],
    };
    // 1,000 cash + min(500, 100 + 150) − 100 owed.
    let expected = 1_000 + (250 - 100) * unit as i128;
    assert_eq!(
        leader_equity(&p, &cash, PAR, &margin, 0, &[], &[]).unwrap(),
        expected
    );
    // The same line with recognition off counts all 500.
    margin.line[0].recognition = 0;
    let expected = 1_000 + (500 - 100) * unit as i128;
    assert_eq!(
        leader_equity(&p, &cash, PAR, &margin, 0, &[], &[]).unwrap(),
        expected
    );
}

// ── Leader equity at the settlement rate ──

fn no_margin() -> FillCollateral {
    FillCollateral {
        mints: vec![],
        balances: Default::default(),
        values: [vec![], vec![]],
        line_read: [false, false],
        recognition: 0,
        line: [LineMargin::none(0), LineMargin::none(0)],
    }
}

const UNIT: i128 = crate::clearing::BASE_SCALE;
/// One dollar (or one share) in cash units.
const DOLLAR: i128 = 1_000_000 * UNIT;

/// A leader holding only shares: its equity is their value at the rate,
/// rounded down (design §10 examples 1 and 11), up when the rate rises and
/// down when it falls; at par the share count.
#[test]
fn leader_equity_values_shares_at_the_rate() {
    let p = flat_portfolio();
    let m = no_margin();
    let cash = bucket_cash(1_000 * DOLLAR, 0);
    let eq = |rate: u64| leader_equity(&p, &cash, rate, &m, 0, &[], &[]).unwrap();
    assert_eq!(eq(PAR), 1_000 * DOLLAR);
    assert_eq!(eq(1_050_000_000), 1_050 * DOLLAR);
    assert_eq!(eq(950_000_000), 950 * DOLLAR);
    // The live mainnet rate: $1,047.413367.
    assert_eq!(eq(1_047_413_367), 1_047_413_367 * UNIT);
    // One share unit is worth 1.05 units at 1.05 (rounded down to 1) and
    // 0.95 at 0.95 (rounded down to 0): never overstated.
    let dust = bucket_cash(1, 0);
    assert_eq!(
        leader_equity(&p, &dust, 1_050_000_000, &m, 0, &[], &[]).unwrap(),
        1
    );
    assert_eq!(
        leader_equity(&p, &dust, 950_000_000, &m, 0, &[], &[]).unwrap(),
        0
    );
}

/// Shares beside an uncovered USD loss (a deposit made while the rate was
/// Broken): equity is the loss plus the shares' value; an impossible
/// bucket (a positive USD part or negative shares) is refused.
#[test]
fn leader_equity_of_a_mixed_and_a_corrupted_bucket() {
    let p = flat_portfolio();
    let m = no_margin();
    let mixed = bucket_cash(100 * DOLLAR, -105 * DOLLAR);
    assert_eq!(
        leader_equity(&p, &mixed, 1_050_000_000, &m, 0, &[], &[]).unwrap(),
        0
    );
    assert_eq!(
        leader_equity(&p, &mixed, 1_060_000_000, &m, 0, &[], &[]).unwrap(),
        DOLLAR
    );
    for bad in [bucket_cash(0, DOLLAR), bucket_cash(-1, 0)] {
        assert_eq!(
            code(leader_equity(&p, &bad, PAR, &m, 0, &[], &[])),
            u32::from(crate::errors::SettlementRateError::UnsplitBalance)
        );
    }
    // A zero rate cannot value shares.
    assert_eq!(
        code(leader_equity(
            &p,
            &bucket_cash(DOLLAR, 0),
            0,
            &m,
            0,
            &[],
            &[]
        )),
        u32::from(crate::errors::SettlementRateError::ShareConversion)
    );
}
