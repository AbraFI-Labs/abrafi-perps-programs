use super::*;
use anchor_lang::AccountSerialize;
use vega_liquidity::state::DebtParams;

fn key(b: u8) -> Pubkey {
    Pubkey::new_from_array([b; 32])
}

struct Raw {
    key: Pubkey,
    owner: Pubkey,
    lamports: u64,
    data: Vec<u8>,
    writable: bool,
    signer: bool,
    executable: bool,
}

impl Raw {
    fn new(key: Pubkey, owner: Pubkey, data: Vec<u8>) -> Self {
        Self {
            key,
            owner,
            lamports: 1,
            data,
            writable: false,
            signer: false,
            executable: false,
        }
    }

    fn info(&mut self) -> AccountInfo<'_> {
        AccountInfo::new(
            &self.key,
            self.signer,
            self.writable,
            &mut self.lamports,
            &mut self.data,
            &self.owner,
            self.executable,
            0,
        )
    }
}

fn serialize<T: AccountSerialize>(v: &T) -> Vec<u8> {
    let mut out = Vec::new();
    v.try_serialize(&mut out).unwrap();
    out
}

fn params() -> DebtParams {
    DebtParams {
        base_rate_bps: 1_000,
        slope_bps: 0,
        kink_utilisation_bps: 5_000,
        min_borrow: 1,
        max_debt_per_record: 0,
    }
}

fn config(mint: Pubkey) -> LiquidityConfig {
    let mut c: LiquidityConfig =
        LiquidityConfig::try_deserialize_unchecked(&mut vec![0u8; LiquidityConfig::LEN].as_slice())
            .unwrap();
    c.version = 1;
    c.bump = Pubkey::find_program_address(&[CONFIG_SEED], &liquidity_program()).1;
    c.settlement_mint = mint;
    c.debt_params = params();
    c
}

fn pool(mint: Pubkey, principal: u64, last: i64) -> DebtPool {
    let mut p: DebtPool =
        DebtPool::try_deserialize_unchecked(&mut vec![0u8; DebtPool::LEN].as_slice()).unwrap();
    p.version = 1;
    p.bump = Pubkey::find_program_address(&[DEBT_POOL_SEED, mint.as_ref()], &liquidity_program()).1;
    p.config = liquidity_pda(&[CONFIG_SEED]);
    p.mint = mint;
    p.cash = 1_000_000;
    p.total_principal = principal;
    p.last_accrual_ts = last;
    p
}

fn record(pool_key: Pubkey, trader: Pubkey, principal: u64) -> BorrowRecord {
    let mut r: BorrowRecord =
        BorrowRecord::try_deserialize_unchecked(&mut vec![0u8; BorrowRecord::LEN].as_slice())
            .unwrap();
    r.version = 1;
    r.bump = Pubkey::find_program_address(
        &[BORROW_RECORD_SEED, pool_key.as_ref(), trader.as_ref()],
        &liquidity_program(),
    )
    .1;
    r.pool = pool_key;
    r.trader_account = trader;
    r.principal_outstanding = principal;
    r.last_accrual_ts = 100;
    r
}

/// A record drawn at the pool's accumulator 0, with `atoms` principal.
fn scaled(atoms: u64) -> u64 {
    atoms
}

fn liq() -> Pubkey {
    liquidity_program()
}

fn accounts(mint: Pubkey, traders: &[Pubkey], principal: u64) -> Vec<Raw> {
    let pool_key = debt_pool_address(&mint);
    let mut out = vec![
        Raw::new(liquidity_pda(&[CONFIG_SEED]), liq(), serialize(&config(mint))),
        Raw::new(
            pool_key,
            liq(),
            serialize(&pool(mint, principal * traders.len() as u64, 100)),
        ),
    ];
    for t in traders {
        out.push(Raw::new(
            borrow_record_address(&pool_key, t),
            liq(),
            serialize(&record(pool_key, *t, principal)),
        ));
    }
    out
}

fn read_lines<const N: usize>(
    mint: Pubkey,
    traders: [(Pubkey, bool); N],
    recognition: u8,
    raws: &mut [Raw],
    now: i64,
) -> Result<[LineMargin; N]> {
    let infos: Vec<AccountInfo> = raws.iter_mut().map(|r| r.info()).collect();
    read_debts(&mint, traders, recognition, &infos, now)
}

/// Each trader's debt (cash units) with recognition off.
fn read<const N: usize>(
    mint: Pubkey,
    traders: [(Pubkey, bool); N],
    raws: &mut [Raw],
    now: i64,
) -> Result<[u128; N]> {
    Ok(read_lines(mint, traders, 0, raws, now)?.map(|l| l.debt))
}

fn code(e: Error) -> u32 {
    match e {
        Error::AnchorError(a) => a.error_code_number,
        Error::ProgramError(_) => u32::MAX,
    }
}

#[test]
fn no_marker_takes_no_account_and_reads_zero() {
    let mint = key(1);
    assert_eq!(
        read(mint, [(key(2), false), (key(3), false)], &mut [], 100).unwrap(),
        [0, 0]
    );
    let mut extra = accounts(mint, &[], 0);
    let e = read(mint, [(key(2), false)], &mut extra, 100).unwrap_err();
    assert_eq!(code(e), u32::from(CollateralError::CollateralSetIncomplete));
}

#[test]
fn marked_traders_read_their_debt_in_cash_units_in_order() {
    let mint = key(1);
    let (maker, taker) = (key(2), key(3));
    let mut raws = accounts(mint, &[taker], scaled(5_000_000));
    let debts = read(mint, [(maker, false), (taker, true)], &mut raws, 100).unwrap();
    assert_eq!(debts, [0, 5_000_000 * BASE_SCALE as u128]);
}

#[test]
fn debt_accrues_to_now_without_writing_and_rounds_up() {
    let mint = key(1);
    let t = key(2);
    let mut raws = accounts(mint, &[t], scaled(5_000_000));
    let later = 100 + 365 * 24 * 3600;
    let [d] = read(mint, [(t, true)], &mut raws, later).unwrap();
    // 10% a year, simple ACT/365: exactly 500,000 on 5,000,000.
    assert_eq!(d, 5_500_000 * BASE_SCALE as u128);
    // One second: a fraction of an atom, owed as one whole atom.
    let [d] = read(mint, [(t, true)], &mut raws, 101).unwrap();
    assert_eq!(d, 5_000_001 * BASE_SCALE as u128);
    // Nothing was written.
    let p = DebtPool::try_deserialize(&mut raws[1].data.as_slice()).unwrap();
    assert_eq!((p.rate_accumulator, p.last_accrual_ts), (0, 100));
    let r = BorrowRecord::try_deserialize(&mut raws[2].data.as_slice()).unwrap();
    assert_eq!(
        (
            r.accrued_interest,
            r.interest_remainder,
            r.accumulator_checkpoint
        ),
        (0, 0, 0)
    );
}

#[test]
fn a_marker_requires_exactly_its_accounts() {
    let mint = key(1);
    let t = key(2);
    let e = read(mint, [(t, true)], &mut [], 100).unwrap_err();
    assert_eq!(code(e), u32::from(SettlementError::DebtAccountsMismatch));
    let mut raws = accounts(mint, &[t], scaled(1));
    raws.pop();
    let e = read(mint, [(t, true)], &mut raws, 100).unwrap_err();
    assert_eq!(code(e), u32::from(SettlementError::DebtAccountsMismatch));
    let mut raws = accounts(mint, &[t, key(9)], scaled(1));
    let e = read(mint, [(t, true)], &mut raws, 100).unwrap_err();
    assert_eq!(code(e), u32::from(SettlementError::DebtAccountsMismatch));
}

#[test]
fn a_closed_record_reads_as_zero_but_a_foreign_one_is_refused() {
    let mint = key(1);
    let t = key(2);
    let mut raws = accounts(mint, &[t], scaled(7));
    let rec = raws.pop().unwrap();
    raws.push(Raw::new(rec.key, anchor_lang::system_program::ID, vec![]));
    assert_eq!(read(mint, [(t, true)], &mut raws, 100).unwrap(), [0]);

    // Another trader's record, at that trader's address.
    let mut raws = accounts(mint, &[key(7)], scaled(7));
    let e = read(mint, [(t, true)], &mut raws, 100).unwrap_err();
    assert_eq!(code(e), u32::from(SettlementError::LiquidityBinding));
    // The right address, owned by another program.
    let mut raws = accounts(mint, &[t], scaled(7));
    raws[2].owner = key(8);
    let e = read(mint, [(t, true)], &mut raws, 100).unwrap_err();
    assert_eq!(code(e), u32::from(SettlementError::LiquidityBinding));
    // Lamports at an empty address owned by another program.
    let mut raws = accounts(mint, &[t], scaled(7));
    raws[2].owner = key(8);
    raws[2].data = vec![];
    let e = read(mint, [(t, true)], &mut raws, 100).unwrap_err();
    assert_eq!(code(e), u32::from(SettlementError::LiquidityBinding));
}

#[test]
fn config_and_pool_must_be_vega_liquiditys_for_this_mint() {
    let mint = key(1);
    let t = key(2);
    for case in 0..6 {
        let mut raws = accounts(mint, &[t], scaled(7));
        match case {
            0 => raws[0].owner = key(8),
            1 => raws[0].key = key(8),
            2 => raws[0].data = serialize(&config(key(9))),
            3 => raws[1].owner = key(8),
            4 => raws[1].data = serialize(&pool(key(9), 0, 100)),
            _ => raws.swap(0, 1),
        }
        let e = read(mint, [(t, true)], &mut raws, 100).unwrap_err();
        assert_eq!(
            code(e),
            u32::from(SettlementError::LiquidityBinding),
            "case {case}"
        );
    }
}

/// Writable debt accounts read the same: a `cover_pending_loss` bundled
/// after the fill makes the pool and a record writable for the whole
/// transaction, and Vega only reads them.
#[test]
fn writable_debt_accounts_read_the_same() {
    let mint = key(1);
    let t = key(2);
    let mut raws = accounts(mint, &[t], scaled(7));
    let expected = read(mint, [(t, true)], &mut raws, 100).unwrap();
    for i in 0..3 {
        let mut raws = accounts(mint, &[t], scaled(7));
        raws[i].writable = true;
        assert_eq!(
            read(mint, [(t, true)], &mut raws, 100).unwrap(),
            expected,
            "account {i}"
        );
    }
}

#[test]
fn debt_accounts_may_not_sign_or_be_programs() {
    let mint = key(1);
    let t = key(2);
    for i in 0..3 {
        for signer in [true, false] {
            let mut raws = accounts(mint, &[t], scaled(7));
            raws[i].signer = signer;
            raws[i].executable = !signer;
            let e = read(mint, [(t, true)], &mut raws, 100).unwrap_err();
            assert_eq!(
                code(e),
                u32::from(ClearingError::Dependencies),
                "account {i}, signer {signer}"
            );
        }
    }
}

#[test]
fn the_record_is_required_for_debt_or_capped_collateral() {
    for has_debt in [false, true] {
        for holds in [false, true] {
            assert_eq!(line_required(has_debt, holds, 0), has_debt);
            assert_eq!(line_required(has_debt, holds, 1), has_debt || holds);
        }
    }
}

#[test]
fn a_line_reads_principal_reservation_and_the_setting() {
    let mint = key(1);
    let (maker, taker) = (key(2), key(3));
    let mut raws = accounts(mint, &[maker, taker], scaled(400));
    let pool_key = debt_pool_address(&mint);
    let mut r = record(pool_key, taker, 0);
    r.reserved = 800;
    raws[3].data = serialize(&r);
    let lines = read_lines(mint, [(maker, true), (taker, true)], 1, &mut raws, 100).unwrap();
    assert_eq!(
        lines,
        [
            LineMargin {
                debt: 400 * BASE_SCALE as u128,
                principal: 400,
                reserved: 0,
                recognition: 1,
            },
            LineMargin {
                debt: 0,
                principal: 0,
                reserved: 800,
                recognition: 1,
            },
        ]
    );
    // A trader whose record is not read has no line, under the same setting.
    let mut raws = accounts(mint, &[taker], scaled(400));
    let lines = read_lines(mint, [(maker, false), (taker, true)], 1, &mut raws, 100).unwrap();
    assert_eq!(lines[0], LineMargin::none(1));
    assert_eq!(lines[0].recognized(5 * BASE_SCALE as u128).unwrap(), 0);
}

#[test]
fn a_required_record_left_out_is_refused_and_an_empty_address_is_no_line() {
    let mint = key(1);
    let t = key(2);
    // Recognition on and the trader holds collateral: the record is required
    // even without the debt marker, and leaving the debt accounts out fails.
    let required = line_required(false, true, 1);
    let e = read_lines(mint, [(t, required)], 1, &mut [], 100).unwrap_err();
    assert_eq!(code(e), u32::from(SettlementError::DebtAccountsMismatch));
    let mut raws = accounts(mint, &[t], scaled(1));
    raws.pop();
    let e = read_lines(mint, [(t, required)], 1, &mut raws, 100).unwrap_err();
    assert_eq!(code(e), u32::from(SettlementError::DebtAccountsMismatch));
    // The canonical address with no account behind it: no consent, no line.
    let mut raws = accounts(mint, &[t], scaled(7));
    let rec = raws.pop().unwrap();
    raws.push(Raw::new(rec.key, anchor_lang::system_program::ID, vec![]));
    let [line] = read_lines(mint, [(t, required)], 1, &mut raws, 100).unwrap();
    assert_eq!(line, LineMargin::none(1));
}

#[test]
fn the_reservation_fee_owed_counts_as_debt_rounded_up() {
    let mint = key(1);
    let t = key(2);
    let mut raws = accounts(mint, &[t], scaled(1_000));
    let pool_key = debt_pool_address(&mint);
    let mut c = config(mint);
    c.line_params.reservation_fee_bps = 1_000;
    raws[0].data = serialize(&c);
    let mut p = pool(mint, 1_000, 100);
    p.fee_last_ts = 100;
    raws[1].data = serialize(&p);
    let mut r = record(pool_key, t, 1_000);
    r.reserved = 5_000_000;
    r.fee_owed = 7;
    raws[2].data = serialize(&r);
    // Nothing has run yet: principal plus the fee already accrued.
    let [d] = read(mint, [(t, true)], &mut raws, 100).unwrap();
    assert_eq!(d, (1_000 + 7) * BASE_SCALE as u128);
    // A year at 10%: interest 100 on 1,000, fee 500,000 on 5,000,000.
    let later = 100 + 365 * 24 * 3600;
    let [d] = read(mint, [(t, true)], &mut raws, later).unwrap();
    assert_eq!(d, (1_000 + 100 + 7 + 500_000) * BASE_SCALE as u128);
    // One second: each part a fraction of an atom, each owed as one atom.
    let [d] = read(mint, [(t, true)], &mut raws, 101).unwrap();
    assert_eq!(d, (1_000 + 1 + 7 + 1) * BASE_SCALE as u128);
    // While the debt pool is paused, neither interest nor fee runs.
    c.debt_paused = true;
    raws[0].data = serialize(&c);
    let [d] = read(mint, [(t, true)], &mut raws, later).unwrap();
    assert_eq!(d, (1_000 + 7) * BASE_SCALE as u128);
}

// What it tests is built only with the line.
#[cfg(feature = "borrow-auction")]
#[test]
fn the_debt_marker_covers_anything_owed_and_any_reservation() {
    // Owed is P + interest + fee, as `current_owed` reads it.
    assert!(line_marks_debt(1, 0), "anything owed");
    assert!(
        line_marks_debt(0, 1),
        "only a reservation: the fee runs on it"
    );
    assert!(line_marks_debt(5, 7));
    assert!(!line_marks_debt(0, 0), "nothing owed or reserved");
}

// What it tests is built only with the line.
#[cfg(feature = "borrow-auction")]
#[test]
fn a_pool_may_use_an_unbound_own_or_empty_line() {
    let (one, two) = (key(41), key(42));
    let bound = |pool: Pubkey| BorrowConsent {
        version: crate::state::BORROW_CONSENT_VERSION,
        bump: 255,
        vega_state: key(43),
        trader_account: key(44),
        owner: key(45),
        authorized_limit: 1,
        updated_ts: 0,
        expires_ts: 0,
        seq: 1,
        cash_pool: pool,
    };
    for empty in [false, true] {
        assert!(line_pool_usable(None, &one, empty), "no consent");
        assert!(line_pool_usable(
            Some(&bound(Pubkey::default())),
            &one,
            empty
        ));
        assert!(line_pool_usable(Some(&bound(one)), &one, empty));
    }
    assert!(
        !line_pool_usable(Some(&bound(two)), &one, false),
        "live line elsewhere"
    );
    assert!(
        line_pool_usable(Some(&bound(two)), &one, true),
        "empty line moves"
    );
    assert_eq!(
        code(require_line_pool(Some(&bound(two)), &one, false).unwrap_err()),
        u32::from(crate::errors::CreditLineError::LinePoolMismatch)
    );
}
