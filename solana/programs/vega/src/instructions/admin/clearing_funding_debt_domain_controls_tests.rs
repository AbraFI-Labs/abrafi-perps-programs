//! Native generated-entry publisher/control tests on the injected publisher
//! fixture (`test_support::publisher_fixture`). Clock syscall
//! is synthetic. No bank, signatures, rent creation or activation proof.
use crate::{
    test_support as fixtures,
    state::funding::{FundingMarket, CashPool},
    state::{PerpMarket, VegaState},
};
use anchor_lang::prelude::*;
use solana_sdk::program_stubs::{set_syscall_stubs, SyscallStubs};
struct Stubs(i64);
impl SyscallStubs for Stubs {
    fn sol_get_clock_sysvar(&self, p: *mut u8) -> u64 {
        unsafe {
            std::ptr::write(
                p as *mut Clock,
                Clock {
                    slot: 100,
                    unix_timestamp: self.0,
                    ..Clock::default()
                },
            )
        };
        0
    }
}
// Hold the shared syscall lock while the stub is installed, as the other
// native fixtures do, so a parallel test cannot swap the clock mid-test.
struct Restore {
    stubs: Option<Box<dyn SyscallStubs>>,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl Drop for Restore {
    fn drop(&mut self) {
        set_syscall_stubs(self.stubs.take().unwrap());
    }
}

fn clock(t: i64) -> Restore {
    let _lock = fixtures::syscall_lock();
    Restore {
        stubs: Some(set_syscall_stubs(Box::new(Stubs(t)))),
        _lock,
    }
}

fn read<T: AccountDeserialize>(a: &AccountInfo) -> T {
    fixtures::read(a)
}

/// The root's writable ProtocolConfig at its canonical PDA, holding `pending`
/// as the proposed config authority (fixed settler, so its bytes are deterministic).
fn protocol_config_info(root: &AccountInfo, pending: Pubkey) -> AccountInfo<'static> {
    use crate::state::config::{ProtocolConfig, PROTOCOL_CONFIG_SEED};
    let (key, bump) =
        Pubkey::find_program_address(&[PROTOCOL_CONFIG_SEED, root.key.as_ref()], &crate::ID);
    let c = ProtocolConfig {
        version: crate::state::PROTOCOL_CONFIG_VERSION,
        settler: Pubkey::new_from_array([77; 32]),
        pending_settler: Pubkey::default(),
        proposer: Pubkey::default(),
        bump,
        collateral_margin: false,
        copy_paused: false,
        pending_authority: pending,
        collateral_recognition: 0,
        reassess_health_bps: 0,
        sale_for_uncovered_loss: true,
        trader_account_cap: crate::state::config::INITIAL_TRADER_ACCOUNT_CAP,
        pause_authority: Pubkey::default(),
        pending_pause: Pubkey::default(),
        pause_proposer: Pubkey::default(),
        pending_adl: Pubkey::default(),
        adl_proposer: Pubkey::default(),
        fee_wallet: Pubkey::default(),
        maintenance_raise_step_bps: 0,
        maintenance_raise_window_secs: 86_400,
        min_restricted_secs: 3_600,
        unthresholded_assets: 0,
        loan_health_pools: 0,
        liquidation_authority: Pubkey::default(),
        pending_liquidation: Pubkey::default(),
        liquidation_proposer: Pubkey::default(),
        risk_epoch: 0,
        trader_account_cap_peak: 10,
        compliance_attester: Pubkey::default(),
        pending_compliance_attester: Pubkey::default(),
        compliance_attester_proposer: Pubkey::default(),
    };
    let mut data = Vec::new();
    c.try_serialize(&mut data).unwrap();
    let mut a = fixtures::info(key, crate::ID, data);
    a.is_writable = true;
    a
}

/// A signer AccountInfo for `key`.
fn signer_key(key: Pubkey) -> AccountInfo<'static> {
    let mut a = fixtures::info(key, anchor_lang::system_program::ID, vec![]);
    a.is_signer = true;
    a
}

fn signer(root: &AccountInfo) -> AccountInfo<'static> {
    let r: VegaState = read(root);
    let mut a = fixtures::info(r.authority, anchor_lang::system_program::ID, vec![]);
    a.is_signer = true;
    a
}

fn wr(a: &AccountInfo<'static>) -> AccountInfo<'static> {
    let mut a = a.clone();
    a.is_writable = true;
    a
}

fn entry(
    name: &str,
    a: &[AccountInfo<'static>],
    payload: &[u8],
) -> anchor_lang::solana_program::entrypoint::ProgramResult {
    let mut data = solana_sha256_hasher::hashv(&[format!("global:{name}").as_bytes()]).to_bytes()
        [..8]
        .to_vec();
    data.extend(payload);
    crate::entry(&crate::ID, Box::leak(a.to_vec().into_boxed_slice()), &data)
}

/// Replace the fixture's market oracle (`h[4]`) by a vega-oracle feed at the
/// same address, its index `price` stamped `ts` (mark the same). The fixture
/// was captured with a Vega-owned classic-Pyth account there.
fn install_feed(t: &mut fixtures::T, price: u64, ts: i64) {
    let key = *t.h[4].key;
    t.h[4] = fixtures::info(
        key,
        vega_oracle::ID,
        crate::oracle_feed::fixture::feed_bytes(price, ts, price, ts),
    );
}

/// Overwrite the feed's index in place, as vega-oracle's `publish_price` would.
fn publish_index(t: &fixtures::T, price: u64, ts: i64) {
    crate::oracle_feed::fixture::set_index(&mut t.h[4].try_borrow_mut_data().unwrap(), price, ts);
}

/// The fixture root's ADL key, which signs the funding interval. It has no
/// fallback to the config authority, so `fixture` sets it through
/// `propose_role` / `accept_role`.
fn adl_key() -> Pubkey {
    Pubkey::new_from_array([0xad; 32])
}

fn market_accounts(t: &fixtures::T, kind: &str) -> Vec<AccountInfo<'static>> {
    let m = t.h[3].clone();
    let p = t.g[1].clone();
    let root = t.g[0].clone();
    let auth = signer_key(adl_key());
    match kind {
        "interval" => vec![root, m, wr(&p), wr(&t.h[5]), t.h[4].clone(), auth],
        _ => panic!("unknown publisher"),
    }
}

fn interval_args(sequence: u64, end: i64, rate: i64) -> Vec<u8> {
    [
        7u64.to_le_bytes(),
        sequence.to_le_bytes(),
        end.to_le_bytes(),
        rate.to_le_bytes(),
    ]
    .concat()
}

fn fixture() -> fixtures::T {
    let t = fixtures::publisher_fixture();
    fixtures::accept_adl_key(&t.g[0], adl_key());
    t
}

fn code(r: anchor_lang::solana_program::entrypoint::ProgramResult) -> u32 {
    match r.unwrap_err() {
        anchor_lang::solana_program::program_error::ProgramError::Custom(c) => c,
        e => panic!("{e:?}"),
    }
}

#[test]
fn interval_real_entry_positive() {
    let _clock = clock(81);
    let mut t = fixture();
    install_feed(&mut t, 1_100_000_000, 80);
    let before: FundingMarket = read(&t.h[5]);
    entry(
        "publish_funding_interval",
        &market_accounts(&t, "interval"),
        &interval_args(0, 80, 3),
    )
    .unwrap();
    let f: FundingMarket = read(&t.h[5]);
    assert_eq!(
        (f.sequence, f.interval_end, f.index_numerator),
        (1, 80, before.index_numerator + 3_300_000_000)
    );
}

/// The interval closes on an index stamped at or after `interval_end` and fresh
/// at the crank (stamp and freshness boundaries); the feed's own key, owner and
/// layout are checked first.
#[test]
fn interval_index_stamp_and_freshness_boundaries() {
    use crate::instructions::admin::clearing_funding_state::FundingAdmissionError as F;
    // A freshness tolerance shorter than the funding period, so its limit is reachable.
    const STALENESS: i64 = 5;
    let market = |t: &fixtures::T| {
        fixtures::edit::<PerpMarket>(&t.h[3], |m| m.oracle_max_staleness_secs = STALENESS);
        let m: PerpMarket = read(&t.h[3]);
        assert!(i64::from(m.funding_period_secs) > STALENESS + 1);
    };
    let interval = u32::from(F::Interval);
    let run = |now: i64, ts: i64| {
        let _clock = clock(now);
        let mut t = fixture();
        market(&t);
        install_feed(&mut t, 1_000_000, ts);
        let before = fixtures::envelope(&t.all());
        let r = entry(
            "publish_funding_interval",
            &market_accounts(&t, "interval"),
            &interval_args(0, 80, 1),
        );
        if r.is_err() {
            assert_eq!(fixtures::envelope(&t.all()), before, "refusal wrote");
        }
        (r, t)
    };
    // Stamped one second before the endpoint, while still fresh: refused, nothing written.
    assert_eq!(code(run(80, 79).0), interval);
    assert_eq!(code(run(79 + STALENESS, 79).0), interval);
    // `interval_end == now` is accepted (index stamped at the endpoint), then a
    // stamp at the endpoint and one at the freshness limit.
    run(80, 80).0.unwrap();
    for ts in [80, 80 + STALENESS] {
        let (r, t) = run(80 + STALENESS, ts);
        r.unwrap();
        let f: FundingMarket = read(&t.h[5]);
        assert_eq!((f.sequence, f.interval_end), (1, 80));
    }
    // A late crank: an index stamped at the endpoint is stale past the tolerance, a fresh
    // index stamped after the endpoint closes the interval.
    assert_eq!(
        code(run(81 + STALENESS, 80).0),
        u32::from(crate::errors::VegaError::OracleStale)
    );
    let (r, t) = run(81 + STALENESS, 81 + STALENESS);
    r.unwrap();
    let f: FundingMarket = read(&t.h[5]);
    assert_eq!((f.sequence, f.interval_end), (1, 80));
    // A stamp after the cluster clock is refused by the reader.
    assert_eq!(
        code(run(80, 81).0),
        u32::from(crate::errors::VegaError::InvalidOracle)
    );
    // A newer index after a success does not reopen the interval: a replay
    // is refused and the sequence stays.
    let (r, t) = run(81, 80);
    r.unwrap();
    let _clock = clock(81);
    publish_index(&t, 1_000_001, 81);
    assert_eq!(
        code(entry(
            "publish_funding_interval",
            &market_accounts(&t, "interval"),
            &interval_args(0, 80, 1)
        )),
        interval
    );
    let f: FundingMarket = read(&t.h[5]);
    assert_eq!(f.sequence, 1);
}

#[test]
fn interval_refuses_a_wrong_feed_or_signer() {
    let _clock = clock(81);
    // Another feed than the market's: binding.
    {
        let mut t = fixture();
        install_feed(&mut t, 1_000_000, 80);
        let mut a = market_accounts(&t, "interval");
        a[4] = fixtures::info(
            Pubkey::new_from_array([0x5a; 32]),
            vega_oracle::ID,
            crate::oracle_feed::fixture::feed_bytes(1_000_000, 80, 1_000_000, 80),
        );
        assert_eq!(
            code(entry(
                "publish_funding_interval",
                &a,
                &interval_args(0, 80, 1)
            )),
            u32::from(
                crate::instructions::admin::clearing_funding_state::FundingAdmissionError::Binding
            )
        );
    }
    // The market's address but owned by Vega (the removed self-published layout) or another program.
    for owner in [crate::ID, Pubkey::new_from_array([0x5b; 32])] {
        let mut t = fixture();
        install_feed(&mut t, 1_000_000, 80);
        let key = *t.h[4].key;
        t.h[4] = fixtures::info(
            key,
            owner,
            crate::oracle_feed::fixture::feed_bytes(1_000_000, 80, 1_000_000, 80),
        );
        assert_eq!(
            code(entry(
                "publish_funding_interval",
                &market_accounts(&t, "interval"),
                &interval_args(0, 80, 1)
            )),
            u32::from(crate::errors::VegaError::InvalidOracle)
        );
    }
    // A feed in another exponent.
    {
        let mut t = fixture();
        install_feed(&mut t, 1_000_000, 80);
        t.h[4].try_borrow_mut_data().unwrap()[crate::oracle_feed::OFF_EXPO] = (-8i8) as u8;
        assert_eq!(
            code(entry(
                "publish_funding_interval",
                &market_accounts(&t, "interval"),
                &interval_args(0, 80, 1)
            )),
            u32::from(crate::errors::VegaError::InvalidOracle)
        );
    }
    // Only the ADL key signs: another key and the config authority are refused.
    for other in [0, 1] {
        let mut t = fixture();
        install_feed(&mut t, 1_000_000, 80);
        let mut a = market_accounts(&t, "interval");
        a[5] = if other == 0 {
            signer_key(Pubkey::new_from_array([0x5c; 32]))
        } else {
            signer(&t.g[0])
        };
        assert_eq!(
            code(entry(
                "publish_funding_interval",
                &a,
                &interval_args(0, 80, 1)
            )),
            u32::from(crate::errors::VegaError::Unauthorized)
        );
    }
    // No fallback: with no ADL key the config authority is refused too.
    {
        let mut t = fixture();
        install_feed(&mut t, 1_000_000, 80);
        fixtures::edit::<VegaState>(&t.g[0], |r| r.adl_authority = Pubkey::default());
        let mut a = market_accounts(&t, "interval");
        a[5] = signer(&t.g[0]);
        assert_eq!(
            code(entry(
                "publish_funding_interval",
                &a,
                &interval_args(0, 80, 1)
            )),
            u32::from(crate::errors::VegaError::Unauthorized)
        );
    }
}

#[test]
fn funding_pauses_real_entry_positive_preserves_tail_and_roles() {
    // Install the clock stub here: without it this test passed only when an
    // earlier test on the same thread had left one in place.
    let _clock = clock(81);
    let t = fixture();
    let root = wr(&t.g[0]);
    let before = root.try_borrow_data().unwrap().to_vec();
    entry(
        "set_funding_pauses",
        &[root.clone(), signer(&root)],
        &[1, 1],
    )
    .unwrap();
    let r: VegaState = read(&root);
    assert!(r.paused && r.global_pause);
    entry(
        "set_funding_pauses",
        &[root.clone(), signer(&root)],
        &[0, 0],
    )
    .unwrap();
    // Only the unpause time moved: lifting the global pause records it.
    let r: VegaState = read(&root);
    assert_eq!(
        (r.paused, r.global_pause, r.global_unpaused_ts),
        (false, false, 81)
    );
    let mut expected = before.clone();
    let at = VegaState::GLOBAL_UNPAUSED_TS_OFFSET;
    expected[at..at + 8].copy_from_slice(&81i64.to_le_bytes());
    assert_eq!(*root.try_borrow_data().unwrap(), expected.as_slice());
}

// Governed funding-cap regressions; all older registrations remain above.
#[cfg(test)]
#[path = "clearing_funding_rate_cap_tests.rs"]
mod clearing_funding_rate_cap_tests;

// Publisher and config-key separation; every older registration is retained.
#[cfg(test)]
#[path = "clearing_publisher_keeper_role_tests.rs"]
mod clearing_publisher_keeper_role_tests;
