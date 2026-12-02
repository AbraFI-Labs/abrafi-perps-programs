//! Funding publisher role: the keeper key publishes; config, unrelated and unsigned keys are refused.
//! All calls below enter the real generated crate::entry via the retained helper.
//! The only syscall substitution is the retained synthetic Clock (81).
//! Synthetic EMPTY genesis is constructed before any entry call. In particular,
//! no earned debt/READY history is copied and no installed root role is patched.
//! These native tests do not establish bank signatures, origin, CPI or rollback.
use super::{clock, entry, read, wr};
use crate::{
    accounting_version::{DOMAIN_TAIL_OFFSET, EXTENDED_ROOT_LEN, LEGACY_PREFIX_LEN},
    errors::VegaError,
    test_support as fixtures,
    state::funding::{FundingMarket, CashPool},
    state::{CollateralConfig, CollateralKind, PerpMarket, VegaState},
};
use anchor_lang::{prelude::*, solana_program::program_error::ProgramError};

type Envelope = (Pubkey, Pubkey, u64, bool, bool, bool, u64, Vec<u8>);
const EPOCH: u64 = 7;
const NOW: i64 = 81;

fn zero<T: AccountDeserialize>() -> T {
    T::try_deserialize_unchecked(&mut &[0u8; 20_000][..]).unwrap()
}

fn bytes<T: AnchorSerialize>(args: T) -> Vec<u8> {
    args.try_to_vec().unwrap()
}

fn serialized<T: AccountSerialize>(value: &T, size: usize) -> Vec<u8> {
    let mut out = Vec::new();
    value.try_serialize(&mut out).unwrap();
    assert!(out.len() <= size);
    out.resize(size, 0);
    out
}

fn installed<T: AccountSerialize>(key: Pubkey, value: &T, size: usize) -> AccountInfo<'static> {
    fixtures::info(key, crate::ID, serialized(value, size))
}

fn patched<T: AccountDeserialize + AccountSerialize>(
    a: &AccountInfo,
    change: impl FnOnce(&mut T),
) -> Vec<u8> {
    let mut value: T = read(a);
    change(&mut value);
    let mut prefix = Vec::new();
    value.try_serialize(&mut prefix).unwrap();
    let mut out = a.try_borrow_data().unwrap().to_vec();
    assert!(prefix.len() <= out.len());
    out[..prefix.len()].copy_from_slice(&prefix);
    out
}

fn pda(seeds: &[&[u8]]) -> (Pubkey, u8) {
    Pubkey::find_program_address(seeds, &crate::ID)
}

fn signed(key: Pubkey) -> AccountInfo<'static> {
    let mut a = fixtures::info(key, anchor_lang::system_program::ID, vec![]);
    a.is_signer = true;
    a
}

fn unauthorized() -> ProgramError {
    anchor_lang::error::Error::from(VegaError::Unauthorized).into()
}

fn unsigned() -> ProgramError {
    anchor_lang::error::Error::from(anchor_lang::error::ErrorCode::AccountNotSigner).into()
}

struct Genesis {
    config: Pubkey,
    keeper: Pubkey,
    treasury: Pubkey,
    root: AccountInfo<'static>,
    pool: AccountInfo<'static>,
    market: AccountInfo<'static>,
    funding: AccountInfo<'static>,
    collateral: AccountInfo<'static>,
    mint: AccountInfo<'static>,
    oracle: AccountInfo<'static>,
    collateral_oracle: AccountInfo<'static>,
}

impl Genesis {
    fn new(domain: u8, keeper_set: bool, oracle_time: i64) -> Self {
        let config = Pubkey::new_unique();
        let keeper = Pubkey::new_unique();
        let treasury = Pubkey::new_unique();
        assert_ne!(config, keeper);
        assert_ne!(treasury, keeper);
        assert_ne!(treasury, config);
        let quote = Pubkey::new_unique();
        let mint_key = Pubkey::new_unique();
        let oracle_key = Pubkey::new_unique();
        let collateral_oracle_key = Pubkey::new_unique();
        let (root_key, root_bump) = pda(&[b"vega"]);
        let mut root: VegaState = zero();
        root.authority = config;
        root.adl_authority = if keeper_set {
            keeper
        } else {
            Pubkey::default()
        };
        root.settlement_mint = quote;
        root.bump = root_bump;
        // Role bytes and domain are installed once, before any program invocation.
        let mut root_bytes = serialized(&root, LEGACY_PREFIX_LEN);
        root_bytes.push(domain);
        assert_eq!(root_bytes.len(), EXTENDED_ROOT_LEN);
        assert_eq!(root_bytes[DOMAIN_TAIL_OFFSET], domain);
        let root = fixtures::info(root_key, crate::ID, root_bytes);

        let (pool_key, pool_bump) = pda(&[
            b"cash_pool",
            root_key.as_ref(),
            quote.as_ref(),
            &EPOCH.to_le_bytes(),
        ]);
        let mut pool: CashPool = zero();
        pool.version = crate::state::CASH_POOL_VERSION;
        pool.units = 1;
        pool.epoch = EPOCH;
        pool.vega_state = root_key;
        pool.quote_mint = quote;
        pool.vault_ledger = pda(&[b"vault", quote.as_ref()]).0;
        pool.vault_token_account = Pubkey::new_unique();
        pool.bump = pool_bump;
        let pool = installed(pool_key, &pool, crate::state::funding::CashPool::LEN);

        let (market_key, market_bump) = pda(&[b"perp_market", &1u16.to_le_bytes()]);
        let mut market: PerpMarket = zero();
        market.vega_state = root_key;
        market.market_index = 1;
        market.oracle = oracle_key;
        market.active = true;
        market.bump = market_bump;
        market.funding_period_secs = 30;
        market.oracle_max_staleness_secs = 30;
        market.oracle_max_conf_bps = 200;
        market.initial_margin_bps = 1000;
        market.maintenance_margin_bps = 500;
        market.published_twap_6dec = 1_000_000_000;
        market.published_twap_ts = 50;
        let market = installed(market_key, &market, PerpMarket::LEN);

        let (funding_key, funding_bump) =
            pda(&[b"funding_market", pool_key.as_ref(), market_key.as_ref()]);
        let mut funding: FundingMarket = zero();
        funding.version = 2;
        funding.units = 1;
        funding.epoch = EPOCH;
        funding.pool = pool_key;
        funding.perp_market = market_key;
        funding.index_numerator = 10;
        funding.interval_end = 50;
        funding.bump = funding_bump;
        let funding = installed(funding_key, &funding, 115);

        let (collateral_key, collateral_bump) = pda(&[b"collateral", mint_key.as_ref()]);
        let mut collateral: CollateralConfig = zero();
        collateral.vega_state = root_key;
        collateral.mint = mint_key;
        collateral.oracle = collateral_oracle_key;
        collateral.kind = CollateralKind::SBtcaf;
        collateral.yield_index = 2_000_000;
        collateral.last_index_update = 50;
        collateral.enabled = true;
        collateral.haircut_bps = 8000;
        collateral.bump = collateral_bump;
        let collateral = installed(collateral_key, &collateral, CollateralConfig::LEN);
        let mut mint_bytes = vec![0u8; 82];
        mint_bytes[44] = 9;
        mint_bytes[45] = 1;
        let mint = fixtures::info(mint_key, crate::spl::SPL_TOKEN_PROGRAM_ID, mint_bytes);
        // The market's and the collateral's vega-oracle feeds, as published.
        let observation = |key, price, time| {
            let data = crate::oracle_feed::fixture::feed_bytes(price, time, price, time);
            fixtures::info(key, vega_oracle::ID, data)
        };
        let oracle = observation(oracle_key, 1_000_000_000, oracle_time);
        let collateral_oracle = observation(collateral_oracle_key, 2_000_000_000, 50);
        Self {
            config,
            keeper,
            treasury,
            root,
            pool,
            market,
            funding,
            collateral,
            mint,
            oracle,
            collateral_oracle,
        }
    }

    fn all(&self) -> Vec<AccountInfo<'static>> {
        vec![
            self.root.clone(),
            self.pool.clone(),
            self.market.clone(),
            self.funding.clone(),
            self.collateral.clone(),
            self.mint.clone(),
            self.oracle.clone(),
            self.collateral_oracle.clone(),
        ]
    }
}

fn expected_envelopes(before: &[Envelope], changes: &[(Pubkey, Vec<u8>)]) -> Vec<Envelope> {
    let mut expected = before.to_vec();
    for (key, data) in changes {
        let mut found = false;
        for row in &mut expected {
            if row.0 == *key {
                assert_ne!(
                    row.7, *data,
                    "positive control must actually change its target"
                );
                row.7 = data.clone();
                found = true;
            }
        }
        assert!(found, "expected target absent from complete envelope");
    }
    expected
}

fn succeeds(
    f: &Genesis,
    name: &str,
    accounts: &[AccountInfo<'static>],
    payload: &[u8],
    changes: &[(Pubkey, Vec<u8>)],
) {
    let expected_all = expected_envelopes(&fixtures::envelope(&f.all()), changes);
    let expected_call = expected_envelopes(&fixtures::envelope(accounts), changes);
    let result = entry(name, accounts, payload);
    assert_eq!(
        result,
        Ok(()),
        "{name}: genuine entry positive, not another-guard refusal"
    );
    assert_eq!(
        fixtures::envelope(&f.all()),
        expected_all,
        "{name}: whole genesis confinement"
    );
    assert_eq!(
        fixtures::envelope(accounts),
        expected_call,
        "{name}: full invocation envelope"
    );
}

fn refuses(
    f: &Genesis,
    name: &str,
    accounts: &[AccountInfo<'static>],
    payload: &[u8],
    expected: ProgramError,
) {
    let all_before = fixtures::envelope(&f.all());
    let call_before = fixtures::envelope(accounts);
    let result = entry(name, accounts, payload);
    let all_after = fixtures::envelope(&f.all());
    let call_after = fixtures::envelope(accounts);
    assert_eq!(
        result,
        Err(expected),
        "{name}: must reach the precise authorization refusal"
    );
    assert_eq!(all_after, all_before, "{name}: no genesis mutation");
    assert_eq!(call_after, call_before, "{name}: no invocation mutation");
}

/// The one price-related publisher left on Vega: the funding interval, signed
/// by the ADL key (the config key until one is assigned).
#[derive(Clone, Copy)]
enum Publisher {
    FundingInterval,
}

impl Publisher {
    fn name(self) -> &'static str {
        match self {
            Self::FundingInterval => "publish_funding_interval",
        }
    }

    fn domains(self) -> &'static [u8] {
        &[2]
    }

    fn genesis(self, domain: u8, keeper_set: bool) -> Genesis {
        // The feed's index is stamped at the interval endpoint.
        Genesis::new(domain, keeper_set, 80)
    }

    fn accounts(self, f: &Genesis, actor: Pubkey) -> Vec<AccountInfo<'static>> {
        let mut a = vec![
            f.root.clone(),
            f.market.clone(),
            wr(&f.pool),
            wr(&f.funding),
            f.oracle.clone(),
        ];
        a.push(signed(actor));
        a
    }

    fn payload(self) -> Vec<u8> {
        bytes((EPOCH, 0u64, 80i64, 1i64))
    }

    fn changes(self, f: &Genesis) -> Vec<(Pubkey, Vec<u8>)> {
        let data = patched::<FundingMarket>(&f.funding, |v| {
            v.index_numerator += i128::from(1_000_000_000u64);
            v.sequence = 1;
            v.interval_end = 80;
        });
        let pool = patched::<CashPool>(&f.pool, |p| p.funding_publications += 1);
        vec![(f.funding.key(), data), (f.pool.key(), pool)]
    }
}

#[derive(Clone, Copy)]
enum Case {
    UnsetAdlRefused,
    Keeper,
    ConfigRefused,
    UnrelatedRefused,
    UnsignedRefused,
}

fn publisher_case(op: Publisher, case: Case) {
    let _clock = clock(NOW);
    for &domain in op.domains() {
        // Every regression includes a genuine success control: the ADL key
        // (keeper) cranks.
        let control = op.genesis(domain, true);
        succeeds(
            &control,
            op.name(),
            &op.accounts(&control, control.keeper),
            &op.payload(),
            &op.changes(&control),
        );
        match case {
            // No fallback: with no ADL key set, the config authority (and any
            // other key) is refused, so the crank stops until one accepts.
            Case::UnsetAdlRefused => {
                let f = op.genesis(domain, false);
                for actor in [f.config, f.keeper, f.treasury, Pubkey::new_unique()] {
                    refuses(
                        &f,
                        op.name(),
                        &op.accounts(&f, actor),
                        &op.payload(),
                        unauthorized(),
                    );
                }
            }
            Case::Keeper => {
                let f = op.genesis(domain, true);
                succeeds(
                    &f,
                    op.name(),
                    &op.accounts(&f, f.keeper),
                    &op.payload(),
                    &op.changes(&f),
                );
            }
            Case::ConfigRefused => {
                let f = op.genesis(domain, true);
                refuses(
                    &f,
                    op.name(),
                    &op.accounts(&f, f.config),
                    &op.payload(),
                    unauthorized(),
                );
            }
            Case::UnrelatedRefused => {
                for configured in [false, true] {
                    let f = op.genesis(domain, configured);
                    for actor in [Pubkey::new_unique(), f.treasury] {
                        refuses(
                            &f,
                            op.name(),
                            &op.accounts(&f, actor),
                            &op.payload(),
                            unauthorized(),
                        );
                    }
                }
            }
            Case::UnsignedRefused => {
                for configured in [false, true] {
                    let f = op.genesis(domain, configured);
                    let mut a = op.accounts(&f, f.keeper);
                    a.last_mut().unwrap().is_signer = false;
                    refuses(&f, op.name(), &a, &op.payload(), unsigned());
                }
            }
        }
    }
}

#[test]
fn funding_interval_unset_adl_refuses_every_key() {
    publisher_case(Publisher::FundingInterval, Case::UnsetAdlRefused);
}

#[test]
fn funding_interval_keeper_succeeds() {
    publisher_case(Publisher::FundingInterval, Case::Keeper);
}

#[test]
fn funding_interval_config_refused() {
    publisher_case(Publisher::FundingInterval, Case::ConfigRefused);
}

#[test]
fn funding_interval_unrelated_refused() {
    publisher_case(Publisher::FundingInterval, Case::UnrelatedRefused);
}

#[test]
fn funding_interval_unsigned_refused() {
    publisher_case(Publisher::FundingInterval, Case::UnsignedRefused);
}

#[path = "clearing_publisher_governance_role_tests.rs"]
mod clearing_publisher_governance_role_tests;
