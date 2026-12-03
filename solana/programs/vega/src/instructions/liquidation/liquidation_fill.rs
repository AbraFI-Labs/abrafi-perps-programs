//! `liquidation_fill`: a book maker's signed order closes part of a
//! liquidated trader's position, under a liquidation order the keeper signed
//! with the liquidation key, submitted by the settler.
//!
//! The settler submits every fill, ordinary and liquidation alike, so the
//! settlement worker's book state is the only writer of maker-order
//! consumption. The liquidation key never submits: it signs a liquidation
//! order (`liquidation_order`) that authorizes how much of the event's
//! position in this market may be closed in this round, up to `max_quantity`
//! in total, at no worse than `worst_price`. Both signatures ride in one
//! Ed25519 instruction before the fill: the maker's order first, then the
//! liquidation order. The order names no maker and no settler, so one order
//! can fill against several makers, and a settler rotation does not void it.
//!
//! The victim is read only through its event's snapshot and the traded
//! market (perp market, mark, safety feed, funding market), so the victim's
//! side costs a fixed number of accounts at any portfolio size. The maker is
//! read whole, as an ordinary fill reads it: its other markets, its
//! collateral pairs while collateral counts and its line accounts while its
//! line is read. Both settle through the shared funded kernel
//! (`ExecutionMode::EventFill`): the settlement phases, the maker's fee and
//! IM check, caps and open interest as on a signed pair; the victim pays no
//! taker fee and its health is judged here on the snapshot.
//!
//! Checks, all before anything is written: the settler as the submitter
//! (`UnauthorizedSubmitter`), the global pause, the policy and its reduce
//! bit, the event (open, this trader's, in Reduce), the liquidation order's
//! fields against state (event, market and side, the round canonical and
//! open, its round, its expiry, then its replay state: superseded id, stated
//! prior and `max_quantity`), the weekly session and the market's reopen delay, the market's
//! policy row, fresh and agreeing mark and safety prices, the snapshot (fresh,
//! completed after the round started, the traded market's funding interval
//! unchanged, both prices within the band of its part-1 anchors), the target
//! not yet reached, the quantity within the event's remaining size, the round
//! open, the shared quota and the fair share, the close order and the price
//! bound, then the order's worst price (which can only tighten that bound);
//! then the maker order's admission (agent, nonce, lot, tick and minimum),
//! the self-trade rule (the maker's wallet is not the victim's, which covers
//! every sub-account), the order's signer (`NotLiquidationKey`), both
//! signatures, and the maker order's replay.
//!
//! After the kernel: the fill's delta goes into the event's snapshot (no
//! `health_seq` bump), the per-fill liquidation fee accrues (capped at the
//! equity after the fill, counted by every later equity read and collected
//! at the finish), a fill past the bankruptcy price reserves insurance
//! budget, and the event's demand and the round's fills follow the fill.
//! When the snapshot then shows the target reached, the event's demand in
//! this market leaves the round. The event's market entry records the
//! liquidation order's id and filled size.
//!
//! A maker locked in its own event fills only reducing legs (the kernel
//! refuses anything else); its delta goes into its own event's snapshot and
//! its demand is lowered, like its own reducing fill (`event_lock`).
//!
//! Any unlocked maker may pass its own fresh `HealthSnapshot` instead of its
//! whole read (the first remaining account), whether or not the whole read
//! would fit; it is meant for a maker too large to read whole. The kernel
//! then reads none of its other markets: its health after the fill is
//! judged on the snapshot with the fill's delta, conservatively
//! (`require_maker_health_on_snapshot`), and the portfolio checks, the
//! eight-market limit (`Capacity`) and the per-user notional cap are
//! applied on its stored positions. The kernel's `health_seq` bump voids
//! that snapshot, so each such fill needs a fresh one.
//! A copy leader's strategy order filled here is not recorded on its
//! strategy: the leader acts as an ordinary maker.
//!
//! Remaining accounts, in order: the maker's other-market triples
//! (`PerpMarket`, mark feed, `FundingMarket`) sorted by market; its
//! (`CollateralAsset`, price) pairs sorted by mint while collateral margin
//! is on; vega-liquidity's config, debt pool and the maker's borrow record
//! while its line is read; the maker's event while it is locked; then any
//! close-order proofs (the round of a higher-ranked market of the event,
//! read-only). A remaining set shorter than the maker's whole read is
//! `MakerSnapshotRequired`.
//!
//! Account limit: a fill transaction locks at least 32 accounts besides the
//! maker's read and the proofs (`FILL_FIXED_KEYS`; the liquidation key is
//! not an account, it appears only inside the Ed25519 data), +3 per other market of
//! the maker, +2 per counted collateral mint, +3 with its line, +1 when it
//! is locked, +1 per proof. When that passes the runtime's 64, no
//! transaction can carry the fill and it is refused with
//! `FillOverAccountLimit` (checked before the close order and the maker's
//! read, so a short account set gets that code), and the keeper takes
//! another maker. Worst case: an eight-market victim filled in its last
//! market (7 proofs) against an eight-market maker with two counted mints,
//! a line and its own event is 32 + 21 + 4 + 3 + 1 + 7 = 68. A locked maker
//! cannot be read through its snapshot: when its whole read does not fit,
//! the keeper takes another maker.
//!
//! Settlement rate: the `rate` accounts (`settlement_rate`, the staking
//! vault, the sUSDaf mint) come after the fixed accounts. The step runs at
//! the protective reading: the guarded rate when Valid, the (lower) read in
//! Alarm; while Broken it refuses with `SettlementRateUnavailable` (8000)
//! and writes nothing. A refused rate account is `RateSourceInvalid` (9220),
//! an absent one 8000. Only the cash's shares are valued at the rate: the
//! sUSDaf mint is the root's settlement mint, whose registry entry is never
//! a collateral mint (a collateral deposit of it is `SettlementAssetRoute`),
//! so no counted collateral pair is sUSDaf valued a second time.
use crate::constants::{
    AGENT_AUTH_SEED, FUNDING_BOOK_SEED, FUNDING_CASH_SEED, FUNDING_COLLATERAL_SEED,
    CASH_POOL_SEED, FUNDING_PORTFOLIO_SEED, LIQUIDATION_POLICY_SEED, PERP_MARKET_SEED,
    PROTOCOL_CONFIG_SEED, TRADER_SEED, VAULT_LEDGER_SEED, VEGA_STATE_SEED,
};
use crate::{
    clearing::BASE_SCALE,
    clearing_core::{
        market_union, position, trusted_funded_market, ClearingError,
        TrustedMarket, CLEARING_PORTFOLIO_LEN,
    },
    errors::{LiquidationError, MarketRulesError, VegaError},
    events::LiquidationFilled,
    instructions::collateral::collateral_value::{require_collateral_list, FillCollateral},
    instructions::liquidation::begin_liquidation::within_band,
    instructions::liquidation::event_lock::{lower_demand, LockedParty, OwnFill},
    instructions::liquidation::event_steps::{fresh_equity, load_event, store_event},
    instructions::liquidation::health_snapshot::price_error,
    instructions::liquidation::liquidation_order::{
        self, apply_order_fill, check_round, check_target, check_worst_price,
        LiquidationOrderDomain, LiquidationOrderFields,
    },
    instructions::settlement::auth::admission,
    instructions::settlement::auth::order::{
        is_trigger_type, validate_order, SignedOrder, MARGIN_CROSS, OTYPE_LIMIT, SIDE_BUY,
        SIDE_SELL,
    },
    instructions::settlement::auth::settle_order::{
        assert_ioc_lifetime, assert_limit_price, FillRole, SignedOrderError,
    },
    instructions::settlement::auth::signed_fill::{
        expand_order, verify_orders_prior, SignedOrderFields,
    },
    instructions::settlement::clearing_funding_fees::FeeRole,
    instructions::settlement::clearing_funding_fill::{
        emit_settlement, execute_funded_kernel, funding_domain_digest, market_name,
        push_other_markets, require_fill_bindings, require_settler, ExecutionFields,
        ExecutionMode, FillBindings, FundedPairAccounts,
    },
    instructions::settlement::funded_health::{index_for, validate_funded},
    instructions::settlement::settlement_phases::PhaseState,
    // The `__client_accounts_*` / `__cpi_client_accounts_*` modules Anchor
    // generates for the nested `rate` group must be in scope here.
    instructions::settlement::rate_accounts::{
        SettlementRateAccounts, SettlementRateAccountsBumps, RATE_ALARM,
        __client_accounts_settlement_rate_accounts, __cpi_client_accounts_settlement_rate_accounts,
    },
    math::liquidation_shares::budget_left_usd,
    math::health_snapshot::divergence_ok,
    math::liquidation::{
        admit_round_fill, bankruptcy_price, check_fair_share, check_price_bound,
        equity_before_reservations, in_fair_phase,
        insurance_allowance, liquidation_fill_fee, liquidation_target, price_bound,
        reservation_past_bankruptcy, Session, VictimSide,
    },
    math::ssort::SSort as _,
    state::{
        config::{ProtocolConfig, PROTOCOL_CONFIG_VERSION},
        funding::{FundingBook, FundingCash, CashPool, FundingPortfolio},
        liquidation_event_address, liquidation_round_address,
        market_rules::{read_rules, MarketRules, MarketStatus, PartyOrder},
        root::AgentAuth,
        with_round, FundingCollateral, FundingMarket, FundingSettlement,
        FundingSettlementLedger, LiquidationEvent, LiquidationMarketRound, LiquidationPolicy,
        LiquidationStage, PerpMarket, PolicyMarket, SnapshotMarket, TraderAccount, VaultLedger,
        VegaState, COVER_NONE, NO_DEMAND_SLOT, PAUSE_REDUCE,
    },
};
use anchor_lang::prelude::*;

fn overflow() -> Error {
    error!(VegaError::MathOverflow)
}

/// The fill: the maker's signed order, the price and size, the Ed25519
/// instruction's index (two entries: the maker's order, then the liquidation
/// order), the maker order's filled size before this fill (`FillReplay`
/// otherwise), the keeper's liquidation order and its filled size before
/// this fill (`LiquidationOrderReplay` otherwise).
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Debug, PartialEq, Eq)]
pub struct LiquidationFillArgs {
    pub fill_price: u64,
    pub fill_size: u64,
    pub maker: SignedOrderFields,
    pub verify_ix: u16,
    pub maker_prior_filled: u64,
    pub order: LiquidationOrderFields,
    pub order_prior_filled: u64,
}

#[derive(Accounts)]
#[instruction(epoch: u64)]
pub struct LiquidationFill<'info> {
    /// Writable: the fill moves open interest and the fee total.
    #[account(
        mut,
        seeds = [VEGA_STATE_SEED],
        bump = vega_state.bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    #[account(
        seeds = [PROTOCOL_CONFIG_SEED, vega_state.key().as_ref()],
        bump = config.bump,
    )]
    pub config: Box<Account<'info, ProtocolConfig>>,
    #[account(
        mut,
        seeds = [CASH_POOL_SEED, vega_state.key().as_ref(), vega_state.settlement_mint.as_ref(), &epoch.to_le_bytes()],
        bump = pool.bump,
    )]
    pub pool: Box<Account<'info, CashPool>>,
    #[account(
        seeds = [LIQUIDATION_POLICY_SEED, vega_state.key().as_ref(), pool.key().as_ref()],
        bump = policy.bump,
    )]
    pub policy: Box<Account<'info, LiquidationPolicy>>,
    #[account(
        mut,
        seeds = [PERP_MARKET_SEED, &perp_market.market_index.to_le_bytes()],
        bump = perp_market.bump,
    )]
    pub perp_market: Box<Account<'info, PerpMarket>>,
    #[account(
        mut,
        seeds = [FUNDING_BOOK_SEED, pool.key().as_ref(), perp_market.key().as_ref()],
        bump = book.bump,
    )]
    pub book: Box<Account<'info, FundingBook>>,
    /// CHECK: the market's mark feed; owner, binding and freshness checked
    /// by `trusted_funded_market`.
    pub oracle: UncheckedAccount<'info>,
    /// CHECK: the policy row's safety feed, bound in the handler.
    pub safety_feed: UncheckedAccount<'info>,
    /// CHECK: the market's `FundingMarket` in this pool, bound by `index_for`.
    pub funding_market: UncheckedAccount<'info>,
    #[account(
        seeds = [VAULT_LEDGER_SEED, vega_state.settlement_mint.as_ref()],
        bump = vault_ledger.bump,
    )]
    pub vault_ledger: Box<Account<'info, VaultLedger>>,
    /// CHECK: the instructions sysvar; `verify_orders_prior` reads the
    /// Ed25519 instruction before this one from it.
    #[account(address = anchor_lang::solana_program::sysvar::instructions::ID)]
    pub instructions_sysvar: UncheckedAccount<'info>,
    /// CHECK: the market's `LiquidationMarketRound`, bound in the handler.
    #[account(mut)]
    pub round: UncheckedAccount<'info>,
    /// CHECK: the victim's open event, loaded and bound to its lock in the
    /// handler (`EventMismatch` otherwise).
    #[account(mut)]
    pub event: UncheckedAccount<'info>,
    #[account(
        seeds = [TRADER_SEED, victim_trader_account.owner.as_ref(), &victim_trader_account.account_index.to_le_bytes()],
        bump = victim_trader_account.bump,
    )]
    pub victim_trader_account: Box<Account<'info, TraderAccount>>,
    #[account(
        mut,
        seeds = [FUNDING_CASH_SEED, pool.key().as_ref(), victim_trader_account.key().as_ref()],
        bump = victim_cash.bump,
    )]
    pub victim_cash: Box<Account<'info, FundingCash>>,
    #[account(
        mut,
        seeds = [FUNDING_PORTFOLIO_SEED, pool.key().as_ref(), victim_trader_account.key().as_ref()],
        bump = victim_portfolio.state.bump,
    )]
    pub victim_portfolio: Box<Account<'info, FundingPortfolio>>,
    /// Canonical address and binding checked by `require_bound`.
    #[account(mut)]
    pub victim_settlement: Box<Account<'info, FundingSettlement>>,
    /// Canonical address and binding checked by `require_bound`.
    #[account(mut)]
    pub settlement_ledger: Box<Account<'info, FundingSettlementLedger>>,
    #[account(
        seeds = [TRADER_SEED, maker_trader_account.owner.as_ref(), &maker_trader_account.account_index.to_le_bytes()],
        bump = maker_trader_account.bump,
    )]
    pub maker_trader_account: Box<Account<'info, TraderAccount>>,
    #[account(
        seeds = [AGENT_AUTH_SEED, maker_agent_auth.trader.as_ref(), maker_agent_auth.agent.as_ref()],
        bump = maker_agent_auth.bump,
    )]
    pub maker_agent_auth: Box<Account<'info, AgentAuth>>,
    /// CHECK: the maker agent's nonce account, bound by `authenticate`.
    pub maker_agent_nonce: UncheckedAccount<'info>,
    #[account(
        mut,
        seeds = [FUNDING_CASH_SEED, pool.key().as_ref(), maker_trader_account.key().as_ref()],
        bump = maker_cash.bump,
    )]
    pub maker_cash: Box<Account<'info, FundingCash>>,
    #[account(
        mut,
        seeds = [FUNDING_PORTFOLIO_SEED, pool.key().as_ref(), maker_trader_account.key().as_ref()],
        bump = maker_portfolio.state.bump,
    )]
    pub maker_portfolio: Box<Account<'info, FundingPortfolio>>,
    /// Canonical address and binding checked by `require_bound`.
    #[account(mut)]
    pub maker_settlement: Box<Account<'info, FundingSettlement>>,
    #[account(
        seeds = [FUNDING_COLLATERAL_SEED, pool.key().as_ref(), maker_trader_account.key().as_ref()],
        bump = maker_collateral.bump,
    )]
    pub maker_collateral: Box<Account<'info, FundingCollateral>>,
    /// The settler (`config.settler`), which submits every fill and pays
    /// for it; bound in the handler (`UnauthorizedSubmitter`).
    pub settler: Signer<'info>,
    /// The settlement rate the fill reads cash at.
    pub rate: SettlementRateAccounts<'info>,
}

// ── Pure rules (unit-tested) ──

/// Whether `a` closes before `b` under the policy's close order: worst
/// health contribution (`mm_req − upnl`, highest first) or largest
/// notional; ties go to the lower market key.
pub(crate) fn closes_before(order: u8, a: &SnapshotMarket, b: &SnapshotMarket) -> Result<bool> {
    let key = |m: &SnapshotMarket| -> Result<i128> {
        if order == crate::state::CLOSE_ORDER_LARGEST_NOTIONAL {
            i128::try_from(m.notional).map_err(|_| overflow())
        } else {
            i128::try_from(m.mm_req)
                .map_err(|_| overflow())?
                .checked_sub(m.upnl)
                .ok_or_else(overflow)
        }
    };
    let (ka, kb) = (key(a)?, key(b)?);
    Ok(ka > kb || (ka == kb && a.market.to_bytes() < b.market.to_bytes()))
}

/// What a close-order proof shows about a higher-ranked market's round on
/// the event's side there: whether it cannot take a fill now (no round open,
/// or its quota used up).
pub(crate) fn round_unavailable(ends_ts: i64, quota: u64, filled: u64, now: i64) -> bool {
    ends_ts == 0 || now >= ends_ts || filled >= quota
}

/// The event's fair share this round in lots: its record's, but only when
/// the side was allocated for the round now open; otherwise 0 (it waits for
/// the second half).
pub(crate) fn fair_lots_now(allocated_ts: i64, round_started_ts: i64, record_fair: u32) -> u64 {
    if allocated_ts == round_started_ts && round_started_ts != 0 {
        u64::from(record_fair)
    } else {
        0
    }
}

/// The victim's equity in cash units with the traded leg moved from its
/// part-1 anchor to the current mark: `floor(equity / BASE_SCALE) +
/// quantity × (mark − anchor)`. Rounded down (against the victim), so the
/// bankruptcy price it gives is never past the true one.
pub(crate) fn equity_at_mark(equity_exact: i128, quantity: i128, mark: u64, anchor: u64) -> Result<i128> {
    let moved = i128::from(mark)
        .checked_sub(i128::from(anchor))
        .and_then(|d| d.checked_mul(quantity))
        .ok_or_else(overflow)?;
    equity_exact
        .div_euclid(BASE_SCALE)
        .checked_add(moved)
        .ok_or_else(overflow)
}

/// USDaf atoms of a cash fall in exact units, rounded up (a loss counted in
/// full); 0 for a rise.
pub(crate) fn loss_atoms(cash_delta: i128) -> Result<u64> {
    if cash_delta >= 0 {
        return Ok(0);
    }
    let atom = BASE_SCALE.checked_mul(BASE_SCALE).ok_or_else(overflow)?;
    u64::try_from(cash_delta.unsigned_abs().div_ceil(atom.unsigned_abs())).map_err(|_| overflow())
}

/// Runs `f` on a round account read without writing; the account must be
/// owned here, of the round's size and carry its discriminator.
fn with_round_read<R>(
    ai: &AccountInfo,
    f: impl FnOnce(&LiquidationMarketRound) -> Result<R>,
) -> Result<R> {
    require!(
        *ai.owner == crate::ID && ai.data_len() == LiquidationMarketRound::LEN,
        LiquidationError::RoundAccountMismatch
    );
    let data = ai.try_borrow_data()?;
    let disc = LiquidationMarketRound::DISCRIMINATOR;
    require!(
        data[..disc.len()] == *disc,
        LiquidationError::RoundAccountMismatch
    );
    let r: &LiquidationMarketRound = bytemuck::try_from_bytes(&data[disc.len()..])
        .map_err(|_| error!(LiquidationError::RoundAccountMismatch))?;
    f(r)
}

/// One side's round totals read without writing: (round start, round end,
/// quota, filled).
fn read_round_side(ai: &AccountInfo, side: usize) -> Result<(i64, i64, u64, u64)> {
    with_round_read(ai, |r| {
        let s = r
            .sides
            .get(side)
            .ok_or_else(|| error!(LiquidationError::RoundAccountMismatch))?;
        Ok((
            r.round_started_ts(),
            r.round_ends_ts(),
            s.quota_q(),
            s.filled_q(),
        ))
    })
}

// ── Checks before the kernel ──

/// What the liquidation checks established for the kernel and the writes.
struct Plan {
    event: Box<LiquidationEvent>,
    row: PolicyMarket,
    rules: MarketRules,
    current: TrustedMarket,
    funding_index: i128,
    side: VictimSide,
    /// The event's entry for the market and its remaining size before the
    /// fill, clamped to the live position.
    entry: usize,
    remaining: u64,
    /// The round side's filled total after this fill, and the fill in lots.
    filled_after: u64,
    lots: u32,
    /// The bankruptcy price of this close.
    bankruptcy: i128,
    /// The liquidation order's (id, filled size) after this fill.
    order: (u64, u64),
    /// The fill's settlement rate: every cash read and the budget's USD
    /// value use it.
    rate: u64,
    /// The reading is Alarm: the fill pays no queued gain (they wait for a
    /// Valid reading); the loss, the fee and the trade still settle.
    hold_gains: bool,
}

/// The gates every liquidation stage shares, then the event's own.
#[inline(never)]
fn check_gates(a: &LiquidationFill, epoch: u64) -> Result<PolicyMarket> {
    let root = a.vega_state.key();
    let pool = a.pool.key();
    a.pool.require_binding(epoch, &root)?;
    require!(
        a.config.version == PROTOCOL_CONFIG_VERSION && a.policy.pool == pool,
        ClearingError::Binding
    );
    // Only the global pause stops a liquidation stage; the soft pause does not.
    require!(!a.vega_state.global_pause, VegaError::Paused);
    require!(a.policy.enabled, LiquidationError::PolicyDisabled);
    require!(
        a.policy.pause_bits & PAUSE_REDUCE == 0,
        LiquidationError::StagePaused
    );
    a.policy
        .row(&a.perp_market.key())
        .copied()
        .ok_or_else(|| error!(LiquidationError::MarketNotInPolicy))
}

/// The market's mark after the mark and the row's safety feed are fresh and
/// agree, with the safety price.
#[inline(never)]
fn read_prices(a: &LiquidationFill, row: &PolicyMarket, now: i64) -> Result<(TrustedMarket, u64)> {
    mark_and_safety(&a.perp_market, &a.oracle, &a.safety_feed, a.vega_state.key(), row, now)
}

/// A market's mark, read from its own feed, and the policy row's safety
/// price, both fresh (`PriceInvalid`) and agreeing within the row's
/// divergence (`SafetyDivergence`); a feed other than the row's is
/// `Binding`.
pub(crate) fn mark_and_safety(
    market: &Account<PerpMarket>,
    oracle: &AccountInfo,
    safety_feed: &AccountInfo,
    root: Pubkey,
    row: &PolicyMarket,
    now: i64,
) -> Result<(TrustedMarket, u64)> {
    let current = trusted_funded_market(market.key(), market, oracle, root, now).map_err(price_error)?;
    require!(
        safety_feed.key() == row.safety_feed && crate::oracle_feed::is_feed_account(safety_feed),
        ClearingError::Binding
    );
    let safety = crate::oracle_feed::read_index(
        &safety_feed.try_borrow_data()?,
        now,
        crate::oracle::effective_max_staleness_secs(market.oracle_max_staleness_secs),
        crate::oracle::effective_max_conf_bps(market.oracle_max_conf_bps),
    )
    .map_err(|_| error!(LiquidationError::PriceInvalid))?
    .price;
    require!(
        divergence_ok(current.mark, safety, row.safety_divergence_bps),
        LiquidationError::SafetyDivergence
    );
    Ok((current, safety))
}

/// Every liquidation check of the fill, before anything is written.
#[inline(never)]
fn plan_fill(
    a: &LiquidationFill,
    epoch: u64,
    args: &LiquidationFillArgs,
    maker_accounts: usize,
    proofs: &[AccountInfo],
    now: i64,
) -> Result<Box<Plan>> {
    let row = check_gates(a, epoch)?;
    // Alarm runs at the (lower) read; Broken waits (`SettlementRateUnavailable`).
    let read = a.rate.read(&a.vega_state.key())?;
    let rate = read.protective()?;
    let hold_gains = read.state_code() == RATE_ALARM;
    let pool = a.pool.key();
    let key = a.perp_market.key();
    let victim = a.victim_trader_account.key();
    let event = load_event(&a.event.to_account_info(), &victim, &pool, &a.victim_cash)?;
    require!(
        event.stage == LiquidationStage::Reduce,
        LiquidationError::WrongStage
    );
    let (order, (started, ends)) = check_order(a, &event, args, now)?;
    let p = &a.policy;
    let rules = read_rules(&a.perp_market.to_account_info().try_borrow_data()?)?;
    require!(
        rules.status != MarketStatus::Halted,
        MarketRulesError::MarketHalted
    );
    let reopened = rules
        .status_changed_ts
        .checked_add(i64::from(p.reopen_delay_secs))
        .ok_or_else(overflow)?;
    require!(
        now >= reopened
            && row.session(p, now)? == Session::Open,
        LiquidationError::SessionClosed
    );
    let (current, safety) = read_prices(a, &row, now)?;
    let funding_index = index_for(
        &a.funding_market,
        pool,
        key,
        epoch,
        now,
        a.perp_market.funding_period_secs,
    )
    .map_err(price_error)?;
    let sequence =
        FundingMarket::try_deserialize(&mut a.funding_market.try_borrow_data()?.as_ref())?.sequence;

    // The snapshot: fresh (counters, age, hour), then this market's own rules.
    let equity = fresh_equity(&event, &a.config, &a.pool, p, &a.victim_cash, now, rate)?;
    let leg = *event
        .snapshot
        .markets
        .iter()
        .find(|m| m.market == key)
        .ok_or_else(|| error!(LiquidationError::SnapshotMismatch))?;
    require!(
        sequence == leg.funding_sequence,
        LiquidationError::SnapshotSettingsChanged
    );
    require!(
        within_band(current.mark, leg.anchor_mark, row.snapshot_price_band_bps)
            && within_band(safety, leg.anchor_safety, row.snapshot_price_band_bps),
        LiquidationError::SnapshotPriceMoved
    );
    let target = liquidation_target(event.snapshot.mm, event.snapshot.im, p.target_health_bps)?;
    require!(
        equity < 0 || equity.unsigned_abs() < target,
        LiquidationError::TargetReached
    );

    // The victim's leg: cross, as the snapshot lists it, and only reduced.
    let live = position(&a.victim_portfolio.state, key);
    let slot = a.victim_portfolio.state.positions[..usize::from(a.victim_portfolio.state.position_count)]
        .iter()
        .position(|x| x.market == key)
        .ok_or_else(|| error!(LiquidationError::ExceedsRemaining))?;
    require!(
        leg.cross && a.victim_portfolio.state.position_margin_modes[slot] == MARGIN_CROSS,
        LiquidationError::SnapshotMismatch
    );
    require!(
        live.quantity != 0 && live.quantity.signum() == leg.quantity.signum(),
        LiquidationError::SnapshotMismatch
    );
    let side = if live.quantity > 0 {
        VictimSide::Long
    } else {
        VictimSide::Short
    };
    let q = args.fill_size;
    require!(q > 0, LiquidationError::ZeroAmount);
    let entry = event
        .markets
        .iter()
        .position(|m| m.market == key && m.demand_counted)
        .ok_or_else(|| error!(LiquidationError::ExceedsRemaining))?;
    let e = event.markets[entry];
    // The order's state is the traded entry's (one entry per market).
    let order = order
        .filter(|(at, _)| *at == entry)
        .map(|(_, pair)| pair)
        .ok_or_else(|| error!(LiquidationError::ExceedsRemaining))?;
    let live_size = u64::try_from(live.quantity.unsigned_abs()).map_err(|_| overflow())?;
    let remaining = e.remaining.min(live_size);
    require!(q <= remaining, LiquidationError::ExceedsRemaining);

    // The round (canonical and open, as `check_order` found): quota and
    // fair share.
    let lot = a.perp_market.min_order_size;
    require!(lot > 0, MarketRulesError::InvalidMarketRules);
    let lots = u32::try_from(q.div_ceil(lot)).map_err(|_| overflow())?;
    let s = usize::from(e.side);
    let (filled_after, fair_phase, fair, filled_lots) = with_round(&a.round, |round| {
        require!(
            round.pool == pool && round.perp_market == key,
            LiquidationError::RoundAccountMismatch
        );
        // The snapshot must be taken in this round: it expires at every
        // round boundary, so markets the fill does not read cannot drift
        // past one round.
        require!(
            event.snapshot.completed_ts >= started,
            LiquidationError::SnapshotExpired
        );
        let allocated = round.allocated_ts(s);
        let side_state = round
            .sides
            .get_mut(s)
            .ok_or_else(|| error!(LiquidationError::RoundAccountMismatch))?;
        let filled_after = admit_round_fill(side_state.filled_q(), side_state.quota_q(), q)?;
        let (record_fair, filled_lots) = side_state.fair_progress(e.demand_slot, event.event_seq)?;
        Ok((
            filled_after,
            in_fair_phase(now, started, ends)?,
            fair_lots_now(allocated, started, record_fair),
            u64::from(filled_lots),
        ))
    })?;
    check_fair_share(fair_phase, fair, filled_lots, u64::from(lots))?;

    let proofs_needed = ranked_before(&event.markets, &event.snapshot.markets, p.close_order, &key)?.len();
    require_within_lock_limit(maker_accounts, proofs_needed)?;
    check_close_order(&event, p.close_order, &key, &pool, proofs, now)?;

    // The price bound at the current mark.
    let anchor_equity = equity_at_mark(equity, leg.quantity, current.mark, leg.anchor_mark)?;
    // Each fill reserves only the bad debt it adds: the earlier reservations
    // are added back to the equity they already lowered. The `spent > 0` arm
    // is unreachable today: only insurance writes `spent`, and no stage
    // transition re-enters Reduce after Insurance. It is kept as defence in
    // depth: should such a path appear, the bankruptcy price stays on the
    // equity alone rather than combining a paid amount with reservations.
    let reserved_back = if event.spent == 0 {
        event.reserved_past_bankruptcy
    } else {
        0
    };
    let bankruptcy = bankruptcy_price(
        side,
        equity_before_reservations(anchor_equity, reserved_back)?,
        current.mark,
        q,
    )?;
    // The budget is share atoms; what it has left is valued at the fill's
    // rate before the USD reservation is set against it.
    let budget_left = budget_left_usd(event.budget, event.spent, rate)?;
    let allowance = insurance_allowance(budget_left, 0, event.reserved_past_bankruptcy, q)?;
    let bound = price_bound(side, current.mark, row.slippage_bps, bankruptcy, allowance)?;
    check_price_bound(side, args.fill_price, bound)?;
    check_worst_price(side, args.fill_price, args.order.worst_price)?;

    Ok(Box::new(Plan {
        event,
        row,
        rules,
        current,
        funding_index,
        side,
        entry,
        remaining,
        filled_after,
        lots,
        bankruptcy,
        order,
        rate,
        hold_gains,
    }))
}

/// The liquidation order's wire fields against state, before its signature
/// is checked, so a stale or misrouted order gets its own code: the event
/// (`LiquidationOrderWrongEvent`), the market and the event's side there
/// (`LiquidationOrderWrongMarket`), the round canonical
/// (`RoundAccountMismatch`) and open (`RoundExpired`), the order's round
/// (`LiquidationOrderWrongRound`), its expiry (`LiquidationOrderExpired`),
/// then its replay state (`LiquidationOrderSuperseded`,
/// `LiquidationOrderReplay`, `LiquidationOrderOverfill`). Returns the
/// market's entry and the order's (id, filled size) after the fill (`None`
/// when the event holds no entry for the market, which the plan then
/// refuses), and the round's (start, end), so the plan reuses this one
/// derivation and read of the round.
#[inline(never)]
fn check_order(
    a: &LiquidationFill,
    event: &LiquidationEvent,
    args: &LiquidationFillArgs,
    now: i64,
) -> Result<(Option<(usize, (u64, u64))>, (i64, i64))> {
    let key = a.perp_market.key();
    let o = &args.order;
    // The market's entry, whether or not its demand still counts: an order
    // keeps its replay state after the event left the market's round.
    let at = event.markets.iter().position(|m| m.market == key);
    let entry = at.map(|i| &event.markets[i]);
    check_target(
        o,
        event.event_seq,
        a.perp_market.market_index,
        entry.map(|e| e.side),
    )?;
    let (round_key, _) = liquidation_round_address(&a.pool.key(), &key);
    require!(
        a.round.key() == round_key,
        LiquidationError::RoundAccountMismatch
    );
    let (round_seq, started, ends) = read_round_clock(&a.round)?;
    require!(ends != 0 && now < ends, LiquidationError::RoundExpired);
    check_round(o, round_seq, started, now)?;
    let order = match (at, entry) {
        (Some(i), Some(e)) => Some((
            i,
            apply_order_fill(
                (e.order_id, e.order_filled),
                o,
                args.order_prior_filled,
                args.fill_size,
            )?,
        )),
        _ => None,
    };
    Ok((order, (started, ends)))
}

/// The round's clock read without writing: (round_seq, start, end).
fn read_round_clock(ai: &AccountInfo) -> Result<(u64, i64, i64)> {
    with_round_read(ai, |r| {
        Ok((r.round_seq(), r.round_started_ts(), r.round_ends_ts()))
    })
}

/// The liquidation order's Ed25519 entry, the second of the two, must name
/// the liquidation key: a rotated, unset or other key is `NotLiquidationKey`
/// rather than the shared verifier's generic `Binding`.
#[inline(never)]
fn require_order_signer(
    sysvar: &AccountInfo,
    verify_ix: u16,
    maker: (&Pubkey, &[u8; 32]),
    key: &Pubkey,
) -> Result<()> {
    use anchor_lang::solana_program::sysvar::instructions;
    require!(
        *key != Pubkey::default(),
        LiquidationError::NotLiquidationKey
    );
    let current = instructions::load_current_index_checked(sysvar)?;
    if verify_ix >= current {
        return Ok(());
    }
    let ix = instructions::load_instruction_at_checked(usize::from(verify_ix), sysvar)?;
    if ix.program_id != crate::utils::ed25519::ED25519_PROGRAM_ID {
        return Ok(());
    }
    order_signer_in(&ix.data, maker, key)
}

/// The order signer's check on the Ed25519 instruction's data. Entry 1's
/// key is read only when the data is exactly the canonical two-entry
/// layout (count 2, padding 0, both offset records canonical) whose entry 0
/// is the maker's (agent, digest); anything else is left to the shared
/// verifier, which refuses it with `Binding`, so a non-canonical layout is
/// never reported as the wrong key.
pub(crate) fn order_signer_in(d: &[u8], maker: (&Pubkey, &[u8; 32]), key: &Pubkey) -> Result<()> {
    use crate::instructions::settlement::auth::signed_fill::offsets_canonical;
    /// Count, padding and two offset records: the maker's entry starts here,
    /// its message 96 bytes on, and the order's entry 128 bytes on.
    const MAKER_AT: usize = 2 + 14 * 2;
    const ORDER_KEY_AT: usize = MAKER_AT + 128;
    const TWO_ENTRIES_LEN: usize = MAKER_AT + 128 * 2;
    let shaped = d.len() == TWO_ENTRIES_LEN
        && d[0] == 2
        && d[1] == 0
        && offsets_canonical(d, 2, 0)
        && offsets_canonical(d, 2, 1)
        && d[MAKER_AT..MAKER_AT + 32] == *maker.0.as_ref()
        && d[MAKER_AT + 96..MAKER_AT + 128] == maker.1[..];
    if shaped {
        require!(
            d[ORDER_KEY_AT..ORDER_KEY_AT + 32] == *key.as_ref(),
            LiquidationError::NotLiquidationKey
        );
    }
    Ok(())
}

/// The event's markets that still count demand and rank before the traded
/// one in the close order: each needs a proof.
fn ranked_before<'a>(
    markets: &'a [crate::state::EventMarket],
    legs: &[SnapshotMarket],
    order: u8,
    market: &Pubkey,
) -> Result<Vec<&'a crate::state::EventMarket>> {
    let leg = |k: &Pubkey| -> Result<&SnapshotMarket> {
        legs.iter()
            .find(|m| m.market == *k)
            .ok_or_else(|| error!(LiquidationError::SnapshotMismatch))
    };
    let traded = leg(market)?;
    let mut out = Vec::new();
    for e in markets.iter().filter(|m| m.demand_counted && m.market != *market) {
        if closes_before(order, leg(&e.market)?, traded)? {
            out.push(e);
        }
    }
    Ok(out)
}

/// Accounts every liquidation fill transaction locks besides the maker's
/// whole read and the close-order proofs: the 29 named accounts (the three
/// settlement-rate accounts included), Vega's
/// program, the Ed25519 program (both signatures, in one instruction) and
/// the compute budget program (a fill needs more than the default compute).
/// The fee payer is counted as the settler, which submits and pays for
/// fills; the liquidation key is not an account (it appears only inside the
/// Ed25519 data), so it adds no lock.
pub(crate) const FILL_FIXED_KEYS: usize = 32;
/// The runtime's limit on the accounts one transaction may lock.
pub(crate) const MAX_TX_ACCOUNT_LOCKS: usize = 64;

/// Refuses a fill no transaction can carry: the fixed accounts, the maker's
/// whole read (`maker_accounts`) and one proof per market ranked before the
/// traded one would lock more than the runtime allows
/// (`FillOverAccountLimit`), so the keeper takes another maker.
pub(crate) fn require_within_lock_limit(maker_accounts: usize, proofs: usize) -> Result<()> {
    let keys = FILL_FIXED_KEYS
        .checked_add(maker_accounts)
        .and_then(|v| v.checked_add(proofs))
        .ok_or_else(overflow)?;
    require!(keys <= MAX_TX_ACCOUNT_LOCKS, LiquidationError::FillOverAccountLimit);
    Ok(())
}

/// The close order: every market of the event that still counts demand and
/// ranks before the traded one needs its round passed as a proof that it
/// cannot take a fill now on the event's side there. A proof of any other
/// account, or a proof given twice, is refused.
#[inline(never)]
fn check_close_order(
    event: &LiquidationEvent,
    order: u8,
    market: &Pubkey,
    pool: &Pubkey,
    proofs: &[AccountInfo],
    now: i64,
) -> Result<()> {
    let mut used = vec![false; proofs.len()];
    for e in ranked_before(&event.markets, &event.snapshot.markets, order, market)? {
        let (round_key, _) = liquidation_round_address(pool, &e.market);
        let i = proofs
            .iter()
            .position(|ai| ai.key() == round_key)
            .ok_or_else(|| error!(LiquidationError::CloseOrder))?;
        require!(!used[i], LiquidationError::CloseOrder);
        used[i] = true;
        let (_, ends, quota, filled) = read_round_side(&proofs[i], usize::from(e.side))?;
        require!(
            round_unavailable(ends, quota, filled, now),
            LiquidationError::CloseOrder
        );
    }
    require!(used.iter().all(|u| *u), LiquidationError::CloseOrder);
    Ok(())
}

// ── The maker ──

/// The maker side read and admitted: its markets, the fill's phases, its
/// order's side and IM rate, and whether it is locked in its own event.
struct Maker {
    markets: Vec<TrustedMarket>,
    indices: Vec<(Pubkey, i128)>,
    phases: Box<PhaseState>,
    side: u8,
    im_bps: u16,
    locked: Option<LockedParty>,
}

/// The binding checks an ordinary fill makes of one party's accounts.
pub(crate) fn require_party(
    c: &FundingCash,
    p: &Account<FundingPortfolio>,
    pool: &Pubkey,
    epoch: u64,
    trader: &Pubkey,
) -> Result<()> {
    require!(
        c.version == crate::state::funding::FUNDING_CASH_VERSION
            && c.units == 1
            && c.epoch == epoch
            && p.version == 2
            && p.units == 1
            && p.epoch == epoch
            && c.pool == *pool
            && p.state.pool == *pool
            && c.trader_account == *trader
            && p.state.trader_account == *trader,
        ClearingError::Binding
    );
    require!(c.carry.unsigned_abs() < 1_000_000, ClearingError::Binding);
    require!(
        p.to_account_info().data_len() == CLEARING_PORTFOLIO_LEN + 10 + 128,
        ClearingError::Binding
    );
    validate_funded(p)
}

/// The pool, book and ledger as an ordinary fill checks them.
#[inline(never)]
fn require_pool(a: &LiquidationFill, epoch: u64) -> Result<()> {
    let pool = a.pool.key();
    require_fill_bindings(&FillBindings {
        root: a.vega_state.key(),
        epoch,
        settlement_mint: a.vega_state.settlement_mint,
        pool_key: pool,
        pool: &a.pool,
        vault_ledger_key: a.vault_ledger.key(),
        vault_ledger: &a.vault_ledger,
        book: &a.book,
        market_key: a.perp_market.key(),
        market: &a.perp_market,
    })?;
    require_party(
        &a.victim_cash,
        &a.victim_portfolio,
        &pool,
        epoch,
        &a.victim_trader_account.key(),
    )?;
    require_party(
        &a.maker_cash,
        &a.maker_portfolio,
        &pool,
        epoch,
        &a.maker_trader_account.key(),
    )?;
    let pool_epoch = a.pool.epoch;
    a.victim_settlement.require_bound(
        a.victim_settlement.key(),
        pool,
        pool_epoch,
        a.victim_trader_account.key(),
    )?;
    a.maker_settlement.require_bound(
        a.maker_settlement.key(),
        pool,
        pool_epoch,
        a.maker_trader_account.key(),
    )?;
    a.settlement_ledger
        .require_bound(a.settlement_ledger.key(), pool, pool_epoch)?;
    require_collateral_list(
        &a.maker_collateral,
        pool,
        pool_epoch,
        a.maker_trader_account.key(),
    )
}

/// The maker's accounts read whole and its order admitted, one party as an
/// ordinary fill admits each (`authorize`). Returns the maker, the
/// close-order proofs and the maker's event account when it is locked.
/// Split into out-of-line parts so no SBF stack frame holds them all.
#[inline(never)]
fn admit_maker<'info>(
    a: &mut LiquidationFill<'info>,
    plan: &Plan,
    args: &LiquidationFillArgs,
    remaining: &'info [AccountInfo<'info>],
    epoch: u64,
    now: i64,
) -> Result<(Box<Maker>, &'info [AccountInfo<'info>], Option<&'info AccountInfo<'info>>)> {
    // Self-trade by wallet: every sub-account of the victim's owner.
    require!(
        a.maker_trader_account.owner != a.victim_trader_account.owner,
        LiquidationError::SelfTrade
    );
    let layout = maker_layout(a)?;
    require!(
        remaining.len() >= layout.whole(),
        LiquidationError::MakerSnapshotRequired
    );
    require_distinct(a, remaining)?;
    let (market_accounts, rest) = remaining.split_at(layout.triples);
    let (margin, rest) = rest.split_at(layout.margin);
    let (maker_event, proofs) = if layout.locked {
        let (e, p) = rest.split_at(1);
        (Some(&e[0]), p)
    } else {
        (None, rest)
    };
    let (markets, indices) = read_maker_markets(a, plan, &layout.union, market_accounts, epoch, now)?;
    let phases = new_phases(a, margin, now, plan.rate, plan.hold_gains)?;
    let (side, im_bps) = admit_maker_order(a, plan, args, now)?;
    // A maker under its own liquidation carries its event; the kernel lets
    // it only reduce.
    let locked = if layout.locked {
        let ai = maker_event.ok_or_else(|| error!(LiquidationError::DemandStale))?;
        let (event_key, _) = liquidation_event_address(&a.maker_trader_account.key());
        require!(
            ai.key() == event_key && ai.is_writable && *ai.owner == crate::ID,
            LiquidationError::DemandStale
        );
        Some(LockedParty {
            trader_account: a.maker_trader_account.key(),
            event_seq: a.maker_cash.liquidation_event_seq,
        })
    } else {
        None
    };
    Ok((
        Box::new(Maker {
            markets,
            indices,
            phases,
            side,
            im_bps,
            locked,
        }),
        proofs,
        maker_event,
    ))
}

/// The maker's whole read: its other markets (sorted), and how many
/// collateral-pair and line accounts and whether its event follow.
struct MakerLayout {
    union: Vec<Pubkey>,
    triples: usize,
    margin: usize,
    locked: bool,
}

impl MakerLayout {
    fn whole(&self) -> usize {
        self.triples + self.margin + usize::from(self.locked)
    }
}

#[inline(never)]
fn maker_layout(a: &LiquidationFill) -> Result<Box<MakerLayout>> {
    let key = a.perp_market.key();
    let union = market_union(&a.maker_portfolio.state, &a.maker_portfolio.state, key)?;
    let none = no_collateral();
    let collateral = FillCollateral::new(
        a.config.collateral_margin,
        a.config.collateral_recognition,
        &a.maker_collateral,
        &none,
    );
    let pairs = collateral.mints.len().checked_mul(2).ok_or_else(overflow)?;
    let debt = if collateral.line_read[0] { 3 } else { 0 };
    Ok(Box::new(MakerLayout {
        triples: union.len().checked_mul(3).ok_or_else(overflow)?,
        union,
        margin: pairs + debt,
        locked: a.maker_cash.liquidation_event_seq != 0,
    }))
}

/// Every account of the fill is distinct (`Dependencies`).
#[inline(never)]
fn require_distinct(a: &LiquidationFill, remaining: &[AccountInfo]) -> Result<()> {
    let mut keys = vec![
        a.vega_state.key(),
        a.config.key(),
        a.pool.key(),
        a.policy.key(),
        a.perp_market.key(),
        a.book.key(),
        a.oracle.key(),
        a.safety_feed.key(),
        a.funding_market.key(),
        a.vault_ledger.key(),
        a.instructions_sysvar.key(),
        a.round.key(),
        a.event.key(),
        a.victim_trader_account.key(),
        a.victim_cash.key(),
        a.victim_portfolio.key(),
        a.victim_settlement.key(),
        a.settlement_ledger.key(),
        a.maker_trader_account.key(),
        a.maker_agent_auth.key(),
        a.maker_agent_nonce.key(),
        a.maker_cash.key(),
        a.maker_portfolio.key(),
        a.maker_settlement.key(),
        a.maker_collateral.key(),
        a.settler.key(),
    ];
    // The rate group's keys too: a remaining account may not repeat them.
    keys.extend(a.rate.keys());
    keys.extend(remaining.iter().map(|x| x.key()));
    keys.ssort();
    require!(
        keys.windows(2).all(|w| w[0] != w[1]),
        ClearingError::Dependencies
    );
    Ok(())
}

/// The traded market and the maker's other markets, as an ordinary fill
/// reads them.
#[inline(never)]
#[allow(clippy::type_complexity)]
fn read_maker_markets(
    a: &LiquidationFill,
    plan: &Plan,
    union: &[Pubkey],
    accounts: &[AccountInfo],
    epoch: u64,
    now: i64,
) -> Result<(Vec<TrustedMarket>, Vec<(Pubkey, i128)>)> {
    let mut markets = vec![plan.current];
    let mut indices = vec![(a.perp_market.key(), plan.funding_index)];
    push_other_markets(
        a.vega_state.key(),
        a.pool.key(),
        epoch,
        now,
        union,
        accounts,
        &mut markets,
        &mut indices,
    )?;
    Ok((markets, indices))
}

/// The fill's settlement phases at the fill's rate, with the maker's
/// collateral and line read (the victim's side has none: its health is the
/// snapshot's).
#[inline(never)]
fn new_phases(
    a: &LiquidationFill,
    margin: &[AccountInfo],
    now: i64,
    rate: u64,
    hold_gains: bool,
) -> Result<Box<PhaseState>> {
    let none = no_collateral();
    let collateral = FillCollateral::new(
        a.config.collateral_margin,
        a.config.collateral_recognition,
        &a.maker_collateral,
        &none,
    );
    let mut phases = PhaseState::boxed(
        &a.maker_settlement,
        &a.victim_settlement,
        &a.settlement_ledger,
        a.vault_ledger.total_deposited,
        a.vega_state.total_fees_collected,
        rate,
    );
    // In Alarm the fill pays no queued gain (held for a Valid reading).
    phases.hold_gains = hold_gains;
    phases.collateral = collateral;
    phases.collateral.load(
        a.vega_state.key(),
        a.vega_state.settlement_mint,
        [a.maker_trader_account.key(), a.victim_trader_account.key()],
        margin,
        now,
    )?;
    Ok(phases)
}

/// The maker's order: a resting cross limit order at the fill price, on the
/// side the victim's close takes, authenticated (follower, agent, nonce),
/// admitted (lot, tick, minimum against the victim's reduce-only close of its
/// whole position), signed in the prior Ed25519
/// instruction beside the keeper's liquidation order (whose signer must be
/// the liquidation key) and staged at its stated prior fill. Returns its
/// side and IM rate.
#[inline(never)]
fn admit_maker_order(
    a: &mut LiquidationFill,
    plan: &Plan,
    args: &LiquidationFillArgs,
    now: i64,
) -> Result<(u8, u16)> {
    let root = a.vega_state.key();
    let pool = a.pool.key();
    let key = a.perp_market.key();
    let name = market_name(&a.perp_market)?;
    let order: Box<SignedOrder> = Box::new(expand_order(
        &args.maker,
        name,
        a.maker_trader_account.owner,
        a.maker_trader_account.account_index,
        a.maker_agent_auth.agent,
    ));
    validate_order(&order, now, 0)?;
    require!(
        order.otype == OTYPE_LIMIT && !is_trigger_type(order.otype),
        ClearingError::Unsupported
    );
    require!(order.margin_mode == MARGIN_CROSS, ClearingError::Unsupported);
    let maker_side = match plan.side {
        VictimSide::Long => SIDE_BUY,
        VictimSide::Short => SIDE_SELL,
    };
    require!(order.side == maker_side, SignedOrderError::SidesNotOpposite);
    require!(args.fill_size <= order.size, SignedOrderError::OverFill);
    assert_limit_price(&order, args.fill_price)?;
    require!(
        order.limit_price == args.fill_price,
        SignedOrderError::LimitPriceViolation
    );
    let im_bps = admission::admit_signed_party(
        &order,
        &a.maker_trader_account,
        &a.maker_agent_auth,
        &a.maker_agent_nonce,
        root,
        &a.perp_market,
        FillRole::Maker,
        now,
    )?;
    let maker_at = position(&a.maker_portfolio.state, key).quantity;
    admission::assert_reduce_only_quantity(order.reduce_only, maker_at, order.side, args.fill_size)?;
    assert_ioc_lifetime(&order, now, plan.rules.max_ioc_lifetime_secs)?;
    let victim_at = position(&a.victim_portfolio.state, key).quantity;
    let maker_party = PartyOrder {
        side: order.side,
        size: order.size,
        limit_price: order.limit_price,
        limit_execution: true,
        reduce_only: order.reduce_only,
        position: maker_at,
    };
    let victim_close = PartyOrder {
        side: if maker_side == SIDE_BUY { SIDE_SELL } else { SIDE_BUY },
        size: u64::try_from(victim_at.unsigned_abs()).map_err(|_| overflow())?,
        limit_price: args.fill_price,
        limit_execution: true,
        reduce_only: true,
        position: victim_at,
    };
    plan.rules.admit_fill(
        a.perp_market.min_order_size,
        args.fill_price,
        args.fill_size,
        [&maker_party, &victim_close],
    )?;
    let digest = funding_domain_digest(&a.vega_state.to_account_info(), (&pool, &a.pool), &key, &order)?;
    let liquidation_key = a.config.liquidation_authority;
    require_order_signer(
        &a.instructions_sysvar,
        args.verify_ix,
        (&order.agent, &digest),
        &liquidation_key,
    )?;
    let order_digest = liquidation_order::digest(
        &LiquidationOrderDomain {
            program_id: crate::ID,
            vega_state: root,
            pool,
            liquidation_key,
            victim_trader_account: a.victim_trader_account.key(),
            perp_market: key,
        },
        &args.order,
    );
    verify_orders_prior(
        &a.instructions_sysvar,
        args.verify_ix,
        &[(order.agent, digest), (liquidation_key, order_digest)],
    )?;
    let staged = admission::stage_order_at_prior(
        &a.maker_portfolio.state,
        &order,
        args.fill_size,
        digest,
        args.maker_prior_filled,
    )?;
    admission::record_staged(
        &mut a.maker_portfolio.state,
        &order,
        key,
        digest,
        staged,
        now,
    )?;
    Ok((order.side, im_bps))
}

// ── The maker read through its health snapshot ──

/// Whether the maker is read through its own `HealthSnapshot`: the first
/// remaining account is the snapshot's canonical address and the maker is
/// not locked in an event (a locked maker is read whole, with its event).
fn maker_by_snapshot(a: &LiquidationFill, remaining: &[AccountInfo]) -> bool {
    a.maker_cash.liquidation_event_seq == 0
        && remaining.first().is_some_and(|ai| {
            ai.key() == crate::instructions::liquidation::health_snapshot::snapshot_address(&a.maker_trader_account.key())
        })
}

/// What the maker's snapshot gave before the fill: its equity now (exact,
/// credits since added), IM and MM, the traded leg as part 1 read it (none
/// when the maker held no position there), and the inputs of the
/// collateral-cap charge.
pub(crate) struct MakerSnapshotRead {
    pub equity: i128,
    pub im: u128,
    pub mm: u128,
    pub leg: Option<SnapshotMarket>,
    pub cash_at: i128,
    /// What the line owed at part 2 (cash units): the share base counts
    /// only own cash, cash above it.
    pub debt: u128,
    pub shares_bps: Vec<u16>,
    pub recognized: u128,
}

/// The maker's fill as the kernel left it.
#[derive(Clone, Copy)]
pub(crate) struct MakerFillDelta {
    pub quantity_before: i128,
    pub quantity: i128,
    pub basis: i128,
    /// Cross cash change (exact units): realized P&L, settled funding, fee.
    pub cash_delta: i128,
    pub mark: u64,
    pub im_bps: u16,
    pub mm_bps: u16,
}

/// The requirement of a leg of `quantity` at `price` and `bps`, exact units
/// rounded up.
fn requirement(quantity: i128, price: u64, bps: u16) -> Result<u128> {
    let v = quantity
        .unsigned_abs()
        .checked_mul(u128::from(price))
        .and_then(|n| n.checked_mul(u128::from(bps)))
        .and_then(|n| n.checked_mul(BASE_SCALE.unsigned_abs()))
        .ok_or_else(overflow)?;
    Ok(v.div_ceil(u128::from(crate::state::MAX_BPS)))
}

/// The maker's health after the fill, judged on its snapshot, conservatively:
/// the traded leg leaves the snapshot's totals as part 1 valued it and comes
/// back at the new size, valued at the lower of its profit at the mark and
/// at the anchor, with each requirement the higher of the fresh one at the
/// higher of the two prices and at the order's rate, and the old one scaled
/// to the new size; the cash change counts in full, less what the cash fall
/// takes from collateral under its share cap. A leg that grows (or opens or
/// flips) must keep equity at or above IM, any other at or above MM
/// (`ClearingError::Health`).
pub(crate) fn require_maker_health_on_snapshot(read: &MakerSnapshotRead, d: MakerFillDelta) -> Result<()> {
    use crate::math::health_snapshot::{collateral_share_charge, leg_upnl};
    let (old_upnl, old_im, old_mm, anchor) = match &read.leg {
        Some(l) => (l.upnl, l.im_req, l.mm_req, l.anchor_mark),
        None => (0, 0, 0, d.mark),
    };
    let high = d.mark.max(anchor);
    let new_upnl = if d.quantity == 0 {
        0
    } else {
        leg_upnl(d.quantity, d.basis, 0, d.mark)?.min(leg_upnl(d.quantity, d.basis, 0, anchor)?)
    };
    let same_side = d.quantity_before != 0 && d.quantity != 0 && (d.quantity > 0) == (d.quantity_before > 0);
    let scaled = |old: u128| -> Result<u128> {
        if !same_side {
            return Ok(0);
        }
        crate::math::copy::mul_div_ceil(old, d.quantity.unsigned_abs(), d.quantity_before.unsigned_abs())
            .ok_or_else(overflow)
    };
    let new_im = requirement(d.quantity, high, d.im_bps)?.max(scaled(old_im)?);
    let new_mm = requirement(d.quantity, high, d.mm_bps)?.max(scaled(old_mm)?);
    let charge = collateral_share_charge(
        read.cash_at,
        d.cash_delta,
        read.debt,
        &read.shares_bps,
        read.recognized,
    )?;
    let equity = read
        .equity
        .checked_add(d.cash_delta)
        .and_then(|e| e.checked_sub(old_upnl))
        .and_then(|e| e.checked_add(new_upnl))
        .and_then(|e| e.checked_sub(charge))
        .ok_or_else(overflow)?;
    let im = read
        .im
        .checked_sub(old_im)
        .and_then(|v| v.checked_add(new_im))
        .ok_or_else(overflow)?;
    let mm = read
        .mm
        .checked_sub(old_mm)
        .and_then(|v| v.checked_add(new_mm))
        .ok_or_else(overflow)?;
    let increases = crate::clearing_core::increases(d.quantity_before, d.quantity)?;
    let need = if increases { im } else { mm };
    require!(
        equity >= 0 && equity.unsigned_abs() >= need,
        ClearingError::Health
    );
    Ok(())
}

/// The maker admitted through its health snapshot: the snapshot fresh
/// (complete, the same risk settings and funding publications, within the
/// policy's max age and the hour, the account unchanged since), of this
/// maker and pool, the traded leg (when held) listed as a cross leg of the
/// live size, its funding interval unchanged and its anchor within the
/// band of the mark; then the order as a whole read admits it. Returns the
/// maker (its only market the traded one), the close-order proofs and the
/// snapshot's read.
#[inline(never)]
#[allow(clippy::type_complexity)]
fn admit_maker_by_snapshot<'info>(
    a: &mut LiquidationFill<'info>,
    plan: &Plan,
    args: &LiquidationFillArgs,
    remaining: &'info [AccountInfo<'info>],
    epoch: u64,
    now: i64,
) -> Result<(Box<Maker>, &'info [AccountInfo<'info>], Box<MakerSnapshotRead>)> {
    require!(
        a.maker_trader_account.owner != a.victim_trader_account.owner,
        LiquidationError::SelfTrade
    );
    require_distinct(a, remaining)?;
    let (snapshot_ai, proofs) = remaining
        .split_first()
        .ok_or_else(|| error!(LiquidationError::MakerSnapshotRequired))?;
    let read = read_maker_snapshot(a, plan, snapshot_ai, epoch, now)?;
    let phases = maker_snapshot_phases(a, now, plan.rate, plan.hold_gains)?;
    let (side, im_bps) = admit_maker_order(a, plan, args, now)?;
    Ok((
        Box::new(Maker {
            markets: vec![plan.current],
            indices: vec![(a.perp_market.key(), plan.funding_index)],
            phases,
            side,
            im_bps,
            locked: None,
        }),
        proofs,
        read,
    ))
}

#[inline(never)]
fn read_maker_snapshot(
    a: &LiquidationFill,
    plan: &Plan,
    ai: &AccountInfo,
    _epoch: u64,
    now: i64,
) -> Result<Box<MakerSnapshotRead>> {
    use crate::state::{HealthSnapshot, HEALTH_SNAPSHOT_VERSION, SNAPSHOT_COMPLETE};
    require!(
        *ai.owner == crate::ID && !ai.data_is_empty(),
        LiquidationError::MakerSnapshotRequired
    );
    let s = Box::new(HealthSnapshot::try_deserialize(&mut ai.try_borrow_data()?.as_ref())?);
    require!(
        s.version == HEALTH_SNAPSHOT_VERSION
            && s.trader_account == a.maker_trader_account.key()
            && s.pool == a.pool.key(),
        LiquidationError::SnapshotMismatch
    );
    require!(
        s.data.parts_done == SNAPSHOT_COMPLETE,
        LiquidationError::MakerSnapshotRequired
    );
    let equity = crate::instructions::liquidation::event_steps::snapshot_equity(
        &s.data,
        &a.config,
        &a.pool,
        &a.policy,
        &a.maker_cash,
        now,
        plan.rate,
    )?;
    let key = a.perp_market.key();
    let live = position(&a.maker_portfolio.state, key).quantity;
    let leg = s.data.markets.iter().find(|m| m.market == key).copied();
    match &leg {
        Some(l) => {
            let sequence = FundingMarket::try_deserialize(&mut a.funding_market.try_borrow_data()?.as_ref())?.sequence;
            require!(l.cross && l.quantity == live, LiquidationError::SnapshotMismatch);
            require!(l.funding_sequence == sequence, LiquidationError::SnapshotSettingsChanged);
            require!(
                within_band(plan.current.mark, l.anchor_mark, plan.row.snapshot_price_band_bps),
                LiquidationError::SnapshotPriceMoved
            );
        }
        None => require!(live == 0, LiquidationError::SnapshotMismatch),
    }
    let shares_bps = if s.data.collateral_counts {
        s.data.mints.iter().map(|m| m.share_bps).collect()
    } else {
        vec![]
    };
    Ok(Box::new(MakerSnapshotRead {
        equity,
        im: s.data.im,
        mm: s.data.mm,
        leg,
        cash_at: s.data.cash_at,
        debt: s.data.debt,
        shares_bps,
        recognized: s.data.recognized_collateral,
    }))
}

/// The fill's phases at the fill's rate with no collateral read on either
/// side: the maker's health is judged on its snapshot.
fn maker_snapshot_phases(
    a: &LiquidationFill,
    now: i64,
    rate: u64,
    hold_gains: bool,
) -> Result<Box<PhaseState>> {
    let none = no_collateral();
    let mut phases = PhaseState::boxed(
        &a.maker_settlement,
        &a.victim_settlement,
        &a.settlement_ledger,
        a.vault_ledger.total_deposited,
        a.vega_state.total_fees_collected,
        rate,
    );
    // In Alarm the fill pays no queued gain (held for a Valid reading).
    phases.hold_gains = hold_gains;
    phases.collateral = FillCollateral::new(
        a.config.collateral_margin,
        a.config.collateral_recognition,
        &none,
        &none,
    );
    phases.collateral.load(
        a.vega_state.key(),
        a.vega_state.settlement_mint,
        [a.maker_trader_account.key(), a.victim_trader_account.key()],
        &[],
        now,
    )?;
    Ok(phases)
}

// ── After the kernel ──

/// The event and the round after the fill: the snapshot delta, the fee, the
/// reservation past bankruptcy, the demand and the round's fills. Returns
/// the emitted record.
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn record_fill(
    a: &LiquidationFill,
    plan: &mut Plan,
    args: &LiquidationFillArgs,
    cash_before: i128,
    now: i64,
    slot: u64,
) -> Result<LiquidationFilled> {
    let key = a.perp_market.key();
    let pool = a.pool.key();
    let rate = plan.rate;
    let x = position(&a.victim_portfolio.state, key);
    let after = crate::instructions::liquidation::rate_paths::live_cash_exact(&a.victim_cash, rate)?;
    let cash_delta = after.checked_sub(cash_before).ok_or_else(overflow)?;
    let fill = OwnFill {
        quantity: x.quantity,
        basis: x.basis_numerator,
        cash_delta,
        rate,
        shares: a.victim_cash.shares,
    };
    let event = &mut plan.event;
    // The fee is not taken here: `fresh_equity` subtracts the accrued fee.
    // The delta was measured at the fill's rate: the snapshot is rebased at
    // it first, then values the shares left.
    event.snapshot.rebase_rate(rate)?;
    event
        .snapshot
        .apply_reduction(&key, fill.quantity, fill.basis, fill.cash_delta, 0)?;
    event.snapshot.shares_at = fill.shares;
    event.cover_outcome = COVER_NONE;
    event.repaid_since_fill = false;
    let p = &a.policy;
    let equity = fresh_equity(event, &a.config, &a.pool, p, &a.victim_cash, now, rate)?;
    let fee = liquidation_fill_fee(
        args.fill_size,
        args.fill_price,
        plan.row.fee_bps,
        equity.div_euclid(BASE_SCALE),
    )?;
    let t = &mut event.totals;
    t.fees_nominal = t.fees_nominal.checked_add(fee.nominal).ok_or_else(overflow)?;
    t.fees_accrued = t.fees_accrued.checked_add(fee.charged).ok_or_else(overflow)?;
    t.fees_waived = t.fees_waived.checked_add(fee.waived).ok_or_else(overflow)?;
    t.losses_realized = t
        .losses_realized
        .checked_add(loss_atoms(cash_delta)?)
        .ok_or_else(overflow)?;
    let reserved = reservation_past_bankruptcy(plan.side, plan.bankruptcy, args.fill_price, args.fill_size)?;
    event.reserved_past_bankruptcy = event
        .reserved_past_bankruptcy
        .checked_add(reserved)
        .ok_or_else(overflow)?;
    // A fill that reserves past bankruptcy stays inside what the budget has
    // left, in USD at the fill's rate (the budget is share atoms, the
    // reservation USD). Only such a fill is checked: a rate fall lowers the
    // budget's USD value under what earlier fills reserved, which must not
    // stop the fills that reserve nothing.
    require!(
        reserved == 0
            || event.reserved_past_bankruptcy <= budget_left_usd(event.budget, event.spent, rate)?,
        LiquidationError::PriceBound
    );
    let equity = fresh_equity(event, &a.config, &a.pool, p, &a.victim_cash, now, rate)?;
    let target = liquidation_target(event.snapshot.mm, event.snapshot.im, p.target_health_bps)?;
    let at_target = equity >= 0 && equity.unsigned_abs() >= target;

    // The event's demand and the round's fills.
    let event_seq = event.event_seq;
    let e = &mut event.markets[plan.entry];
    let next = plan.remaining.checked_sub(args.fill_size).ok_or_else(overflow)?;
    let leave = next == 0 || at_target;
    let before = e.remaining;
    let lot = a.perp_market.min_order_size;
    let (filled_after, lots) = (plan.filled_after, plan.lots);
    with_round(&a.round, |round| {
        require!(
            round.pool == pool && round.perp_market == key,
            LiquidationError::RoundAccountMismatch
        );
        let s = usize::from(e.side);
        let side = round.sides.get_mut(s).ok_or_else(overflow)?;
        side.set_filled_q(filled_after);
        side.add_filled_lots(e.demand_slot, event_seq, lots)?;
        if leave {
            side.remove(e.demand_slot, event_seq, before)?;
        } else {
            side.lower(e.demand_slot, event_seq, before - next)?;
        }
        round.follow_demand(s, lot, now)
    })?;
    e.remaining = next;
    (e.order_id, e.order_filled) = plan.order;
    if leave {
        e.demand_counted = false;
        e.demand_slot = NO_DEMAND_SLOT;
    }
    event.last_fill_slot = slot;
    event.last_progress_ts = now;
    Ok(LiquidationFilled {
        trader_account: a.victim_trader_account.key(),
        event_seq,
        perp_market: key,
        maker: a.maker_trader_account.key(),
        quantity: args.fill_size,
        price: args.fill_price,
        cash_delta,
        fee_nominal: fee.nominal,
        fee_accrued: fee.charged,
        fee_waived: fee.waived,
        reserved_past_bankruptcy: reserved,
        remaining: next,
        equity,
        target,
        demand_left: leave,
        order_id: plan.order.0,
        order_filled_after: plan.order.1,
        settler: a.settler.key(),
    })
}

pub fn liquidation_fill<'info>(
    ctx: Context<'_, '_, 'info, 'info, LiquidationFill<'info>>,
    epoch: u64,
    args: LiquidationFillArgs,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let remaining: &'info [AccountInfo<'info>] = ctx.remaining_accounts;
    let a = ctx.accounts;
    let clock = Clock::get()?;
    let now = clock.unix_timestamp;
    require_settler(&a.config, &a.settler.key())?;
    require_pool(a, epoch)?;
    // The proofs follow the maker's accounts; their start is known once the
    // maker's whole read is counted, so the plan reads them from there.
    // A maker passes its whole read, or (unlocked) its own health snapshot
    // as the first remaining account.
    let by_snapshot = maker_by_snapshot(a, remaining);
    let maker_accounts = if by_snapshot { 1 } else { maker_layout(a)?.whole() };
    let proofs_at = maker_accounts.min(remaining.len());
    let mut plan = plan_fill(a, epoch, &args, maker_accounts, &remaining[proofs_at..], now)?;
    let (mut maker, _proofs, maker_event, maker_snapshot) = if by_snapshot {
        let (m, proofs, read) = admit_maker_by_snapshot(a, &plan, &args, remaining, epoch, now)?;
        (m, proofs, None, Some(read))
    } else {
        let (m, proofs, e) = admit_maker(a, &plan, &args, remaining, epoch, now)?;
        (m, proofs, e, None)
    };
    let maker_quantity_before = position(&a.maker_portfolio.state, a.perp_market.key()).quantity;
    let fees_before = a.vega_state.total_fees_collected;

    let rate = plan.rate;
    let cash_before =
        |c: &FundingCash| crate::instructions::liquidation::rate_paths::live_cash_exact(c, rate);
    let (victim_before, maker_before) = (cash_before(&a.victim_cash)?, cash_before(&a.maker_cash)?);
    let fields = ExecutionFields {
        size: args.fill_size,
        price: args.fill_price,
        peer_price: args.fill_price,
        maker_fee_role: FeeRole::Maker,
        maker_side: maker.side,
        maker_mode: MARGIN_CROSS,
        peer_mode: MARGIN_CROSS,
        maker_im_bps: maker.im_bps,
        peer_im_bps: a.perp_market.initial_margin_bps,
    };
    {
        let mut pair = FundedPairAccounts {
            vega_state: &mut a.vega_state,
            perp_market: &mut a.perp_market,
            maker_cash: &mut a.maker_cash,
            maker_portfolio: &mut a.maker_portfolio,
            taker_cash: &mut a.victim_cash,
            taker_portfolio: &mut a.victim_portfolio,
            pool: &mut a.pool,
            book: &mut a.book,
            vault_ledger: &a.vault_ledger,
        };
        execute_funded_kernel(
            &mut pair,
            fields,
            &[],
            0,
            false,
            plan.current,
            &maker.markets,
            &maker.indices,
            plan.funding_index,
            None,
            None,
            if maker_snapshot.is_some() {
                ExecutionMode::EventFillMakerSnapshot(&mut maker.phases)
            } else {
                ExecutionMode::EventFill(&mut maker.phases)
            },
        )?;
    }
    if let Some(read) = &maker_snapshot {
        let x = position(&a.maker_portfolio.state, a.perp_market.key());
        let cash_delta = cash_before(&a.maker_cash)?
            .checked_sub(maker_before)
            .ok_or_else(overflow)?;
        require_maker_health_on_snapshot(
            read,
            MakerFillDelta {
                quantity_before: maker_quantity_before,
                quantity: x.quantity,
                basis: x.basis_numerator,
                cash_delta,
                mark: plan.current.mark,
                im_bps: maker.im_bps.max(a.perp_market.initial_margin_bps),
                mm_bps: a.perp_market.maintenance_margin_bps,
            },
        )?;
    }
    let filled = record_fill(a, &mut plan, &args, victim_before, now, clock.slot)?;
    store_event(&a.event.to_account_info(), &plan.event)?;

    // A maker in its own event: its delta and demand, as its own reducing
    // fill would write them; a snapshot that cannot take it is refreshed.
    if let (Some(party), Some(ai)) = (maker.locked, maker_event) {
        let key = a.perp_market.key();
        let x = position(&a.maker_portfolio.state, key);
        let fill = OwnFill {
            quantity: x.quantity,
            basis: x.basis_numerator,
            cash_delta: cash_before(&a.maker_cash)?
                .checked_sub(maker_before)
                .ok_or_else(overflow)?,
            rate,
            shares: a.maker_cash.shares,
        };
        let lot = a.perp_market.min_order_size;
        if !lower_demand(party, ai, &a.round, &a.pool.key(), &key, lot, fill)? {
            a.maker_cash.bump_health_seq()?;
        }
    }
    **a.maker_settlement = maker.phases.maker.clone();
    **a.victim_settlement = maker.phases.taker.clone();
    **a.settlement_ledger = maker.phases.ledger.clone();
    // The phases at the fill's rate (shares, payouts and the queued fee
    // atoms booked into the reserve), as a bound fill reports them.
    emit_settlement(
        a.pool.key(),
        a.perp_market.key(),
        a.maker_trader_account.key(),
        a.victim_trader_account.key(),
        &maker.phases,
    )?;
    emit!(filled);
    held_fill_fees(a, fees_before)?;
    Ok(())
}

/// The maker's fee stays in the fee reserve and is sent by a later
/// `send_held_fees`: the fee-wallet accounts would cost this fill four of
/// the account locks its eight-market makers already need, so the fill
/// takes none. Reported as held so an indexer sees where the fee is.
#[inline(never)]
fn held_fill_fees(a: &LiquidationFill, before: u64) -> Result<()> {
    let held = a.vega_state.total_fees_collected;
    let amount = held.checked_sub(before).ok_or_else(overflow)?;
    if amount > 0 {
        emit!(crate::events::FeesHeld {
            fee_wallet: a.config.fee_wallet,
            amount,
            held,
        });
    }
    Ok(())
}

/// The victim's side of the fill's collateral: none (its health is read
/// from the event's snapshot, not from its collateral).
pub(crate) fn no_collateral() -> FundingCollateral {
    FundingCollateral {
        version: 0,
        epoch: 0,
        pool: Pubkey::default(),
        trader_account: Pubkey::default(),
        bump: 0,
        has_debt: false,
        balances: Vec::new(),
    }
}

#[cfg(test)]
mod tests;
