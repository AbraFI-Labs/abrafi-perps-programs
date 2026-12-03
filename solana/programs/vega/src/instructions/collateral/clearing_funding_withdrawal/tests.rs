use super::*;
use ::settlement_rate::guard::{Broken, RateState, Reading};

const ANCHOR: u64 = 1_050_000_000;

fn read(state: Option<RateState>, rate: u64) -> RateRead {
    RateRead {
        reading: match state {
            Some(state) => Ok(Reading {
                read: rate,
                anchor: ANCHOR,
                floor: 1_039_500_000,
                rate,
                state,
            }),
            None => Err(Broken::NoSupply),
        },
        anchor: ANCHOR,
        blocks: Default::default(),
    }
}

fn code(e: Error) -> u32 {
    match e {
        Error::AnchorError(a) => a.error_code_number,
        Error::ProgramError(p) => panic!("unexpected program error {p:?}"),
    }
}

/// Valid: the rate values and floors. Alarm and Broken refuse with their
/// exact codes unless the no-rate case holds; then nothing is valued and
/// the floor runs at the Alarm read or the anchor.
#[test]
fn withdrawal_rate_by_reading() {
    let valid = read(Some(RateState::Valid), ANCHOR);
    for no_rate in [false, true] {
        assert_eq!(
            withdrawal_rate(&valid, no_rate).unwrap(),
            WithdrawalRate {
                value: Some(ANCHOR),
                floor: ANCHOR
            }
        );
    }
    let alarm = read(Some(RateState::Alarm), 1_000_000_000);
    assert_eq!(
        code(withdrawal_rate(&alarm, false).unwrap_err()),
        u32::from(crate::errors::SettlementRateError::SettlementRateAlarm)
    );
    assert_eq!(
        withdrawal_rate(&alarm, true).unwrap(),
        WithdrawalRate {
            value: None,
            floor: 1_000_000_000
        }
    );
    let broken = read(None, 0);
    assert_eq!(
        code(withdrawal_rate(&broken, false).unwrap_err()),
        u32::from(crate::errors::SettlementRateError::SettlementRateUnavailable)
    );
    assert_eq!(
        withdrawal_rate(&broken, true).unwrap(),
        WithdrawalRate {
            value: None,
            floor: ANCHOR
        }
    );
}

fn flat() -> (
    FundingPortfolio,
    crate::state::funding::FundingCash,
    crate::state::FundingSettlement,
    FundingCollateral,
) {
    let portfolio = FundingPortfolio::try_deserialize_unchecked(
        &mut vec![0u8; 8 + FundingPortfolio::LEN].as_slice(),
    )
    .unwrap();
    let cash = crate::state::funding::FundingCash {
        shares: 5,
        ..Default::default()
    };
    let settlement = crate::state::FundingSettlement {
        version: 1,
        units: 1,
        epoch: 0,
        pool: Pubkey::default(),
        trader_account: Pubkey::default(),
        recorded_loss: 0,
        slot_count: 0,
        slots: Default::default(),
        overflow: 0,
        overflow_fee: 0,
        bump: 0,
    };
    let list = FundingCollateral {
        version: 1,
        epoch: 0,
        pool: Pubkey::default(),
        trader_account: Pubkey::default(),
        bump: 0,
        has_debt: false,
        balances: vec![],
    };
    (portfolio, cash, settlement, list)
}

/// Each condition of the no-rate case on its own makes the rate needed.
#[test]
fn no_rate_case_needs_every_condition() {
    let (p, c, s, l) = flat();
    assert!(no_rate_needed(&p, &c, &s, &l));
    let mut p2 = flat().0;
    p2.state.position_count = 1;
    assert!(!no_rate_needed(&p2, &c, &s, &l));
    let mut l2 = flat().3;
    l2.has_debt = true;
    assert!(!no_rate_needed(&p, &c, &s, &l2));
    let mut c2 = flat().1;
    c2.usd_cash = -1;
    assert!(!no_rate_needed(&p, &c2, &s, &l));
    for edit in 0..4 {
        let mut s2 = flat().2;
        match edit {
            0 => s2.slot_count = 1,
            1 => s2.overflow = 1,
            2 => s2.overflow_fee = 1,
            _ => s2.recorded_loss = 1,
        }
        assert!(!no_rate_needed(&p, &c, &s2, &l));
    }
    for edit in 0..3 {
        let mut l3 = flat().3;
        let mut b = FundingCollateralBalance {
            mint: Pubkey::new_unique(),
            amount: 10,
            ..Default::default()
        };
        match edit {
            0 => b.locked_in_lot = 1,
            1 => b.proceeds_locked = 1,
            _ => b.fee_locked = 1,
        }
        l3.balances.push(b);
        assert!(!no_rate_needed(&p, &c, &s, &l3));
    }
}
