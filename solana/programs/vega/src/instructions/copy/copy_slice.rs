//! `open_copy_slice`, `add_copy_slice_makers` and `close_copy_slice`: a copy
//! slice of one leader run is opened from signed resting orders, its makers
//! are reserved, its plan is fixed at seal, and after its deadline it is
//! closed and its residual booked. Opening and adding are settler only; no
//! position, cash, fee, pending or debt changes there, only rent for the
//! slice (and the leader's sequence on its first slice), paid by the
//! settler. Closing is open to anyone and moves only the slice's residual
//! to the fee reserve (`CloseCopySlice`).
//!
//! Opening consumes the leader order's uncopied run (`StrategyFill`) whole:
//! the run snapshot moves to the slice and the record starts its next run, so
//! a later slice can never copy the same fills again. The slice takes the
//! leader's next sequence (`CopyLeader`), which is also its address seed.
//! A run may hold fills where the leader's order took liquidity as well as
//! fills where it rested: those settled before the slice opened, so the BBO
//! and makers it names are checked at their filled sizes after them. The
//! leader fills ahead of its followers only because the settler opens a
//! taker leader's slice after every maker pair of the matching event has
//! settled: the chain cannot tell which pairs belong to one event. A pair
//! sent later against a maker the slice has used, at the maker's filled
//! size from before that use, is refused (`FillReplay`).
//!
//! Prices come only from signed orders. When both sides have demand the
//! settler names the best bid and ask, signed resting orders on the slice
//! market, and their midpoint (checked against the oracle index) prices the
//! crossing between copiers and faders. The residual of the larger side is
//! served by reserved maker orders, each at its own signed price. Each
//! order's filled size on chain must equal the prior the settler names, so a
//! slice is built on the book as it stands. Signatures prove an order was
//! signed, not that it was used once: a maker order is reserved at most once
//! per slice (by digest, and one order per portfolio slot), and a chunk later
//! consumes it only while its filled size still equals the reserved prior
//! plus what the slice has used. The leader's own resting order (including
//! the remainder of an order that took liquidity and then rested) may be the
//! best bid or ask (a price reference only), never a maker.
//!
//! Order of work, every check before any write: root, pause, domain and
//! settler; the sUSDaf settlement rate accounts and a usable reading
//! (`SettlementRateUnavailable` when Broken or absent, `RateSourceInvalid`
//! for refused rate accounts); the record, strategy, market and oracle
//! bindings; the market's written rules (a halted market
//! opens no slice and takes no maker, `MarketHalted`); a run to copy, and
//! the leader's next unopened run in the market (`Strategy::runs`,
//! `RunOutOfOrder`); the sequence; the maker count and the account groups;
//! the records of the market's next runs when named (`SliceBinding`);
//! whether entries are open (the strategy's state and a reduce-only market,
//! which still lets the slice copy exits); in Alarm, what the run
//! may open with (`alarm_entry_skip`: an exit-only run or one whose entries
//! are already off opens as it is, a flip opens with entries off
//! (`RateAlarm`), as does an open or increase with a copyable entry part
//! when one of the market's later runs named after it (its chain) opens in
//! Alarm on its own; any other open or increase with a copyable entry part
//! is `SettlementRateAlarm`);
//! and demand; the signatures over exactly the
//! BBO and maker orders, in that order; each order; the BBO; each maker,
//! whose signed price must be on the market's tick (`OffTickPrice`); the plan
//! when sealing. Adding makers also needs the slice's own pool and a slot no
//! later than its deadline, and in Alarm a slice that copies no entry
//! (`open_reading`, after those checks).
//!
//! The three rate accounts are fixed accounts (after `system_program` when
//! opening, after `strategy` when adding). Opening takes `strategy`
//! writable: it marks the run opened in the strategy's run table.
//!
//! Remaining accounts: four per signed order (`ORDER_ACCOUNTS`), all
//! read-only: its `TraderAccount`, `AgentAuth`, agent nonce
//! (`["agent_nonce", wallet, agent]`) and `FundingPortfolio`; the BBO bid, the
//! BBO ask, then the makers in their listed order. A BBO order may also be
//! listed once as a maker. Opening may name up to `MAX_NEXT_RUNS` more
//! accounts after the groups, read-only: the `StrategyFill` records of the
//! leader's next runs in the market after this one, in run order
//! (`run_ordinal` one, two, ... higher). They are checked whenever named
//! and read only in Alarm, where an open or increase opens with entries off
//! when one of them opens in Alarm on its own (`alarm_entry_skip`): a chain
//! such as open, increase, exit lets the open and the increase open with
//! entries off so the exit is reached without opening entry exposure.
//! Without such a record the run waits for Valid, and a chain longer than
//! `MAX_NEXT_RUNS` waits too.
use crate::constants::{AGENT_AUTH_SEED, TRADER_SEED, VAULT_LEDGER_SEED, VEGA_STATE_SEED};
use crate::state::market_rules::{MarketRules, MarketStatus};
use crate::{
    clearing_core::{
        order_prior, trusted_funded_market, validate_portfolio, ClearingError,
        CLEARING_PORTFOLIO_LEN,
    },
    errors::{CopyError, SettlementError, VegaError},
    events::{
        CopySkipReason, CopySliceClosed, CopySliceMakersAdded, CopySliceOpened, CopySliceSealed,
    },
    constants::FUNDING_PORTFOLIO_SEED,
    instructions::copy::copy_mandate::CopyMode,
    instructions::copy::follower::{boxed, strategy_skip},
    instructions::copy::leader::{market_name, next_sequence},
    instructions::copy::policy,
    instructions::copy::settle_copy_chunk::copyable_entry,
    instructions::settlement::auth::admission,
    instructions::settlement::auth::order::{
        validate_order, SignedOrder, MARGIN_CROSS, OTYPE_LIMIT, SIDE_BUY, SIDE_SELL, TIF_GTC,
    },
    instructions::settlement::auth::settle_order::SignedOrderError,
    instructions::settlement::auth::signed_fill::{
        expand_order, verify_orders_prior, SignedOrderFields,
    },
    instructions::settlement::clearing_funding_fill::funding_domain_digest,
    instructions::settlement::fee_wallet::{
        send_booked_fees, FeeKeys, FeeWalletAccounts, FeeWalletAccountsBumps,
        __client_accounts_fee_wallet_accounts, __cpi_client_accounts_fee_wallet_accounts,
    },
    instructions::settlement::funded_health::validate_funded,
    instructions::settlement::rate_accounts::{
        RateRead, SettlementRateAccounts, SettlementRateAccountsBumps,
        __client_accounts_settlement_rate_accounts, __cpi_client_accounts_settlement_rate_accounts,
    },
    math::copy::{classify, copy_legs, unheld_exit_part, Intent},
    math::copy_slice::{demand_shape, maker_band_bps, midpoint, plan, within_band, SlicePlan},
    math::share_ledger::{residual_booked_usd, residual_kept, PoolTotals, ATOM},
    state::{
        copy::{
            CopyConfig, CopyLeader, CopySlice, SliceMaker, Strategy, StrategyFill,
            COPY_CONFIG_SEED, COPY_LEADER_SEED, COPY_SLICE_SEED, COPY_SLICE_VERSION,
            DEFAULT_SLICE_LIFETIME_SLOTS, MAX_SLICE_MAKERS, SLICE_ENTRY, SLICE_EXIT,
            SLICE_NO_EXCESS, SLICE_NO_SKIP, STRATEGY_FILL_SEED, STRATEGY_FILL_VERSION,
            STRATEGY_SEED, STRATEGY_VERSION,
        },
        residual_bookable, AgentAuth, CashPool, FundingPortfolio, FundingSettlementLedger,
        PerpMarket, ProtocolConfig, TraderAccount, VaultLedger, VegaState,
        FUNDING_SETTLEMENT_LEDGER_SEED, PROTOCOL_CONFIG_SEED,
    },
};
use anchor_lang::prelude::*;
use anchor_lang::solana_program::sysvar;

/// Accounts per signed order in the remaining accounts (module doc).
pub const ORDER_ACCOUNTS: usize = 4;
const TRADER: usize = 0;
const AUTH: usize = 1;
const NONCE: usize = 2;
const PORTFOLIO: usize = 3;

/// A signed resting order and the order's filled size on chain the settler
/// read before this instruction.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Debug, PartialEq, Eq)]
pub struct SignedResting {
    pub order: SignedOrderFields,
    pub prior_filled: u64,
}

/// The best bid (a buy) and best ask (a sell) the slice midpoint comes from.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Debug, PartialEq, Eq)]
pub struct SignedBbo {
    pub bid: SignedResting,
    pub ask: SignedResting,
}

/// A maker order reserved for the excess side: `reserve` base atoms of it, a
/// lot multiple no larger than what is left of the order.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Debug, PartialEq, Eq)]
pub struct SliceMakerArgs {
    pub order: SignedOrderFields,
    pub prior_filled: u64,
    pub reserve: u64,
}

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Debug, PartialEq, Eq)]
pub struct OpenCopySliceArgs {
    /// The leader order whose uncopied run the slice copies; must be the
    /// record's.
    pub leader_order_digest: [u8; 32],
    /// The leader's next sequence: `CopyLeader.last_sequence + 1`.
    pub sequence: u64,
    /// Committed follower demand, `[side][exit, entry]`, base atoms, lot
    /// multiples.
    pub demand: [[u64; 2]; 2],
    /// Required exactly when both sides have demand (the slice crosses).
    pub bbo: Option<SignedBbo>,
    /// Makers reserved now, best price first.
    pub makers: Vec<SliceMakerArgs>,
    /// Index of the prior Ed25519 instruction carrying every signature: the
    /// bid, the ask, then the makers.
    pub verify_ix: u16,
    /// Fix the plan now; no maker can be added after.
    pub seal: bool,
    /// Remaining accounts per signed order, in order: `ORDER_ACCOUNTS` each.
    pub accounts: Vec<u8>,
}

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Debug, PartialEq, Eq)]
pub struct AddCopySliceMakersArgs {
    /// The slice's sequence (its address seed).
    pub sequence: u64,
    /// Makers to reserve, continuing the slice's best-price-first order.
    pub makers: Vec<SliceMakerArgs>,
    pub verify_ix: u16,
    pub seal: bool,
    pub accounts: Vec<u8>,
}

#[derive(Accounts)]
#[instruction(args: OpenCopySliceArgs)]
pub struct OpenCopySlice<'info> {
    /// Pays rent for the slice (returned at close) and the leader's sequence.
    #[account(
        mut,
        address = protocol_config.settler @ SettlementError::UnauthorizedSubmitter,
    )]
    pub settler: Signer<'info>,
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    #[account(
        seeds = [PROTOCOL_CONFIG_SEED, vega_state.key().as_ref()],
        bump = protocol_config.bump,
        constraint = protocol_config.settler != Pubkey::default() @ SettlementError::UnauthorizedSubmitter,
    )]
    pub protocol_config: Box<Account<'info, ProtocolConfig>>,
    #[account(
        seeds = [COPY_CONFIG_SEED, vega_state.key().as_ref()],
        bump = copy_config.bump,
    )]
    pub copy_config: Box<Account<'info, CopyConfig>>,
    /// The run's market; canonical address and root checked by
    /// `trusted_funded_market`.
    #[account(address = strategy_fill.perp_market @ CopyError::SliceBinding)]
    pub perp_market: Box<Account<'info, PerpMarket>>,
    /// CHECK: the market's vega-oracle feed, read by `trusted_funded_market`.
    #[account(address = perp_market.oracle @ CopyError::SliceBinding)]
    pub oracle: AccountInfo<'info>,
    /// The pool the signed orders are bound to (their digest domain).
    #[account(
        seeds = [crate::instructions::admin::clearing_funding_state::CASH_POOL_SEED,
            vega_state.key().as_ref(), vega_state.settlement_mint.as_ref(), &pool.epoch.to_le_bytes()],
        bump = pool.bump,
    )]
    pub pool: Box<Account<'info, CashPool>>,
    /// The leader's strategy: its state decides whether the slice copies
    /// entries; its run table (`Strategy::runs`) must show the record's run
    /// as the leader's next unopened run in the market, and marks it opened.
    #[account(
        mut,
        seeds = [STRATEGY_SEED, strategy_fill.leader_trader_account.as_ref()],
        bump = strategy.bump,
        has_one = vega_state @ CopyError::SliceBinding,
    )]
    pub strategy: Box<Account<'info, Strategy>>,
    /// The leader order's record; its run moves to the slice.
    #[account(
        mut,
        seeds = [STRATEGY_FILL_SEED, strategy_fill.leader_trader_account.as_ref(), strategy_fill.leader_order_digest.as_ref()],
        bump = strategy_fill.bump,
        has_one = vega_state @ CopyError::SliceBinding,
    )]
    pub strategy_fill: Box<Account<'info, StrategyFill>>,
    #[account(
        init_if_needed,
        payer = settler,
        space = CopyLeader::LEN,
        seeds = [COPY_LEADER_SEED, strategy_fill.leader_trader_account.as_ref()],
        bump,
    )]
    pub copy_leader: Box<Account<'info, CopyLeader>>,
    /// Created here at the leader's next sequence; a repeated sequence finds
    /// it already in use.
    #[account(
        init,
        payer = settler,
        space = CopySlice::LEN,
        seeds = [COPY_SLICE_SEED, strategy_fill.leader_trader_account.as_ref(), &args.sequence.to_le_bytes()],
        bump,
    )]
    pub copy_slice: Box<Account<'info, CopySlice>>,
    /// CHECK: the instructions sysvar, read for the prior Ed25519 instruction.
    #[account(address = sysvar::instructions::ID)]
    pub instructions_sysvar: AccountInfo<'info>,
    pub system_program: Program<'info, System>,
    /// The sUSDaf settlement rate (`SettlementRate`, the staking vault, the
    /// sUSDaf mint), read-only: a slice opens at a Valid reading; in Alarm
    /// only with its exits (`alarm_entry_skip`).
    pub rate: SettlementRateAccounts<'info>,
}

#[derive(Accounts)]
#[instruction(args: AddCopySliceMakersArgs)]
pub struct AddCopySliceMakers<'info> {
    #[account(address = protocol_config.settler @ SettlementError::UnauthorizedSubmitter)]
    pub settler: Signer<'info>,
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    #[account(
        seeds = [PROTOCOL_CONFIG_SEED, vega_state.key().as_ref()],
        bump = protocol_config.bump,
        constraint = protocol_config.settler != Pubkey::default() @ SettlementError::UnauthorizedSubmitter,
    )]
    pub protocol_config: Box<Account<'info, ProtocolConfig>>,
    #[account(
        seeds = [COPY_CONFIG_SEED, vega_state.key().as_ref()],
        bump = copy_config.bump,
    )]
    pub copy_config: Box<Account<'info, CopyConfig>>,
    #[account(address = copy_slice.perp_market @ CopyError::SliceBinding)]
    pub perp_market: Box<Account<'info, PerpMarket>>,
    /// CHECK: the market's vega-oracle feed, read by `trusted_funded_market`.
    #[account(address = perp_market.oracle @ CopyError::SliceBinding)]
    pub oracle: AccountInfo<'info>,
    #[account(
        seeds = [crate::instructions::admin::clearing_funding_state::CASH_POOL_SEED,
            vega_state.key().as_ref(), vega_state.settlement_mint.as_ref(), &pool.epoch.to_le_bytes()],
        bump = pool.bump,
    )]
    pub pool: Box<Account<'info, CashPool>>,
    #[account(
        mut,
        seeds = [COPY_SLICE_SEED, copy_slice.leader_trader_account.as_ref(), &args.sequence.to_le_bytes()],
        bump = copy_slice.bump,
        has_one = vega_state @ CopyError::SliceBinding,
    )]
    pub copy_slice: Box<Account<'info, CopySlice>>,
    /// CHECK: the instructions sysvar, read for the prior Ed25519 instruction.
    #[account(address = sysvar::instructions::ID)]
    pub instructions_sysvar: AccountInfo<'info>,
    /// The slice leader's strategy, read for the leader's wallet: a maker
    /// from another of that wallet's accounts is still the leader.
    #[account(
        seeds = [STRATEGY_SEED, copy_slice.leader_trader_account.as_ref()],
        bump = strategy.bump,
        has_one = vega_state @ CopyError::SliceBinding,
    )]
    pub strategy: Box<Account<'info, Strategy>>,
    /// The sUSDaf settlement rate, read-only: makers are added at a Valid
    /// reading, or in Alarm when the slice copies no entry
    /// (`open_reading`).
    pub rate: SettlementRateAccounts<'info>,
}

/// The leader run a slice copies, as the record holds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RunSnapshot {
    pub(crate) side: u8,
    /// The whole run, base atoms: the leader's move. For a decrease, close or
    /// flip, exits follow `min(quantity, |before|)` less `exit_held_quantity`;
    /// for a run that only adds, the forced exit of an opposite holding is
    /// skipped only when the whole run was held.
    pub(crate) quantity: u64,
    /// The part entries may copy (`StrategyFill::copyable_run_quantity`).
    pub(crate) entry_quantity: u64,
    /// The part of the run's exit part recorded while the strategy was held,
    /// which no exit mirrors (`StrategyFill::run_exit_held_quantity`).
    pub(crate) exit_held_quantity: u64,
    pub(crate) before: i128,
    /// `before` moved by the whole run on the order's side.
    pub(crate) after: i128,
    pub(crate) equity: i128,
    pub(crate) notional: u128,
    pub(crate) signal_ts: i64,
    pub(crate) first_slot: u64,
}

/// The record's uncopied run; an empty run has nothing to copy
/// (`NoUncopiedFill`).
pub(crate) fn run_snapshot(r: &StrategyFill) -> Result<RunSnapshot> {
    let quantity = r.run_quantity();
    require!(quantity != 0, CopyError::NoUncopiedFill);
    let moved = i128::from(quantity);
    let after = match r.side {
        SIDE_BUY => r.run_position_before.checked_add(moved),
        SIDE_SELL => r.run_position_before.checked_sub(moved),
        _ => return err!(CopyError::InvalidSide),
    }
    .ok_or_else(|| error!(VegaError::MathOverflow))?;
    Ok(RunSnapshot {
        side: r.side,
        quantity,
        entry_quantity: r.copyable_run_quantity(),
        exit_held_quantity: r.run_exit_held_quantity.min(quantity),
        before: r.run_position_before,
        after,
        equity: r.run_equity_before,
        notional: r.run_notional,
        signal_ts: r.run_first_ts,
        first_slot: r.run_first_slot,
    })
}

/// Whether a run whose first fill was at `run_first_ts` is young enough at
/// `now` (unix seconds) for entries: `max_signal_age_ms` of 0 is off. The
/// clock has one-second resolution, so the age is whole seconds; a run
/// stamped after the clock has no age.
pub(crate) fn entries_allowed(max_signal_age_ms: u64, run_first_ts: i64, now: i64) -> bool {
    if max_signal_age_ms == 0 {
        return true;
    }
    let seconds = u64::try_from(i128::from(now) - i128::from(run_first_ts)).unwrap_or(0);
    seconds.saturating_mul(1_000) <= max_signal_age_ms
}

/// Why a slice copies no entries: the strategy's state at opening first,
/// then a stale run. Exits do not read this: only the part of the run made
/// during a compliance hold is kept out of them (`exits_open`).
pub(crate) fn entries_skip(
    strategy: Option<CopySkipReason>,
    fresh: bool,
) -> Option<CopySkipReason> {
    strategy.or(if fresh {
        None
    } else {
        Some(CopySkipReason::SignalAge)
    })
}

/// `CopySlice.entries_skip` of a reason.
pub(crate) fn skip_tag(reason: Option<CopySkipReason>) -> u8 {
    reason.map_or(SLICE_NO_SKIP, |r| r as u8)
}

/// A slice reads only resting orders: GTC, plain limit, cross margin
/// (`MakerOrder`). The chunk settles makers on the cross route, and an order
/// that cannot rest is no evidence of the book.
pub(crate) fn resting_shape(o: &SignedOrder) -> Result<()> {
    require!(
        o.tif == TIF_GTC && o.otype == OTYPE_LIMIT && o.margin_mode == MARGIN_CROSS,
        CopyError::MakerOrder
    );
    Ok(())
}

/// The midpoint of a buy bid and a sell ask, within the spread and band
/// ceilings of the index (`math::copy_slice::midpoint`).
pub(crate) fn bbo_mid(
    bid: &SignedOrder,
    ask: &SignedOrder,
    index: u64,
    max_spread_bps: u16,
    max_band_bps: u16,
) -> Result<u64> {
    require!(
        bid.side == SIDE_BUY && ask.side == SIDE_SELL,
        CopyError::BboInvalid
    );
    midpoint(
        bid.limit_price,
        ask.limit_price,
        index,
        max_spread_bps,
        max_band_bps,
    )
}

/// One maker against the slice: an excess side to serve (`DemandMismatch`),
/// the side opposite it (`MakerOrder`), a reserve of whole lots within the
/// order's `remaining` size (`MakerReserve`), a price within the band
/// (`SliceBand`), and no better than `prev`, the price listed before it
/// (ascending asks for a buy excess, descending bids for a sell excess;
/// `MakerOrder`), so a chunk taking makers in order takes the best first.
#[allow(clippy::too_many_arguments)]
pub(crate) fn check_maker(
    excess: Option<u8>,
    o: &SignedOrder,
    reserve: u64,
    remaining: u64,
    lot: u64,
    index: u64,
    band_bps: u16,
    prev: Option<u64>,
) -> Result<()> {
    let excess = excess.ok_or_else(|| error!(CopyError::DemandMismatch))?;
    require!(o.side != excess, CopyError::MakerOrder);
    require!(
        lot > 0 && reserve >= lot && reserve % lot == 0 && reserve <= remaining,
        CopyError::MakerReserve
    );
    require!(
        within_band(o.limit_price, index, band_bps),
        CopyError::SliceBand
    );
    if let Some(prev) = prev {
        let ordered = if o.side == SIDE_SELL {
            prev <= o.limit_price
        } else {
            prev >= o.limit_price
        };
        require!(ordered, CopyError::MakerOrder);
    }
    Ok(())
}

/// The plan at seal; an excess side that nothing can serve (no crossing and
/// no maker) has no slice price, so it is refused (`DemandMismatch`).
pub(crate) fn sealed_plan(
    demand: [[u64; 2]; 2],
    mid: Option<u64>,
    makers: &[(u64, u64)],
    lot: u64,
) -> Result<SlicePlan> {
    let p = plan(demand, mid, makers, lot)?;
    require!(
        p.excess_side.is_none() || p.cross != 0 || p.maker_total != 0,
        CopyError::DemandMismatch
    );
    Ok(p)
}

/// A slice that copies no entries takes no entry demand (`DemandMismatch`):
/// entry demand nobody may fill would cross against, or take capacity from,
/// the exits the slice still serves.
pub(crate) fn require_entry_demand(demand: [[u64; 2]; 2], entries_open: bool) -> Result<()> {
    require!(
        entries_open
            || (demand[usize::from(SIDE_BUY)][SLICE_ENTRY] == 0
                && demand[usize::from(SIDE_SELL)][SLICE_ENTRY] == 0),
        CopyError::DemandMismatch
    );
    Ok(())
}

/// A slice whose run leaves no exit to mirror takes no exit demand
/// (`DemandMismatch`), for the same reason as `require_entry_demand`: every
/// fill of the run's exit part was made during a compliance hold, so every
/// chunk skips every exit and the demand would only reserve liquidity.
pub(crate) fn require_exit_demand(demand: [[u64; 2]; 2], exits_open: bool) -> Result<()> {
    require!(
        exits_open
            || (demand[usize::from(SIDE_BUY)][SLICE_EXIT] == 0
                && demand[usize::from(SIDE_SELL)][SLICE_EXIT] == 0),
        CopyError::DemandMismatch
    );
    Ok(())
}

/// Whether any of `run`'s exit part was made outside a compliance hold, so a
/// follower's exit may mirror it (`math::copy::unheld_exit_part`).
pub(crate) fn exits_open(run: &RunSnapshot) -> Result<bool> {
    let intent = classify(run.before, run.after)?;
    Ok(unheld_exit_part(intent, run.before, run.quantity, run.exit_held_quantity) != 0)
}

/// Whether no follower could mirror an entry of a run: the entry part of
/// `before → after` (none for a decrease or close, the growth for an open or
/// increase, `|after|` for a flip) less the run's blocked fills
/// (`quantity − entry_quantity`), the reduction a chunk applies
/// (`copyable_entry`). Read only from the run the instruction validated,
/// never from the demand or a client flag; entries turned off for another
/// reason (the strategy's state, the signal age, a reduce-only market) do
/// not make a run exit-only.
pub(crate) fn exit_only(
    before: i128,
    after: i128,
    quantity: u64,
    entry_quantity: u64,
) -> Result<bool> {
    // The entry part's size does not depend on the follower's mode.
    let entry = match copy_legs(before, after, CopyMode::Copy)?.entry {
        Some(e) => copyable_entry(e.leader_quantity, quantity, entry_quantity),
        None => 0,
    };
    Ok(entry == 0)
}

/// `exit_only` of a record's run.
pub(crate) fn run_exit_only(run: &RunSnapshot) -> Result<bool> {
    exit_only(run.before, run.after, run.quantity, run.entry_quantity)
}

/// The reading a slice takes makers at. Nothing converts there. A slice
/// that copies no entry has chunks that only reduce followers, which run in
/// Alarm at the read, so it takes makers at Valid or Alarm (`protective`);
/// a slice that copies entries needs a Valid reading (`SettlementRateAlarm`
/// in Alarm). Broken is `SettlementRateUnavailable` for both.
pub(crate) fn open_reading(read: &RateRead, copies_no_entry: bool) -> Result<()> {
    if copies_no_entry {
        read.protective()?;
    } else {
        read.valid()?;
    }
    Ok(())
}

/// The entries skip an Alarm adds when a slice opens, so the leader's exits
/// are mirrored now while entries wait for a Valid reading. `skip` is the
/// skip the slice already has (the strategy's state, the signal age, a
/// reduce-only market), `intent` the run's,
/// and `holds_back` whether the run holds back a run that could open now:
/// later runs of the market wait behind it (`RunTable::holds_back`) and one
/// of the market's next runs named after the signed orders' groups (the
/// chain, in run order) opens in Alarm on its own (`opens_in_alarm`, from
/// its record). The runs between this one and that run open the same way,
/// each naming the rest of the chain, so entries stay off along it.
/// - Valid, an exit-only run, or entries already off: nothing added.
/// - Alarm, a flip with a copyable entry part: `RateAlarm`, entries forced
///   off and recorded as missed; its chunks carry the flip's exits only.
/// - Alarm, an open or increase with a copyable entry part that holds back
///   such a run (directly or through the chain): `RateAlarm` as a flip, so
///   that run (a close of the same market, say) is not kept waiting for
///   the whole Alarm.
/// - Alarm, any other open or increase with a copyable entry part: refused
///   (`SettlementRateAlarm`): the run is mostly entry and is kept for a
///   Valid reading. A later run that would itself wait for Valid gains
///   nothing from it opening now, and a full run table gains nothing either:
///   no fill starts a run without a Valid reading.
/// Broken is `SettlementRateUnavailable` for every run.
pub(crate) fn alarm_entry_skip(
    read: &RateRead,
    exit_only: bool,
    skip: Option<CopySkipReason>,
    intent: Intent,
    holds_back: bool,
) -> Result<Option<CopySkipReason>> {
    read.protective()?;
    if read.valid().is_ok() || exit_only || skip.is_some() {
        return Ok(None);
    }
    require!(
        intent == Intent::Flip || holds_back,
        crate::errors::SettlementRateError::SettlementRateAlarm
    );
    Ok(Some(CopySkipReason::RateAlarm))
}

/// Whether a run opens in Alarm with nothing behind it (`alarm_entry_skip`
/// with `holds_back` false): exit-only, a flip (entries forced off), or
/// entries already off (`skip`).
pub(crate) fn opens_in_alarm(exit_only: bool, skip: Option<CopySkipReason>, intent: Intent) -> bool {
    exit_only || skip.is_some() || intent == Intent::Flip
}

/// The most records of the market's next runs an open may name after the
/// signed orders' groups (the chain an Alarm open follows). Bounds the
/// accounts and the reads; each adds one lock and 33 bytes.
pub const MAX_NEXT_RUNS: usize = 4;

/// The signed orders' groups and, after them, the optional records of the
/// market's next runs (module doc): exactly `ORDER_ACCOUNTS` per order, plus
/// at most `MAX_NEXT_RUNS` accounts (`SliceAccounts`).
pub(crate) fn split_next_runs<'a, T>(
    groups: &[u8],
    orders: usize,
    remaining: &'a [T],
) -> Result<(&'a [T], &'a [T])> {
    let n = orders
        .checked_mul(ORDER_ACCOUNTS)
        .ok_or_else(|| error!(CopyError::SliceAccounts))?;
    let extra = remaining
        .len()
        .checked_sub(n)
        .ok_or_else(|| error!(CopyError::SliceAccounts))?;
    require!(extra <= MAX_NEXT_RUNS, CopyError::SliceAccounts);
    require_groups(groups, orders, n)?;
    Ok(remaining.split_at(n))
}

/// The run of a record of the market's next runs, named so an Alarm open
/// can tell whether that run opens in Alarm. Every check refuses
/// `SliceBinding`: read-only; owned by Vega; a `StrategyFill` of this
/// version at its canonical address; the same root, leader and market as
/// `this` (the record being opened, at `this_key`, which it may not be);
/// and its open run numbered `ahead` runs after `this` one in the leader's
/// run table (`ahead` >= 1: the chain is named in run order, so a record
/// named twice or out of order is refused).
#[inline(never)]
fn next_run<'info>(
    info: &'info AccountInfo<'info>,
    this: &StrategyFill,
    this_key: Pubkey,
    ahead: u64,
) -> Result<RunSnapshot> {
    require!(
        !info.is_writable && *info.owner == crate::ID && info.key() != this_key,
        CopyError::SliceBinding
    );
    let n = boxed::<StrategyFill>(info).map_err(|_| error!(CopyError::SliceBinding))?;
    let (key, bump) = StrategyFill::find_address(&n.leader_trader_account, &n.leader_order_digest);
    let after = this
        .run_ordinal
        .checked_add(ahead)
        .ok_or_else(|| error!(VegaError::MathOverflow))?;
    require!(
        key == info.key()
            && n.bump == bump
            && n.version == STRATEGY_FILL_VERSION
            && n.vega_state == this.vega_state
            && n.leader_trader_account == this.leader_trader_account
            && n.market_index == this.market_index
            && n.perp_market == this.perp_market
            && n.run_ordinal == after,
        CopyError::SliceBinding
    );
    run_snapshot(&n)
}

/// A maker on the same side as a named best order may not be better than it
/// (`BboInvalid`): an ask below the best ask, or a bid above the best bid,
/// proves the named best bid and ask were not the best, so the midpoint would
/// be wrong. `bbo` is `(bid, ask)` when the slice crosses.
pub(crate) fn require_not_better_than_bbo(
    side: u8,
    price: u64,
    bbo: Option<(u64, u64)>,
) -> Result<()> {
    if let Some((bid, ask)) = bbo {
        let worse_or_equal = if side == SIDE_SELL {
            price >= ask
        } else {
            price <= bid
        };
        require!(worse_or_equal, CopyError::BboInvalid);
    }
    Ok(())
}

/// Exactly one group of `ORDER_ACCOUNTS` per signed order, covering every
/// remaining account (`SliceAccounts`).
pub(crate) fn require_groups(groups: &[u8], orders: usize, remaining: usize) -> Result<()> {
    require!(
        groups.len() == orders
            && groups.iter().all(|g| usize::from(*g) == ORDER_ACCOUNTS)
            && orders.checked_mul(ORDER_ACCOUNTS) == Some(remaining),
        CopyError::SliceAccounts
    );
    Ok(())
}

/// What every signed order of the call is read against.
struct Env<'a, 'info> {
    root: &'a AccountInfo<'info>,
    pool_key: Pubkey,
    pool: &'a CashPool,
    market: Pubkey,
    name: String,
    now: i64,
}

/// A signed order rebuilt from its accounts, with its digest.
struct Bound<'info> {
    order: SignedOrder,
    digest: [u8; 32],
    trader_key: Pubkey,
    trader: Box<Account<'info, TraderAccount>>,
    auth: Box<Account<'info, AgentAuth>>,
}

/// Binds an order's trader account and agent authorization (canonical
/// addresses, this root, read-only) and rebuilds the order from them, so its
/// signature verifies only for these accounts.
#[inline(never)]
fn bind_order<'info>(
    env: &Env<'_, 'info>,
    fields: &SignedOrderFields,
    group: &'info [AccountInfo<'info>],
) -> Result<Bound<'info>> {
    require!(
        group.iter().all(|a| !a.is_writable && !a.executable),
        ClearingError::Binding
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
        key == group[TRADER].key() && trader.bump == bump && trader.vega_state == env.root.key(),
        ClearingError::Binding
    );
    let auth = boxed::<AgentAuth>(&group[AUTH])?;
    let (key, bump) = Pubkey::find_program_address(
        &[AGENT_AUTH_SEED, auth.trader.as_ref(), auth.agent.as_ref()],
        &crate::ID,
    );
    require!(
        key == group[AUTH].key() && auth.bump == bump && auth.trader == trader.owner,
        ClearingError::Binding
    );
    let order = expand_order(
        fields,
        env.name.clone(),
        trader.owner,
        trader.account_index,
        auth.agent,
    );
    let digest = funding_domain_digest(env.root, (&env.pool_key, env.pool), &env.market, &order)?;
    Ok(Bound {
        order,
        digest,
        trader_key: group[TRADER].key(),
        trader,
        auth,
    })
}

/// Binds every order of the call and verifies the one prior Ed25519
/// instruction signs exactly them, in order.
fn bind_all<'info>(
    env: &Env<'_, 'info>,
    fields: &[&SignedOrderFields],
    remaining: &'info [AccountInfo<'info>],
    sysvar: &AccountInfo<'info>,
    verify_ix: u16,
) -> Result<Vec<Bound<'info>>> {
    let bound = fields
        .iter()
        .zip(remaining.chunks_exact(ORDER_ACCOUNTS))
        .map(|(f, g)| bind_order(env, f, g))
        .collect::<Result<Vec<_>>>()?;
    if !bound.is_empty() {
        let pairs: Vec<(Pubkey, [u8; 32])> =
            bound.iter().map(|b| (b.order.agent, b.digest)).collect();
        verify_orders_prior(sysvar, verify_ix, &pairs)?;
    }
    Ok(bound)
}

/// One order as the fill path would admit it to rest: an active agent and a
/// nonce above the watermarks (`admission::authenticate`), not expired, a
/// resting shape, for a maker the maximum order lifetime and the OCO expiry
/// binding (`clearing_lifecycle::admit_lifetime`), the fill path's account
/// and portfolio checks, and its filled size on chain equal to the stated
/// `prior` (`FillReplay`; a
/// cancelled order fails as the fill does). A maker is settled by the chunk
/// on the cross route, so its portfolio must be the one that route takes
/// (version 2); a best bid or ask is only a price reference, so a composite
/// portfolio (version 3) qualifies as on the composite fill route. Returns
/// what is left of the order.
#[inline(never)]
fn check_order<'info>(
    env: &Env<'_, 'info>,
    b: &Bound<'info>,
    prior: u64,
    maker: bool,
    group: &'info [AccountInfo<'info>],
) -> Result<u64> {
    let o = &b.order;
    admission::authenticate(
        o,
        &b.trader,
        &b.auth,
        &group[NONCE],
        env.root.key(),
        env.now,
    )?;
    validate_order(o, env.now, 0)?;
    resting_shape(o)?;
    if maker {
        crate::clearing_lifecycle::admit_lifetime(o, env.now)?;
    }
    let p = boxed::<FundingPortfolio>(&group[PORTFOLIO])?;
    let (key, bump) = Pubkey::find_program_address(
        &[
            FUNDING_PORTFOLIO_SEED,
            env.pool_key.as_ref(),
            b.trader_key.as_ref(),
        ],
        &crate::ID,
    );
    require!(
        key == group[PORTFOLIO].key()
            && p.state.bump == bump
            && (p.version == 2 || (!maker && p.version == 3))
            && p.units == 1
            && p.epoch == env.pool.epoch
            && p.state.pool == env.pool_key
            && p.state.trader_account == b.trader_key
            && group[PORTFOLIO].data_len() == CLEARING_PORTFOLIO_LEN + 10 + 128,
        ClearingError::Binding
    );
    if p.version == 2 {
        validate_funded(&p)?;
    } else {
        validate_portfolio(&p.state)?;
    }
    let (_, filled) = order_prior(&p.state, o.agent, o.nonce, o.size, o.expiry, b.digest)?;
    require!(filled == prior, SignedOrderError::FillReplay);
    Ok(o.size.saturating_sub(prior))
}

/// The written rules of the slice market; a halted market opens no slice and
/// reserves no maker (`MarketHalted`), and a market without rules is refused
/// (`InvalidMarketRules`).
fn open_rules(m: &Account<PerpMarket>) -> Result<MarketRules> {
    let rules = crate::instructions::settlement::clearing_funding_fill::leg_rules(m)?;
    require!(
        rules.status != MarketStatus::Halted,
        crate::errors::MarketRulesError::MarketHalted
    );
    Ok(rules)
}

/// What the makers of one call are checked against.
struct MakerTerms {
    /// The leader's wallet (`Strategy::leader`).
    leader_wallet: Pubkey,
    excess: Option<u8>,
    room: u64,
    lot: u64,
    /// The market's tick: a reserved maker rests at a signed price, which
    /// must be on the grid as on the fill path.
    tick: u64,
    index: u64,
    band_bps: u16,
    /// `(bid, ask)` when the slice crosses.
    bbo: Option<(u64, u64)>,
}

/// A maker's order is refused when its account is any of the leader
/// wallet's accounts, not only the one that leads (`MakerIsLeader`).
pub(crate) fn require_maker_not_leader(
    maker: &TraderAccount,
    leader_wallet: &Pubkey,
) -> Result<()> {
    require!(maker.owner != *leader_wallet, CopyError::MakerIsLeader);
    Ok(())
}

/// Checks the call's makers after the ones `stored` and returns them as the
/// slice stores them, with the slice's new maker total. A maker is never an
/// order of the leader's wallet, from any of its accounts (`MakerIsLeader`: a
/// slice never trades against its leader); it passes `check_maker`, is no
/// better than the named best order on its side, and is not an order already
/// reserved: no repeated digest and no second order in the same portfolio
/// slot (trader account, agent, nonce), since only one order of a slot can
/// ever fill (`MakerOrder`). Reservations stay within the excess left after
/// crossing (`DemandMismatch`).
#[inline(never)]
fn check_makers(
    makers: &[SliceMakerArgs],
    bound: &[Bound],
    remaining: &[u64],
    stored: &[SliceMaker],
    t: &MakerTerms,
) -> Result<(Vec<SliceMaker>, u64)> {
    let overflow = || error!(VegaError::MathOverflow);
    let mut prev = stored.last().map(|m| m.price);
    let mut total = stored
        .iter()
        .try_fold(0u64, |s, m| s.checked_add(m.reserve))
        .ok_or_else(overflow)?;
    let mut out: Vec<SliceMaker> = Vec::with_capacity(makers.len());
    for ((m, b), left) in makers.iter().zip(bound).zip(remaining) {
        require_maker_not_leader(&b.trader, &t.leader_wallet)?;
        check_maker(
            t.excess, &b.order, m.reserve, *left, t.lot, t.index, t.band_bps, prev,
        )?;
        require!(
            t.tick > 0 && b.order.limit_price % t.tick == 0,
            crate::errors::MarketRulesError::OffTickPrice
        );
        require_not_better_than_bbo(b.order.side, b.order.limit_price, t.bbo)?;
        require!(
            !stored.iter().chain(out.iter()).any(|x| x.digest == b.digest
                || (x.trader_account == b.trader_key
                    && x.agent == b.order.agent
                    && x.nonce == b.order.nonce)),
            CopyError::MakerOrder
        );
        total = total.checked_add(m.reserve).ok_or_else(overflow)?;
        require!(total <= t.room, CopyError::DemandMismatch);
        prev = Some(b.order.limit_price);
        out.push(SliceMaker {
            trader_account: b.trader_key,
            digest: b.digest,
            price: b.order.limit_price,
            reserve: m.reserve,
            prior: m.prior_filled,
            consumed: 0,
            agent: b.order.agent,
            nonce: b.order.nonce,
        });
    }
    Ok((out, total))
}

/// The plan of a slice being sealed, from its demand, crossing, midpoint and
/// every maker it will hold (stored and new); computed before any write.
fn seal_plan(
    demand: [[u64; 2]; 2],
    cross: u64,
    mid: u64,
    maker_total: u64,
    makers: &[SliceMaker],
    lot: u64,
) -> Result<SlicePlan> {
    let pairs: Vec<(u64, u64)> = makers.iter().map(|m| (m.price, m.reserve)).collect();
    let p = sealed_plan(demand, (cross != 0).then_some(mid), &pairs, lot)?;
    require!(
        p.cross == cross && p.maker_total == maker_total,
        CopyError::DemandMismatch
    );
    Ok(p)
}

fn sealed_event(key: Pubkey, s: &CopySlice) -> CopySliceSealed {
    CopySliceSealed {
        copy_slice: key,
        sequence: s.sequence,
        excess_side: s.excess_side,
        cross: s.cross,
        maker_total: s.maker_total,
        slice_price: s.slice_price,
        served: s.served,
    }
}

/// Opens a slice of the leader order's uncopied run (module doc).
pub fn open_copy_slice<'info>(
    ctx: Context<'_, '_, 'info, 'info, OpenCopySlice<'info>>,
    args: OpenCopySliceArgs,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    require!(!ctx.accounts.vega_state.global_pause, VegaError::Paused);
    let remaining: &'info [AccountInfo<'info>] = ctx.remaining_accounts;
    let leader_bump = ctx.bumps.copy_leader;
    let slice_bump = ctx.bumps.copy_slice;
    let a = &mut *ctx.accounts;
    let clock = Clock::get()?;
    let now = clock.unix_timestamp;
    let root = a.vega_state.key();
    // Broken refuses every run here; what Alarm allows is decided once the
    // run and its entries skip are known (`alarm_entry_skip`).
    let reading = a.rate.read(&root)?;
    reading.protective()?;
    let r = &a.strategy_fill;
    let leader = r.leader_trader_account;
    let market = a.perp_market.key();
    require!(
        r.version == STRATEGY_FILL_VERSION
            && r.leader_order_digest == args.leader_order_digest
            && r.market_index == a.perp_market.market_index
            && a.strategy.leader_trader_account == leader
            && a.strategy.version == STRATEGY_VERSION,
        CopyError::SliceBinding
    );
    let current = trusted_funded_market(market, &a.perp_market, &a.oracle, root, now)?;
    let rules = open_rules(&a.perp_market)?;
    require!(
        policy::run_ready_to_open(policy::RUN_COLLECTION, r.run_first_ts, now),
        CopyError::NoUncopiedFill
    );
    let run = run_snapshot(r)?;
    // The record's run must be the leader's next unopened run in the market;
    // marked opened with the other writes.
    let run_slot = a.strategy.runs.open_slot(r.market_index, r.run_ordinal)?;
    let exit_only = run_exit_only(&run)?;
    // The sequence is taken on a copy so nothing is written before every
    // check has passed.
    let mut sequence_record = (**a.copy_leader).clone();
    let sequence = next_sequence(&mut sequence_record, root, leader, leader_bump)?;
    require!(sequence == args.sequence, CopyError::SliceBinding);

    let bbo_orders = if args.bbo.is_some() { 2 } else { 0 };
    require!(
        args.makers.len() <= MAX_SLICE_MAKERS,
        CopyError::TooManyMakers
    );
    let orders = bbo_orders + args.makers.len();
    let (remaining, chain) = split_next_runs(&args.accounts, orders, remaining)?;
    let mut next = Vec::with_capacity(chain.len());
    for (ahead, info) in (1u64..).zip(chain.iter()) {
        next.push(next_run(info, r, a.strategy_fill.key(), ahead)?);
    }
    let ceilings = a.copy_config.ceilings;
    // The strategy and the market are the next run's too; only the signal
    // age is its own.
    let held = strategy_skip(&a.strategy, &a.vega_state, &a.protocol_config);
    let reduce_only =
        (rules.status == MarketStatus::ReduceOnly).then_some(CopySkipReason::MarketReduceOnly);
    let skip_open = entries_skip(
        held,
        entries_allowed(ceilings.max_signal_age_ms, run.signal_ts, now),
    )
    .or(reduce_only);
    // Whether a run of the named chain opens in Alarm on its own: the runs
    // before it then open with entries off, each naming the rest.
    let mut next_opens = false;
    for n in &next {
        if opens_in_alarm(
            run_exit_only(n)?,
            entries_skip(
                held,
                entries_allowed(ceilings.max_signal_age_ms, n.signal_ts, now),
            )
            .or(reduce_only),
            classify(n.before, n.after)?,
        ) {
            next_opens = true;
            break;
        }
    }
    let skip = skip_open.or(alarm_entry_skip(
        &reading,
        exit_only,
        skip_open,
        classify(run.before, run.after)?,
        next_opens && a.strategy.runs.holds_back(run_slot, r.run_ordinal),
    )?);
    let lot = a.perp_market.min_order_size;
    let shape = demand_shape(args.demand, lot)?;
    require_entry_demand(args.demand, skip.is_none() && !exit_only)?;
    require_exit_demand(args.demand, exits_open(&run)?)?;
    require!(
        args.bbo.is_some() == (shape.cross != 0),
        CopyError::BboInvalid
    );

    let env = Env {
        root: &a.vega_state.to_account_info(),
        pool_key: a.pool.key(),
        pool: &a.pool,
        market,
        name: market_name(&a.perp_market)?,
        now,
    };
    let mut fields: Vec<&SignedOrderFields> = Vec::with_capacity(orders);
    let mut priors: Vec<u64> = Vec::with_capacity(orders);
    if let Some(b) = &args.bbo {
        fields.extend([&b.bid.order, &b.ask.order]);
        priors.extend([b.bid.prior_filled, b.ask.prior_filled]);
    }
    for m in &args.makers {
        fields.push(&m.order);
        priors.push(m.prior_filled);
    }
    let bound = bind_all(
        &env,
        &fields,
        remaining,
        &a.instructions_sysvar,
        args.verify_ix,
    )?;
    // `fields`, `priors`, `bound` and the groups are one list in one order
    // (bid, ask, makers), so each order meets its own prior and accounts.
    // The best bid and ask are authenticated like makers: a bound follower's
    // non-reduce-only order is not a live order of the book, so it cannot
    // set the slice's reference price either (`FollowerOrderNotReduceOnly`).
    let mut left = Vec::with_capacity(orders);
    for (i, ((b, prior), g)) in bound
        .iter()
        .zip(&priors)
        .zip(remaining.chunks_exact(ORDER_ACCOUNTS))
        .enumerate()
    {
        left.push(check_order(&env, b, *prior, i >= bbo_orders, g)?);
    }
    let (bid, ask, mid) = match bbo_orders {
        0 => (0, 0, 0),
        _ => {
            require!(left[0] != 0 && left[1] != 0, CopyError::BboInvalid);
            let mid = bbo_mid(
                &bound[0].order,
                &bound[1].order,
                current.index,
                ceilings.max_bbo_spread_bps,
                ceilings.max_slice_band_bps,
            )?;
            (bound[0].order.limit_price, bound[1].order.limit_price, mid)
        }
    };
    let terms = MakerTerms {
        leader_wallet: a.strategy.leader,
        excess: shape.excess_side,
        room: shape.room,
        lot,
        tick: rules.tick,
        index: current.index,
        band_bps: maker_band_bps(ceilings.max_slice_band_bps, rules.max_fill_deviation_bps),
        bbo: (bbo_orders != 0).then_some((bid, ask)),
    };
    let (makers, maker_total) = check_makers(
        &args.makers,
        &bound[bbo_orders..],
        &left[bbo_orders..],
        &[],
        &terms,
    )?;
    let sealed = if args.seal {
        Some(seal_plan(
            args.demand,
            shape.cross,
            mid,
            maker_total,
            &makers,
            lot,
        )?)
    } else {
        None
    };
    let lifetime = match ceilings.slice_lifetime_slots {
        0 => DEFAULT_SLICE_LIFETIME_SLOTS,
        n => n,
    };
    let deadline_slot = clock
        .slot
        .checked_add(u64::from(lifetime))
        .ok_or_else(|| error!(VegaError::MathOverflow))?;
    let (bid_digest, ask_digest) = match bbo_orders {
        0 => ([0; 32], [0; 32]),
        _ => (bound[0].digest, bound[1].digest),
    };
    let strategy_fill_key = a.strategy_fill.key();
    let settler = a.settler.key();
    let pool = a.pool.key();

    // Writes.
    **a.copy_leader = sequence_record;
    a.strategy
        .runs
        .open_run(a.strategy_fill.market_index, a.strategy_fill.run_ordinal)?;
    let r = &mut a.strategy_fill;
    r.copied_through = r.cumulative_filled;
    r.run_ordinal = 0;
    r.run_position_before = 0;
    r.run_equity_before = 0;
    r.run_notional = 0;
    r.run_first_ts = 0;
    r.run_first_slot = 0;
    r.run_blocked_quantity = 0;
    r.run_exit_held_quantity = 0;
    let s = &mut a.copy_slice;
    s.version = COPY_SLICE_VERSION;
    s.bump = slice_bump;
    s.vega_state = root;
    s.rent_payer = settler;
    s.leader_trader_account = leader;
    s.strategy_fill = strategy_fill_key;
    s.perp_market = market;
    s.market_index = a.perp_market.market_index;
    s.sequence = sequence;
    s.leader_side = run.side;
    s.leader_quantity = run.quantity;
    s.leader_before = run.before;
    s.leader_after = run.after;
    s.leader_equity = run.equity;
    s.leader_notional = run.notional;
    s.signal_ts = run.signal_ts;
    s.entries_allowed = skip.is_none();
    s.opened_slot = clock.slot;
    s.deadline_slot = deadline_slot;
    s.bid = bid;
    s.ask = ask;
    s.mid = mid;
    s.bid_digest = bid_digest;
    s.ask_digest = ask_digest;
    s.demand = args.demand;
    s.excess_side = shape.excess_side.unwrap_or(SLICE_NO_EXCESS);
    s.cross = shape.cross;
    s.maker_total = maker_total;
    for (slot, m) in s.makers.iter_mut().zip(&makers) {
        **slot = *m;
    }
    // At most MAX_SLICE_MAKERS (8), checked above.
    s.maker_count = makers.len() as u8;
    s.leader_entry_quantity = run.entry_quantity;
    s.run_first_slot = run.first_slot;
    s.entries_skip = skip_tag(skip);
    s.pool = pool;
    s.lot = lot;
    s.leader_exit_held_quantity = run.exit_held_quantity;
    if let Some(p) = sealed {
        s.served = p.served;
        s.slice_price = p.slice_price;
        s.sealed = true;
    }
    let key = s.key();
    emit!(CopySliceOpened {
        copy_slice: key,
        strategy_fill: strategy_fill_key,
        leader_trader_account: leader,
        perp_market: market,
        sequence,
        leader_side: run.side,
        leader_quantity: run.quantity,
        leader_before: run.before,
        leader_after: run.after,
        leader_equity: run.equity,
        leader_notional: run.notional,
        signal_ts: run.signal_ts,
        entries_allowed: skip.is_none(),
        bid,
        ask,
        mid,
        bid_digest,
        ask_digest,
        demand: args.demand,
        cross: shape.cross,
        maker_count: s.maker_count,
        deadline_slot,
        leader_entry_quantity: run.entry_quantity,
        entries_skip: s.entries_skip,
        leader_exit_held_quantity: run.exit_held_quantity,
    });
    if s.sealed {
        emit!(sealed_event(key, s));
    }
    Ok(())
}

/// Reserves more makers for an open, unsealed slice, and seals it on request
/// (module doc). Refused after the slice's deadline: liquidity that appears
/// after its lifetime is a later book, never part of this slice.
pub fn add_copy_slice_makers<'info>(
    ctx: Context<'_, '_, 'info, 'info, AddCopySliceMakers<'info>>,
    args: AddCopySliceMakersArgs,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    require!(!ctx.accounts.vega_state.global_pause, VegaError::Paused);
    let remaining: &'info [AccountInfo<'info>] = ctx.remaining_accounts;
    let a = &mut *ctx.accounts;
    let clock = Clock::get()?;
    let now = clock.unix_timestamp;
    let root = a.vega_state.key();
    // As when opening: Broken refuses here; Alarm after the slice's own
    // checks (`open_reading`).
    let reading = a.rate.read(&root)?;
    reading.protective()?;
    let market = a.perp_market.key();
    let s = &a.copy_slice;
    require!(
        s.version == COPY_SLICE_VERSION
            && s.sequence == args.sequence
            && s.market_index == a.perp_market.market_index
            && s.pool == a.pool.key(),
        CopyError::SliceBinding
    );
    require!(!s.sealed, CopyError::SliceSealed);
    // Close is allowed after the deadline slot, so the slot itself still
    // belongs to the slice.
    require!(clock.slot <= s.deadline_slot, CopyError::SliceExpired);
    // A slice that copies no entry (entries off when it opened, forced off
    // in an Alarm included, or an exit-only run) takes makers in Alarm.
    let copies_no_entry = !s.entries_allowed
        || exit_only(
            s.leader_before,
            s.leader_after,
            s.leader_quantity,
            s.leader_entry_quantity,
        )?;
    open_reading(&reading, copies_no_entry)?;
    let current = trusted_funded_market(market, &a.perp_market, &a.oracle, root, now)?;
    let rules = open_rules(&a.perp_market)?;
    let count = usize::from(s.maker_count);
    require!(
        args.makers.len() <= MAX_SLICE_MAKERS - count,
        CopyError::TooManyMakers
    );
    require_groups(&args.accounts, args.makers.len(), remaining.len())?;
    // The lot the slice opened with: its demand and reservations are in it.
    let lot = s.lot;
    let shape = demand_shape(s.demand, lot)?;
    let env = Env {
        root: &a.vega_state.to_account_info(),
        pool_key: a.pool.key(),
        pool: &a.pool,
        market,
        name: market_name(&a.perp_market)?,
        now,
    };
    let fields: Vec<&SignedOrderFields> = args.makers.iter().map(|m| &m.order).collect();
    let bound = bind_all(
        &env,
        &fields,
        remaining,
        &a.instructions_sysvar,
        args.verify_ix,
    )?;
    let mut left = Vec::with_capacity(bound.len());
    for ((b, m), g) in bound
        .iter()
        .zip(&args.makers)
        .zip(remaining.chunks_exact(ORDER_ACCOUNTS))
    {
        left.push(check_order(&env, b, m.prior_filled, true, g)?);
    }
    let terms = MakerTerms {
        leader_wallet: a.strategy.leader,
        excess: shape.excess_side,
        room: shape.room,
        lot,
        tick: rules.tick,
        index: current.index,
        band_bps: maker_band_bps(
            a.copy_config.ceilings.max_slice_band_bps,
            rules.max_fill_deviation_bps,
        ),
        bbo: (s.cross != 0).then_some((s.bid, s.ask)),
    };
    let stored: Vec<SliceMaker> = s.makers[..count].iter().map(|m| **m).collect();
    let (makers, maker_total) = check_makers(&args.makers, &bound, &left, &stored, &terms)?;
    let sealed = if args.seal {
        let mut all = stored;
        all.extend_from_slice(&makers);
        Some(seal_plan(s.demand, s.cross, s.mid, maker_total, &all, lot)?)
    } else {
        None
    };

    // Writes.
    let s = &mut a.copy_slice;
    for (slot, m) in s.makers[count..].iter_mut().zip(&makers) {
        **slot = *m;
    }
    // At most MAX_SLICE_MAKERS (8), checked above.
    s.maker_count = (count + makers.len()) as u8;
    s.maker_total = maker_total;
    if let Some(p) = sealed {
        s.served = p.served;
        s.slice_price = p.slice_price;
        s.sealed = true;
    }
    let key = s.key();
    emit!(CopySliceMakersAdded {
        copy_slice: key,
        sequence: s.sequence,
        // At most MAX_SLICE_MAKERS (8).
        added: makers.len() as u8,
        maker_count: s.maker_count,
        maker_total,
    });
    if s.sealed {
        emit!(sealed_event(key, s));
    }
    Ok(())
}

/// Closes a slice after its deadline. Anyone may sign; the rent goes only to
/// whoever paid it (`rent_payer`). Refused under the global pause and while
/// the slice is still open: at its deadline slot it may still take makers,
/// so the first slot that closes it is `deadline_slot + 1`. A slice never
/// sealed closes the same way: it settled nothing, so its residual is 0 and
/// closing releases its reservations (the orders were never staged).
///
/// The slice's residual is booked as a fee here, not as each chunk ran: the
/// fees of each chunk leave for the fee wallet with that chunk, so a later
/// chunk with a negative gap could not take back what an earlier chunk had
/// booked, while the slice's own residual never goes below zero. Only what
/// custody covers now is booked (`residual_bookable`): a gap of a leg that
/// opened positions is still in their basis, not in cash, and a fee sent to
/// the fee wallet must be USDaf custody holds. What is booked is sent to the
/// fee wallet in this instruction (held while the wallet cannot receive). The
/// ledger's closed-but-unbooked residual is booked first, then this slice's,
/// in whole sUSDaf atoms at the settlement rate (`close_booking`), never more
/// than the shares the residual collected at its chunks' rates, and only at a
/// Valid reading: in Alarm or Broken nothing is booked and the slice still
/// closes; the rest, sub-atom remainder included, stays in the pool's open
/// residual as closed residual (with its collected shares) for a later close,
/// and pays no trader meanwhile, except the USD no collected share covers
/// after a rate fall (or a unit of the conversion's rounding), which is
/// released. Only a later slice close in the same pool books it: until one
/// happens, a closed residual that positions have since realized sits as
/// custody that neither pays gains nor reaches the fee reserve. Custody here
/// excludes queued pending gains, so a close never books the USDaf owed to a
/// queued winner. A closed slice is gone, and its run and sequence were
/// consumed when it opened, so nothing it did not settle can be copied by a
/// later slice.
#[derive(Accounts)]
#[instruction(sequence: u64)]
pub struct CloseCopySlice<'info> {
    pub caller: Signer<'info>,
    #[account(
        mut,
        seeds = [VEGA_STATE_SEED],
        bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    /// The fee wallet's record.
    #[account(
        seeds = [PROTOCOL_CONFIG_SEED, vega_state.key().as_ref()],
        bump = config.bump,
    )]
    pub config: Box<Account<'info, ProtocolConfig>>,
    /// Writable: the booked residual leaves the vault for the fee wallet.
    #[account(
        mut,
        seeds = [VAULT_LEDGER_SEED, vega_state.settlement_mint.as_ref()],
        bump = vault_ledger.bump,
    )]
    pub vault_ledger: Box<Account<'info, VaultLedger>>,
    /// The pool the slice was opened in, whose settlement ledger holds the
    /// slice's residual.
    #[account(
        address = copy_slice.pool @ CopyError::SliceBinding,
        seeds = [crate::instructions::admin::clearing_funding_state::CASH_POOL_SEED,
            vega_state.key().as_ref(), vega_state.settlement_mint.as_ref(), &pool.epoch.to_le_bytes()],
        bump = pool.bump,
    )]
    pub pool: Box<Account<'info, CashPool>>,
    #[account(
        mut,
        seeds = [FUNDING_SETTLEMENT_LEDGER_SEED, pool.key().as_ref()],
        bump = settlement_ledger.bump,
    )]
    pub settlement_ledger: Box<Account<'info, FundingSettlementLedger>>,
    /// CHECK: only receives the slice's rent; must be who paid it.
    #[account(
        mut,
        address = copy_slice.rent_payer @ CopyError::SliceBinding,
    )]
    pub rent_receiver: AccountInfo<'info>,
    #[account(
        mut,
        seeds = [COPY_SLICE_SEED, copy_slice.leader_trader_account.as_ref(), &sequence.to_le_bytes()],
        bump = copy_slice.bump,
        has_one = vega_state @ CopyError::SliceBinding,
        close = rent_receiver,
    )]
    pub copy_slice: Box<Account<'info, CopySlice>>,
    /// The pool vault, the fee wallet, the vault authority and SPL Token.
    pub fees: FeeWalletAccounts<'info>,
    /// The sUSDaf settlement rate (`SettlementRate`, the staking vault, the
    /// sUSDaf mint), read-only: the residual is booked at a Valid reading.
    pub rate: SettlementRateAccounts<'info>,
}

/// What a close books: the whole share atoms the fee reserve receives, the
/// USD (cash units) they consume of the residual, the USD released because
/// no collected share backs it, the ledger's open and closed residual and
/// the closed residual's shares after it, and the rate it converted at (0
/// when it booked nothing for want of a Valid reading).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct CloseBooking {
    pub(crate) atoms: u64,
    pub(crate) usd: u128,
    pub(crate) released: u128,
    pub(crate) open: u128,
    pub(crate) closed: u128,
    pub(crate) closed_shares: u128,
    pub(crate) rate: u64,
}

/// A closing slice's booking. The candidate is the ledger's
/// closed-but-unbooked residual and this slice's `slice_residual` (cash
/// units, already in the open residual); the shares it collected are the
/// closed residual's and this slice's `slice_shares` (share units; a
/// negative total collected nothing).
///
/// With a rate the close books whole share atoms, at most
/// `residual_bookable` (the candidate's shares rounded down, within the
/// custody slack) and at most the collected shares, so a rate fall after the
/// chunks never books shares the residual did not collect from its legs.
/// The ledger's residuals fall by the USD those atoms consume, rounded down
/// and at most the candidate (`residual_booked_usd`). Of the rest, the USD
/// the remaining collected shares still cover stays closed residual (held
/// from gains, for a later close) with those shares, and the USD no
/// collected share covers is released (`share_ledger::residual_kept`).
/// After a rate rise the candidate's shares are fewer than those collected:
/// the surplus stays free.
///
/// Without a rate nothing is booked or released: the candidate stays closed
/// residual with its shares, still held, and a later close at a Valid
/// reading books it. Both totals stay at or above zero, as the booking and
/// the release are within the candidate and the candidate within the open
/// residual.
pub(crate) fn close_booking(
    deposited: u64,
    fees: u64,
    totals: PoolTotals,
    ledger: &FundingSettlementLedger,
    slice_residual: u128,
    slice_shares: i128,
    rate: Option<u64>,
) -> Result<CloseBooking> {
    let overflow = || error!(VegaError::MathOverflow);
    let candidate = ledger
        .closed_residual
        .checked_add(slice_residual)
        .ok_or_else(overflow)?;
    // The candidate is part of the open residual; a ledger where it is not
    // is refused whether or not anything is booked.
    ledger
        .open_residual
        .checked_sub(candidate)
        .ok_or_else(overflow)?;
    let collected = ledger
        .closed_residual_shares
        .checked_add(slice_shares.max(0).unsigned_abs())
        .ok_or_else(overflow)?;
    let Some(r) = rate else {
        return Ok(CloseBooking {
            atoms: 0,
            usd: 0,
            released: 0,
            open: ledger.open_residual,
            closed: candidate,
            closed_shares: collected,
            rate: 0,
        });
    };
    let bookable = residual_bookable(deposited, fees, totals, ledger, slice_residual, r)?;
    let atoms = bookable.min(u64::try_from(collected / ATOM).unwrap_or(u64::MAX));
    let usd = residual_booked_usd(atoms, candidate, r)?;
    let shares_left = u128::from(atoms)
        .checked_mul(ATOM)
        .and_then(|booked| collected.checked_sub(booked))
        .ok_or_else(overflow)?;
    let usd_left = candidate.checked_sub(usd).ok_or_else(overflow)?;
    let (closed, closed_shares, released) = residual_kept(usd_left, shares_left, r)?;
    let open = ledger
        .open_residual
        .checked_sub(usd)
        .and_then(|o| o.checked_sub(released))
        .ok_or_else(overflow)?;
    Ok(CloseBooking {
        atoms,
        usd,
        released,
        open,
        closed,
        closed_shares,
        rate: r,
    })
}

/// Whether a slice whose deadline is `deadline_slot` may close at `slot`.
pub(crate) fn closable(slot: u64, deadline_slot: u64) -> bool {
    slot > deadline_slot
}

/// Closes a slice after its deadline (`CloseCopySlice`).
pub fn close_copy_slice(ctx: Context<CloseCopySlice>, sequence: u64) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    require!(!ctx.accounts.vega_state.global_pause, VegaError::Paused);
    let a = &mut *ctx.accounts;
    let s = &a.copy_slice;
    require!(
        s.version == COPY_SLICE_VERSION && s.sequence == sequence,
        CopyError::SliceBinding
    );
    require!(
        closable(Clock::get()?.slot, s.deadline_slot),
        CopyError::SliceStillOpen
    );
    let l = &a.settlement_ledger;
    l.require_bound(l.key(), a.pool.key(), a.pool.epoch)?;
    require!(
        a.pool.vault_ledger == a.vault_ledger.key()
            && a.vault_ledger.vega_state == a.vega_state.key()
            && a.vault_ledger.mint == a.pool.quote_mint
            && a.vault_ledger.total_locked == 0
            && a.vault_ledger.total_claimed == a.vault_ledger.total_deposited,
        ClearingError::Binding
    );
    a.fees.bind(&a.config, &a.pool, &a.vault_ledger)?;
    // Refused or missing rate accounts are errors whatever the reading.
    let read = a.rate.read(&a.vega_state.key())?;
    let fees_before = a.vega_state.total_fees_collected;
    // Never below zero: every chunk checks the residual with its gaps.
    require!(s.price_residual >= 0, CopyError::PriceResidual);
    let residual = s.price_residual.unsigned_abs();
    let booking = close_booking(
        a.vault_ledger.total_deposited,
        a.vega_state.total_fees_collected,
        a.pool.totals(),
        l,
        residual,
        s.residual_shares,
        // A Valid reading only: in Alarm or Broken the close books nothing.
        read.valid().ok(),
    )?;
    let fee = booking.atoms;
    let fees = a
        .vega_state
        .total_fees_collected
        .checked_add(fee)
        .ok_or_else(|| error!(VegaError::MathOverflow))?;
    // As any fee booking: the reserve never exceeds what custody holds.
    // `residual_bookable` already keeps it within backing.
    require!(
        fees <= a.vault_ledger.total_deposited,
        ClearingError::Health
    );
    let (open, closed) = (booking.open, booking.closed);

    // Writes; Anchor closes the slice to its rent payer.
    a.vega_state.total_fees_collected = fees;
    let l = &mut a.settlement_ledger;
    l.open_residual = open;
    l.closed_residual = closed;
    l.closed_residual_shares = booking.closed_shares;
    let s = &a.copy_slice;
    emit!(CopySliceClosed {
        copy_slice: s.key(),
        sequence,
        sealed: s.sealed,
        chunks: s.chunks,
        followers_settled: s.followers_settled,
        followers_skipped: s.followers_skipped,
        cross_used: s.cross_used,
        served_used: s.served_used,
        price_residual: s.price_residual,
        fee_booked: fee,
        residual_unbooked: closed,
        rate: booking.rate,
        rate_state: read.state_code(),
        fee_booked_usd: booking.usd,
        residual_shares: s.residual_shares,
        residual_released: booking.released,
        closed_residual_shares: booking.closed_shares,
    });
    send_booked_fees(
        &a.fees,
        ctx.bumps.fees.vault_authority,
        &FeeKeys {
            fee_wallet: a.config.fee_wallet,
            root: a.vega_state.key(),
            config: a.config.key(),
            pool: a.pool.key(),
        },
        &mut a.vega_state,
        &mut a.vault_ledger,
        fees_before,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests;
