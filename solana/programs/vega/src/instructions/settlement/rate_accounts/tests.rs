use super::*;
use crate::errors::SettlementRateError;

fn read(rate: u64, state: RateState) -> RateRead {
    RateRead {
        reading: Ok(Reading {
            read: rate,
            anchor: 1_050_000_000,
            floor: 1_039_500_000,
            rate,
            state,
        }),
        anchor: 1_050_000_000,
        blocks: Default::default(),
    }
}

#[test]
fn protective_rate_runs_in_alarm() {
    assert_eq!(
        read(1_050_000_000, RateState::Valid).protective().unwrap(),
        1_050_000_000
    );
    // Alarm: the lower read, where `valid()` refuses.
    let alarm = read(950_000_000, RateState::Alarm);
    assert_eq!(alarm.protective().unwrap(), 950_000_000);
    assert_eq!(
        alarm.valid().unwrap_err(),
        error!(SettlementRateError::SettlementRateAlarm)
    );
    let broken = RateRead {
        reading: Err(Broken::NoSupply),
        anchor: 1_050_000_000,
        blocks: Default::default(),
    };
    assert_eq!(
        broken.protective().unwrap_err(),
        error!(SettlementRateError::SettlementRateUnavailable)
    );
}

#[test]
fn the_escape_reads_a_loss_without_shares_while_broken() {
    assert_eq!(
        read(950_000_000, RateState::Alarm).loss_read_rate().unwrap(),
        Some(950_000_000)
    );
    let broken = RateRead {
        reading: Err(Broken::NoBalance),
        anchor: 1_050_000_000,
        blocks: Default::default(),
    };
    assert_eq!(broken.loss_read_rate().unwrap(), None, "shares valued at 0");
    let unbound = RateRead {
        reading: Err(Broken::NoSupply),
        anchor: 0,
        blocks: Default::default(),
    };
    assert_eq!(
        unbound.loss_read_rate().unwrap_err(),
        error!(SettlementRateError::SettlementRateUnavailable)
    );
}

/// `check_unread` on a rate account at `key`, owned by `owner`, holding
/// `data`; the staking accounts are never read.
fn unread(root: &Pubkey, key: Pubkey, owner: Pubkey, data: &mut [u8]) -> Result<Option<RateBlocks>> {
    let (mut l0, mut l1, mut l2) = (1u64, 1u64, 1u64);
    let (k1, k2) = (Pubkey::new_unique(), Pubkey::new_unique());
    let (mut d1, mut d2) = ([0u8; 0], [0u8; 0]);
    let rate = AccountInfo::new(&key, false, false, &mut l0, data, &owner, false, 0);
    let vault = AccountInfo::new(&k1, false, false, &mut l1, &mut d1, &owner, false, 0);
    let mint = AccountInfo::new(&k2, false, false, &mut l2, &mut d2, &owner, false, 0);
    let group = SettlementRateAccounts {
        settlement_rate: UncheckedAccount::try_from(&rate),
        staking_vault: UncheckedAccount::try_from(&vault),
        susdaf_mint: UncheckedAccount::try_from(&mint),
    };
    group.check_unread(root)
}

/// The unread check: the root's canonical address not created yet is
/// `None`; another empty address, the canonical address holding data it
/// does not own, and a Vega account there that is not a rate account are
/// `RateSourceInvalid`.
#[test]
fn check_unread_accepts_only_the_canonical_rate_account() {
    let invalid = u32::from(crate::errors::CollateralError::RateSourceInvalid);
    let code = |r: Result<Option<RateBlocks>>| match r {
        Err(Error::AnchorError(e)) => e.error_code_number,
        other => panic!("{other:?}"),
    };
    let root = Pubkey::new_unique();
    let (canonical, _) = Pubkey::find_program_address(
        &[crate::constants::SETTLEMENT_RATE_SEED, root.as_ref()],
        &crate::ID,
    );
    let system = anchor_lang::system_program::ID;
    assert_eq!(unread(&root, canonical, system, &mut []).unwrap(), None);
    assert_eq!(code(unread(&root, Pubkey::new_unique(), system, &mut [])), invalid);
    assert_eq!(code(unread(&root, canonical, system, &mut [1])), invalid);
    let mut junk = vec![0u8; SettlementRate::LEN];
    assert_eq!(code(unread(&root, canonical, crate::ID, &mut junk)), invalid);
}
