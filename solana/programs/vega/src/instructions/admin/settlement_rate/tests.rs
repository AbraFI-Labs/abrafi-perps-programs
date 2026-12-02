//! The handlers' checks and state transitions, on account bytes. The
//! account plumbing (constraints, signers, PDA creation, events) is covered
//! by the integration suite.
use super::*;
use crate::state::settlement_rate::tests::{
    code, mint_data, rate, vault_data, STATE, SUSDAF, USDAF, VAULT,
};
use settlement_rate::layout::{
    SPL_TOKEN_PROGRAM_ID, STAKING_STATE_DISCRIMINATOR, STAKING_STATE_LEN,
};

const PROGRAM: [u8; 32] = [9; 32];
const HOUR: i64 = 3_600;

fn state_data(underlying: Pubkey, share: Pubkey) -> Vec<u8> {
    let mut d = vec![0u8; STAKING_STATE_LEN];
    d[..8].copy_from_slice(&STAKING_STATE_DISCRIMINATOR);
    d[8] = 1;
    d[145..177].copy_from_slice(underlying.as_ref());
    d[177..209].copy_from_slice(share.as_ref());
    d
}

/// The accounts of one binding, editable per case.
struct Accounts {
    state_key: [u8; 32],
    state_owner: [u8; 32],
    state: Vec<u8>,
    usdaf_key: [u8; 32],
    usdaf: Vec<u8>,
    vault_key: [u8; 32],
    vault_owner: [u8; 32],
    vault: Vec<u8>,
    mint_owner: [u8; 32],
    mint: Vec<u8>,
    settlement_mint: [u8; 32],
}

impl Accounts {
    /// Devnet's 19 Nov numbers; the vault is the canonical associated account.
    fn good() -> Self {
        Accounts {
            state_key: STATE.to_bytes(),
            state_owner: PROGRAM,
            state: state_data(USDAF, SUSDAF),
            usdaf_key: USDAF.to_bytes(),
            usdaf: mint_data(Some(Pubkey::new_from_array([8; 32])), 5_000_000_000, 6),
            vault_key: canonical_vault(&STATE, &USDAF).to_bytes(),
            vault_owner: SPL_TOKEN_PROGRAM_ID,
            vault: vault_data(USDAF, STATE, 1_077_674_970),
            mint_owner: SPL_TOKEN_PROGRAM_ID,
            mint: mint_data(Some(STATE), 1_072_717_233, 6),
            settlement_mint: SUSDAF.to_bytes(),
        }
    }

    fn bind(&self) -> Result<Bound> {
        let susdaf = SUSDAF.to_bytes();
        bind(
            view(&self.state_key, &self.state_owner, &self.state),
            view(&self.usdaf_key, &SPL_TOKEN_PROGRAM_ID, &self.usdaf),
            view(&self.vault_key, &self.vault_owner, &self.vault),
            view(&susdaf, &self.mint_owner, &self.mint),
            &PROGRAM,
            &STATE.to_bytes(),
            &self.settlement_mint,
        )
    }
}

#[test]
fn a_good_binding_stores_the_canonical_vault_and_reads_once() {
    let b = Accounts::good().bind().unwrap();
    assert_eq!(
        b.binding.staking_vault,
        canonical_vault(&STATE, &USDAF).to_bytes()
    );
    assert_eq!(b.binding.usdaf_mint, USDAF.to_bytes());
    assert_eq!(b.binding.susdaf_mint, SUSDAF.to_bytes());
    assert_eq!(b.binding.offset, 1_000_000);
    assert_eq!(
        (b.balance, b.supply, b.read),
        (1_077_674_970, 1_072_717_233, 1_004_617_358)
    );
}

/// The binding refusals and the per-read checks at binding: each is 9220.
#[test]
fn binding_refusals() {
    type Edit = fn(&mut Accounts);
    let cases: Vec<(&str, Edit)> = vec![
        ("state of another program", |a| a.state_owner = [0xee; 32]),
        ("state at another seed", |a| a.state_key = [0xee; 32]),
        ("state of another share mint", |a| {
            a.state = state_data(USDAF, Pubkey::new_from_array([0xee; 32]))
        }),
        ("root of another settlement mint", |a| {
            a.settlement_mint = [0xee; 32]
        }),
        ("state with a wrong discriminator", |a| a.state[0] ^= 1),
        ("usdaf mint not the state's", |a| a.usdaf_key = [0xee; 32]),
        ("usdaf mint with 9 decimals", |a| {
            a.usdaf = mint_data(None, 1, 9)
        }),
        ("vault of another mint", |a| {
            a.vault = vault_data(SUSDAF, STATE, 1)
        }),
        ("vault of another owner", |a| {
            a.vault = vault_data(USDAF, Pubkey::new_from_array([0xee; 32]), 1)
        }),
        ("vault owned by token-2022", |a| {
            a.vault_owner = crate::spl::SPL_TOKEN_2022_PROGRAM_ID.to_bytes()
        }),
        ("vault frozen", |a| a.vault[108] = 2),
        ("vault with a delegate", |a| a.vault[72] = 1),
        ("vault with a close authority", |a| a.vault[129] = 1),
        (
            "a state-owned USDaf account that is not the canonical one",
            |a| a.vault_key = VAULT.to_bytes(),
        ),
        ("mint authority moved", |a| {
            a.mint = mint_data(Some(Pubkey::new_from_array([0xee; 32])), 1, 6)
        }),
        ("mint owned by token-2022", |a| {
            a.mint_owner = crate::spl::SPL_TOKEN_2022_PROGRAM_ID.to_bytes()
        }),
    ];
    for (name, edit) in cases {
        let mut a = Accounts::good();
        edit(&mut a);
        assert_eq!(code(a.bind().unwrap_err()), 9220, "{name}");
    }
}

/// A reading with no supply or no balance is 8000.
#[test]
fn binding_needs_a_reading() {
    let mut a = Accounts::good();
    a.mint = mint_data(Some(STATE), 0, 6);
    assert_eq!(code(a.bind().unwrap_err()), 8000);
    let mut a = Accounts::good();
    a.vault = vault_data(USDAF, STATE, 0);
    assert_eq!(code(a.bind().unwrap_err()), 8000);
}

/// Refresh timing, the caps and Alarm through the handler's plan, and the
/// written state.
#[test]
fn refresh_plan_and_apply() {
    let mut r = rate(1_000_000_000);
    // Too soon, then a clock behind.
    assert_eq!(
        code(plan_refresh(&r, 2_000_000_000, 1_000_000_000, HOUR - 1).unwrap_err()),
        9221
    );
    r.last_read_ts = 10;
    assert_eq!(
        code(plan_refresh(&r, 2_000_000_000, 1_000_000_000, 9).unwrap_err()),
        9221
    );
    r.last_read_ts = 0;
    // Broken.
    assert_eq!(code(plan_refresh(&r, 1, 0, HOUR).unwrap_err()), 8000);
    // A rise one hour later: the growth cap binds.
    let p = plan_refresh(&r, 2_000_000_000_000, 1_000_000_000_000, HOUR).unwrap();
    assert_eq!(p.anchor_after, 1_000_028_538);
    apply_refresh(&mut r, &p, HOUR);
    assert_eq!(
        (r.anchor, r.anchor_ts, r.last_read_ts, r.alarm),
        (1_000_028_538, HOUR, HOUR, false)
    );
    assert_eq!(r.last_read, 1_999_999_000);
    // A fall below the floor an hour later: alarm, anchor kept.
    let p = plan_refresh(&r, 900_000_000_000, 1_000_000_000_000, 2 * HOUR).unwrap();
    apply_refresh(&mut r, &p, 2 * HOUR);
    assert_eq!(
        (r.anchor, r.anchor_ts, r.alarm),
        (1_000_028_538, HOUR, true)
    );
    // Back at the anchor: the alarm clears.
    let p = plan_refresh(&r, 1_000_028_538_000, 1_000_000_000_000, 3 * HOUR).unwrap();
    apply_refresh(&mut r, &p, 3 * HOUR);
    assert!(!r.alarm);
}

fn args(r: &SettlementRate) -> SettlementRateGuardArgs {
    SettlementRateGuardArgs {
        max_growth_bps_per_year: r.max_growth_bps_per_year,
        max_step_bps: r.max_step_bps,
        min_refresh_secs: r.min_refresh_secs,
        max_drop_bps: r.max_drop_bps,
    }
}

/// The config authority sets the settings and lowers the anchor to a value
/// from the reading up to the anchor; lowering to the fallen reading after a
/// 5 % yield removal clears the alarm.
#[test]
fn guard_changes() {
    let mut r = rate(1_047_413_367);
    r.alarm = true;
    let fallen = 995_042_703;
    let c = plan_guard_change(&r, args(&r), fallen, Some(fallen), 50).unwrap();
    assert_eq!(
        (c.anchor_after, c.anchor_ts_after, c.alarm_after),
        (fallen, 50, false)
    );
    // Raising is refused; so is 0.
    assert_eq!(
        code(plan_guard_change(&r, args(&r), r.anchor + 1, Some(fallen), 50).unwrap_err()),
        9221
    );
    assert_eq!(
        code(plan_guard_change(&r, args(&r), 0, Some(fallen), 50).unwrap_err()),
        9221
    );
    // Settings out of bounds.
    let mut bad = args(&r);
    bad.max_drop_bps = 10_001;
    assert_eq!(
        code(plan_guard_change(&r, bad, r.anchor, Some(fallen), 50).unwrap_err()),
        9221
    );
    bad = args(&r);
    bad.max_step_bps = 10_001;
    assert_eq!(
        code(plan_guard_change(&r, bad, r.anchor, Some(fallen), 50).unwrap_err()),
        9221
    );
    // Settings change, the anchor and its clock kept.
    let mut wider = args(&r);
    wider.max_drop_bps = 600;
    let c = plan_guard_change(&r, wider, r.anchor, Some(fallen), 50).unwrap();
    assert_eq!(
        (c.anchor_after, c.anchor_ts_after, c.alarm_after),
        (r.anchor, 0, false)
    );
    assert_eq!(c.settings.max_drop_bps, 600);
    // Lowering to a value still more than 1 % above the reading keeps the alarm.
    let c = plan_guard_change(&r, args(&r), 1_040_000_000, Some(fallen), 50).unwrap();
    assert!(c.alarm_after);
}

/// The anchor may be lowered only to a value at or above the current
/// reading: below it the rate would be valued under what a share redeems
/// for, and the capped refresh would take years to recover. While the
/// reading is Broken only the settings may change.
#[test]
fn an_anchor_below_the_reading_is_refused() {
    let r = rate(1_047_413_367);
    let fallen = 995_042_703;
    assert_eq!(
        code(plan_guard_change(&r, args(&r), fallen - 1, Some(fallen), 50).unwrap_err()),
        9221
    );
    assert_eq!(
        code(plan_guard_change(&r, args(&r), 1, Some(fallen), 50).unwrap_err()),
        9221
    );
    // Broken: an anchor change is refused, a settings change is not.
    assert_eq!(
        code(plan_guard_change(&r, args(&r), fallen, None, 50).unwrap_err()),
        8000
    );
    let mut wider = args(&r);
    wider.max_drop_bps = 600;
    let c = plan_guard_change(&r, wider, r.anchor, None, 50).unwrap();
    assert_eq!((c.anchor_after, c.alarm_after), (r.anchor, r.alarm));
}

/// Raising the growth setting restarts the growth clock from the current
/// anchor, so time already accrued is not priced at the higher growth; a
/// lower or equal growth keeps the clock and the base.
#[test]
fn a_raised_growth_restarts_the_clock() {
    let mut r = rate(1_047_413_367);
    r.anchor_ts = 10;
    r.growth_base = 1_000_000_000;
    let mut faster = args(&r);
    faster.max_growth_bps_per_year = 5_000;
    let c = plan_guard_change(&r, faster, r.anchor, Some(r.anchor), 500).unwrap();
    assert_eq!(
        (c.anchor_ts_after, c.growth_base_after),
        (500, 1_047_413_367)
    );
    let mut slower = args(&r);
    slower.max_growth_bps_per_year = 1_000;
    let c = plan_guard_change(&r, slower, r.anchor, Some(r.anchor), 500).unwrap();
    assert_eq!(
        (c.anchor_ts_after, c.growth_base_after),
        (10, 1_000_000_000)
    );
    // A lowered anchor restarts the clock from itself.
    let c = plan_guard_change(&r, args(&r), 1_040_000_000, Some(1_000_000_000), 500).unwrap();
    assert_eq!(
        (c.anchor_ts_after, c.growth_base_after),
        (500, 1_040_000_000)
    );
}

/// The refresh grows from the fixed base, so a year of hourly refreshes
/// against a high reading ends at most 25 % above where it started.
#[test]
fn a_year_of_refreshes_through_the_handler_plan_is_simple_growth() {
    let mut r = rate(1_000_000_000);
    for h in 1..=8_760i64 {
        let p = plan_refresh(&r, 5_000_000_000_000, 1_000_000_000_000, h * HOUR).unwrap();
        apply_refresh(&mut r, &p, h * HOUR);
    }
    assert!(
        r.anchor <= 1_250_000_000 && r.anchor >= 1_250_000_000 - 8_760,
        "{}",
        r.anchor
    );
    assert_eq!(r.growth_base, 1_000_000_000);
}
