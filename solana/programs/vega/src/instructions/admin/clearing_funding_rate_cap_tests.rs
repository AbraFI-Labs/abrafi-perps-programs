//! Governed funding-rate cap: config setter and publisher regressions.
//!
//! These tests use the maintained generated Anchor entry and real publisher.
//! The native allocation fixture and Clock are synthetic, not signed-bank,
//! on-chain governance, rent, SBF, or funding-origin evidence. Run serially.
//!
//! The proposed parameter is embedded in PerpMarket's EXISTING 32-byte allocation
//! pad: version:u8, cap_bps:u64 LE, revision:u64 LE, reserved:[u8;15]. Zero pad
//! means legacy/default 10 bps. A cap of 0 means zero ONLY, not the default.
//! No old prefix field, allocation length, market PDA, or financial state moves.
//! This test-local encoder is a wire expectation, NOT a production cap reader.
//! Authenticated compact legacy market prefixes must keep their old behavior.
use super::*;
use anchor_lang::solana_program::program_error::ProgramError;

const PAD_LEN: usize = 32;
const CAP_VERSION: u8 = 1;
const DEFAULT_BPS: u64 = 10;
// Representation bound only; this is NOT a Risk operating recommendation.
// bps*100 and BOTH signed rate endpoints must fit i64. Every price*rate and
// cumulative index/sequence operation remains checked in the real publisher.
const MAX_REPRESENTABLE_BPS: u64 = (i64::MAX as u64) / 100;
const PUBLISH: &str = "publish_funding_interval";
const SET: &str = "set_funding_rate_cap";

// The cap region sits right after the canonical prefix; the market's rules
// region follows it to the end of the allocation.
fn pad_at() -> usize {
    crate::instructions::admin::clearing_funding_rate_cap::PREFIX_LEN
}

fn raw(a: &AccountInfo) -> Vec<u8> {
    a.try_borrow_data().unwrap().to_vec()
}

fn parameter_bytes(cap_bps: u64, revision: u64) -> [u8; PAD_LEN] {
    let mut b = [0; PAD_LEN];
    b[0] = CAP_VERSION;
    b[1..9].copy_from_slice(&cap_bps.to_le_bytes());
    b[9..17].copy_from_slice(&revision.to_le_bytes());
    b
}

fn seed_parameter(t: &fixtures::T, cap_bps: u64, revision: u64) {
    // PRESTART synthetic schema input. This is not a successful Config write.
    let mut b = t.h[3].try_borrow_mut_data().unwrap();
    assert_eq!(b.len(), PerpMarket::LEN);
    assert!(b[pad_at()..pad_at() + PAD_LEN].iter().all(|v| *v == 0));
    b[pad_at()..pad_at() + PAD_LEN].copy_from_slice(&parameter_bytes(cap_bps, revision));
}

fn fresh() -> fixtures::T {
    let mut t = fixture();
    // The market's vega-oracle feed holds the endpoint index.
    install_feed(&mut t, 1_000_000_000, 80);
    t
}

fn interval(sequence: u64, endpoint: i64, rate: i64) -> Vec<u8> {
    [
        7u64.to_le_bytes(),
        sequence.to_le_bytes(),
        endpoint.to_le_bytes(),
        rate.to_le_bytes(),
    ]
    .concat()
}

fn set_payload(expected_revision: u64, cap_bps: u64) -> Vec<u8> {
    [expected_revision.to_le_bytes(), cap_bps.to_le_bytes()].concat()
}

fn set_accounts(t: &fixtures::T) -> Vec<AccountInfo<'static>> {
    // Fixed ABI proposal: canonical root RO, canonical market W, Config signer.
    // No System CPI, rent payer, optional policy, or mutable root is needed.
    vec![t.g[0].clone(), wr(&t.h[3]), signer(&t.g[0])]
}

fn complete(t: &fixtures::T, a: &[AccountInfo<'static>]) -> Vec<AccountInfo<'static>> {
    let mut all = t.all();
    all.extend_from_slice(a);
    all
}

fn refused_unchanged(
    t: &fixtures::T,
    name: &str,
    a: &[AccountInfo<'static>],
    args: &[u8],
) -> ProgramError {
    let all = complete(t, a);
    let before = fixtures::envelope(&all);
    let result = entry(name, a, args);
    let after = fixtures::envelope(&all);
    assert!(
        result.is_err(),
        "{name} accepted forbidden input: {result:?}"
    );
    assert_eq!(
        after, before,
        "{name} refusal changed full native envelopes"
    );
    result.unwrap_err()
}

fn successful_publication(t: &fixtures::T, a: &[AccountInfo<'static>], rate: i64) {
    let f: FundingMarket = read(&t.h[5]);
    let all = complete(t, a);
    let before = fixtures::envelope(&all);
    let result = entry(PUBLISH, a, &interval(f.sequence, 80, rate));
    // Preserve the no-write assertion on baseline expected-success refusals.
    if result.is_err() {
        assert_eq!(fixtures::envelope(&all), before);
    }
    assert_eq!(
        result,
        Ok(()),
        "actual publisher must consume governed cap, rate={rate}"
    );
    let mut expected_f = f;
    expected_f.index_numerator = expected_f
        .index_numerator
        .checked_add(1_000_000_000i128.checked_mul(i128::from(rate)).unwrap())
        .unwrap();
    expected_f.sequence = expected_f.sequence.checked_add(1).unwrap();
    expected_f.interval_end = 80;
    let mut encoded = Vec::new();
    expected_f.try_serialize(&mut encoded).unwrap();
    let mut expected = before;
    for row in &mut expected {
        if row.0 == t.h[5].key() {
            row.7 = encoded.clone();
        }
        // The pool counts the publication (`funding_publications`, the 8 bytes
        // before its trailing `listed_markets` counter,
        // `isolated_opens_enabled` flag, `adl_deferred_backing` and
        // `aggregate_shares`).
        if row.0 == t.g[1].key() {
            let end = row.7.len() - 11 - 16;
            let count = u64::from_le_bytes(row.7[end - 8..end].try_into().unwrap()) + 1;
            row.7[end - 8..end].copy_from_slice(&count.to_le_bytes());
        }
    }
    assert_eq!(fixtures::envelope(&all), expected,
        "only exact index/sequence/endpoint bytes may change; root/roles/cash/positions/config stay intact");
}

fn successful_set(t: &fixtures::T, expected_revision: u64, cap_bps: u64) {
    let a = set_accounts(t);
    let all = complete(t, &a);
    let before = fixtures::envelope(&all);
    let result = entry(SET, &a, &set_payload(expected_revision, cap_bps));
    if result.is_err() {
        assert_eq!(fixtures::envelope(&all), before);
    }
    assert_eq!(
        result,
        Ok(()),
        "actual Config-authority update must succeed before negative controls"
    );
    let mut expected = before;
    let bytes = parameter_bytes(cap_bps, expected_revision.checked_add(1).unwrap());
    for row in &mut expected {
        if row.0 == t.h[3].key() {
            row.7[pad_at()..pad_at() + PAD_LEN].copy_from_slice(&bytes);
        }
    }
    assert_eq!(
        fixtures::envelope(&all),
        expected,
        "Config update must not erase active funding, cash, positions, pauses or root roles"
    );
}

fn copy_account(a: &AccountInfo<'static>, bytes: Vec<u8>) -> AccountInfo<'static> {
    let mut out = fixtures::info(a.key(), *a.owner, bytes);
    **out.try_borrow_mut_lamports().unwrap() = **a.try_borrow_lamports().unwrap();
    out.is_signer = a.is_signer;
    out.is_writable = a.is_writable;
    out.executable = a.executable;
    out.rent_epoch = a.rent_epoch;
    out
}

/// FIRST RED. Existing generated entry accepts +1 under its hardcoded 10-bps
/// default despite an authenticated in-account zero cap. No missing symbol,
/// new setter, sidecar account, or missing-instruction error can explain this.
#[test]
fn governed_zero_cap_blocks_nonzero_actual_publisher() {
    let _clock = clock(81);
    let t = fresh();
    seed_parameter(&t, 0, 1);
    let a = market_accounts(&t, "interval");
    refused_unchanged(&t, PUBLISH, &a, &interval(0, 80, 1));
}

/// Companion behavioral RED: baseline reaches its existing Interval cap refusal.
/// 400 is the directive's Price Engine capability vector, not an operating choice.
#[test]
fn governed_400_bps_exact_boundary_reaches_actual_publisher() {
    let _clock = clock(81);
    let t = fresh();
    seed_parameter(&t, 400, 1);
    successful_publication(&t, &market_accounts(&t, "interval"), 40_000);
}

#[test]
fn absent_parameter_preserves_default_signed_boundaries_and_math() {
    let _clock = clock(81);
    assert_eq!(
        crate::math::funding::MAX_FUNDING_RATE_BPS,
        DEFAULT_BPS as i64
    );
    assert_eq!(crate::math::funding::max_funding_rate_6dec(), 1_000);
    {
        for rate in [-1_000, -1, 0, 1, 1_000] {
            let t = fresh();
            assert!(raw(&t.h[3])[pad_at()..pad_at() + PAD_LEN]
                .iter()
                .all(|v| *v == 0));
            successful_publication(&t, &market_accounts(&t, "interval"), rate);
        }
        for rate in [-1_001, 1_001, i64::MIN, i64::MAX] {
            let t = fresh();
            let err = refused_unchanged(
                &t,
                PUBLISH,
                &market_accounts(&t, "interval"),
                &interval(0, 80, rate),
            );
            assert_eq!(
                err,
                ProgramError::Custom(7801),
                "preserve legacy Interval refusal"
            );
        }
    }
}

#[test]
fn governed_zero_default_offsession_crypto_and_numeric_bounds() {
    let _clock = clock(81);
    {
        for bps in [0, 1, 10, 50, 400, MAX_REPRESENTABLE_BPS] {
            let cap = i64::try_from(bps.checked_mul(100).unwrap()).unwrap();
            for rate in [-cap, 0, cap] {
                let t = fresh();
                seed_parameter(&t, bps, 1);
                successful_publication(&t, &market_accounts(&t, "interval"), rate);
            }
            for rate in [-cap - 1, cap + 1, i64::MIN, i64::MAX] {
                let t = fresh();
                seed_parameter(&t, bps, 1);
                let err = refused_unchanged(
                    &t,
                    PUBLISH,
                    &market_accounts(&t, "interval"),
                    &interval(0, 80, rate),
                );
                assert_eq!(
                    err,
                    ProgramError::Custom(7801),
                    "rate outside inclusive cap: bps={bps}, rate={rate}"
                );
            }
        }
    }
}

#[test]
fn config_update_then_same_publisher_preserves_active_history() {
    let _clock = clock(81);
    {
        let t = fresh();
        // The fixture already has nonzero funding index and an occupied portfolio.
        assert_ne!(read::<FundingMarket>(&t.h[5]).index_numerator, 0);
        successful_set(&t, 0, 400);
        successful_set(&t, 1, 50);
        successful_set(&t, 2, 0);
        refused_unchanged(
            &t,
            PUBLISH,
            &market_accounts(&t, "interval"),
            &interval(0, 80, 1),
        );
        // Returning to ten is an explicit update, never an erase/reset to absent.
        successful_set(&t, 3, 10);
        successful_publication(&t, &market_accounts(&t, "interval"), -1_000);
    }
}

#[test]
fn config_authority_only_not_adl_or_unsigned() {
    let _clock = clock(81);
    {
        let t = fresh();
        let adl = Pubkey::new_unique();
        fixtures::edit::<VegaState>(&t.g[0], |s| {
            s.adl_authority = adl;
        });
        successful_set(&t, 0, 50);
        for wrong in [adl, Pubkey::new_unique()] {
            let mut a = set_accounts(&t);
            a[2] = fixtures::info(wrong, anchor_lang::system_program::ID, vec![]);
            a[2].is_signer = true;
            let e = refused_unchanged(&t, SET, &a, &set_payload(1, 400));
            let unauthorized: ProgramError = error!(crate::errors::VegaError::Unauthorized).into();
            assert_eq!(e, unauthorized);
        }
        let mut a = set_accounts(&t);
        a[2].is_signer = false;
        refused_unchanged(&t, SET, &a, &set_payload(1, 400));
        successful_set(&t, 1, 400);
    }
}

#[test]
fn config_bps_conversion_bounds_zero_and_revision_cas() {
    let _clock = clock(81);
    let t = fresh();
    successful_set(&t, 0, MAX_REPRESENTABLE_BPS);
    for bps in [MAX_REPRESENTABLE_BPS + 1, i64::MAX as u64, u64::MAX] {
        // u64::MAX is also the exact raw wire from (-1i64).to_le_bytes().
        // It must not wrap/sign-convert into a usable cap.
        refused_unchanged(&t, SET, &set_accounts(&t), &set_payload(1, bps));
    }
    for stale in [0, 2, u64::MAX] {
        refused_unchanged(&t, SET, &set_accounts(&t), &set_payload(stale, 10));
    }
    successful_set(&t, 1, 0);
    // An identical successful wire is stale, including zero and equal values.
    refused_unchanged(&t, SET, &set_accounts(&t), &set_payload(1, 0));
    successful_set(&t, 2, 0);
    assert_eq!(
        raw(&t.h[3])[pad_at()..pad_at() + PAD_LEN],
        parameter_bytes(0, 3)
    );
}

#[test]
fn revision_overflow_fails_without_erasing_parameter_or_finances() {
    let _clock = clock(81);
    let t = fresh();
    seed_parameter(&t, 50, u64::MAX);
    // Read use does not increment a configuration revision.
    successful_publication(&t, &market_accounts(&t, "interval"), 5_000);
    refused_unchanged(&t, SET, &set_accounts(&t), &set_payload(u64::MAX, 400));
}

#[test]
fn publisher_retains_index_sequence_and_interval_overflow_checks() {
    let _clock = clock(81);
    {
        // A positive control first prevents missing cap support hiding failures.
        let t = fresh();
        seed_parameter(&t, 400, 1);
        successful_publication(&t, &market_accounts(&t, "interval"), 40_000);
        for mode in 0..7 {
            let t = fresh();
            seed_parameter(&t, 400, 1);
            let (mut sequence, mut endpoint, mut rate) = (0, 80, 40_000);
            match mode {
                0 => fixtures::edit::<FundingMarket>(&t.h[5], |f| f.index_numerator = i128::MAX),
                1 => {
                    fixtures::edit::<FundingMarket>(&t.h[5], |f| f.index_numerator = i128::MIN);
                    rate = -40_000;
                }
                2 => {
                    fixtures::edit::<FundingMarket>(&t.h[5], |f| f.sequence = u64::MAX);
                    sequence = u64::MAX;
                }
                3 => sequence = 1,
                4 => endpoint = 79,
                5 => endpoint = 110,
                _ => {
                    fixtures::edit::<FundingMarket>(&t.h[5], |f| f.interval_end = i64::MAX);
                    endpoint = i64::MIN;
                }
            }
            refused_unchanged(
                &t,
                PUBLISH,
                &market_accounts(&t, "interval"),
                &interval(sequence, endpoint, rate),
            );
        }
    }
}

#[test]
fn malformed_parameter_never_falls_back_even_for_zero_rate() {
    let _clock = clock(81);
    let healthy = fresh();
    seed_parameter(&healthy, 400, 1);
    successful_publication(&healthy, &market_accounts(&healthy, "interval"), 40_000);
    for mode in 0..6 {
        let t = fresh();
        seed_parameter(&t, 400, 1);
        {
            let mut b = t.h[3].try_borrow_mut_data().unwrap();
            let pad = &mut b[pad_at()..pad_at() + PAD_LEN];
            match mode {
                0 => pad[0] = 0, // absence is ALL zero, never tag-only
                1 => pad[0] = 2,
                2 => pad[9..17].fill(0), // a stored cap cannot have revision zero
                3 => pad[1..9].copy_from_slice(&(MAX_REPRESENTABLE_BPS + 1).to_le_bytes()),
                4 => pad[17] = 1,
                _ => pad[31] = 1,
            }
        }
        refused_unchanged(
            &t,
            PUBLISH,
            &market_accounts(&t, "interval"),
            &interval(0, 80, 0),
        );
        refused_unchanged(&t, SET, &set_accounts(&t), &set_payload(1, 50));
    }
}

#[test]
fn cross_market_config_and_publication_are_isolated() {
    let _clock = clock(81);
    let t = fresh();
    successful_set(&t, 0, 400);
    // Build a separate canonical market/funding target in the SAME root/pool
    // graph at synthetic genesis; no independent clone can hide scope leakage.
    let mut m: PerpMarket = read(&t.h[3]);
    m.market_index = 2;
    let (mk, mb) = Pubkey::find_program_address(&[b"perp_market", &2u16.to_le_bytes()], &crate::ID);
    m.bump = mb;
    let mut b = Vec::new();
    m.try_serialize(&mut b).unwrap();
    b.resize(PerpMarket::LEN, 0);
    b[pad_at()..pad_at() + PAD_LEN].fill(0); // other market has absent config at synthetic genesis
    let ma = fixtures::info(mk, crate::ID, b);
    let mut f: FundingMarket = read(&t.h[5]);
    f.perp_market = mk;
    let (fk, fb) = Pubkey::find_program_address(
        &[b"funding_market", t.g[1].key.as_ref(), mk.as_ref()],
        &crate::ID,
    );
    f.bump = fb;
    let mut b = Vec::new();
    f.try_serialize(&mut b).unwrap();
    let fa = fixtures::info(fk, crate::ID, b);
    let mut a = market_accounts(&t, "interval");
    a[1] = ma.clone();
    a[3] = wr(&fa);
    // Configured first market cannot raise another market's absent default.
    refused_unchanged(&t, PUBLISH, &a, &interval(0, 80, 40_000));
    let before = fixtures::envelope(&complete(&t, &a));
    entry(PUBLISH, &a, &interval(0, 80, 1_000)).unwrap();
    let after = fixtures::envelope(&complete(&t, &a));
    for (before, after) in before.iter().zip(&after) {
        // The funding market and the pool's publication counter move.
        if before.0 != fk && before.0 != t.g[1].key() {
            assert_eq!(after, before);
        }
    }
    assert_eq!(
        read::<FundingMarket>(&fa).index_numerator,
        1_000_000_000_010
    );
    // A market-1 config with market-2 funding identity must be rejected, not
    // selected by index/order/remaining-account coincidence.
    let mut a = market_accounts(&t, "interval");
    a[3] = wr(&fa);
    refused_unchanged(&t, PUBLISH, &a, &interval(0, 80, 40_000));
    successful_publication(&t, &market_accounts(&t, "interval"), 40_000);
}

#[test]
fn config_and_publisher_reject_root_market_schema_and_identity_substitution() {
    let _clock = clock(81);
    for mode in 0..14 {
        let t = fresh();
        successful_set(&t, 0, 50);
        let mut set = set_accounts(&t);
        let mut publish = market_accounts(&t, "interval");
        match mode {
            0 => {
                let k = Box::leak(Box::new(Pubkey::new_unique()));
                set[0].key = k;
                publish[0].key = k;
            }
            1 => fixtures::edit::<PerpMarket>(&t.h[3], |m| m.vega_state = Pubkey::new_unique()),
            2 => fixtures::edit::<PerpMarket>(&t.h[3], |m| m.market_index = 2),
            3 => fixtures::edit::<PerpMarket>(&t.h[3], |m| m.bump ^= 1),
            4 => {
                let k = Box::leak(Box::new(Pubkey::new_unique()));
                set[1].key = k;
                publish[1].key = k;
            }
            5 => {
                let o = Box::leak(Box::new(anchor_lang::system_program::ID));
                set[1].owner = o;
                publish[1].owner = o;
            }
            6 => {
                set[1].executable = true;
                publish[1].executable = true;
            }
            7 => {
                set[1].is_signer = true;
                publish[1].is_signer = true;
            }
            8 => t.h[3].try_borrow_mut_data().unwrap()[0] ^= 1,
            9 | 10 => {
                let mut b = raw(&t.h[3]);
                b.resize(
                    if mode == 9 {
                        PerpMarket::LEN - 1
                    } else {
                        PerpMarket::LEN + 1
                    },
                    0,
                );
                set[1] = copy_account(&set[1], b.clone());
                publish[1] = copy_account(&publish[1], b);
            }
            11 => {
                set[1].lamports = set[0].lamports.clone();
                publish[1].lamports = publish[0].lamports.clone();
            }
            12 => {
                set[1].data = set[0].data.clone();
                publish[1].data = publish[0].data.clone();
            }
            _ => {
                let extra = fixtures::info(Pubkey::new_unique(), crate::ID, vec![]);
                set.push(extra.clone());
                publish.push(extra);
            }
        }
        refused_unchanged(&t, SET, &set, &set_payload(1, 400));
        refused_unchanged(&t, PUBLISH, &publish, &interval(0, 80, 0));
    }
    // There is only one canonical [b"vega"] root per program. These are
    // cross-root substitution controls, not two independently valid roots.
}

#[test]
fn current_config_rotation_not_stale_signer_and_no_pause_bypass() {
    let _clock = clock(81);
    let t = fresh();
    successful_set(&t, 0, 50);
    let old_set = set_accounts(&t);
    let old: VegaState = read(&t.g[0]);
    let next = Pubkey::new_unique();
    let args = [next.as_ref(), old.authority.as_ref()].concat();
    // Two steps: the old authority proposes, the new key accepts.
    let config = protocol_config_info(&t.g[0], Pubkey::default());
    entry(
        "set_config_authority",
        &[t.g[0].clone(), config.clone(), signer(&t.g[0])],
        &args,
    )
    .unwrap();
    entry(
        "accept_config_authority",
        &[wr(&t.g[0]), config, signer_key(next)],
        &[],
    )
    .unwrap();
    refused_unchanged(&t, SET, &old_set, &set_payload(1, 400));
    successful_set(&t, 1, 400);
    // The global pause stops the funding crank; the soft pause does not
    // (liquidation needs fresh funding while trading is soft-paused).
    for pauses in [[0, 1], [1, 1]] {
        entry(
            "set_funding_pauses",
            &[wr(&t.g[0]), signer(&t.g[0])],
            &pauses,
        )
        .unwrap();
        refused_unchanged(
            &t,
            PUBLISH,
            &market_accounts(&t, "interval"),
            &interval(0, 80, 0),
        );
    }
    entry(
        "set_funding_pauses",
        &[wr(&t.g[0]), signer(&t.g[0])],
        &[1, 0],
    )
    .unwrap();
    successful_publication(&t, &market_accounts(&t, "interval"), 40_000);
}

#[test]
fn mutable_transaction_union_is_not_extra_config_authority() {
    let _clock = clock(81);
    let t = fresh();
    successful_set(&t, 0, 400);
    let mut a = market_accounts(&t, "interval");
    for ai in &mut a {
        ai.is_writable = true;
    }
    successful_publication(&t, &a, 40_000);
    let mut a = set_accounts(&t);
    for ai in &mut a {
        ai.is_writable = true;
    }
    entry(SET, &a, &set_payload(1, 50)).unwrap();
    // The market write privilege is required even if other roles are promoted.
    let mut a = set_accounts(&t);
    a[1].is_writable = false;
    refused_unchanged(&t, SET, &a, &set_payload(2, 400));
}

#[test]
fn original_allocated_and_compact_market_consumers_remain_compatible() {
    let _clock = clock(81);
    let t = fresh();
    // The allocated and the compact market both decode, before and after a
    // nonzero versioned configuration.
    let _: PerpMarket = read(&t.h[3]);
    let compact = copy_account(&t.h[3], raw(&t.h[3])[..pad_at()].to_vec());
    let _: PerpMarket = read(&compact);
    successful_set(&t, 0, 400);
    let _: PerpMarket = read(&t.h[3]);
    fixtures::set_cash(&t.h[0], 300_000_000_000_000);
    successful_publication(&t, &market_accounts(&t, "interval"), 0);
    assert_eq!(
        raw(&t.h[3])[pad_at()..pad_at() + PAD_LEN],
        parameter_bytes(400, 1)
    );
}

#[test]
fn configured_publisher_keeps_authority_epoch_oracle_and_freshness_guards() {
    let _clock = clock(81);
    let positive = fresh();
    seed_parameter(&positive, 400, 1);
    successful_publication(&positive, &market_accounts(&positive, "interval"), 40_000);
    for mode in 0..11 {
        let t = fresh();
        seed_parameter(&t, 400, 1);
        let mut a = market_accounts(&t, "interval");
        let mut args = interval(0, 80, 0);
        match mode {
            0 => a[5].is_signer = false,
            1 => a[5].key = Box::leak(Box::new(Pubkey::new_unique())),
            2 => args[..8].copy_from_slice(&8u64.to_le_bytes()),
            3 => fixtures::edit::<FundingMarket>(&t.h[5], |f| f.epoch = 8),
            4 => fixtures::edit::<FundingMarket>(&t.h[5], |f| f.pool = Pubkey::new_unique()),
            5 => fixtures::edit::<FundingMarket>(&t.h[5], |f| f.perp_market = Pubkey::new_unique()),
            6 => fixtures::edit::<CashPool>(&t.g[1], |p| p.vega_state = Pubkey::new_unique()),
            7 => publish_index(&t, 1_000_000_000, 79),
            8 => a[4].owner = Box::leak(Box::new(anchor_lang::system_program::ID)),
            9 => fixtures::edit::<PerpMarket>(&t.h[3], |m| m.active = false),
            _ => a[3].is_writable = false,
        }
        refused_unchanged(&t, PUBLISH, &a, &args);
    }
    // A late crank is allowed, but only on an index that is still fresh: the
    // endpoint index (stamped 80) read long after the endpoint is stale.
    let t = fresh();
    seed_parameter(&t, 400, 1);
    drop(_clock);
    let _aged = clock(80 + 3_600);
    assert_eq!(
        refused_unchanged(
            &t,
            PUBLISH,
            &market_accounts(&t, "interval"),
            &interval(0, 80, 0),
        ),
        ProgramError::Custom(6000 + crate::errors::VegaError::OracleStale as u32)
    );
}

#[test]
fn cap_setter_does_not_open_legacy_domains_or_reallocate_compact_markets() {
    let _clock = clock(81);
    let positive = fresh();
    successful_set(&positive, 0, 400);
    for domain in [0, 1, 3, 255] {
        let t = fresh();
        t.g[0].try_borrow_mut_data().unwrap()[crate::accounting_version::DOMAIN_TAIL_OFFSET] =
            domain;
        refused_unchanged(&t, SET, &set_accounts(&t), &set_payload(0, 400));
    }
    {
        let t = fresh();
        let compact = copy_account(&t.h[3], raw(&t.h[3])[..pad_at()].to_vec());
        let mut a = market_accounts(&t, "interval");
        a[1] = compact.clone();
        // Exactly the old six-account publisher/compact-prefix default behavior.
        successful_publication(&t, &a, 1_000);
        let mut a = set_accounts(&t);
        a[1] = wr(&compact);
        refused_unchanged(&t, SET, &a, &set_payload(0, 400));
        assert_eq!(compact.data_len(), pad_at());
    }
}

/// The cap setter writes only the cap region: a written rules region after it
/// survives every set byte for byte, and a market whose rules region is
/// malformed is refused unchanged.
#[test]
fn cap_setter_preserves_the_rules_region() {
    use crate::state::market_rules::{self, DesignatedMaker, MarketRules, MarketStatus};
    let _clock = clock(81);
    let t = fresh();
    let rules = MarketRules {
        status: MarketStatus::Active,
        status_changed_ts: 0,
        tick: 10_000,
        min_notional: 10_000_000,
        customer_cap_bps: 2_000,
        max_fill_deviation_bps: 500,
        max_ioc_lifetime_secs: 60,
        dmm_maker_fee_ppm: -50,
        revision: 4,
        fee_revision: 1,
        designated_count: 1,
        designated: [
            DesignatedMaker {
                trader_account: Pubkey::new_from_array([5; 32]),
                allocation_notional: 9,
            },
            DesignatedMaker::default(),
            DesignatedMaker::default(),
            DesignatedMaker::default(),
        ],
        mm_window_base_bps: 0,
        mm_window_start_ts: 0,
    };
    market_rules::write_rules(&mut t.h[3].try_borrow_mut_data().unwrap(), &rules).unwrap();
    let region = raw(&t.h[3])[market_rules::RULES_OFFSET..].to_vec();
    successful_set(&t, 0, 400);
    successful_set(&t, 1, 6);
    let after = raw(&t.h[3]);
    assert_eq!(after[market_rules::RULES_OFFSET..], region[..]);
    assert_eq!(after[pad_at()..pad_at() + PAD_LEN], parameter_bytes(6, 2));
    assert_eq!(market_rules::read_rules(&after).unwrap(), rules);
    // A malformed rules region makes the market unreadable to the setter.
    t.h[3].try_borrow_mut_data().unwrap()[PerpMarket::LEN - 1] = 1;
    refused_unchanged(&t, SET, &set_accounts(&t), &set_payload(2, 10));
}
