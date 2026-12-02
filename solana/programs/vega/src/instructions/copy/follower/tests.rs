//! Pure parts of a follower's checks and records. The instruction that
//! settles followers runs in `tests/settlement/copy_chunk.rs`.
use super::*;
use crate::clearing_core::{OrderConsumption, OrderSlots, PositionEntry};

const MARKET: Pubkey = Pubkey::new_from_array([7; 32]);

fn portfolio(quantity: i128) -> ClearingPortfolio {
    let mut wire = vec![];
    for _ in 0..32 {
        OrderConsumption::default().serialize(&mut wire).unwrap();
    }
    let mut positions = [PositionEntry::default(); 8];
    let count = if quantity == 0 {
        0
    } else {
        positions[0] = PositionEntry {
            market: MARKET,
            quantity,
            basis_numerator: quantity * 100,
            funding_index: 0,
        };
        1
    };
    ClearingPortfolio {
        version: 1,
        pool: Pubkey::new_from_array([3; 32]),
        trader_account: Pubkey::new_from_array([4; 32]),
        position_count: count,
        positions,
        order_count: 0,
        orders: OrderSlots::deserialize(&mut wire.as_slice()).unwrap(),
        bump: 1,
        cancel_through: 0,
        history_version: crate::clearing_lifecycle::HISTORY_VERSION,
        history_expiry_floor: 0,
        history_reserved: [0; 8],
        history_count: 0,
        history: crate::clearing_lifecycle::HistorySlots::default(),
        margin_version: 1,
        position_initial_margin_bps: [0; 8],
        isolated_version: 1,
        position_margin_modes: [0; 8],
        isolated_cash_numerators: [0; 8],
        isolated_initial_margin_bps: [0; 8],
    }
}

/// A portfolio holding a long of one lot in each of `markets`, in order.
fn holding(markets: &[Pubkey]) -> ClearingPortfolio {
    let mut p = portfolio(0);
    for (i, m) in markets.iter().enumerate() {
        p.positions[i] = PositionEntry {
            market: *m,
            quantity: 1,
            basis_numerator: 100,
            funding_index: 0,
        };
    }
    p.position_count = u8::try_from(markets.len()).unwrap();
    p
}

fn others(n: u8) -> Vec<Pubkey> {
    (0..n)
        .map(|i| Pubkey::new_from_array([100 + i; 32]))
        .collect()
}

#[test]
fn an_entry_into_a_new_market_is_skipped_only_when_every_slot_holds_another_market() {
    let capacity = portfolio(0).positions.len();
    assert_eq!(
        capacity, 8,
        "the wallet market limit is the kernel's slot count"
    );
    // Every slot holds another market: the entry would need a ninth.
    assert!(opens_beyond_market_limit(&holding(&others(8)), MARKET));
    // One slot free: the entry may open the slice market.
    assert!(!opens_beyond_market_limit(&holding(&others(7)), MARKET));
    assert!(!opens_beyond_market_limit(&holding(&[]), MARKET));
    // Full, but one of the eight is the slice market: no new slot is needed.
    let mut with_slice = others(7);
    with_slice.insert(3, MARKET);
    assert!(!opens_beyond_market_limit(&holding(&with_slice), MARKET));
}

/// Kernel property behind the entry check: closing the slice-market
/// position frees its slot, so an entry after an exit that closed it can
/// open the market again. The slice's exit pass itself is not exercised
/// here; the slice market was held before, so neither the planning check
/// nor the entry check skips it.
#[test]
fn kernel_frees_the_slot_when_a_close_empties_the_slice_market() {
    let mut markets = others(7);
    markets.push(MARKET);
    let mut p = holding(&markets);
    assert!(!opens_beyond_market_limit(&p, MARKET), "before the exit");
    crate::clearing_core::commit_position(
        &mut p,
        PositionEntry {
            market: MARKET,
            quantity: 0,
            basis_numerator: 0,
            funding_index: 0,
        },
        0,
    );
    assert_eq!(p.position_count, 7);
    assert!(
        !opens_beyond_market_limit(&p, MARKET),
        "after the exit closed it"
    );
    // The kernel would then accept the entry: it opens the eighth slot.
    crate::clearing_core::commit_position(
        &mut p,
        PositionEntry {
            market: MARKET,
            quantity: 1,
            basis_numerator: 100,
            funding_index: 0,
        },
        0,
    );
    assert_eq!(p.position_count, 8);
}

// ── Strategy gate, follower that leads, subscription start ──

use crate::instructions::copy::copy_mandate::CopyMode;
use crate::state::copy::{Strategy, StrategyState, STRATEGY_RESERVED, STRATEGY_VERSION};
use crate::state::{ProtocolConfig, VegaState};

fn zeroed<T: AccountDeserialize + anchor_lang::Discriminator>(len: usize) -> T {
    let mut data = vec![0u8; len];
    data[..8].copy_from_slice(T::DISCRIMINATOR);
    T::try_deserialize(&mut data.as_slice()).unwrap()
}

fn live_strategy(leader: Pubkey) -> Strategy {
    Strategy {
        version: STRATEGY_VERSION,
        vega_state: Pubkey::new_from_array([1; 32]),
        leader,
        account_index: 0,
        leader_trader_account: Pubkey::new_from_array([5; 32]),
        bump: 255,
        state: StrategyState::Live,
        authority_paused: false,
        copy_allowed: true,
        fade_allowed: false,
        eligibility_version: 2,
        published_slot: 10,
        updated_slot: 10,
        reserved: [0; STRATEGY_RESERVED],
        runs: Default::default(),
    }
}

fn subscribed(mode: CopyMode, strategy_version: u32, activated_slot: u64) -> CopyMandate {
    let mut m = zeroed::<CopyMandate>(CopyMandate::LEN);
    m.mode = mode;
    m.strategy_version = strategy_version;
    m.activated_slot = activated_slot;
    m
}

struct Keys {
    authority: Pubkey,
    settler: Pubkey,
    adl: Pubkey,
}

fn roles() -> (Keys, VegaState, ProtocolConfig) {
    let k = Keys {
        authority: Pubkey::new_unique(),
        settler: Pubkey::new_unique(),
        adl: Pubkey::new_unique(),
    };
    let mut root = zeroed::<VegaState>(VegaState::LEN);
    root.authority = k.authority;
    root.adl_authority = k.adl;
    let mut config = zeroed::<ProtocolConfig>(ProtocolConfig::LEN);
    config.settler = k.settler;
    (k, root, config)
}

#[test]
fn strategy_entry_skip_order_and_reasons() {
    use CopySkipReason as R;
    let (keys, root, config) = roles();
    let leader = Pubkey::new_unique();
    let m = subscribed(CopyMode::Copy, 2, 0);
    // Live, not held, the mandate's mode allowed, the version it started on.
    assert_eq!(
        strategy_entry_skip(&live_strategy(leader), &m, &root, &config),
        None
    );
    let cases: [(&str, fn(&mut Strategy, &mut CopyMandate, Pubkey), R); 7] = [
        ("role key", |s, _, k| s.leader = k, R::StrategyRoleKey),
        (
            "winding down",
            |s, _, _| s.state = StrategyState::WindingDown,
            R::StrategyWindingDown,
        ),
        ("held", |s, _, _| s.authority_paused = true, R::StrategyHeld),
        (
            "paused",
            |s, _, _| s.state = StrategyState::Paused,
            R::StrategyPaused,
        ),
        ("mode", |s, _, _| s.copy_allowed = false, R::StrategyMode),
        (
            "fade not allowed",
            |_, m, _| m.mode = CopyMode::Fade,
            R::StrategyMode,
        ),
        (
            "version",
            |_, m, _| m.strategy_version = 1,
            R::StrategyVersion,
        ),
    ];
    for (label, edit, want) in cases {
        let (mut s, mut mm) = (live_strategy(leader), m.clone());
        edit(&mut s, &mut mm, keys.settler);
        assert_eq!(
            strategy_entry_skip(&s, &mm, &root, &config),
            Some(want),
            "{label}"
        );
    }
    // Several at once: the first in the order wins.
    let mut s = live_strategy(keys.authority);
    s.state = StrategyState::WindingDown;
    s.authority_paused = true;
    s.copy_allowed = false;
    let old = subscribed(CopyMode::Copy, 1, 0);
    assert_eq!(
        strategy_entry_skip(&s, &old, &root, &config),
        Some(R::StrategyRoleKey)
    );
    s.leader = leader;
    assert_eq!(
        strategy_entry_skip(&s, &old, &root, &config),
        Some(R::StrategyWindingDown)
    );
    s.state = StrategyState::Paused;
    assert_eq!(
        strategy_entry_skip(&s, &old, &root, &config),
        Some(R::StrategyHeld)
    );
    s.authority_paused = false;
    assert_eq!(
        strategy_entry_skip(&s, &old, &root, &config),
        Some(R::StrategyPaused)
    );
    s.state = StrategyState::Live;
    assert_eq!(
        strategy_entry_skip(&s, &old, &root, &config),
        Some(R::StrategyMode)
    );
    s.copy_allowed = true;
    assert_eq!(
        strategy_entry_skip(&s, &old, &root, &config),
        Some(R::StrategyVersion)
    );
}

/// The mandate-free part of the gate, read when a slice opens: the strategy's
/// own reasons in the same order, and none of the mandate's (mode, version).
#[test]
fn strategy_skip_is_the_gate_without_the_mandate() {
    use CopySkipReason as R;
    let (keys, root, config) = roles();
    let leader = Pubkey::new_unique();
    assert_eq!(strategy_skip(&live_strategy(leader), &root, &config), None);
    let mut s = live_strategy(keys.settler);
    s.state = StrategyState::WindingDown;
    s.authority_paused = true;
    assert_eq!(strategy_skip(&s, &root, &config), Some(R::StrategyRoleKey));
    s.leader = leader;
    assert_eq!(
        strategy_skip(&s, &root, &config),
        Some(R::StrategyWindingDown)
    );
    s.state = StrategyState::Paused;
    assert_eq!(strategy_skip(&s, &root, &config), Some(R::StrategyHeld));
    s.authority_paused = false;
    assert_eq!(strategy_skip(&s, &root, &config), Some(R::StrategyPaused));
    // Neither mode nor version is the strategy's alone.
    let mut s = live_strategy(leader);
    s.copy_allowed = false;
    s.fade_allowed = false;
    assert_eq!(strategy_skip(&s, &root, &config), None);
}

/// A strategy published before its leader became a protocol role key is
/// gated at fill time by the role keys in force then.
#[test]
fn role_key_leader_is_skipped_even_when_published_before_the_role_change() {
    let (keys, mut root, mut config) = roles();
    let leader = Pubkey::new_unique();
    let s = live_strategy(leader);
    let m = subscribed(CopyMode::Copy, 2, 0);
    assert_eq!(strategy_entry_skip(&s, &m, &root, &config), None);
    for rotate in [0, 1, 2, 3] {
        let (mut r, mut c) = (root.clone(), config.clone());
        match rotate {
            0 => r.authority = leader,
            1 => c.settler = leader,
            2 => r.adl_authority = leader,
            _ => c.liquidation_authority = leader,
        }
        assert_eq!(
            strategy_entry_skip(&s, &m, &r, &c),
            Some(CopySkipReason::StrategyRoleKey),
            "{rotate}"
        );
    }
    // The role moved away again: entries resume.
    root.authority = keys.authority;
    config.settler = keys.settler;
    assert_eq!(strategy_entry_skip(&s, &m, &root, &config), None);
}

#[test]
fn follower_leads_detects_an_initialised_strategy_and_refuses_a_wrong_address() {
    let trader = Pubkey::new_unique();
    let (address, _) = Strategy::find_address(&trader);
    let system = anchor_lang::system_program::ID;
    let program = crate::ID;
    let (mut lamports, mut empty) = (0u64, vec![]);
    let (mut lamports2, mut data) = (1u64, vec![1u8; Strategy::LEN]);
    let (mut lamports3, mut other_owned) = (1u64, vec![1u8; Strategy::LEN]);
    let none = AccountInfo::new(
        &address,
        false,
        false,
        &mut lamports,
        &mut empty,
        &system,
        false,
        0,
    );
    assert!(!follower_leads(&none, &trader).unwrap(), "no strategy");
    let leads = AccountInfo::new(
        &address,
        false,
        false,
        &mut lamports2,
        &mut data,
        &program,
        false,
        0,
    );
    assert!(follower_leads(&leads, &trader).unwrap(), "published");
    // Data owned by another program is not a strategy.
    let foreign = Pubkey::new_unique();
    let not_ours = AccountInfo::new(
        &address,
        false,
        false,
        &mut lamports3,
        &mut other_owned,
        &foreign,
        false,
        0,
    );
    assert!(
        !follower_leads(&not_ours, &trader).unwrap(),
        "foreign owner"
    );
    // Another trader's strategy address, or any other key, is refused.
    let (wrong, _) = Strategy::find_address(&Pubkey::new_unique());
    let (mut lamports4, mut empty4) = (0u64, vec![]);
    let bad = AccountInfo::new(
        &wrong,
        false,
        false,
        &mut lamports4,
        &mut empty4,
        &system,
        false,
        0,
    );
    let err = follower_leads(&bad, &trader).unwrap_err();
    assert_eq!(
        match err {
            anchor_lang::error::Error::AnchorError(e) => e.error_code_number,
            other => panic!("{other:?}"),
        },
        u32::from(CopyError::FollowerBinding)
    );
}

#[test]
fn run_before_activation_skips_entries_not_exits() {
    let (_, root, config) = roles();
    let s = live_strategy(Pubkey::new_unique());
    let m = subscribed(CopyMode::Copy, 2, 100);
    let gate = |run_first_slot, follower_leads| StrategyGate {
        strategy: &s,
        root: &root,
        config: &config,
        follower_leads,
        run_first_slot,
    };
    // A run that started before the subscription: entries skip it.
    assert_eq!(
        gate_entry_skip(&gate(99, false), &m),
        Some(CopySkipReason::BeforeSubscription)
    );
    // From the activation slot on, the run is the subscription's to copy.
    assert_eq!(gate_entry_skip(&gate(100, false), &m), None);
    assert_eq!(gate_entry_skip(&gate(101, false), &m), None);
    // A follower that leads a strategy is skipped first.
    assert_eq!(
        gate_entry_skip(&gate(99, true), &m),
        Some(CopySkipReason::FollowerLeads)
    );
    // The strategy's own reasons come before both.
    let mut held = live_strategy(Pubkey::new_unique());
    held.authority_paused = true;
    let g = StrategyGate {
        strategy: &held,
        root: &root,
        config: &config,
        follower_leads: true,
        run_first_slot: 0,
    };
    assert_eq!(gate_entry_skip(&g, &m), Some(CopySkipReason::StrategyHeld));
    // Exits read nothing from the strategy but the exit policy, which stops
    // none at chunk time: a hold applies to the fills made during it.
    assert_eq!(
        crate::instructions::copy::policy::held_exit_skip(&held),
        None
    );
}

/// One run is copied whole or not at all: a run that began before the
/// subscription stays uncopied for entries even when most of its fills came
/// after the activation slot.
#[test]
fn a_run_started_before_activation_is_skipped_even_for_its_later_fills() {
    let (_, root, config) = roles();
    let s = live_strategy(Pubkey::new_unique());
    let m = subscribed(CopyMode::Copy, 2, 100);
    // First fill at slot 99, later fills up to slot 150: the run starts at 99.
    let g = StrategyGate {
        strategy: &s,
        root: &root,
        config: &config,
        follower_leads: false,
        run_first_slot: 99,
    };
    assert_eq!(
        gate_entry_skip(&g, &m),
        Some(CopySkipReason::BeforeSubscription)
    );
}

#[test]
fn a_run_starting_in_the_activation_slot_is_copied() {
    let (_, root, config) = roles();
    let s = live_strategy(Pubkey::new_unique());
    let m = subscribed(CopyMode::Copy, 2, 100);
    let g = StrategyGate {
        strategy: &s,
        root: &root,
        config: &config,
        follower_leads: false,
        run_first_slot: 100,
    };
    assert_eq!(gate_entry_skip(&g, &m), None);
}

/// The strategy skip reads no compliance state, in its order: the role key,
/// a winding-down strategy, the authority's hold, then the leader's own
/// pause; a live strategy skips nothing (`LeaderBlocked` is no longer
/// produced). The slice gate applies the same reason to each entry.
#[test]
fn the_strategy_skip_reads_no_compliance_state() {
    use CopySkipReason as R;
    let (keys, root, config) = roles();
    let leader = Pubkey::new_unique();
    let m = subscribed(CopyMode::Copy, 2, 0);
    let mut s = live_strategy(leader);
    assert_eq!(strategy_skip(&s, &root, &config), None);
    assert_eq!(strategy_entry_skip(&s, &m, &root, &config), None);
    let g = StrategyGate {
        strategy: &s,
        root: &root,
        config: &config,
        follower_leads: false,
        run_first_slot: 0,
    };
    assert_eq!(gate_entry_skip(&g, &m), None);
    s.state = StrategyState::Paused;
    assert_eq!(strategy_skip(&s, &root, &config), Some(R::StrategyPaused));
    s.authority_paused = true;
    assert_eq!(strategy_skip(&s, &root, &config), Some(R::StrategyHeld));
    s.state = StrategyState::WindingDown;
    assert_eq!(
        strategy_skip(&s, &root, &config),
        Some(R::StrategyWindingDown)
    );
    s.leader = keys.settler;
    assert_eq!(strategy_skip(&s, &root, &config), Some(R::StrategyRoleKey));
}

/// A zeroed account of `len` bytes, edited, behind a leaked `AccountInfo`, so
/// a test can build the `Follower` the instructions load.
fn leaked<T>(len: usize, edit: impl FnOnce(&mut T)) -> Box<Account<'static, T>>
where
    T: AccountSerialize + AccountDeserialize + Owner + Clone + anchor_lang::Discriminator,
{
    let mut value: T = zeroed(len);
    edit(&mut value);
    let mut data = Vec::with_capacity(len);
    value.try_serialize(&mut data).unwrap();
    data.resize(len.max(data.len()), 0);
    let key: &'static Pubkey = Box::leak(Box::new(Pubkey::new_unique()));
    let owner: &'static Pubkey = Box::leak(Box::new(T::owner()));
    let lamports: &'static mut u64 = Box::leak(Box::new(1));
    let data: &'static mut [u8] = Box::leak(data.into_boxed_slice());
    let ai: &'static AccountInfo<'static> = Box::leak(Box::new(AccountInfo::new(
        key, false, false, lamports, data, owner, false, 0,
    )));
    Box::new(Account::try_from(ai).unwrap())
}

const NOW: i64 = 1_000;
const MANDATE_VERSION: u32 = 3;

fn follower_with(edit: impl FnOnce(&mut CopyMandate)) -> Follower<'static> {
    let position: &'static AccountInfo<'static> = Box::leak(Box::new(AccountInfo::new(
        Box::leak(Box::new(Pubkey::new_unique())),
        false,
        true,
        Box::leak(Box::new(0u64)),
        Box::leak(Vec::<u8>::new().into_boxed_slice()),
        &anchor_lang::system_program::ID,
        false,
        0,
    )));
    Follower {
        mandate: leaked::<CopyMandate>(CopyMandate::LEN, |m| {
            m.accounting_version = FUNDING_DOMAIN;
            m.version = MANDATE_VERSION;
            m.expiry_ts = NOW + 1;
            edit(m);
        }),
        trader: leaked::<TraderAccount>(TraderAccount::LEN, |_| {}),
        cash: leaked::<FundingCash>(FundingCash::LEN, |_| {}),
        portfolio: leaked::<FundingPortfolio>(FundingPortfolio::LEN, |p| p.version = 2),
        settlement: leaked::<FundingSettlement>(FundingSettlement::LEN, |_| {}),
        collateral: leaked::<FundingCollateral>(FundingCollateral::EMPTY_LEN, |_| {}),
        position,
        position_bump: 0,
        record: None,
    }
}

fn facts(copy_paused: bool) -> SliceFacts {
    SliceFacts {
        root: Pubkey::new_from_array([1; 32]),
        pool: Pubkey::new_from_array([3; 32]),
        epoch: 1,
        market: MARKET,
        market_index: 0,
        lot: 1,
        now: NOW,
        sequence: 1,
        price: 100,
        index_price: 100,
        maintenance_bps: 500,
        equity: Some(1),
        copy_paused,
        new_orders_paused: false,
        market_reduce_only: false,
    }
}

/// A follower's skips read no compliance state (`FollowerBlocked` is no
/// longer produced): the mandate's version and expiry come first and the
/// copy pause next; exits are mirrored.
#[test]
fn a_followers_skips_read_no_compliance_state() {
    use CopySkipReason as R;
    let ceilings: CopyConfig = zeroed(CopyConfig::LEN);
    let entry = |f: &Follower, s: &SliceFacts| {
        entry_skip(f, &ceilings, s, 0, MANDATE_VERSION, 0, true, None)
    };
    let f = follower_with(|_| {});
    assert_eq!(entry(&f, &facts(true)), Some(R::CopyPaused));
    // Unpaused, the zeroed mandate allows no market: the next check.
    assert_eq!(entry(&f, &facts(false)), Some(R::MarketNotAllowed));
    assert_eq!(follower_skip(&f, &facts(true)), None, "exits mirrored");
    let expired = follower_with(|m| m.expiry_ts = NOW);
    assert_eq!(entry(&expired, &facts(true)), Some(R::Expired));
    assert_eq!(
        entry_skip(
            &f,
            &ceilings,
            &facts(true),
            0,
            MANDATE_VERSION + 1,
            0,
            true,
            None
        ),
        Some(R::Version)
    );
}

/// A reduce-only market skips every copied entry (after the pauses, which
/// are reported first) and stops no exit: `follower_skip` reads no status.
#[test]
fn a_reduce_only_market_skips_entries_and_keeps_exits() {
    use CopySkipReason as R;
    let ceilings: CopyConfig = zeroed(CopyConfig::LEN);
    let f = follower_with(|_| {});
    let entry = |s: &SliceFacts| entry_skip(&f, &ceilings, s, 0, MANDATE_VERSION, 0, true, None);
    let reduce_only = SliceFacts {
        market_reduce_only: true,
        ..facts(false)
    };
    assert_eq!(entry(&reduce_only), Some(R::MarketReduceOnly));
    assert_ne!(entry(&facts(false)), Some(R::MarketReduceOnly));
    assert_eq!(follower_skip(&f, &reduce_only), None, "exits mirrored");
    let paused = SliceFacts {
        new_orders_paused: true,
        ..reduce_only
    };
    assert_eq!(entry(&paused), Some(R::NewOrdersPaused));
    assert_eq!(
        entry(&SliceFacts {
            market_reduce_only: true,
            ..facts(true)
        }),
        Some(R::CopyPaused)
    );
}

/// A skip counts once per slice: the same slice skipping the follower again
/// in a later chunk adds nothing, the next slice counts again.
#[test]
fn a_skip_counts_once_per_slice_sequence() {
    let mut m = subscribed(CopyMode::Copy, 2, 0);
    record_skip(&mut m, 3);
    assert_eq!((m.skipped_count, m.last_skipped_sequence), (1, 3));
    record_skip(&mut m, 3);
    assert_eq!((m.skipped_count, m.last_skipped_sequence), (1, 3));
    record_skip(&mut m, 4);
    assert_eq!((m.skipped_count, m.last_skipped_sequence), (2, 4));
    m.skipped_count = u32::MAX;
    record_skip(&mut m, 5);
    assert_eq!((m.skipped_count, m.last_skipped_sequence), (u32::MAX, 5));
}
