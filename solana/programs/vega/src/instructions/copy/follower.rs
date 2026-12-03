//! One copy follower in a slice: loading and binding its accounts, the
//! reasons it is not copied, sizing its entry and exit, and writing its copy
//! records. Shared by every instruction that settles followers, so each
//! applies the same mandate, ceiling and tolerance rules.
//!
//! A follower group's fixed accounts, in order: 0 `CopyMandate` (writable),
//! 1 the follower's `TraderAccount`, 2 its `FundingCash` (writable), 3 its
//! `FundingPortfolio` (writable), 4 its `FundingSettlement` (writable), 5 its
//! `FundingCollateral`, 6 its `CopyPosition` for the slice market (writable;
//! created by its first copied entry, rent paid by the settler).
use crate::{
    clearing::BASE_SCALE,
    clearing_core::{ClearingPortfolio, CLEARING_PORTFOLIO_LEN},
    errors::{CopyError, VegaError},
    events::CopySkipReason,
    instructions::admin::clearing_funding_state::FUNDING_CASH_SEED,
    instructions::admin::protocol::FUNDING_DOMAIN,
    instructions::collateral::collateral_value::require_collateral_list,
    constants::FUNDING_PORTFOLIO_SEED,
    instructions::copy::copy_config::exceeds_ceilings,
    instructions::copy::copy_mandate::{leads, COPY_MANDATE_SEED},
    instructions::copy::strategy::check_leader_role,
    math::copy::{self as sizing, CopyDecision},
    state::{
        copy::{
            CopyCeilings, CopyConfig, CopyMandate, CopyPosition, Strategy, StrategyState,
            COPY_POSITION_RESERVED, COPY_POSITION_SEED, COPY_POSITION_VERSION,
        },
        FundingCash, FundingCollateral, FundingPortfolio, FundingSettlement, ProtocolConfig,
        TraderAccount, VegaState, FUNDING_COLLATERAL_SEED,
    },
};
use anchor_lang::prelude::*;
use anchor_lang::system_program;
use anchor_lang::AccountsExit;

/// Fixed accounts at the start of every follower group (module doc).
pub const FOLLOWER_FIXED_ACCOUNTS: usize = 7;
pub(crate) const MANDATE: usize = 0;
pub(crate) const TRADER: usize = 1;
pub(crate) const CASH: usize = 2;
pub(crate) const PORTFOLIO: usize = 3;
pub(crate) const SETTLEMENT: usize = 4;
pub(crate) const COLLATERAL: usize = 5;
pub(crate) const COPY_POSITION: usize = 6;
use crate::constants::TRADER_SEED;

/// The slice facts a follower's checks and sizing read.
pub(crate) struct SliceFacts {
    pub(crate) root: Pubkey,
    pub(crate) pool: Pubkey,
    pub(crate) epoch: u64,
    pub(crate) market: Pubkey,
    pub(crate) market_index: u16,
    pub(crate) lot: u64,
    pub(crate) now: i64,
    pub(crate) sequence: u64,
    /// The price the follower's legs are sized and checked at.
    pub(crate) price: u64,
    /// The oracle index the price is measured against.
    pub(crate) index_price: u64,
    pub(crate) maintenance_bps: u16,
    /// Leader cross equity in cash units; `None` when not positive, which
    /// stops every entry (exits need no sizing).
    pub(crate) equity: Option<u128>,
    pub(crate) copy_paused: bool,
    pub(crate) new_orders_paused: bool,
    /// The market's status is reduce-only: no copy may add risk in it.
    pub(crate) market_reduce_only: bool,
}

/// A follower's accounts, each checked against its seeds and bindings.
pub(crate) struct Follower<'info> {
    pub(crate) mandate: Box<Account<'info, CopyMandate>>,
    pub(crate) trader: Box<Account<'info, TraderAccount>>,
    pub(crate) cash: Box<Account<'info, FundingCash>>,
    pub(crate) portfolio: Box<Account<'info, FundingPortfolio>>,
    pub(crate) settlement: Box<Account<'info, FundingSettlement>>,
    pub(crate) collateral: Box<Account<'info, FundingCollateral>>,
    pub(crate) position: &'info AccountInfo<'info>,
    pub(crate) position_bump: u8,
    /// The stored record, or `None` before the mandate's first entry here.
    pub(crate) record: Option<CopyPosition>,
}

fn writable(ai: &AccountInfo) -> Result<()> {
    require!(ai.is_writable && !ai.executable, CopyError::FollowerBinding);
    Ok(())
}

/// Deserializes one account straight into a box. Kept out of line so each
/// account's temporary copy lives in its own frame: inlined into
/// `load_follower`, the six together exceed the 4 KB SBF stack frame.
#[inline(never)]
pub(crate) fn boxed<'info, T: AccountSerialize + AccountDeserialize + Owner + Clone>(
    ai: &'info AccountInfo<'info>,
) -> Result<Box<Account<'info, T>>> {
    Ok(Box::new(Account::try_from(ai)?))
}

/// Loads a follower group's fixed accounts. A wrong account refuses the
/// whole slice: it is the settler's input, not the follower's choice.
#[inline(never)]
pub(crate) fn load_follower<'info>(
    group: &'info [AccountInfo<'info>],
    s: &SliceFacts,
    leader: Pubkey,
) -> Result<Follower<'info>> {
    let bad: fn() -> Error = || error!(CopyError::FollowerBinding);
    for i in [MANDATE, CASH, PORTFOLIO, SETTLEMENT, COPY_POSITION] {
        writable(&group[i])?;
    }
    let mandate = boxed::<CopyMandate>(&group[MANDATE])?;
    let m = &mandate;
    let key = Pubkey::create_program_address(
        &[
            COPY_MANDATE_SEED,
            m.owner.as_ref(),
            &m.owner_index.to_le_bytes(),
            m.leader.as_ref(),
            &m.leader_index.to_le_bytes(),
            &[m.bump],
        ],
        &crate::ID,
    )
    .map_err(|_| bad())?;
    require!(
        key == group[MANDATE].key()
            && m.vega_state == s.root
            && m.leader_trader_account == leader
            && m.trader_account == group[TRADER].key(),
        CopyError::FollowerBinding
    );

    let trader = boxed::<TraderAccount>(&group[TRADER])?;
    let (key, bump) = Pubkey::find_program_address(
        &[
            TRADER_SEED,
            trader.owner.as_ref(),
            &trader.account_index.to_le_bytes(),
        ],
        &crate::ID,
    );
    require!(
        key == group[TRADER].key()
            && trader.bump == bump
            && trader.owner == m.owner
            && trader.account_index == m.owner_index
            && trader.vega_state == s.root,
        CopyError::FollowerBinding
    );
    // An unrevoked mandate is always its account's binding; a revoked one is
    // skipped later with no leg, and may be an old binding (after a switch or
    // a release).
    require!(
        m.revoked_at_slot != 0 || trader.copy_mandate == group[MANDATE].key(),
        CopyError::FollowerBinding
    );
    let t = group[TRADER].key();

    let Party {
        cash,
        portfolio,
        settlement,
        collateral,
    } = load_party(
        [
            &group[CASH],
            &group[PORTFOLIO],
            &group[SETTLEMENT],
            &group[COLLATERAL],
        ],
        s.pool,
        s.epoch,
        t,
        true,
        bad,
    )?;

    let ai = &group[COPY_POSITION];
    let (key, position_bump) = Pubkey::find_program_address(
        &[
            COPY_POSITION_SEED,
            group[MANDATE].key.as_ref(),
            &s.market_index.to_le_bytes(),
        ],
        &crate::ID,
    );
    require!(key == ai.key(), CopyError::FollowerBinding);
    let record = if ai.data_is_empty() && *ai.owner == System::id() {
        None
    } else {
        require!(
            *ai.owner == crate::ID && ai.data_len() == CopyPosition::LEN,
            CopyError::FollowerBinding
        );
        let r = CopyPosition::try_deserialize(&mut ai.try_borrow_data()?.as_ref())?;
        require!(
            r.version == COPY_POSITION_VERSION
                && r.mandate == group[MANDATE].key()
                && r.trader_account == t
                && r.market_index == s.market_index
                && r.bump == position_bump,
            CopyError::FollowerBinding
        );
        Some(r)
    };
    Ok(Follower {
        mandate,
        trader,
        cash,
        portfolio,
        settlement,
        collateral,
        position: ai,
        position_bump,
        record,
    })
}

/// A settled party's pool accounts: cash, portfolio, settlement account and
/// collateral list.
pub(crate) struct Party<'info> {
    pub(crate) cash: Box<Account<'info, FundingCash>>,
    pub(crate) portfolio: Box<Account<'info, FundingPortfolio>>,
    pub(crate) settlement: Box<Account<'info, FundingSettlement>>,
    pub(crate) collateral: Box<Account<'info, FundingCollateral>>,
}

/// Loads `[cash, portfolio, settlement, collateral]` of trader account
/// `trader` in `pool` at `epoch`, each at its canonical address with the
/// fill path's field checks; a portfolio with compartments (version 3) only
/// when `composite`. A wrong account fails with `bad`, except the settlement
/// account and collateral list, which fail with their own binding errors.
/// Shared by every copy instruction that settles a party, so each binds the
/// same way.
#[inline(never)]
pub(crate) fn load_party<'info>(
    accounts: [&'info AccountInfo<'info>; 4],
    pool: Pubkey,
    epoch: u64,
    trader: Pubkey,
    composite: bool,
    bad: fn() -> Error,
) -> Result<Party<'info>> {
    let [cash_ai, portfolio_ai, settlement_ai, collateral_ai] = accounts;
    let t = trader;
    let cash = boxed::<FundingCash>(cash_ai)?;
    let (key, bump) =
        Pubkey::find_program_address(&[FUNDING_CASH_SEED, pool.as_ref(), t.as_ref()], &crate::ID);
    if !(key == cash_ai.key()
        && cash.bump == bump
        && cash.version == crate::state::funding::FUNDING_CASH_VERSION
        && cash.units == 1
        && cash.epoch == epoch
        && cash.pool == pool
        && cash.trader_account == t
        && cash.carry.unsigned_abs() < 1_000_000)
    {
        return Err(bad());
    }
    let portfolio = boxed::<FundingPortfolio>(portfolio_ai)?;
    let (key, bump) = Pubkey::find_program_address(
        &[FUNDING_PORTFOLIO_SEED, pool.as_ref(), t.as_ref()],
        &crate::ID,
    );
    if !(key == portfolio_ai.key()
        && portfolio.state.bump == bump
        && (portfolio.version == 2 || (composite && portfolio.version == 3))
        && portfolio.units == 1
        && portfolio.epoch == epoch
        && portfolio.state.pool == pool
        && portfolio.state.trader_account == t
        && portfolio_ai.data_len() == CLEARING_PORTFOLIO_LEN + 10 + 128)
    {
        return Err(bad());
    }
    let settlement = boxed::<FundingSettlement>(settlement_ai)?;
    settlement.require_bound(settlement_ai.key(), pool, epoch, t)?;
    let collateral = boxed::<FundingCollateral>(collateral_ai)?;
    let key = Pubkey::create_program_address(
        &[
            FUNDING_COLLATERAL_SEED,
            pool.as_ref(),
            t.as_ref(),
            &[collateral.bump],
        ],
        &crate::ID,
    )
    .map_err(|_| bad())?;
    if key != collateral_ai.key() {
        return Err(bad());
    }
    require_collateral_list(&collateral, pool, epoch, t)?;
    Ok(Party {
        cash,
        portfolio,
        settlement,
        collateral,
    })
}

/// Why a follower is not copied at all; checked before any leg runs. Only
/// these stop exits too: a mandate of another domain, a revoke (the owner's
/// stop), a sequence already consumed and a portfolio the slice does not
/// settle. Everything else stops entries only (`entry_skip`).
pub(crate) fn follower_skip(f: &Follower, s: &SliceFacts) -> Option<CopySkipReason> {
    let m = &f.mandate;
    // Domain first: a mandate of another domain is never written, whatever
    // else it says (a revoke would otherwise advance its cursor).
    if m.accounting_version != FUNDING_DOMAIN {
        Some(CopySkipReason::Domain)
    } else if m.revoked_at_slot != 0 {
        Some(CopySkipReason::Revoked)
    } else if s.sequence <= m.last_sequence {
        Some(CopySkipReason::AlreadyConsumed)
    } else if f.portfolio.version != 2 {
        Some(CopySkipReason::Unsupported)
    } else {
        None
    }
}

/// Why the leader's strategy stops every entry, whoever follows it, in
/// order: the leader is a protocol role key now (whenever the strategy was
/// published), or the strategy is winding down, held by the config authority,
/// or paused. A slice reads it when it opens, and each follower's entry reads
/// it again (`strategy_entry_skip`). The leader's compliance is not read: the
/// sequencer's copy loop skips a restricted leader's or follower's copies.
pub(crate) fn strategy_skip(
    strategy: &Strategy,
    root: &VegaState,
    config: &ProtocolConfig,
) -> Option<CopySkipReason> {
    if check_leader_role(&strategy.leader, root, config).is_err() {
        Some(CopySkipReason::StrategyRoleKey)
    } else if strategy.state == StrategyState::WindingDown {
        Some(CopySkipReason::StrategyWindingDown)
    } else if strategy.authority_paused {
        Some(CopySkipReason::StrategyHeld)
    } else if strategy.state == StrategyState::Paused {
        Some(CopySkipReason::StrategyPaused)
    } else {
        None
    }
}

/// Why the leader's strategy stops a follower's entry, in order: every
/// reason of `strategy_skip`, then a strategy that does not allow the
/// mandate's mode, or a mandate started under another eligibility version.
/// Exits read none of this: they follow `policy::held_exit_skip` and the
/// part of the run made during a hold (`CopySlice::leader_exit_held_quantity`).
pub(crate) fn strategy_entry_skip(
    strategy: &Strategy,
    mandate: &CopyMandate,
    root: &VegaState,
    config: &ProtocolConfig,
) -> Option<CopySkipReason> {
    strategy_skip(strategy, root, config).or_else(|| {
        if !strategy.allows(mandate.mode) {
            Some(CopySkipReason::StrategyMode)
        } else if mandate.strategy_version != strategy.eligibility_version {
            Some(CopySkipReason::StrategyVersion)
        } else {
            None
        }
    })
}

/// Whether the follower's own trader account leads a strategy, from the
/// account at its canonical strategy address; any other account is the
/// settler's error (`FollowerBinding`). A leader trades only for its own
/// strategy, so it takes no copied entry.
pub(crate) fn follower_leads(
    follower_strategy: &AccountInfo,
    follower_trader_account: &Pubkey,
) -> Result<bool> {
    require_keys_eq!(
        follower_strategy.key(),
        Strategy::find_address(follower_trader_account).0,
        CopyError::FollowerBinding
    );
    Ok(leads(follower_strategy))
}

/// What a slice's entry gate reads beyond the mandate: the leader's strategy
/// and the role keys in force, whether the follower leads a strategy itself,
/// and when the copied run started.
pub(crate) struct StrategyGate<'a> {
    pub(crate) strategy: &'a Strategy,
    pub(crate) root: &'a VegaState,
    pub(crate) config: &'a ProtocolConfig,
    pub(crate) follower_leads: bool,
    pub(crate) run_first_slot: u64,
}

/// The gate's reason to skip an entry: the strategy's (`strategy_entry_skip`),
/// then a follower that leads, then a run that started before the mandate's
/// subscription did.
///
/// A run is copied whole or not at all, so the run's first slot decides: a
/// run that started before `activated_slot` is skipped even for its fills
/// after it, and a run starting in the activation slot itself is copied.
pub(crate) fn gate_entry_skip(g: &StrategyGate, m: &CopyMandate) -> Option<CopySkipReason> {
    if let Some(reason) = strategy_entry_skip(g.strategy, m, g.root, g.config) {
        Some(reason)
    } else if g.follower_leads {
        Some(CopySkipReason::FollowerLeads)
    } else if g.run_first_slot < m.activated_slot {
        Some(CopySkipReason::BeforeSubscription)
    } else {
        None
    }
}

/// Why the entry leg may not run, before sizing. `holding` is the attributed
/// holding after the exit pass: an entry never runs while a holding on the
/// other side is left (its exit did not complete), so `after_entry` cannot
/// refuse the slice for the follower's own state. `has_liquidity` is the
/// caller's verdict that a counterparty can take this side. `gate` is the
/// strategy gate of an instruction that reads the leader's strategy; `None`
/// applies none.
#[allow(clippy::too_many_arguments)]
pub(crate) fn entry_skip(
    f: &Follower,
    ceilings: &CopyConfig,
    s: &SliceFacts,
    side: u8,
    version: u32,
    holding: i128,
    has_liquidity: bool,
    gate: Option<&StrategyGate>,
) -> Option<CopySkipReason> {
    let m = &f.mandate;
    if m.version != version {
        Some(CopySkipReason::Version)
    } else if !m.is_active(s.now) {
        Some(CopySkipReason::Expired)
    } else if s.copy_paused {
        Some(CopySkipReason::CopyPaused)
    } else if let Some(reason) = gate.and_then(|g| gate_entry_skip(g, m)) {
        Some(reason)
    } else if s.new_orders_paused {
        // Defence in depth: the kernel refuses the leader's own opening leg
        // while new orders are paused, so no entry reaches this.
        Some(CopySkipReason::NewOrdersPaused)
    } else if s.market_reduce_only {
        // The kernel refuses a leg that adds risk on a reduce-only market;
        // skipping here keeps one follower's entry from refusing the slice.
        Some(CopySkipReason::MarketReduceOnly)
    } else if !m.allows_market(s.market_index) {
        Some(CopySkipReason::MarketNotAllowed)
    } else if exceeds_ceilings(ceilings, m) {
        Some(CopySkipReason::AboveCeiling)
    } else if s.equity.is_none() {
        // Defence in depth: an entry only follows a leader leg that opened
        // or increased and so passed initial-margin health, leaving equity
        // above zero.
        Some(CopySkipReason::LeaderEquity)
    } else if sizing::holds_opposite(holding, side) {
        Some(CopySkipReason::OppositeHolding)
    } else if opens_beyond_market_limit(&f.portfolio.state, s.market) {
        Some(CopySkipReason::MarketLimit)
    } else if !has_liquidity {
        Some(CopySkipReason::NoLiquidity)
    } else if !sizing::adverse_within(
        s.price,
        s.index_price,
        side,
        sizing::effective_tolerance_bps(m.entry_tolerance_bps, s.maintenance_bps),
    ) {
        Some(CopySkipReason::Tolerance)
    } else {
        None
    }
}

/// Whether an entry in `market` would need a position slot the portfolio does
/// not have: it holds no position in `market` and every slot already holds
/// another market. The capacity is the kernel's own (the length of
/// `ClearingPortfolio.positions`, refused with `ClearingError::Capacity`), so
/// a follower entry is skipped here instead of refusing the whole slice.
///
/// An entry is checked against the portfolio after the exit pass. An exit in
/// a slice is reduce-only in the slice market, so it can only free the slot
/// of a market the follower already holds; such a follower is never skipped,
/// and a check before the exit gives the same answer.
pub(crate) fn opens_beyond_market_limit(p: &ClearingPortfolio, market: Pubkey) -> bool {
    let held = &p.positions[..usize::from(p.position_count).min(p.positions.len())];
    !held.iter().any(|x| x.market == market) && held.len() >= p.positions.len()
}

/// The exit a follower mirrors, before liquidity: its side and the base atoms
/// wanted (0 when the share rounds below one lot). `None` when there is no
/// exit or no attributed holding. `holding` is the attributed holding and
/// `actual` the follower's position in the slice market, both before the
/// slice.
pub(crate) fn planned_exit(
    share: Option<sizing::ExitShare>,
    holding: i128,
    actual: i128,
    s: &SliceFacts,
) -> Result<Option<(u8, u64)>> {
    let (Some(share), Some(side)) = (share, sizing::exit_side(holding)) else {
        return Ok(None);
    };
    let wanted = sizing::cap_exit(
        sizing::exit_quantity(holding, share, s.lot)?,
        holding,
        actual,
    );
    let wanted = u64::try_from(wanted).map_err(|_| error!(VegaError::MathOverflow))?;
    Ok(Some((side, wanted)))
}

/// Whether the slice price is within the follower's exit tolerance (its
/// own, capped at a quarter of the market's maintenance margin, as for
/// entries) of the oracle index on its adverse side (a sell below it, a buy
/// above it), inclusive: the one limit besides a revoke that stops an exit.
/// The market has one maintenance-margin rate (no size tiers), the rate the
/// kernel's health check applies to the position.
pub(crate) fn exit_within(m: &CopyMandate, s: &SliceFacts, side: u8) -> bool {
    sizing::adverse_within(
        s.price,
        s.index_price,
        side,
        sizing::effective_tolerance_bps(m.exit_tolerance_bps, s.maintenance_bps),
    )
}

/// The follower's entry, sized at the slice price within every room: the
/// mandate's position limit and the protocol's order, market, total and
/// turnover ceilings. `stored_open` is the record's open notional before the
/// slice and `open` the attributed open notional now (both of the current
/// activation), `turnover` the window's use so far. Returns the decision and
/// the desired size before any room.
#[allow(clippy::too_many_arguments)]
pub(crate) fn size_entry(
    m: &CopyMandate,
    ceilings: &CopyCeilings,
    leader_quantity: u128,
    equity: u128,
    price: u64,
    lot: u64,
    stored_open: u64,
    open: u64,
    turnover: u64,
) -> Result<(CopyDecision, u128)> {
    let overflow = || error!(VegaError::MathOverflow);
    let budget = sizing::effective_budget(m.budget, m.cumulative_pnl)?;
    let desired = sizing::desired_quantity(leader_quantity, budget, equity)?;
    let total_open = m
        .open_notional
        .checked_sub(stored_open)
        .and_then(|v| v.checked_add(open))
        .ok_or_else(overflow)?;
    let turnover_room = if ceilings.turnover_window_secs == 0 {
        None
    } else {
        sizing::ceiling_room(ceilings.turnover_limit, turnover)
    };
    // Every room is in quote units at the actual fill price, which
    // `sizing::size_entry` converts to quantity at that price.
    let rooms = [
        sizing::room(m.max_position_notional, open),
        sizing::ceiling_room(ceilings.max_order_notional, 0),
        sizing::ceiling_room(ceilings.max_market_exposure, open),
        sizing::ceiling_room(ceilings.max_total_exposure, total_open),
        turnover_room,
    ];
    Ok((sizing::size_entry(desired, price, lot, &rooms)?, desired))
}

/// Every follower passed to a slice advances its mandate's cursor, copied or
/// not, and a follower that did not mirror the leader in full adds one to its
/// skip counter, so off-chain reconciliation can find divergence.
pub(crate) fn advance_cursor(m: &mut CopyMandate, sequence: u64, diverged: bool) {
    m.last_sequence = m.last_sequence.max(sequence);
    if diverged {
        // A counter for reconciliation, not a limit: saturating is safe.
        m.skipped_count = m.skipped_count.saturating_add(1);
        m.last_skipped_sequence = sequence;
    }
}

/// Records a skip without moving the cursor: a follower held for
/// liquidation is sent again once the hold ends, but if the hold outlasts
/// the slice the skip counter already shows the slice it missed, so the
/// cursor never jumps over a slice silently.
pub(crate) fn record_skip(m: &mut CopyMandate, sequence: u64) {
    // Once per slice: further chunks of the same slice that skip the
    // follower again add nothing.
    if m.last_skipped_sequence != sequence {
        m.skipped_count = m.skipped_count.saturating_add(1);
        m.last_skipped_sequence = sequence;
    }
}

/// What a follower's legs left, for its records.
pub(crate) struct FollowerResult {
    /// Attributed holding and its open notional after the slice, clamped to
    /// the actual position.
    pub(crate) holding: i128,
    pub(crate) open: u64,
    /// The record's open notional before the slice (current activation).
    pub(crate) stored_open: u64,
    /// Realized result of the legs before fees, cash units.
    pub(crate) pnl: i128,
    /// Fees of the legs, USDaf atoms.
    pub(crate) fee: u64,
    pub(crate) window_start: i64,
    pub(crate) turnover: u64,
}

/// Writes a follower's records after its legs ran: the `CopyPosition`
/// (created, rent from `payer`, on the mandate's first entry in this market;
/// started over when written under an earlier activation), the mandate's
/// open notional, P&L and turnover window, then the follower's accounts.
/// Returns the legs' result less fees, cash units.
#[allow(clippy::too_many_arguments)]
pub(crate) fn finish_follower_records<'info>(
    f: &mut Follower<'info>,
    r: &FollowerResult,
    mandate_key: Pubkey,
    trader_key: Pubkey,
    market_index: u16,
    slot: u64,
    turnover_window_secs: u32,
    payer: &AccountInfo<'info>,
    system: &AccountInfo<'info>,
) -> Result<i128> {
    let overflow = || error!(VegaError::MathOverflow);
    let activation = f.mandate.activation_version;
    let fee_cash = i128::from(r.fee)
        .checked_mul(BASE_SCALE)
        .ok_or_else(overflow)?;
    let result = r.pnl.checked_sub(fee_cash).ok_or_else(overflow)?;

    let create = f.record.is_none();
    let mut record = match f.record.take() {
        Some(r) if r.activation_version == activation => r,
        Some(r) => CopyPosition {
            // A record of an earlier activation starts over: its holding is
            // the follower's own now, and so is its P&L history.
            attributed_quantity: 0,
            realized_pnl: 0,
            fees: 0,
            funding: 0,
            open_notional: 0,
            activation_version: activation,
            ..r
        },
        None => CopyPosition {
            version: COPY_POSITION_VERSION,
            mandate: mandate_key,
            trader_account: trader_key,
            market_index,
            attributed_quantity: 0,
            realized_pnl: 0,
            fees: 0,
            funding: 0,
            last_slot: 0,
            bump: f.position_bump,
            activation_version: activation,
            open_notional: 0,
            reserved: [0; COPY_POSITION_RESERVED],
        },
    };
    record.attributed_quantity = r.holding;
    record.open_notional = r.open;
    // Funding synced by a leg is part of its realized result here; the
    // per-market split is informational, the mandate total is what sizes.
    record.realized_pnl = record
        .realized_pnl
        .checked_add(r.pnl)
        .ok_or_else(overflow)?;
    record.fees = record.fees.checked_sub(fee_cash).ok_or_else(overflow)?;
    record.last_slot = slot;

    let m = &mut f.mandate;
    m.open_notional = m
        .open_notional
        .checked_sub(r.stored_open)
        .and_then(|v| v.checked_add(r.open))
        .ok_or_else(overflow)?;
    m.cumulative_pnl = m.cumulative_pnl.checked_add(result).ok_or_else(overflow)?;
    if turnover_window_secs != 0 {
        m.turnover_window_start = r.window_start;
        m.turnover_used = r.turnover;
    }

    store_position(f, &record, create, market_index, payer, system)?;
    f.mandate.exit(&crate::ID)?;
    f.cash.exit(&crate::ID)?;
    f.portfolio.exit(&crate::ID)?;
    f.settlement.exit(&crate::ID)?;
    Ok(result)
}

/// Writes the follower's `CopyPosition`, creating it (rent from `payer`) on
/// the mandate's first entry in this market.
fn store_position<'info>(
    f: &Follower<'info>,
    record: &CopyPosition,
    create: bool,
    market_index: u16,
    payer: &AccountInfo<'info>,
    system: &AccountInfo<'info>,
) -> Result<()> {
    if create {
        let index = market_index.to_le_bytes();
        let bump = [f.position_bump];
        let mandate = f.mandate.key();
        let seeds: &[&[u8]] = &[COPY_POSITION_SEED, mandate.as_ref(), &index, &bump];
        create_pda(payer, f.position, system, CopyPosition::LEN, seeds)?;
    }
    let mut data = f.position.try_borrow_mut_data()?;
    let mut out: &mut [u8] = &mut data[..];
    record.try_serialize(&mut out)
}

/// Funds, allocates and assigns a program PDA. Works whether or not someone
/// sent lamports to the address first (a plain `create_account` would fail).
pub(crate) fn create_pda<'info>(
    payer: &AccountInfo<'info>,
    target: &AccountInfo<'info>,
    system: &AccountInfo<'info>,
    space: usize,
    seeds: &[&[u8]],
) -> Result<()> {
    let rent = Rent::get()?.minimum_balance(space);
    let have = target.lamports();
    if have < rent {
        system_program::transfer(
            CpiContext::new(
                system.clone(),
                system_program::Transfer {
                    from: payer.clone(),
                    to: target.clone(),
                },
            ),
            rent - have,
        )?;
    }
    system_program::allocate(
        CpiContext::new_with_signer(
            system.clone(),
            system_program::Allocate {
                account_to_allocate: target.clone(),
            },
            &[seeds],
        ),
        space as u64,
    )?;
    system_program::assign(
        CpiContext::new_with_signer(
            system.clone(),
            system_program::Assign {
                account_to_assign: target.clone(),
            },
            &[seeds],
        ),
        &crate::ID,
    )
}

#[cfg(test)]
mod tests;
