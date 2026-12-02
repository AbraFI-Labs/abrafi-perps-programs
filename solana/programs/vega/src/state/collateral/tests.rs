use super::*;
use anchor_lang::{AccountDeserialize, AccountSerialize, Discriminator};

fn key(b: u8) -> Pubkey {
    Pubkey::new_from_array([b; 32])
}

fn entry() -> CollateralAsset {
    CollateralAsset {
        version: COLLATERAL_ASSET_VERSION,
        vega_state: key(1),
        mint: key(2),
        token_program: key(3),
        decimals: 9,
        status: CollateralStatus::Active,
        haircut_bps: 2000,
        max_account_share_bps: MAX_BPS,
        oracle: key(4),
        oracle_owner: crate::ID,
        max_staleness_secs: 60,
        max_conf_bps: 200,
        deposit_cap: u64::MAX,
        max_per_account: u64::MAX,
        vault: key(5),
        total_deposited: 0,
        freeze_authority: Some(key(6)),
        bump: 255,
        liquidation_threshold_bps: 0,
        price_source: 0,
        rate_anchor: 0,
        rate_anchor_ts: 0,
        max_rate_growth_bps_per_year: 0,
        max_rate_step_bps: 0,
        min_refresh_secs: 0,
        max_rate_drop_bps: 0,
        reserved: [0; 35],
    }
}

fn mint(decimals: u8, initialised: bool, freeze: Option<Pubkey>) -> Vec<u8> {
    let mut d = vec![0u8; 82];
    d[44] = decimals;
    d[45] = u8::from(initialised);
    if let Some(k) = freeze {
        d[46..50].copy_from_slice(&1u32.to_le_bytes());
        d[50..82].copy_from_slice(k.as_ref());
    }
    d
}

#[test]
fn collateral_asset_len_is_pinned_and_fits_the_largest_value() {
    assert_eq!(CollateralAsset::LEN, 335);
    let mut bytes = Vec::new();
    entry().try_serialize(&mut bytes).unwrap();
    assert_eq!(bytes.len(), CollateralAsset::LEN);
    let mut none = entry();
    none.freeze_authority = None;
    let mut short = Vec::new();
    none.try_serialize(&mut short).unwrap();
    assert_eq!(short.len(), CollateralAsset::LEN - 32);
    // Padded to LEN, as the account is allocated, it still reads back.
    short.resize(CollateralAsset::LEN, 0);
    let back = CollateralAsset::try_deserialize(&mut short.as_slice()).unwrap();
    assert_eq!(back.freeze_authority, None);
    assert_eq!(&bytes[..8], CollateralAsset::DISCRIMINATOR);
}

/// The loan-health and price-source fields replaced the first 29 reserved
/// bytes, in this order, so `LEN` is unchanged; a new entry has them all 0
/// (threshold unset, oracle-priced, no rate guard).
#[test]
fn collateral_asset_loan_fields_are_pinned() {
    let mut e = entry();
    e.liquidation_threshold_bps = 0x0102;
    e.price_source = PRICE_SOURCE_VAULT_RATE;
    e.rate_anchor = 0x0304_0506_0708_090a;
    e.rate_anchor_ts = 0x0b0c_0d0e_0f10_1112;
    e.max_rate_growth_bps_per_year = 0x1314;
    e.max_rate_step_bps = 0x1516;
    e.min_refresh_secs = 0x1718_191a;
    e.max_rate_drop_bps = 0x1b1c;
    let mut bytes = Vec::new();
    e.try_serialize(&mut bytes).unwrap();
    assert_eq!(bytes.len(), CollateralAsset::LEN);
    // With a freeze authority, `bump` is the byte before the new fields.
    let at = CollateralAsset::LEN - 64;
    assert_eq!(bytes[at - 1], 255);
    assert_eq!(&bytes[at..at + 2], &0x0102u16.to_le_bytes());
    assert_eq!(bytes[at + 2], PRICE_SOURCE_VAULT_RATE);
    assert_eq!(
        &bytes[at + 3..at + 11],
        &0x0304_0506_0708_090au64.to_le_bytes()
    );
    assert_eq!(
        &bytes[at + 11..at + 19],
        &0x0b0c_0d0e_0f10_1112i64.to_le_bytes()
    );
    assert_eq!(&bytes[at + 19..at + 21], &0x1314u16.to_le_bytes());
    assert_eq!(&bytes[at + 21..at + 23], &0x1516u16.to_le_bytes());
    assert_eq!(&bytes[at + 23..at + 27], &0x1718_191au32.to_le_bytes());
    assert_eq!(&bytes[at + 27..at + 29], &0x1b1cu16.to_le_bytes());
    assert_eq!(&bytes[at + 29..], &[0; 35]);
    let back = CollateralAsset::try_deserialize(&mut bytes.as_slice()).unwrap();
    assert_eq!(
        (
            back.liquidation_threshold_bps,
            back.price_source,
            back.rate_anchor,
            back.rate_anchor_ts,
            back.max_rate_growth_bps_per_year,
            back.max_rate_step_bps,
            back.min_refresh_secs,
            back.max_rate_drop_bps,
        ),
        (
            0x0102,
            1,
            0x0304_0506_0708_090a,
            0x0b0c_0d0e_0f10_1112,
            0x1314,
            0x1516,
            0x1718_191a,
            0x1b1c
        )
    );
    // Without a freeze authority the option is one byte, so every new field
    // sits 32 bytes earlier and the account's last 32 bytes stay zero.
    e.freeze_authority = None;
    let mut short = Vec::new();
    e.try_serialize(&mut short).unwrap();
    assert_eq!(short.len(), CollateralAsset::LEN - 32);
    let at_none = at - 32;
    assert_eq!(short[at_none - 1], 255, "bump");
    assert_eq!(&short[at_none..at_none + 29], &bytes[at..at + 29]);
    short.resize(CollateralAsset::LEN, 0);
    let back = CollateralAsset::try_deserialize(&mut short.as_slice()).unwrap();
    assert_eq!(
        (
            back.freeze_authority,
            back.liquidation_threshold_bps,
            back.max_rate_drop_bps
        ),
        (None, 0x0102, 0x1b1c)
    );
    // A new entry: every new field zero.
    let mut fresh = Vec::new();
    entry().try_serialize(&mut fresh).unwrap();
    assert_eq!(&fresh[at..], &[0; 64]);
    assert_eq!(PRICE_SOURCE_ORACLE, 0);
}

#[test]
fn funding_collateral_space_grows_by_one_balance() {
    assert_eq!(FundingCollateral::EMPTY_LEN, 87);
    assert_eq!(FundingCollateral::BALANCE_LEN, 64);
    assert_eq!(FundingCollateral::space(0).unwrap(), 87);
    assert_eq!(FundingCollateral::space(1).unwrap(), 87 + 64);
    assert_eq!(FundingCollateral::space(6).unwrap(), 87 + 6 * 64);
    assert!(FundingCollateral::space(usize::MAX).is_err());
    for n in [0usize, 1, 6] {
        let c = FundingCollateral {
            version: FUNDING_COLLATERAL_VERSION,
            epoch: 7,
            pool: key(1),
            trader_account: key(2),
            bump: 254,
            has_debt: false,
            balances: (0..n)
                .map(|i| FundingCollateralBalance {
                    mint: key(i as u8 + 10),
                    amount: 1,
                    locked_in_lot: 1,
                    proceeds_locked: u64::MAX,
                    fee_locked: 0,
                })
                .collect(),
        };
        let mut bytes = Vec::new();
        c.try_serialize(&mut bytes).unwrap();
        assert_eq!(bytes.len(), FundingCollateral::space(n).unwrap());
    }
}

#[test]
fn status_moves_follow_the_lifecycle() {
    use CollateralStatus::*;
    let all = [Active, WithdrawOnly, Disabled];
    let allowed = [
        (Active, WithdrawOnly),
        (WithdrawOnly, Active),
        (Active, Disabled),
        (WithdrawOnly, Disabled),
        (Disabled, WithdrawOnly),
    ];
    for from in all {
        for to in all {
            assert_eq!(
                from.can_become(to),
                allowed.contains(&(from, to)),
                "{from:?} -> {to:?}"
            );
        }
    }
}

#[test]
fn params_bounds() {
    check_params(&entry(), false).unwrap();
    let mut e = entry();
    e.haircut_bps = MAX_BPS;
    check_params(&e, false).unwrap();
    let bad: [fn(&mut CollateralAsset); 7] = [
        |e| e.haircut_bps = MAX_BPS + 1,
        |e| e.max_account_share_bps = 0,
        |e| e.max_account_share_bps = MAX_BPS + 1,
        |e| e.deposit_cap = 0,
        |e| e.max_per_account = 0,
        |e| e.max_staleness_secs = 0,
        |e| e.max_conf_bps = 0,
    ];
    for f in bad {
        let mut e = entry();
        f(&mut e);
        assert_eq!(
            check_params(&e, false).unwrap_err(),
            CollateralError::InvalidCollateralParams.into()
        );
    }
    let mut s = entry();
    s.haircut_bps = 0;
    s.oracle = Pubkey::default();
    s.oracle_owner = Pubkey::default();
    s.max_staleness_secs = 0;
    s.max_conf_bps = 0;
    check_params(&s, true).unwrap();
    let bad: [fn(&mut CollateralAsset); 5] = [
        |e| e.haircut_bps = 1,
        |e| e.oracle = Pubkey::new_from_array([1; 32]),
        |e| e.oracle_owner = crate::ID,
        |e| e.max_staleness_secs = 1,
        |e| e.max_conf_bps = 1,
    ];
    for f in bad {
        let mut e = s.clone();
        f(&mut e);
        assert_eq!(
            check_params(&e, true).unwrap_err(),
            CollateralError::InvalidCollateralParams.into()
        );
    }
}

/// A stored threshold must stay strictly above the borrow share
/// `10,000 − haircut` and at most 10,000; the settlement entry takes none.
/// A haircut change that breaks it is refused (`ThresholdInvalid`).
#[test]
fn params_keep_a_stored_threshold_valid() {
    let invalid = || -> Error { CollateralError::ThresholdInvalid.into() };
    // Haircut 20 %: the borrow share is 8,000.
    let mut e = entry();
    for (lt, ok) in [
        (0, true),
        (8_000, false),
        (8_001, true),
        (9_000, true),
        (10_000, true),
        (10_001, false),
    ] {
        e.liquidation_threshold_bps = lt;
        assert_eq!(check_params(&e, false).is_ok(), ok, "lt {lt}");
        if !ok {
            assert_eq!(check_params(&e, false).unwrap_err(), invalid(), "lt {lt}");
        }
    }
    // lt 9,000 set, then the haircut lowered from 20 % to 5 % (share 9,500):
    // the stored threshold is no longer above the share.
    e.liquidation_threshold_bps = 9_000;
    e.haircut_bps = 500;
    assert_eq!(check_params(&e, false).unwrap_err(), invalid());
    // To 10 % (share 9,000): at the share, still refused; to 11 %, accepted.
    e.haircut_bps = 1_000;
    assert_eq!(check_params(&e, false).unwrap_err(), invalid());
    e.haircut_bps = 1_100;
    check_params(&e, false).unwrap();
    // A 10,000 haircut keeps any threshold valid (the entry counts nothing).
    e.haircut_bps = MAX_BPS;
    check_params(&e, false).unwrap();
    // The settlement entry refuses any threshold.
    let mut s = entry();
    s.haircut_bps = 0;
    s.oracle = Pubkey::default();
    s.oracle_owner = Pubkey::default();
    s.max_staleness_secs = 0;
    s.max_conf_bps = 0;
    s.liquidation_threshold_bps = MAX_BPS;
    assert_eq!(check_params(&s, true).unwrap_err(), invalid());
}

/// Which entries the loan-health counter counts: a non-settlement entry,
/// Active or WithdrawOnly, haircut below 10,000, threshold unset.
#[test]
fn lacks_threshold_follows_status_haircut_and_threshold() {
    let usdaf = key(9);
    let mut e = entry();
    assert!(e.counts_for_loan(usdaf) && e.lacks_threshold(usdaf));
    e.status = CollateralStatus::WithdrawOnly;
    assert!(e.lacks_threshold(usdaf));
    e.status = CollateralStatus::Disabled;
    assert!(!e.counts_for_loan(usdaf) && !e.lacks_threshold(usdaf));
    e.status = CollateralStatus::Active;
    e.haircut_bps = MAX_BPS;
    assert!(!e.lacks_threshold(usdaf));
    e.haircut_bps = 2_000;
    e.liquidation_threshold_bps = 9_000;
    assert!(e.counts_for_loan(usdaf) && !e.lacks_threshold(usdaf));
    // The settlement entry never counts.
    let s = entry();
    assert!(!s.counts_for_loan(s.mint) && !s.lacks_threshold(s.mint));
}

#[test]
fn mint_screen_checks_layout_decimals_and_freeze_authority() {
    assert_eq!(parse_mint(&mint(6, true, None)).unwrap(), (6, None));
    assert_eq!(
        parse_mint(&mint(9, true, Some(key(6)))).unwrap(),
        (9, Some(key(6)))
    );
    assert_eq!(
        parse_mint(&mint(6, false, None)).unwrap_err(),
        CollateralError::InvalidMint.into()
    );
    let mut long = mint(6, true, None);
    long.push(0);
    assert_eq!(
        parse_mint(&long).unwrap_err(),
        CollateralError::InvalidMint.into()
    );
    let mut tag = mint(6, true, None);
    tag[46] = 2;
    assert_eq!(
        parse_mint(&tag).unwrap_err(),
        CollateralError::InvalidMint.into()
    );
    screen_mint(&mint(9, true, Some(key(6))), 9, Some(key(6))).unwrap();
    assert_eq!(
        screen_mint(&mint(8, true, Some(key(6))), 9, Some(key(6))).unwrap_err(),
        CollateralError::InvalidMintDecimals.into()
    );
    assert_eq!(
        screen_mint(&mint(9, true, Some(key(7))), 9, Some(key(6))).unwrap_err(),
        CollateralError::FreezeAuthorityMismatch.into()
    );
    assert_eq!(
        screen_mint(&mint(9, true, None), 9, Some(key(6))).unwrap_err(),
        CollateralError::FreezeAuthorityMismatch.into()
    );
    assert_eq!(
        screen_mint(&mint(9, true, Some(key(6))), 9, None).unwrap_err(),
        CollateralError::FreezeAuthorityMismatch.into()
    );
}

#[test]
fn balances_stay_sorted_unique_and_non_zero() {
    let mut c = FundingCollateral {
        version: FUNDING_COLLATERAL_VERSION,
        epoch: 7,
        pool: key(1),
        trader_account: key(2),
        bump: 254,
        has_debt: false,
        balances: vec![],
    };
    for (m, grew) in [
        (30u8, true),
        (10, true),
        (20, true),
        (10, false),
        (40, true),
        (5, true),
    ] {
        assert_eq!(c.credit(key(m), 3).unwrap(), grew);
        assert!(c.is_canonical());
    }
    assert_eq!(
        c.balances.iter().map(|b| b.mint).collect::<Vec<_>>(),
        [5, 10, 20, 30, 40].map(key).to_vec()
    );
    assert_eq!(c.balance(&key(10)), 6);
    assert_eq!(c.balance(&key(11)), 0);
    assert_eq!(
        c.credit(key(10), 0).unwrap_err(),
        crate::errors::VegaError::ZeroAmount.into()
    );
    assert_eq!(
        c.credit(key(10), u64::MAX).unwrap_err(),
        crate::errors::VegaError::MathOverflow.into()
    );
    assert_eq!(
        c.debit(key(11), 1).unwrap_err(),
        CollateralError::InsufficientCollateral.into()
    );
    assert_eq!(
        c.debit(key(10), 7).unwrap_err(),
        CollateralError::InsufficientCollateral.into()
    );
    assert!(!c.debit(key(10), 5).unwrap());
    assert!(c.debit(key(10), 1).unwrap());
    assert!(c.debit(key(5), 3).unwrap());
    assert!(c.is_canonical());
    assert_eq!(
        c.balances.iter().map(|b| b.mint).collect::<Vec<_>>(),
        [20, 30, 40].map(key).to_vec()
    );
    c.balances.push(FundingCollateralBalance {
        mint: key(1),
        amount: 1,
        ..Default::default()
    });
    assert!(!c.is_canonical());
}

fn entry_at(
    mint: u8,
    amount: u64,
    locked_in_lot: u64,
    proceeds_locked: u64,
) -> FundingCollateralBalance {
    FundingCollateralBalance {
        mint: key(mint),
        amount,
        locked_in_lot,
        proceeds_locked,
        fee_locked: 0,
    }
}

fn list_of(balances: Vec<FundingCollateralBalance>) -> FundingCollateral {
    FundingCollateral {
        version: FUNDING_COLLATERAL_VERSION,
        epoch: 7,
        pool: key(1),
        trader_account: key(2),
        bump: 254,
        has_debt: false,
        balances,
    }
}

/// The entry is (mint, amount, locked_in_lot, proceeds_locked, fee_locked), little-endian,
/// right after the vector length; new fields sit after the old ones.
#[test]
fn balance_entry_layout_is_pinned() {
    let b = FundingCollateralBalance { fee_locked: 0x0708, ..entry_at(9, 0x0102, 0x0304, 0x0506) };
    let mut bytes = Vec::new();
    b.serialize(&mut bytes).unwrap();
    assert_eq!(bytes.len(), FundingCollateral::BALANCE_LEN);
    assert_eq!(&bytes[0..32], key(9).as_ref());
    assert_eq!(&bytes[32..40], &0x0102u64.to_le_bytes());
    assert_eq!(&bytes[40..48], &0x0304u64.to_le_bytes());
    assert_eq!(&bytes[48..56], &0x0506u64.to_le_bytes());
    assert_eq!(&bytes[56..64], &0x0708u64.to_le_bytes());

    let c = list_of(vec![entry_at(10, 5, 2, 3), b]);
    let mut account = Vec::new();
    c.try_serialize(&mut account).unwrap();
    // 8 discriminator, version, epoch, pool, trader_account, bump, has_debt.
    let len_at = 8 + 1 + 8 + 32 + 32 + 1 + 1;
    assert_eq!(&account[len_at..len_at + 4], &2u32.to_le_bytes());
    let second = len_at + 4 + FundingCollateral::BALANCE_LEN;
    assert_eq!(&account[second..second + 64], bytes.as_slice());
    assert_eq!(account.len(), FundingCollateral::space(2).unwrap());
    let back = FundingCollateral::try_deserialize(&mut account.as_slice()).unwrap();
    assert_eq!(back.balances, c.balances);
}

#[test]
fn unlocked_is_amount_less_locked() {
    assert_eq!(entry_at(1, 10, 4, 0).unlocked().unwrap(), 6);
    assert_eq!(entry_at(1, 10, 10, 0).unlocked().unwrap(), 0);
    assert_eq!(entry_at(1, 10, 0, 99).unlocked().unwrap(), 10);
    // A broken entry is never read as free collateral.
    assert_eq!(
        entry_at(1, 3, 4, 0).unlocked().unwrap_err(),
        crate::errors::CollateralAuctionError::CollateralLocked.into()
    );
}

#[test]
fn debit_takes_only_unlocked_units() {
    use crate::errors::CollateralAuctionError::CollateralLocked;
    let mut c = list_of(vec![entry_at(10, 10, 4, 0)]);
    // More than held keeps the old error; more than unlocked is locked.
    assert_eq!(
        c.debit(key(10), 11).unwrap_err(),
        CollateralError::InsufficientCollateral.into()
    );
    assert_eq!(c.debit(key(10), 7).unwrap_err(), CollateralLocked.into());
    assert_eq!(
        c.require_unlocked(&key(10), 7).unwrap_err(),
        CollateralLocked.into()
    );
    assert_eq!(
        c.require_unlocked(&key(10), 11).unwrap_err(),
        CollateralError::InsufficientCollateral.into()
    );
    assert_eq!(
        c.require_unlocked(&key(11), 1).unwrap_err(),
        CollateralError::InsufficientCollateral.into()
    );
    c.require_unlocked(&key(10), 6).unwrap();
    assert!(!c.debit(key(10), 6).unwrap());
    assert_eq!(c.balances, vec![entry_at(10, 4, 4, 0)]);
    assert_eq!(c.debit(key(10), 1).unwrap_err(), CollateralLocked.into());
    // The locked units still count as held (health reads `balance`).
    assert_eq!(c.balance(&key(10)), 4);
    assert!(c.is_canonical());
    // A failed debit changes nothing.
    assert_eq!(c.balances, vec![entry_at(10, 4, 4, 0)]);
}

#[test]
fn entry_with_locked_proceeds_is_kept_at_zero() {
    let mut c = list_of(vec![entry_at(10, 5, 0, 7), entry_at(20, 5, 0, 0)]);
    assert!(!c.debit(key(10), 5).unwrap(), "proceeds keep the entry");
    assert_eq!(c.balances[0], entry_at(10, 0, 0, 7));
    assert!(c.is_canonical());
    assert_eq!(c.balance(&key(10)), 0);
    assert!(c.debit(key(20), 5).unwrap(), "an empty entry goes");
    assert_eq!(c.balances, vec![entry_at(10, 0, 0, 7)]);
    // Crediting a kept entry keeps its proceeds.
    assert!(!c.credit(key(10), 2).unwrap());
    assert_eq!(c.balances, vec![entry_at(10, 2, 0, 7)]);
    // A new entry starts with nothing locked.
    assert!(c.credit(key(5), 1).unwrap());
    assert_eq!(c.balances[0], entry_at(5, 1, 0, 0));
}

#[test]
fn proceeds_locked_total_sums_every_entry() {
    assert_eq!(list_of(vec![]).proceeds_locked_total().unwrap(), 0);
    let c = list_of(vec![
        entry_at(1, 1, 0, 3),
        entry_at(2, 1, 1, 0),
        entry_at(3, 0, 0, 4),
    ]);
    assert_eq!(c.proceeds_locked_total().unwrap(), 7);
    let c = list_of(vec![entry_at(1, 1, 0, u64::MAX), entry_at(2, 1, 0, 1)]);
    assert_eq!(
        c.proceeds_locked_total().unwrap_err(),
        crate::errors::VegaError::MathOverflow.into()
    );
}

#[test]
fn lock_in_lot_takes_only_unlocked_units() {
    use crate::errors::CollateralAuctionError::CollateralLocked;
    let mut c = list_of(vec![entry_at(10, 10, 4, 0), entry_at(20, 5, 0, 3)]);
    // More than held keeps the old error; more than unlocked is locked; an
    // absent mint holds nothing; a failed lock changes nothing.
    let before = c.balances.clone();
    assert_eq!(
        c.lock_in_lot(&key(10), 11).unwrap_err(),
        CollateralError::InsufficientCollateral.into()
    );
    assert_eq!(
        c.lock_in_lot(&key(10), 7).unwrap_err(),
        CollateralLocked.into()
    );
    assert_eq!(
        c.lock_in_lot(&key(11), 1).unwrap_err(),
        CollateralError::InsufficientCollateral.into()
    );
    assert_eq!(c.balances, before);
    c.lock_in_lot(&key(10), 6).unwrap();
    assert_eq!(c.balances[0], entry_at(10, 10, 10, 0));
    // Locking leaves the amount held, so health still counts it in full.
    assert_eq!(c.balance(&key(10)), 10);
    assert_eq!(
        c.lock_in_lot(&key(10), 1).unwrap_err(),
        CollateralLocked.into()
    );
    c.lock_in_lot(&key(20), 5).unwrap();
    assert_eq!(c.balances[1], entry_at(20, 5, 5, 3), "proceeds untouched");
    assert!(c.is_canonical());
}

#[test]
fn unlock_from_lot_releases_exactly_the_locked_units() {
    let mut c = list_of(vec![entry_at(10, 10, 6, 2)]);
    let before = c.balances.clone();
    assert_eq!(
        c.unlock_from_lot(&key(10), 7).unwrap_err(),
        crate::errors::VegaError::MathOverflow.into()
    );
    assert_eq!(
        c.unlock_from_lot(&key(11), 1).unwrap_err(),
        CollateralError::InsufficientCollateral.into()
    );
    assert_eq!(c.balances, before);
    c.unlock_from_lot(&key(10), 4).unwrap();
    assert_eq!(c.balances, vec![entry_at(10, 10, 2, 2)]);
    c.unlock_from_lot(&key(10), 2).unwrap();
    assert_eq!(c.balances, vec![entry_at(10, 10, 0, 2)]);
    assert_eq!(c.locked_proceeds(&key(10)), 2);
    assert_eq!(c.locked_proceeds(&key(11)), 0);
}

#[test]
fn is_canonical_refuses_locked_above_amount() {
    assert!(list_of(vec![entry_at(1, 2, 2, 0)]).is_canonical());
    assert!(!list_of(vec![entry_at(1, 2, 3, 0)]).is_canonical());
    assert!(!list_of(vec![entry_at(1, 0, 0, 0)]).is_canonical());
}

#[test]
fn collateral_error_codes_are_pinned() {
    use CollateralError::*;
    let pinned = [
        (AssetNotActive, 9200),
        (InvalidStatusTransition, 9201),
        (AssetNotDisabled, 9202),
        (AssetStillHeld, 9203),
        (InvalidCollateralParams, 9204),
        (InvalidMint, 9205),
        (InvalidMintDecimals, 9206),
        (UnsupportedTokenProgram, 9207),
        (FreezeAuthorityMismatch, 9208),
        (OracleOwnerNotAllowed, 9209),
        (OracleBinding, 9210),
        (DepositCapExceeded, 9211),
        (AccountCapExceeded, 9212),
        (InsufficientCollateral, 9213),
        (CollateralLockedByLoss, 9214),
        (SettlementAssetRoute, 9215),
        (CollateralBinding, 9216),
        (InsufficientTokenBalance, 9217),
        (CollateralSetIncomplete, 9218),
    ];
    for (error, code) in pinned {
        assert_eq!(u32::from(error), code, "{error:?}");
    }
}

#[test]
fn decimals_check_ignores_the_freeze_authority() {
    assert_eq!(
        check_mint_decimals(&mint(6, true, Some(key(9))), 6).unwrap(),
        Some(key(9))
    );
    assert_eq!(check_mint_decimals(&mint(6, true, None), 6).unwrap(), None);
    assert_eq!(
        check_mint_decimals(&mint(7, true, None), 6).unwrap_err(),
        CollateralError::InvalidMintDecimals.into()
    );
    assert_eq!(
        check_mint_decimals(&mint(6, false, None), 6).unwrap_err(),
        CollateralError::InvalidMint.into()
    );
}

#[test]
fn sell_from_lot_takes_locked_units_from_amount_and_lock_together() {
    use crate::errors::CollateralAuctionError::CollateralLocked;
    let mut c = list_of(vec![entry_at(10, 10, 6, 0), entry_at(20, 5, 5, 3)]);
    let before = c.balances.clone();
    // Only locked units are sold; an absent mint holds nothing; zero is no
    // sale; a refusal changes nothing.
    assert_eq!(
        c.sell_from_lot(&key(10), 7).unwrap_err(),
        CollateralLocked.into()
    );
    assert_eq!(
        c.sell_from_lot(&key(11), 1).unwrap_err(),
        CollateralError::InsufficientCollateral.into()
    );
    assert_eq!(
        c.sell_from_lot(&key(10), 0).unwrap_err(),
        crate::errors::VegaError::ZeroAmount.into()
    );
    assert_eq!(c.balances, before);
    assert!(!c.sell_from_lot(&key(10), 4).unwrap());
    assert_eq!(c.balances[0], entry_at(10, 6, 2, 0), "the free 4 stay free");
    // Selling the whole of an entry with locked proceeds keeps it.
    assert!(!c.sell_from_lot(&key(20), 5).unwrap());
    assert_eq!(c.balances[1], entry_at(20, 0, 0, 3));
    // Selling the last held units of an entry without proceeds drops it.
    let mut c = list_of(vec![entry_at(10, 2, 2, 0), entry_at(20, 1, 0, 0)]);
    assert!(c.sell_from_lot(&key(10), 2).unwrap());
    assert_eq!(c.balances, vec![entry_at(20, 1, 0, 0)]);
    assert!(c.is_canonical());
    // A broken entry (more locked than held) is refused, not sold.
    let mut c = list_of(vec![entry_at(10, 1, 2, 0)]);
    assert_eq!(
        c.sell_from_lot(&key(10), 2).unwrap_err(),
        CollateralLocked.into()
    );
}

#[test]
fn locked_proceeds_come_back_with_an_emptied_entry_and_leave_with_it() {
    let mut c = list_of(vec![entry_at(10, 5, 5, 0)]);
    assert_eq!(
        c.lock_proceeds(&key(10), 0, 0).unwrap_err(),
        crate::errors::VegaError::ZeroAmount.into()
    );
    assert!(!c.lock_proceeds(&key(10), 3, 1).unwrap());
    assert!(!c.lock_proceeds(&key(10), 2, 0).unwrap());
    assert_eq!(c.balances, vec![FundingCollateralBalance { fee_locked: 1, ..entry_at(10, 5, 5, 5) }]);
    assert_eq!(c.locked_parts(&key(10)).unwrap(), (4, 1), "the loan part and the auction fee");
    // The sale emptied another mint's entry: the hold re-inserts it in order.
    assert!(c.lock_proceeds(&key(5), 7, 2).unwrap());
    assert_eq!(c.balances[0], FundingCollateralBalance { fee_locked: 2, ..entry_at(5, 0, 0, 7) });
    assert_eq!(c.locked_loan_total().unwrap(), 4 + 5);
    assert_eq!(c.locked_parts(&key(99)).unwrap(), (0, 0));
    assert_eq!(
        c.lock_proceeds(&key(5), 1, 2).unwrap_err(),
        crate::errors::VegaError::MathOverflow.into(),
        "a fee above the amount"
    );
    assert!(c.is_canonical());
    assert_eq!(c.proceeds_locked_total().unwrap(), 12);
    assert_eq!(
        c.lock_proceeds(&key(5), u64::MAX, 0).unwrap_err(),
        crate::errors::VegaError::MathOverflow.into()
    );
    // Released: the emptied entry goes, the held one stays at 0.
    assert_eq!(c.release_proceeds(&key(5)), (7, true));
    assert_eq!(c.release_proceeds(&key(10)), (5, false));
    assert_eq!(c.balances, vec![entry_at(10, 5, 5, 0)]);
    assert_eq!(c.release_proceeds(&key(10)), (0, false));
    assert_eq!(c.release_proceeds(&key(99)), (0, false));
}

/// vega-liquidity reads a registry entry's haircut without depending on
/// this crate (its auction-market setter refuses a discount at or above
/// it): its copy of the entry's shape must match this type.
#[test]
fn vega_liquidity_reads_the_haircut_where_it_is() {
    use anchor_lang::{AccountSerialize, Discriminator};
    use vega_liquidity::constants as lc;
    assert_eq!(CollateralAsset::DISCRIMINATOR, lc::VEGA_COLLATERAL_ASSET_DISCRIMINATOR);
    assert_eq!(CollateralAsset::LEN, lc::VEGA_COLLATERAL_ASSET_LEN);
    assert_eq!(COLLATERAL_ASSET_SEED, lc::VEGA_COLLATERAL_ASSET_SEED);
    assert_eq!(crate::constants::VEGA_STATE_SEED, lc::VEGA_STATE_SEED);
    let entry = CollateralAsset {
        version: 1,
        vega_state: Pubkey::new_unique(),
        mint: Pubkey::new_unique(),
        token_program: Pubkey::new_unique(),
        decimals: 9,
        status: CollateralStatus::Active,
        haircut_bps: 0xBEEF,
        max_account_share_bps: 10_000,
        oracle: Pubkey::new_unique(),
        oracle_owner: Pubkey::new_unique(),
        max_staleness_secs: 60,
        max_conf_bps: 100,
        deposit_cap: u64::MAX,
        max_per_account: u64::MAX,
        vault: Pubkey::new_unique(),
        total_deposited: 0,
        freeze_authority: None,
        bump: 255,
        liquidation_threshold_bps: 0,
        price_source: 0,
        rate_anchor: 0,
        rate_anchor_ts: 0,
        max_rate_growth_bps_per_year: 0,
        max_rate_step_bps: 0,
        min_refresh_secs: 0,
        max_rate_drop_bps: 0,
        reserved: [0; 35],
    };
    let mut data = vec![];
    entry.try_serialize(&mut data).unwrap();
    let at = lc::VEGA_COLLATERAL_ASSET_HAIRCUT_OFFSET;
    assert_eq!(u16::from_le_bytes([data[at], data[at + 1]]), 0xBEEF);
    let root = Pubkey::find_program_address(&[crate::constants::VEGA_STATE_SEED], &crate::ID).0;
    let mint = entry.mint;
    assert_eq!(
        vega_liquidity::caller::vega_collateral_asset_address(&mint),
        Pubkey::find_program_address(&[COLLATERAL_ASSET_SEED, root.as_ref(), mint.as_ref()], &crate::ID).0,
        "vega-liquidity derives the entry under this build's Vega ID"
    );
}
