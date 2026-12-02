//! `settle_strategy_fill`: an ordinary signed fill in which one or both
//! orders belong to a published strategy, settled by the settler key and
//! recorded on each strategy order's `StrategyFill`.
//!
//! The leader's own fill is recorded whichever side of the book the leader
//! is on, and opens or grows the order's uncopied run, which a later slice
//! copies. A fill where the leader's order took liquidity is copied like one
//! where it rested (`policy::MARKETABLE_LEADER`): every maker pair of one
//! matching event settles here first, at the makers' prices, and adds to the
//! same run, so one slice then copies the whole event from the book the
//! leader left. Nothing here reads or writes a follower, so the leader's
//! price never depends on its followers.
//!
//! Order of work, every check before any write:
//! 1. Funding domain, global pause, at least one strategy side, and each
//!    named side's strategy and record present (and none for an unnamed
//!    side), not one strategy on both sides; no strategy account among the
//!    fill's remaining accounts.
//! 2. Per strategy side: the record's digest is the funding-domain digest of
//!    that side's signed order (`LeaderDigest`), the order is cross margin
//!    (`UnsupportedSlice`), an existing record is this order's and open, and
//!    the fill's stated prior filled size of the order is not below what the
//!    record holds (`RecordBinding`); under a policy that did not copy taker
//!    fills, a taker fill would also be refused behind an uncopied run
//!    (`LeaderRunOrder`); the strategy at the current version
//!    (`StrategySide`).
//! 3. Per strategy side: the leader's cross equity (its shares valued at
//!    the settlement rate, a Valid reading: `SettlementRateAlarm` in Alarm,
//!    `SettlementRateUnavailable` when Broken) and position before the
//!    fill, from the accounts the fill itself loads, whether the strategy
//!    admits new entries at this fill (`Strategy::accepts_entries`) and
//!    whether the config authority holds it. A fill that starts the
//!    record's run numbers it in the strategy's run table
//!    (`RunTable::start_run`, on a copy):
//!    `RunTableFull` when every entry holds an unopened run of another
//!    market (the settler opens the pending runs and resends; see the
//!    settler procedure in the integration guide). A fill joining the
//!    record's open run may do so only while that run is the market's
//!    latest started run (`RunTable::require_latest`, `RunSuperseded`): the
//!    settler opens the earlier runs and resends, and the fill then starts
//!    a run of its own.
//! 4. The fill: the ordinary bound fill (`settle_bound`), its accounts and
//!    checks unchanged, a group fill included.
//! 5. The run tables, the records, and one `StrategyFillRecorded` per
//!    strategy side and leg.
//!
//! A group fill (an IOC or FOK taker against several makers in one
//! instruction) may name only its taker (`StrategySide` otherwise): the
//! taker's record takes every leg in leg order, each at its own price and
//! size, so the whole group joins one run and one slice copies it.
//!
//! The strategy's state never refuses the leader's own settlement: a fill
//! made while the strategy is held, paused or winding down is recorded, and
//! its quantity is kept out of the run's copyable part
//! (`StrategyFill::run_blocked_quantity`), so it never creates an entry copy
//! however late a slice opens. The part of a fill made while the strategy is
//! held that falls in the run's exit part is also counted in
//! `StrategyFill::run_exit_held_quantity` (`held_exit_part`), so no follower
//! mirrors it as an exit either, even once the hold is lifted: a compliance
//! hold copies nothing made during it. A leader's own pause or wind-down
//! stops entries only and still lets followers exit with the leader. The
//! leader's compliance is not read: the sequencer stops a restricted wallet's
//! orders and skips a restricted leader's copies. A part of the order settled
//! without being recorded (a stated prior above the record) is booked as
//! `unrecorded_quantity`, reported in the event, and never copied; booked
//! inside an open run during a hold, it also counts as held.
//!
//! Remaining accounts: exactly those of `settle_funding_fill`.
use crate::{
    clearing_core::{order_prior, position, trusted_funded_market, ClearingError},
    errors::{CopyError, SettlementError, VegaError},
    events::StrategyFillRecorded,
    instructions::collateral::collateral_value::FillCollateral,
    instructions::copy::leader::{leader_equity, load_markets, signed_order, FUNDING_MARKET_AT},
    instructions::copy::policy,
    instructions::settlement::auth::order::{MARGIN_CROSS, SIDE_BUY, SIDE_SELL},
    instructions::settlement::auth::settle_order::SignedOrderError,
    instructions::settlement::auth::signed_fill::{FillArgs, SignedOrderFields},
    // `#[derive(Accounts)]` on a struct nesting `SettleFundingFillBound` looks
    // up the companions Anchor generated for it in this scope.
    instructions::settlement::clearing_funding_fill::{
        __client_accounts_settle_funding_fill_bound,
        __cpi_client_accounts_settle_funding_fill_bound, pair_accounts_before_fill, settle_bound,
        SettleFundingFillBound, SettleFundingFillBoundBumps,
    },
    instructions::settlement::funded_health::index_for,
    state::copy::{
        RunTable, Strategy, StrategyFill, StrategyFillStatus, STRATEGY_FILL_RESERVED,
        STRATEGY_FILL_ROLE_MAKER, STRATEGY_FILL_ROLE_TAKER, STRATEGY_FILL_SEED,
        STRATEGY_FILL_VERSION, STRATEGY_SEED, STRATEGY_VERSION,
    },
};
use anchor_lang::prelude::*;

/// Which orders of the fill belong to a published strategy: each `Some` is
/// that order's funding-domain digest, the seed of its `StrategyFill`. At
/// least one side is named.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Debug, PartialEq, Eq)]
pub struct StrategySides {
    pub maker: Option<[u8; 32]>,
    pub taker: Option<[u8; 32]>,
}

impl StrategySides {
    /// A fill with no strategy side belongs on `settle_funding_fill`.
    pub fn require_any(&self) -> Result<()> {
        require!(
            self.maker.is_some() || self.taker.is_some(),
            CopyError::StrategySide
        );
        Ok(())
    }
}

#[derive(Accounts)]
#[instruction(epoch: u64, fill: FillArgs, sides: StrategySides)]
pub struct SettleStrategyFill<'info> {
    /// Exactly the accounts of `settle_funding_fill`. Its `config` binds the
    /// submitter to the settler key (`SettlementError::UnauthorizedSubmitter`).
    pub leg: SettleFundingFillBound<'info>,
    /// The settler again, writable: it pays rent for a record a fill creates.
    /// Must be the leg's submitter, so only the settler pays.
    #[account(
        mut,
        address = leg.fill.sequencer.key() @ SettlementError::UnauthorizedSubmitter,
    )]
    pub settler: Signer<'info>,
    /// The maker's strategy, when the maker is a leader (`sides.maker`).
    /// Writable: a fill that starts a run numbers it in the strategy's run
    /// table (`Strategy::runs`).
    #[account(
        mut,
        seeds = [STRATEGY_SEED, leg.fill.maker_trader_account.key().as_ref()],
        bump = maker_strategy.bump,
        constraint = maker_strategy.vega_state == leg.fill.vega_state.key() @ CopyError::StrategySide,
    )]
    pub maker_strategy: Option<Box<Account<'info, Strategy>>>,
    /// The maker order's record, created by its first recorded fill. A seed
    /// of an unnamed side is all zero; such an account is refused by the
    /// handler (`StrategySide`) before anything is written.
    #[account(
        init_if_needed,
        payer = settler,
        space = StrategyFill::LEN,
        seeds = [STRATEGY_FILL_SEED, leg.fill.maker_trader_account.key().as_ref(), sides.maker.unwrap_or_default().as_ref()],
        bump,
    )]
    pub maker_strategy_fill: Option<Box<Account<'info, StrategyFill>>>,
    /// The taker's strategy, when the taker is a leader (`sides.taker`),
    /// as the maker's.
    #[account(
        mut,
        seeds = [STRATEGY_SEED, leg.fill.taker_trader_account.key().as_ref()],
        bump = taker_strategy.bump,
        constraint = taker_strategy.vega_state == leg.fill.vega_state.key() @ CopyError::StrategySide,
    )]
    pub taker_strategy: Option<Box<Account<'info, Strategy>>>,
    /// The taker order's record, as the maker's.
    #[account(
        init_if_needed,
        payer = settler,
        space = StrategyFill::LEN,
        seeds = [STRATEGY_FILL_SEED, leg.fill.taker_trader_account.key().as_ref(), sides.taker.unwrap_or_default().as_ref()],
        bump,
    )]
    pub taker_strategy_fill: Option<Box<Account<'info, StrategyFill>>>,
    pub system_program: Program<'info, System>,
}

/// The leader order a record belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LeaderOrder {
    pub(crate) root: Pubkey,
    pub(crate) leader: Pubkey,
    pub(crate) digest: [u8; 32],
    pub(crate) market: Pubkey,
    pub(crate) market_index: u16,
    pub(crate) side: u8,
    pub(crate) order_total: u64,
    pub(crate) bump: u8,
}

/// One fill of a leader order, as its record takes it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct RecordFill {
    pub(crate) order: LeaderOrder,
    pub(crate) size: u64,
    pub(crate) price: u64,
    /// The leader's order rested (maker) rather than took liquidity.
    pub(crate) maker: bool,
    /// The leader's position in this market before the fill.
    pub(crate) position_before: i128,
    /// The leader's cross equity before the fill, cash units.
    pub(crate) equity_before: i128,
    pub(crate) now: i64,
    pub(crate) slot: u64,
    /// The order's filled size before this fill, as the fill states it
    /// (`*_prior_filled`, checked against the portfolio by the fill).
    pub(crate) prior: u64,
    /// The strategy admitted new entries when the fill was made
    /// (`Strategy::accepts_entries`).
    pub(crate) admits: bool,
    /// The config authority held the strategy (`Strategy::authority_paused`)
    /// when the fill was made; a held fill never admits entries, and no
    /// follower mirrors its exit part either.
    pub(crate) held: bool,
}

/// Whether a slice may copy a fill with the leader in this role: a resting
/// leader always, a marketable one as the policy says (currently always, so
/// a taker fill starts or joins the run like a resting one).
pub(crate) fn copyable(maker: bool) -> bool {
    maker || policy::taker_fill_is_copyable(policy::MARKETABLE_LEADER)
}

/// Refuses a fill the record cannot take: a record of another order, root,
/// version or bump, one no longer open, a size of zero, a stated prior
/// filled size below what the record holds, or a fill past the order
/// (`RecordBinding`); or a fill not copyable while a run is open
/// (`LeaderRunOrder`, reachable only under a policy that does not copy taker
/// fills). A record not created yet (version 0) takes any fill
/// of its order. `prior` is the order's filled size before this fill.
pub(crate) fn check_record(
    r: &StrategyFill,
    o: &LeaderOrder,
    prior: u64,
    size: u64,
    copyable: bool,
) -> Result<()> {
    let overflow = || error!(VegaError::MathOverflow);
    require!(size > 0, CopyError::RecordBinding);
    let filled = prior.checked_add(size).ok_or_else(overflow)?;
    if r.version == 0 {
        require!(filled <= o.order_total, CopyError::RecordBinding);
        return Ok(());
    }
    require!(
        r.version == STRATEGY_FILL_VERSION
            && r.vega_state == o.root
            && r.leader_trader_account == o.leader
            && r.leader_order_digest == o.digest
            && r.perp_market == o.market
            && r.market_index == o.market_index
            && r.side == o.side
            && r.order_total == o.order_total
            && r.bump == o.bump
            && r.status == StrategyFillStatus::Open,
        CopyError::RecordBinding
    );
    // The fill checks `prior` against the order's own progress, so a prior
    // below the record would mean the record counted more than the order
    // filled. A prior above it is a fill settled without being recorded,
    // which `record_fill` books rather than refuse the leader's settlement.
    require!(prior >= r.cumulative_filled, CopyError::RecordBinding);
    require!(filled <= r.order_total, CopyError::RecordBinding);
    // Kept for a policy that does not copy taker fills: such a fill cannot
    // sit inside a run without being copied with it, nor split the run. With
    // taker fills copyable it joins the run instead, because a copy rule
    // must never refuse the leader's own settlement.
    require!(copyable || r.run_quantity() == 0, CopyError::LeaderRunOrder);
    Ok(())
}

/// The record after `u`: created on the order's first recorded fill, then
/// accumulated.
/// - The order's progress first: a new record starts at the stated prior
///   (the part before it is excluded, never copied); on an existing record a
///   prior above `cumulative_filled` is a gap settled without being recorded,
///   booked in `unrecorded_quantity` and never copied (excluded with
///   `copied_through` while no run is open, blocked inside an open run).
/// - Then the fill: a copyable fill on an empty run starts a run with the
///   leader's position and equity before it, and every copyable fill adds
///   its notional; one made while the strategy did not admit entries is
///   blocked. Taker fills are copyable under the current policy; a fill
///   not copyable (only under a policy that excludes taker fills) while no
///   run is open advances `copied_through` with it, so no slice copies it.
// Kept out of the handler: inlined, its record copy and arithmetic overflow
// the handler's 4 KB SBF frame.
#[inline(never)]
pub(crate) fn record_fill(r: &StrategyFill, u: &RecordFill) -> Result<StrategyFill> {
    let overflow = || error!(VegaError::MathOverflow);
    let copyable = copyable(u.maker);
    check_record(r, &u.order, u.prior, u.size, copyable)?;
    let mut n = r.clone();
    if n.version == 0 {
        let o = u.order;
        n.version = STRATEGY_FILL_VERSION;
        n.vega_state = o.root;
        n.leader_trader_account = o.leader;
        n.leader_order_digest = o.digest;
        n.perp_market = o.market;
        n.market_index = o.market_index;
        n.side = o.side;
        n.order_total = o.order_total;
        n.cumulative_filled = u.prior;
        n.copied_through = u.prior;
        n.first_prior_filled = u.prior;
        n.unrecorded_quantity = 0;
        n.run_blocked_quantity = 0;
        n.run_exit_held_quantity = 0;
        n.run_position_before = 0;
        n.run_equity_before = 0;
        n.run_notional = 0;
        n.run_first_ts = 0;
        n.run_first_slot = 0;
        n.fill_count = 0;
        n.maker_filled = 0;
        n.taker_filled = 0;
        n.first_slot = u.slot;
        n.status = StrategyFillStatus::Open;
        n.bump = o.bump;
        n.reserved = [0; STRATEGY_FILL_RESERVED];
        n.run_ordinal = 0;
    }
    let gap = u
        .prior
        .checked_sub(n.cumulative_filled)
        .ok_or_else(|| error!(CopyError::RecordBinding))?;
    if gap != 0 {
        n.unrecorded_quantity = n
            .unrecorded_quantity
            .checked_add(gap)
            .ok_or_else(overflow)?;
        let at = n.run_quantity();
        if at == 0 {
            n.copied_through = n.copied_through.checked_add(gap).ok_or_else(overflow)?;
        } else {
            n.run_blocked_quantity = n
                .run_blocked_quantity
                .checked_add(gap)
                .ok_or_else(overflow)?;
            // A gap booked during a hold may have been filled during it; its
            // eligibility cannot be shown, so it is treated as made then.
            if u.held {
                n.run_exit_held_quantity = n
                    .run_exit_held_quantity
                    .checked_add(held_exit_part(&n, at, gap))
                    .ok_or_else(overflow)?;
            }
        }
        n.cumulative_filled = u.prior;
    }
    let run_empty = n.run_quantity() == 0;
    let at = n.run_quantity();
    n.cumulative_filled = n
        .cumulative_filled
        .checked_add(u.size)
        .ok_or_else(overflow)?;
    n.fill_count = n.fill_count.checked_add(1).ok_or_else(overflow)?;
    if u.maker {
        n.maker_filled = n.maker_filled.checked_add(u.size).ok_or_else(overflow)?;
    } else {
        n.taker_filled = n.taker_filled.checked_add(u.size).ok_or_else(overflow)?;
    }
    if copyable {
        if run_empty {
            n.run_position_before = u.position_before;
            n.run_equity_before = u.equity_before;
            n.run_first_ts = u.now;
            n.run_first_slot = u.slot;
            n.run_notional = 0;
            n.run_blocked_quantity = 0;
            n.run_exit_held_quantity = 0;
        }
        if !u.admits || u.held {
            n.run_blocked_quantity = n
                .run_blocked_quantity
                .checked_add(u.size)
                .ok_or_else(overflow)?;
        }
        if u.held {
            n.run_exit_held_quantity = n
                .run_exit_held_quantity
                .checked_add(held_exit_part(&n, at, u.size))
                .ok_or_else(overflow)?;
        }
        let notional = u128::from(u.size)
            .checked_mul(u128::from(u.price))
            .ok_or_else(overflow)?;
        n.run_notional = n.run_notional.checked_add(notional).ok_or_else(overflow)?;
    } else {
        // `check_record` refused this fill behind an open run, so the run
        // is empty here and stays empty.
        n.copied_through = n.copied_through.checked_add(u.size).ok_or_else(overflow)?;
    }
    n.last_slot = u.slot;
    if n.cumulative_filled == n.order_total {
        n.status = StrategyFillStatus::Filled;
    }
    Ok(n)
}

/// How much of `size` base atoms placed at `at` in `r`'s run falls in the
/// run's exit part: its first `|run_position_before|` atoms when the run
/// reduces the leader's position (the rest of a flip only adds), or all of
/// it when the run only adds (a forced exit of a follower's opposite holding
/// follows that entry). A run moves one way, so its reducing part always
/// comes first. Every held atom of a run that only adds counts: a hold
/// copies nothing made during it, so not even a forced exit follows it.
pub(crate) fn held_exit_part(r: &StrategyFill, at: u64, size: u64) -> u64 {
    let reduces = match r.side {
        SIDE_SELL => r.run_position_before > 0,
        SIDE_BUY => r.run_position_before < 0,
        _ => false,
    };
    if !reduces {
        return size;
    }
    let end = u128::from(at) + u128::from(size);
    let part = end
        .min(r.run_position_before.unsigned_abs())
        .saturating_sub(u128::from(at));
    // At most `size`, so it fits.
    part.min(u128::from(size)) as u64
}

/// Whether a fill takes the record from no open run (`before`) to an open
/// one (`after`): such a fill starts a run, which takes the leader's next
/// ordinal in the market (`RunTable::start_run`). A fill joining an open run
/// keeps the run's ordinal, and one that leaves the run empty (a gap or a
/// fill not copyable while no run is open) starts nothing.
pub(crate) fn starts_run(before: &StrategyFill, after: &StrategyFill) -> bool {
    before.run_quantity() == 0 && after.run_quantity() != 0
}

/// The strategy's run table after a fill whose recorded legs are `steps`,
/// when the fill starts the record's run (`starts_run` from `before`): the
/// run takes the leader's next ordinal in the market
/// (`RunTable::start_run`, `RunTableFull` when the table has no room), and
/// every step inside the run is stamped with it. A fill on a record whose
/// run is open joins that run, which it may only while the run is the
/// market's latest started run (`RunTable::require_latest`,
/// `RunSuperseded`). `None` when the fill starts no run. Computed on a copy
/// written after the fill; kept out of the handler for its SBF frame.
#[inline(never)]
fn number_run(
    strategy: &Strategy,
    market_index: u16,
    before: &StrategyFill,
    steps: &mut [RecordedLeg],
) -> Result<Option<Box<RunTable>>> {
    if before.run_quantity() != 0 {
        // Every leg of the fill, and any gap before it, joins the open run.
        strategy
            .runs
            .require_latest(market_index, before.run_ordinal)?;
        return Ok(None);
    }
    // `record_legs` returns one step per leg and a fill has at least its own
    // leg; no steps would record nothing, so they would start no run.
    let Some(last) = steps.last() else {
        return Ok(None);
    };
    if !starts_run(before, &last.record) {
        return Ok(None);
    }
    let mut runs = Box::new(strategy.runs);
    let ordinal = runs.start_run(market_index)?;
    for step in steps.iter_mut().filter(|s| s.record.run_quantity() != 0) {
        step.record.run_ordinal = ordinal;
    }
    Ok(Some(runs))
}

/// The record after each leg of `legs` ((price, size), in leg order), from
/// `first` with each leg's price, size and prior. Every leg of a group joins
/// the run in leg order; only the first can start the run, so the position
/// and equity before the group are the run's. Kept out of the handler: its
/// record copies overflow the handler's 4 KB SBF frame.
#[inline(never)]
fn record_legs(
    record: &StrategyFill,
    legs: &[(u64, u64)],
    first: RecordFill,
) -> Result<Vec<RecordedLeg>> {
    let overflow = || error!(VegaError::MathOverflow);
    let mut current = Box::new(record.clone());
    let mut prior = first.prior;
    let mut steps = Vec::with_capacity(legs.len());
    for &(price, size) in legs {
        let next = Box::new(record_fill(
            &current,
            &RecordFill {
                size,
                price,
                prior,
                ..first
            },
        )?);
        let unrecorded_gap = next
            .unrecorded_quantity
            .checked_sub(current.unrecorded_quantity)
            .ok_or_else(overflow)?;
        prior = prior.checked_add(size).ok_or_else(overflow)?;
        steps.push(RecordedLeg {
            record: next.clone(),
            size,
            price,
            unrecorded_gap,
        });
        current = next;
    }
    Ok(steps)
}

/// A strategy side's planned record after each of its legs, and what each
/// leg's event reports.
struct Planned {
    side: usize,
    steps: Vec<RecordedLeg>,
    equity_before: i128,
    /// The strategy's run table after this fill, when the fill starts the
    /// record's run (`number_run`).
    runs: Option<Box<RunTable>>,
}

/// One leg as recorded: the record after it, the leg's size and price, and
/// the part of the order settled unrecorded before it.
struct RecordedLeg {
    record: Box<StrategyFill>,
    size: u64,
    price: u64,
    unrecorded_gap: u64,
}

/// Settles a signed cross-margin fill through `settle_bound` and records it on
/// each named strategy side's `StrategyFill`, the leader's equity and position
/// read before the fill. Every check runs before the fill; the records are
/// written after it.
pub fn settle_strategy_fill<'info>(
    ctx: Context<'_, '_, 'info, 'info, SettleStrategyFill<'info>>,
    epoch: u64,
    fill: FillArgs,
    sides: StrategySides,
) -> Result<()> {
    crate::accounting_version::require_funding(
        &ctx.accounts.leg.fill.vega_state.to_account_info(),
    )?;
    require!(
        !ctx.accounts.leg.fill.vega_state.global_pause,
        VegaError::Paused
    );
    sides.require_any()?;
    // A group fill names only its taker: a strategy maker in a group is not
    // recorded, so the settler settles that maker as its own pair (a FOK
    // that needs it cannot fill and is killed).
    require!(
        fill.extra_makers.is_empty() || sides.maker.is_none(),
        CopyError::StrategySide
    );
    // Each leg as the taker's record takes it, in leg order: (price, size).
    let legs: Vec<(u64, u64)> = std::iter::once((fill.fill_price, fill.fill_size))
        .chain(
            fill.extra_makers
                .iter()
                .map(|l| (l.fill_price, l.fill_size)),
        )
        .collect();
    let group_total = legs
        .iter()
        .try_fold(0u64, |t, (_, size)| t.checked_add(*size))
        .ok_or_else(|| error!(VegaError::MathOverflow))?;
    let a = &ctx.accounts;
    let named = [sides.maker, sides.taker];
    let present = [
        (a.maker_strategy.is_some(), a.maker_strategy_fill.is_some()),
        (a.taker_strategy.is_some(), a.taker_strategy_fill.is_some()),
    ];
    for (digest, (strategy, record)) in named.iter().zip(present) {
        require!(
            strategy == digest.is_some() && record == digest.is_some(),
            CopyError::StrategySide
        );
    }
    // One trader account on both sides would write one strategy's run table
    // twice, the second write dropping the first.
    if let (Some(m), Some(t)) = (&a.maker_strategy, &a.taker_strategy) {
        require_keys_neq!(m.key(), t.key(), CopyError::StrategySide);
    }
    // The fill reads its remaining accounts as markets, prices and debt
    // records; none of them may be a strategy account this instruction
    // writes or reads.
    let own: Vec<Pubkey> = [
        a.maker_strategy.as_ref().map(|x| x.key()),
        a.maker_strategy_fill.as_ref().map(|x| x.key()),
        a.taker_strategy.as_ref().map(|x| x.key()),
        a.taker_strategy_fill.as_ref().map(|x| x.key()),
    ]
    .into_iter()
    .flatten()
    .collect();
    let remaining: &'info [AccountInfo<'info>] = ctx.remaining_accounts;
    require!(
        remaining.iter().all(|x| !own.contains(x.key)),
        ClearingError::Dependencies
    );
    // A locked party's event and round close the remaining accounts; the
    // checks below read the fill's own accounts without them, and the fill
    // itself (`settle_bound`) takes and applies them.
    let full_remaining = remaining;
    let (remaining, _, _) = crate::instructions::settlement::clearing_funding_fill::split_fill_demand(
        &ctx.accounts.leg.fill,
        full_remaining,
        &fill,
    )?;

    let clock = Clock::get()?;
    let f = &a.leg.fill;
    let root = f.vega_state.key();
    let market = f.perp_market.key();
    let orders: [&SignedOrderFields; 2] = [&fill.maker, &fill.taker];
    let traders = [&f.maker_trader_account, &f.taker_trader_account];
    let agents = [f.maker_agent_auth.agent, f.taker_agent_auth.agent];
    let records = [&a.maker_strategy_fill, &a.taker_strategy_fill];
    let strategies = [&a.maker_strategy, &a.taker_strategy];
    let priors = [fill.maker_prior_filled, fill.taker_prior_filled];
    let portfolios = [&f.maker_portfolio, &f.taker_portfolio];
    let bumps = [ctx.bumps.maker_strategy_fill, ctx.bumps.taker_strategy_fill];
    let mut leader_orders: [Option<LeaderOrder>; 2] = [None, None];
    for side in 0..2 {
        let Some(digest) = named[side] else {
            continue;
        };
        let o = orders[side];
        let (signed_fields, signed) = signed_order(
            f,
            o,
            traders[side].owner,
            traders[side].account_index,
            agents[side],
        )?;
        require!(signed == digest, CopyError::LeaderDigest);
        require!(o.margin_mode == MARGIN_CROSS, CopyError::UnsupportedSlice);
        // The order's progress, read by the same function the fill stages
        // it with (`order_prior`: cancel watermark, slot identity, capacity,
        // with the fill's errors). A resent fill names a prior below it and
        // is refused with the fill's own replay code, the one a retry reads
        // as "already settled", before the record's checks could report it
        // as a record mismatch. The fill makes both checks again.
        let (_, progress) = order_prior(
            &portfolios[side].state,
            signed_fields.agent,
            signed_fields.nonce,
            signed_fields.size,
            signed_fields.expiry,
            signed,
        )?;
        require!(priors[side] == progress, SignedOrderError::FillReplay);
        let order = LeaderOrder {
            root,
            leader: traders[side].key(),
            digest,
            market,
            market_index: f.perp_market.market_index,
            side: o.side,
            order_total: o.size,
            bump: bumps[side].ok_or_else(|| error!(CopyError::StrategySide))?,
        };
        let record = records[side]
            .as_ref()
            .ok_or_else(|| error!(CopyError::StrategySide))?;
        // The taker's record takes the whole group; the maker's only leg 0.
        check_record(
            record,
            &order,
            priors[side],
            if side == 1 {
                group_total
            } else {
                fill.fill_size
            },
            copyable(side == 0),
        )?;
        let strategy = strategies[side]
            .as_ref()
            .ok_or_else(|| error!(CopyError::StrategySide))?;
        require!(
            strategy.version == STRATEGY_VERSION,
            CopyError::StrategySide
        );
        leader_orders[side] = Some(order);
    }

    // The leader's equity before the fill, from the same market triples,
    // collateral pairs and debt records the fill reads next (which checks
    // them again as it always does).
    let pool = f.pool.key();
    let pool_epoch = f.pool.epoch;
    let now = clock.unix_timestamp;
    let current = trusted_funded_market(market, &f.perp_market, &f.oracle, root, now)?;
    let index_account = remaining
        .get(FUNDING_MARKET_AT)
        .ok_or_else(|| error!(ClearingError::Dependencies))?;
    let funding_index = index_for(
        index_account,
        pool,
        market,
        pool_epoch,
        now,
        f.perp_market.funding_period_secs,
    )?;
    let flags = (
        a.leg.config.collateral_margin,
        a.leg.config.collateral_recognition,
    );
    let (union, triples, margin_accounts) = pair_accounts_before_fill(
        f,
        [&a.leg.maker_collateral, &a.leg.taker_collateral],
        flags,
        remaining,
        fill.extra_makers.len(),
    )?;
    let (markets, indices) = load_markets(
        current,
        funding_index,
        &union,
        &triples,
        root,
        pool,
        pool_epoch,
        now,
    )?;
    let mut margin = FillCollateral::new(
        a.leg.config.collateral_margin,
        a.leg.config.collateral_recognition,
        &a.leg.maker_collateral,
        &a.leg.taker_collateral,
    );
    margin.load(
        root,
        f.vega_state.settlement_mint,
        [traders[0].key(), traders[1].key()],
        &margin_accounts,
        now,
    )?;
    // The leader's equity is valued at the settlement rate the fill converts
    // at, read now (a Valid reading, before any record is planned) and again
    // by `settle_bound` from the same accounts in this transaction.
    let rate = a.leg.rate.read(&root)?.valid()?;
    let cash = [&f.maker_cash, &f.taker_cash];
    let mut planned: Vec<Planned> = Vec::with_capacity(2);
    for side in 0..2 {
        let Some(order) = leader_orders[side] else {
            continue;
        };
        let equity_before = leader_equity(
            portfolios[side],
            cash[side],
            rate,
            &margin,
            side,
            &markets,
            &indices,
        )?;
        let record = records[side]
            .as_ref()
            .ok_or_else(|| error!(CopyError::StrategySide))?;
        let strategy = strategies[side]
            .as_ref()
            .ok_or_else(|| error!(CopyError::StrategySide))?;
        let admits = strategy.accepts_entries();
        let mut steps = record_legs(
            record,
            if side == 1 { &legs[..] } else { &legs[..1] },
            RecordFill {
                order,
                size: 0,
                price: 0,
                maker: side == 0,
                position_before: position(&portfolios[side].state, market).quantity,
                equity_before,
                now,
                slot: clock.slot,
                prior: priors[side],
                admits,
                held: strategy.authority_paused,
            },
        )?;
        let runs = number_run(strategy, order.market_index, record, &mut steps)?;
        planned.push(Planned {
            side,
            steps,
            equity_before,
            runs,
        });
    }

    let leg_bumps = ctx.bumps.leg;
    settle_bound(
        Context::new(ctx.program_id, &mut ctx.accounts.leg, full_remaining, leg_bumps),
        epoch,
        fill.clone(),
        false,
    )?;

    let a = &mut *ctx.accounts;
    for p in &planned {
        let Some(runs) = &p.runs else {
            continue;
        };
        let strategy = if p.side == 0 {
            &mut a.maker_strategy
        } else {
            &mut a.taker_strategy
        };
        strategy
            .as_mut()
            .ok_or_else(|| error!(CopyError::StrategySide))?
            .runs = **runs;
    }
    for p in planned {
        let slot = if p.side == 0 {
            &mut a.maker_strategy_fill
        } else {
            &mut a.taker_strategy_fill
        };
        let record = slot
            .as_mut()
            .ok_or_else(|| error!(CopyError::StrategySide))?;
        let maker = p.side == 0;
        let key = record.key();
        for step in &p.steps {
            let r = &step.record;
            emit!(StrategyFillRecorded {
                strategy_fill: key,
                leader_trader_account: r.leader_trader_account,
                perp_market: market,
                role: if maker {
                    STRATEGY_FILL_ROLE_MAKER
                } else {
                    STRATEGY_FILL_ROLE_TAKER
                },
                side: r.side,
                fill_size: step.size,
                fill_price: step.price,
                cumulative_filled: r.cumulative_filled,
                copied_through: r.copied_through,
                run_quantity: r.run_quantity(),
                leader_equity_before: p.equity_before,
                copyable: copyable(maker),
                status: r.status,
                run_blocked_quantity: r.run_blocked_quantity,
                unrecorded_gap: step.unrecorded_gap,
                run_exit_held_quantity: r.run_exit_held_quantity,
                rate,
                run_ordinal: r.run_ordinal,
            });
        }
        let last = p
            .steps
            .into_iter()
            .last()
            .ok_or_else(|| error!(CopyError::StrategySide))?;
        ***record = *last.record;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
