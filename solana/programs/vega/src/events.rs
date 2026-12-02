//! Program events (`#[event]` structs).
use anchor_lang::prelude::*;

// ── Signed-order settlement events ──
#[event]
pub struct AgentOrdersCancelled {
    pub trader: Pubkey,
    pub agent: Pubkey,
    pub cancel_watermark: u64,
    pub ts: i64,
}

/// `retire_funding_order_slots` freed `removed` order slots of `portfolio`
/// that could never fill again and kept `retained`; `authority` signed it
/// (the settler, the owner or one of the owner's trade agents). The same
/// pass removed `history_removed` execution history entries, kept
/// `history_retained`, and left the expiry floor at `history_expiry_floor`.
#[event]
pub struct OrderSlotsRetired {
    pub portfolio: Pubkey,
    pub authority: Pubkey,
    pub removed: u8,
    pub retained: u8,
    pub history_removed: u8,
    pub history_retained: u8,
    pub history_expiry_floor: i64,
}

#[event]
pub struct ClearingOrdersCancelled {
    pub owner: Pubkey,
    pub portfolio: Pubkey,
    pub previous_cancel_through: u64,
    pub cancel_through: u64,
    pub retired_count: u8,
    pub retained_count: u8,
    pub cancelled_partial_count: u8,
}

/// `initialize_vega` created the root's config with its first
/// settler and its starting trader-account cap.
#[event]
pub struct ProtocolConfigInitialized {
    pub config: Pubkey,
    pub settler: Pubkey,
    pub authority: Pubkey,
    pub trader_account_cap: u16,
    pub fee_wallet: Pubkey,
}

/// `set_fee_wallet` replaced the fee wallet.
#[event]
pub struct FeeWalletSet {
    pub old: Pubkey,
    pub new: Pubkey,
    pub authority: Pubkey,
}

/// Fees booked by this instruction stay in the fee reserve instead of
/// reaching the fee wallet: the transaction left out the fee accounts (on
/// purpose, near the lock or compute limit), the instruction always holds
/// (`liquidation_fill`), or the wallet could not receive (frozen, closed or
/// re-owned). `send_held_fees` sends the reserve later.
#[event]
pub struct FeesHeld {
    /// `config.fee_wallet`; the default key on routes that load no config.
    pub fee_wallet: Pubkey,
    /// Fees held by this instruction, in USDaf atoms (6 decimals).
    pub amount: u64,
    /// The whole fee reserve after it (`VegaState.total_fees_collected`), in
    /// USDaf atoms (6 decimals).
    pub held: u64,
}

/// `send_held_fees` sent the whole fee reserve to the fee wallet.
#[event]
pub struct HeldFeesSent {
    pub fee_wallet: Pubkey,
    /// The reserve sent, in USDaf atoms (6 decimals).
    pub amount: u64,
    pub caller: Pubkey,
}

/// `set_maintenance_raise_step` set how far a market's maintenance margin may
/// rise while it trades.
#[event]
pub struct MaintenanceRaiseStepSet {
    pub old_step_bps: u16,
    pub new_step_bps: u16,
    pub authority: Pubkey,
}

/// `set_market_change_timing` changed the raise window or the time a market
/// must stay restricted before a larger change.
#[event]
pub struct MarketChangeTimingSet {
    pub old_window_secs: u32,
    pub new_window_secs: u32,
    pub old_min_restricted_secs: u32,
    pub new_min_restricted_secs: u32,
    pub authority: Pubkey,
}

/// `propose_role` set or (with `proposed` = default) cancelled a pending role key.
#[event]
pub struct RoleProposed {
    pub role: crate::state::config::Role,
    pub proposed: Pubkey,
    pub proposer: Pubkey,
}

/// `set_collateral_margin` switched whether non-USDaf collateral counts for margin.
#[event]
pub struct CollateralMarginSet {
    pub config: Pubkey,
    pub old: bool,
    pub new: bool,
    pub authority: Pubkey,
}

/// `set_credit_line_settings` changed the credit-line settings.
#[event]
pub struct CreditLineSettingsSet {
    pub config: Pubkey,
    pub old_collateral_recognition: u8,
    pub new_collateral_recognition: u8,
    pub old_reassess_health_bps: u16,
    pub new_reassess_health_bps: u16,
    pub old_sale_for_uncovered_loss: bool,
    pub new_sale_for_uncovered_loss: bool,
    pub authority: Pubkey,
}

/// `set_copy_paused` stopped or resumed copy execution.
#[event]
pub struct CopyPausedSet {
    pub config: Pubkey,
    pub old: bool,
    pub new: bool,
    pub authority: Pubkey,
}

/// A root pause flag was written: by `pause` (always `new = true`), or by the
/// config authority's `set_funding_pauses` (one event per flag) or
/// `set_funding_root_paused`. The copy pause set through `set_copy_paused`
/// is reported by `CopyPausedSet` instead.
#[event]
pub struct ProtocolPauseSet {
    pub scope: crate::state::config::ProtocolPauseScope,
    pub old: bool,
    pub new: bool,
    pub by: Pubkey,
    /// True when `by` signed as the pause key, false for the config authority.
    pub by_pause_key: bool,
    pub slot: u64,
}

/// `set_trader_account_cap` changed how many trader accounts a wallet may
/// open (`old` to `new`).
#[event]
pub struct TraderAccountCapSet {
    pub config: Pubkey,
    pub old: u16,
    pub new: u16,
    pub authority: Pubkey,
}

/// `create_trader_account` created `trader_account`, the `owner`'s account at
/// `account_index`, under the config's cap `cap` at that time, with its cash,
/// portfolio and settlement accounts in the USDaf cash pool `pool` at `epoch`
/// (its collateral list too). Lets an indexer map an account key to its wallet
/// and index without deriving every index's address.
#[event]
pub struct TraderAccountCreated {
    pub trader_account: Pubkey,
    pub owner: Pubkey,
    pub account_index: u16,
    pub cap: u16,
    pub pool: Pubkey,
    pub cash: Pubkey,
    pub portfolio: Pubkey,
    pub settlement: Pubkey,
    pub epoch: u64,
}

/// The owner revoked a copy mandate, by `revoke_copy_mandate` or by releasing
/// the follower account of an expired one. `version` is the version after the
/// revocation; a replacement must take the one after it. The trader accounts
/// and indices name the sub-accounts without reading the mandate.
#[event]
pub struct CopyMandateRevoked {
    pub mandate: Pubkey,
    pub owner: Pubkey,
    pub leader: Pubkey,
    pub version: u32,
    pub revoked_at_slot: u64,
    pub owner_index: u16,
    pub trader_account: Pubkey,
    pub leader_index: u16,
    pub leader_trader_account: Pubkey,
}

/// A mandate became the bound mandate of its follower trader account: a new
/// mandate, or a replacement that resumed a stopped one. `restarted` is true
/// when the subscription restarted (P&L and attribution reset).
/// `previous_mandate` is the mandate bound before, or the default key when
/// the account was not bound (first follow, or after a release).
#[event]
pub struct CopyMandateSet {
    pub mandate: Pubkey,
    pub owner: Pubkey,
    pub owner_index: u16,
    pub trader_account: Pubkey,
    pub leader: Pubkey,
    pub leader_index: u16,
    pub leader_trader_account: Pubkey,
    pub strategy: Pubkey,
    pub version: u32,
    pub mode: crate::instructions::copy::copy_mandate::CopyMode,
    pub restarted: bool,
    pub previous_mandate: Pubkey,
}

/// The owner released a follower trader account: it is no longer bound to a
/// mandate and trades, follows or leads like any account. `revoked_here` is
/// true when the release itself revoked the expired mandate.
#[event]
pub struct FollowerAccountReleased {
    pub trader_account: Pubkey,
    pub owner: Pubkey,
    pub account_index: u16,
    pub mandate: Pubkey,
    pub mandate_version: u32,
    pub revoked_here: bool,
    pub slot: u64,
}

/// `init_copy_config` created the root's copy settings with every ceiling off.
#[event]
pub struct CopyConfigInitialized {
    pub copy_config: Pubkey,
    pub vega_state: Pubkey,
    pub authority: Pubkey,
}

/// `set_copy_config` replaced the copy ceilings.
#[event]
pub struct CopyConfigSet {
    pub copy_config: Pubkey,
    pub old: crate::state::copy::CopyCeilings,
    pub new: crate::state::copy::CopyCeilings,
    pub authority: Pubkey,
}

/// Why a copy slice did not copy a follower, or did not copy its entry leg.
/// Append-only: the Borsh tag is the variant index.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum CopySkipReason {
    /// The owner revoked the mandate: nothing is copied, exits included.
    Revoked,
    /// The mandate names another accounting domain.
    Domain,
    /// Entry only: the mandate is not at the version the settler sized
    /// against (an exit still mirrors).
    Version,
    /// The mandate already consumed this or a later leader record.
    AlreadyConsumed,
    /// The follower's portfolio has isolated compartments, which a copy slice
    /// does not settle.
    Unsupported,
    /// Entry only: the mandate has expired.
    Expired,
    /// Entry only: copy execution is paused (`ProtocolConfig.copy_paused`).
    CopyPaused,
    /// Entry only: new orders are paused (`VegaState.paused`).
    NewOrdersPaused,
    /// Entry only: the mandate does not grant this market.
    MarketNotAllowed,
    /// Entry only: a mandate term is above a protocol copy ceiling now in force.
    AboveCeiling,
    /// Entry only: the leader's equity is not positive, so nothing can be sized.
    LeaderEquity,
    /// The slice price is beyond the mandate's entry tolerance (for an entry)
    /// or exit tolerance (for an exit), each capped at a quarter of the
    /// market's maintenance-margin rate, from the oracle index on the
    /// follower's adverse side.
    Tolerance,
    /// Less than one lot (`min_order_size`) after sizing, limits and rounding,
    /// or a reduction with no attributed holding. On an exit: the follower's
    /// share of the leader's reduction rounds below one lot, so a sub-lot
    /// residue stays attributed (counted as a divergence).
    NothingToCopy,
    /// Nothing in the slice can take this leg: neither its makers nor its
    /// crossing serve the follower's side.
    NoLiquidity,
    /// Entry only: an attributed holding on the other side is left because
    /// its exit could not complete (beyond the exit tolerance, no liquidity,
    /// or less than a lot).
    OppositeHolding,
    /// Entry only: the entry would open a position in a new market while the
    /// follower's portfolio already holds positions in as many other markets
    /// as it can (the wallet market limit). A follower already in the slice
    /// market is never skipped for this.
    MarketLimit,
    /// Entry only: the leader paused its strategy.
    StrategyPaused,
    /// For an entry, the config authority holds the strategy now or held it
    /// when the run's fills were made. For an exit of a decrease, close or
    /// flip, every reducing fill of the run was made during a hold; for the
    /// forced exit of an opposite holding behind an open or increase, the
    /// whole run was made during a hold. Nothing made during a hold is copied,
    /// while a hold set later does not stop exits of fills made before it.
    StrategyHeld,
    /// Entry only: the leader is winding its strategy down.
    StrategyWindingDown,
    /// Entry only: the strategy does not allow the mandate's mode (copy or
    /// fade).
    StrategyMode,
    /// Entry only: the mandate was started under another eligibility version
    /// of the strategy.
    StrategyVersion,
    /// Entry only: the strategy's leader is a protocol role key at fill time.
    StrategyRoleKey,
    /// Entry only: the follower's own trader account leads a strategy.
    FollowerLeads,
    /// Entry only: the leader run was older than the signal-age ceiling when
    /// the slice opened.
    SignalAge,
    /// The settler gave the follower less than its allowed share (beyond a
    /// whole-lot remainder) of a slice short of capacity.
    NotAllocated,
    /// Entry only: the leader run started before the mandate's current
    /// subscription began.
    BeforeSubscription,
    /// No longer produced: the follower's compliance status copy is gone and
    /// copies read no compliance state (the sequencer's copy loop skips a
    /// restricted follower). Kept because the tags are append-only.
    FollowerBlocked,
    /// No longer produced, as `FollowerBlocked`: the sequencer's copy loop
    /// skips a restricted leader's copies. Kept because the tags are
    /// append-only.
    LeaderBlocked,
    /// Entry only: the market is reduce-only, so no copy may add risk in it.
    /// Exits still mirror.
    MarketReduceOnly,
    /// Entry only: the follower's sized entry is below the market's minimum
    /// notional. Exits are exempt, so a follower can always follow the
    /// leader out.
    BelowMinimum,
    /// Entry only: the entry would take the follower's position in the
    /// market past its per-account cap.
    AccountMarketCap,
    /// The follower is held for liquidation: nothing of it settles in this
    /// chunk, exits included (copy legs would move the health snapshot the
    /// hold protects), and its cursor is kept, so the settler sends it again
    /// once the hold ends (at most the policy's hold limit).
    LiquidationHold,
    /// The follower is locked in a liquidation event: as `LiquidationHold`,
    /// nothing of it settles in this chunk, exits included, and its cursor
    /// is kept until the event ends. Interim: the design has a locked
    /// follower's exits mirror, carrying the event's demand.
    LiquidationLock,
    /// Entry only: the slice opened while the sUSDaf settlement rate was in
    /// Alarm, and its run is a flip whose entry part could be copied, or an
    /// open or increase that held back the market's next run of the leader,
    /// a run that itself opens in Alarm. Entries need a Valid reading, so
    /// the slice copies the exits now and records the entry as missed.
    RateAlarm,
}

/// A leader fill was recorded on the order's `StrategyFill`, one event per
/// strategy side of the fill.
#[event]
pub struct StrategyFillRecorded {
    /// The leader order's `StrategyFill` record.
    pub strategy_fill: Pubkey,
    pub leader_trader_account: Pubkey,
    /// The market of the leader's fill.
    pub perp_market: Pubkey,
    /// 0 when the leader's order rested (maker), 1 when it took liquidity
    /// (taker).
    pub role: u8,
    /// The leader order's side (`SIDE_BUY` / `SIDE_SELL`).
    pub side: u8,
    /// This fill, base atoms.
    pub fill_size: u64,
    /// This fill's price, USD micro-units per base unit.
    pub fill_price: u64,
    /// Base atoms of the leader order recorded so far.
    pub cumulative_filled: u64,
    /// The record's `copied_through` after this fill.
    pub copied_through: u64,
    /// The uncopied run after this fill, base atoms.
    pub run_quantity: u64,
    /// Leader cross equity immediately before this fill, cash units (USD /
    /// 10^12), its shares valued at `rate`, as `settle_strategy_fill` reads
    /// it. The equity before the run's first fill, which sizes a slice, is
    /// on the record (`StrategyFill::run_equity_before`).
    pub leader_equity_before: i128,
    /// Whether a slice may copy this fill, by the recording instruction's own
    /// rule: `settle_strategy_fill` reports `true` for both roles (a fill
    /// where the leader took liquidity joins the run like a resting one).
    pub copyable: bool,
    /// The record's status after this fill.
    pub status: crate::state::copy::StrategyFillStatus,
    /// The record's `run_blocked_quantity` after this fill: the part of the
    /// run no slice copies as an entry.
    pub run_blocked_quantity: u64,
    /// Base atoms of the order found settled without being recorded, booked
    /// by this fill (never copied); 0 when the record was up to date.
    pub unrecorded_gap: u64,
    /// The record's `run_exit_held_quantity` after this fill: the part of the
    /// run's exit part recorded while the strategy was held, which no exit
    /// mirrors (entries already exclude it as blocked).
    pub run_exit_held_quantity: u64,
    /// The settlement rate the leader's equity was valued at (USDaf per
    /// sUSDaf share × 10^9).
    pub rate: u64,
    /// The ordinal of the record's open run among the leader's runs in this
    /// market (`Strategy::runs`); slices open them in this order. 0 when no
    /// run is open.
    pub run_ordinal: u64,
}

/// A copy slice was opened for a leader run: the run snapshot and the plan
/// inputs signed orders bound. Units as `CopySlice`: quantities base atoms,
/// prices USD micro-units per base unit, equity cash units (USD / 10^12),
/// notional base atoms × price micro-units.
#[event]
pub struct CopySliceOpened {
    pub copy_slice: Pubkey,
    pub strategy_fill: Pubkey,
    pub leader_trader_account: Pubkey,
    pub perp_market: Pubkey,
    /// The leader's slice sequence (`CopyLeader`).
    pub sequence: u64,
    /// The leader order's side (`SIDE_BUY` / `SIDE_SELL`).
    pub leader_side: u8,
    /// The run copied, base atoms.
    pub leader_quantity: u64,
    /// The leader's signed position before and after the run, base atoms.
    pub leader_before: i128,
    pub leader_after: i128,
    /// Leader cross equity before the run, cash units.
    pub leader_equity: i128,
    /// Σ fill size × fill price over the run's recorded fills: reported
    /// only, never a price (`StrategyFill.run_notional`).
    pub leader_notional: u128,
    /// Unix seconds of the run's first fill.
    pub signal_ts: i64,
    /// False when the slice copies no entries: `entries_skip` says why.
    /// Exits are not governed by this flag.
    pub entries_allowed: bool,
    /// The signed best bid and ask, and their midpoint; 0 when the slice has
    /// no crossing and so no midpoint.
    pub bid: u64,
    pub ask: u64,
    pub mid: u64,
    pub bid_digest: [u8; 32],
    pub ask_digest: [u8; 32],
    /// Committed follower demand, `[side][exit, entry]`, base atoms.
    pub demand: [[u64; 2]; 2],
    /// Crossing between copy and fade followers, base atoms.
    pub cross: u64,
    /// Makers reserved by the opening instruction.
    pub maker_count: u8,
    /// The slot after which anyone may close the slice.
    pub deadline_slot: u64,
    /// The part of the run entries may copy, base atoms (`CopySlice`).
    pub leader_entry_quantity: u64,
    /// Why the slice copies no entries (`CopySlice.entries_skip`), or
    /// `SLICE_NO_SKIP`.
    pub entries_skip: u8,
    /// The part of the run's exit part recorded while the strategy was held,
    /// base atoms (`CopySlice.leader_exit_held_quantity`): no exit mirrors it.
    pub leader_exit_held_quantity: u64,
}

/// Maker orders were reserved for a slice's excess side.
#[event]
pub struct CopySliceMakersAdded {
    pub copy_slice: Pubkey,
    pub sequence: u64,
    /// Makers added by this instruction.
    pub added: u8,
    /// Makers the slice holds after it.
    pub maker_count: u8,
    /// Base atoms reserved across all of the slice's makers.
    pub maker_total: u64,
}

/// A slice's plan was fixed: no maker can be added after this.
#[event]
pub struct CopySliceSealed {
    pub copy_slice: Pubkey,
    pub sequence: u64,
    /// `SIDE_BUY`, `SIDE_SELL`, or `SLICE_NO_EXCESS` when demand balances.
    pub excess_side: u8,
    pub cross: u64,
    pub maker_total: u64,
    /// The one price every excess-side follower pays or receives.
    pub slice_price: u64,
    /// Excess-side capacity for exits, then entries, base atoms.
    pub served: [u64; 2],
}

/// One chunk of a slice settled its followers' legs.
#[event]
pub struct CopyChunkSettled {
    pub copy_slice: Pubkey,
    pub sequence: u64,
    /// The settler's chunk number, for its ledger; not a replay guard.
    pub chunk_index: u32,
    pub followers: u8,
    pub legs: u8,
    /// Base atoms crossed between followers in this chunk.
    pub crossed: u64,
    /// Base atoms used of each of the chunk's makers, in its order; 0 past
    /// the chunk's maker count.
    pub maker_use: [u64; crate::state::copy::MAX_CHUNK_MAKERS],
    /// The slice's price residual before and after this chunk, cash
    /// numerator units.
    pub residual_before: i128,
    pub residual_after: i128,
    /// The settlement rate every leg of the chunk converted at (USDaf per
    /// sUSDaf share × 10^9): the Valid rate, or in Alarm the read for a
    /// chunk whose every leg is an exit. A chunk with no leg converts
    /// nothing and reports the Valid rate, else 0. The residual is USD and
    /// is not converted here.
    pub rate: u64,
    /// The reading's state (`RATE_VALID`, `RATE_ALARM`, `RATE_BROKEN`).
    pub rate_state: u8,
    /// The sUSDaf shares the slice's residual has collected after this
    /// chunk, share units (`CopySlice.residual_shares`).
    pub residual_shares: i128,
}

/// A slice was closed after its deadline: what it settled, and its residual
/// booked to the fee reserve as far as custody covered it.
#[event]
pub struct CopySliceClosed {
    pub copy_slice: Pubkey,
    pub sequence: u64,
    /// False when the slice closed without ever being sealed: it settled
    /// nothing and its reservations were released.
    pub sealed: bool,
    /// What the slice settled before it closed; the rest of its run was
    /// discarded with it.
    pub chunks: u32,
    pub followers_settled: u32,
    pub followers_skipped: u32,
    pub cross_used: u64,
    pub served_used: [[u64; 2]; 2],
    /// The slice's residual at close, cash numerator units.
    pub price_residual: i128,
    /// Whole sUSDaf atoms added to the fee reserve: the pool's earlier
    /// unbooked residual first, then this slice's, as far as custody covered.
    pub fee_booked: u64,
    /// The pool's closed residual left unbooked after this close, cash
    /// numerator units; a later close books it first.
    pub residual_unbooked: u128,
    /// The settlement rate the residual was booked at; 0 when the reading
    /// was not Valid and nothing was booked.
    pub rate: u64,
    /// The reading's state (`RATE_VALID`, `RATE_ALARM`, `RATE_BROKEN`).
    pub rate_state: u8,
    /// The residual the booking consumed, cash numerator units: the value
    /// of `fee_booked` at `rate`, rounded down.
    pub fee_booked_usd: u128,
    /// The shares the slice's residual collected, share units: the close
    /// books at most these with the closed residual's own.
    pub residual_shares: i128,
    /// The residual released from the ledger without being booked, cash
    /// numerator units: the USD no collected share covers (after a rate
    /// fall, or a unit from the conversion's rounding). 0 unless the
    /// reading was Valid.
    pub residual_released: u128,
    /// The shares backing `residual_unbooked` after this close, share units.
    pub closed_residual_shares: u128,
}

/// A copy slice ran no leg for one follower: its cash, portfolio, settlement
/// and copy position are unchanged. Its mandate still records the slice
/// (`last_sequence`) and, when the skip is a divergence, `skipped_count` and
/// `last_skipped_sequence`; a mandate of another domain (`Domain`) is not
/// written at all.
#[event]
pub struct CopyFollowerSkipped {
    pub strategy_fill: Pubkey,
    pub mandate: Pubkey,
    pub trader_account: Pubkey,
    pub sequence: u64,
    /// The first reason that applies: the follower's own skip, else why the
    /// entry did not run, else why the exit did not.
    pub reason: CopySkipReason,
    /// Why the exit did not run, when the follower had one to mirror (as in
    /// `CopyFollowerSettled`): a forced exit stopped by `Tolerance` shows
    /// here while `reason` is the entry's `OppositeHolding`.
    pub exit_skipped: Option<CopySkipReason>,
    /// Adverse slippage of that exit against the index, bps rounded up; 0
    /// when no exit was priced (none, or its share rounded to nothing).
    pub exit_slippage_bps: u64,
}

/// A copy slice settled one follower: its exit leg, then its entry leg, each
/// against its counterparties at its slice price through the ordinary
/// settlement phases. A leg of 0 did not run.
#[event]
pub struct CopyFollowerSettled {
    pub strategy_fill: Pubkey,
    pub mandate: Pubkey,
    pub trader_account: Pubkey,
    pub sequence: u64,
    pub intent: crate::math::copy::Intent,
    pub price: u64,
    /// The oracle index price the slice price is measured against.
    pub index_price: u64,
    /// Base atoms the follower exited (reduce-only on its attributed holding).
    pub exit_quantity: u64,
    /// Why the exit did not complete, when it did not.
    pub exit_skipped: Option<CopySkipReason>,
    /// Adverse slippage of the exit against the index, bps rounded up. An
    /// exit beyond the follower's exit tolerance (capped at a quarter of the
    /// maintenance-margin rate) does not run (`Tolerance`).
    pub exit_slippage_bps: u64,
    /// Base atoms the follower entered.
    pub entry_quantity: u64,
    /// The entry was cut below its desired size by a limit or the liquidity.
    pub entry_partial: bool,
    /// Why the entry leg did not run, when it did not.
    pub entry_skipped: Option<CopySkipReason>,
    /// Realized result of the copied legs (funding sync and realized P&L)
    /// less their fees, cash units, added to the mandate's P&L.
    pub pnl: i128,
    /// Fees the follower was charged on the copied legs, whole USD atoms
    /// (the mandate's records count them).
    pub fee: u64,
    /// The attributed holding after the slice, signed base atoms.
    pub attributed_after: i128,
    /// The price this follower's legs were sized and checked at: the slice
    /// price on the excess side, the midpoint on the deficit side.
    pub slice_price: u64,
    /// The follower was on the slice's excess side (served by crossing and
    /// makers, possibly pro rata), not the deficit side (served in full).
    pub excess: bool,
    /// The most the follower could exit and enter in this slice, base atoms.
    pub allowed_exit: u64,
    pub allowed_entry: u64,
    /// The chunk's settlement rate (USDaf per sUSDaf share × 10^9).
    pub rate: u64,
    /// Whole sUSDaf atoms the follower's legs paid into the fee reserve (a
    /// part deferred against a queued gain is paid when that gain is).
    pub fee_atoms: u64,
    /// Share units (cash scale) the legs took for the follower's losses and
    /// paid it for gains.
    pub loss_shares: u128,
    pub paid_shares: u128,
    /// The reading's state when the chunk ran (`RATE_VALID`, or `RATE_ALARM`
    /// for an exit converted at the read).
    pub rate_state: u8,
}

/// A role key in `ProtocolConfig` changed hands through `accept_role`, or the
/// pause key was removed by `revoke_pause_authority` (`new` = default).
#[event]
pub struct RoleRotated {
    pub role: crate::state::config::Role,
    pub old: Pubkey,
    pub new: Pubkey,
}

/// Domain-2 USDaf custody and pool created together by `initialize_cash_pool`.
#[event]
pub struct CashPoolInitialized {
    pub vega_state: Pubkey,
    pub pool: Pubkey,
    pub epoch: u64,
    pub quote_mint: Pubkey,
    pub vault_ledger: Pubkey,
    pub vault_token_account: Pubkey,
    pub settlement_ledger: Pubkey,
    pub authority: Pubkey,
}

/// A pooled market listed by `list_funding_market`: its settings record and its
/// funding index and book.
#[event]
pub struct FundingMarketListed {
    pub pool: Pubkey,
    pub perp_market: Pubkey,
    pub market_index: u16,
    pub name: [u8; 32],
    pub oracle: Pubkey,
    pub funding_market: Pubkey,
    pub book: Pubkey,
    pub epoch: u64,
    pub interval_end: i64,
    pub params: crate::instructions::admin::list_funding_market::FundingMarketParams,
    pub authority: Pubkey,
}

/// `update_market_risk` rewrote a market's risk settings. `revision` and
/// `fee_revision` are the values after the update.
#[event]
pub struct MarketRiskUpdated {
    pub perp_market: Pubkey,
    pub revision: u64,
    pub fee_revision: u64,
    pub update: crate::instructions::admin::market_rules_admin::MarketRiskUpdate,
    pub authority: Pubkey,
}

/// `set_market_status` moved a market from `old` to `new` (0 Active,
/// 1 ReduceOnly, 2 Halted) at `ts`.
#[event]
pub struct MarketStatusChanged {
    pub perp_market: Pubkey,
    pub old: u8,
    pub new: u8,
    pub authority: Pubkey,
    /// True when `authority` signed as the pause key, false for the config authority.
    pub by_pause_key: bool,
    pub ts: i64,
}

/// `set_designated_maker` added or updated (`designated`) or removed a
/// market's designated maker.
#[event]
pub struct DesignatedMakerSet {
    pub perp_market: Pubkey,
    pub trader_account: Pubkey,
    pub allocation_notional: u64,
    pub designated: bool,
    pub designated_count: u8,
    pub fee_revision: u64,
    pub authority: Pubkey,
}

/// `set_protocol_risk_caps` replaced the three protocol-wide caps.
#[event]
pub struct ProtocolRiskCapsSet {
    pub old_global_oi_cap: u64,
    pub old_max_total_oi: u64,
    pub old_per_user_notional_cap: u64,
    pub global_oi_cap: u64,
    pub max_total_oi: u64,
    pub per_user_notional_cap: u64,
    pub authority: Pubkey,
}

/// The fees of one fill leg, beside its `FundingSettlementApplied`. `maker`
/// and `taker` are the trader accounts in the maker and taker slots;
/// `taker_fee` and `maker_fee` are in USDaf atoms and include any part left
/// waiting in a queued gain. `maker_fee` is a rebate when `maker_rebate`.
/// `designated` is set when the maker slot was charged the designated-maker
/// rate, and `maker_role_taker` when it was charged as a second taker (both
/// parties took liquidity), which never earns a rebate. `fee_revision` is the
/// market's fee revision the rates came from.
#[event]
pub struct FillFeesApplied {
    pub perp_market: Pubkey,
    pub maker: Pubkey,
    pub taker: Pubkey,
    pub size: u64,
    pub maker_price: u64,
    pub taker_price: u64,
    pub taker_fee: u64,
    pub maker_fee: u64,
    pub maker_rebate: bool,
    pub designated: bool,
    pub maker_role_taker: bool,
    pub fee_revision: u64,
    /// The settlement rate the leg converted at (USDaf per share × 10^9).
    pub rate: u64,
    /// Whole sUSDaf atoms the taker slot paid into the fee reserve now:
    /// `ceil(fee / rate)` rounded up to an atom for the part not deferred.
    pub taker_fee_atoms: u64,
    /// Whole sUSDaf atoms the maker slot paid into the fee reserve now, or,
    /// with `maker_rebate`, received out of it (`floor(rebate / rate)` to
    /// whole atoms). A deferred fee part is converted when its gain is paid.
    pub maker_fee_atoms: u64,
}

/// The settlement phases of one pooled fill (a bound fill, a copy leg, a
/// liquidation fill or a position-ADL close). Amounts are in cash units
/// (USD / 10^12); `*_pnl` is the realised result before the phases.
#[event]
pub struct FundingSettlementApplied {
    pub pool: Pubkey,
    pub perp_market: Pubkey,
    pub maker: Pubkey,
    pub taker: Pubkey,
    pub maker_pnl: i128,
    pub taker_pnl: i128,
    pub maker_paid: u128,
    pub taker_paid: u128,
    pub maker_pending_gain: u128,
    pub taker_pending_gain: u128,
    pub maker_pending_loss: u128,
    pub taker_pending_loss: u128,
    pub head_ticket: u64,
    pub next_ticket: u64,
    /// Fee parts still waiting inside each trader's queued gains, owed to the
    /// fee reserve (cash units). `*_pending_gain` is the trader parts only.
    pub maker_pending_fee: u128,
    pub taker_pending_fee: u128,
    /// The settlement rate the fill converted at (USDaf per share × 10^9).
    pub rate: u64,
    /// sUSDaf share units (one atom is 10^6) taken from each side's cross
    /// shares for USD debits, summed over the fill: the loss (`ceil(loss /
    /// rate)`, at most the shares held), a loss the bucket already carried
    /// beside its shares, and an allocation from cross into an isolated
    /// compartment.
    pub maker_loss_shares: u128,
    pub taker_loss_shares: u128,
    /// Share units paid to each side's cross shares for pending gain: at
    /// most `floor(gain / rate)`, and when the free shares run short, every
    /// free share (the queue then falls by their value). `*_paid` is the USD
    /// the trader parts of the queue were reduced by, including the fee
    /// part's whole-atom rounding taken from them.
    pub maker_paid_shares: u128,
    pub taker_paid_shares: u128,
    /// Whole sUSDaf atoms booked into the fee reserve in this fill for fee
    /// parts queued in each side's pending gains (paid when their gain was
    /// paid). With the fill's own fee atoms (`FillFeesApplied`, a rebate
    /// counted negative) they are the atoms this fill booked into the
    /// reserve; when the fill passes the fee group they are sent on to the
    /// fee wallet in the same instruction (`FeesHeld` otherwise; a
    /// liquidation fill and position ADL never send them). `*_paid`
    /// includes the fee parts' whole-atom rounding.
    pub maker_queued_fee_atoms: u64,
    pub taker_queued_fee_atoms: u64,
}

/// `claim_pending_gain` paid (part of) the head of the pending-gain queue.
#[event]
pub struct PendingGainClaimed {
    pub pool: Pubkey,
    pub trader_account: Pubkey,
    pub ticket: u64,
    /// Everything cleared from the ticket: netted against the trader's own
    /// loss (only under the netting policy), paid to the fee reserve and paid
    /// to the trader.
    pub paid: u128,
    pub remaining: u128,
    pub head_ticket: u64,
    /// The part of `paid` booked to the fee reserve (cash units, whole atoms).
    pub fee_paid: u128,
    /// The settlement rate the claim paid at (USDaf per share × 10^9).
    pub rate: u64,
    /// Whole sUSDaf atoms the fee reserve received for `fee_paid`
    /// (`ceil(fee_paid / rate)` rounded up to an atom).
    pub fee_atoms: u64,
    /// sUSDaf share units (one atom is 10^6) credited to the holder for the
    /// trader part: at most `floor(trader part / rate)`, every free share
    /// when they run short. The trader part first bears the fee part's
    /// whole-atom rounding (the reserve's atoms are worth more than the fee).
    pub paid_shares: u128,
    /// Share units the holder's USD loss took, summed over the claim: before
    /// the payment and after it (`ceil(loss / rate)`, at most the shares
    /// held).
    pub loss_shares: u128,
}

/// `reconcile_funding_settlement` replaced a trader's recorded uncovered loss.
#[event]
pub struct FundingSettlementReconciled {
    pub pool: Pubkey,
    pub trader_account: Pubkey,
    pub old_loss: u128,
    pub new_loss: u128,
    pub pending_loss_total: u128,
    /// Share units a split bucket's normalisation took for its USD loss
    /// (0 when nothing converted).
    pub shares_debited: u128,
    /// The USD loss (cash units) those shares cleared.
    pub loss_cleared: u128,
    /// The Valid rate the loss was read at (× 10^9; any conversion ran at it);
    /// 0 when no rate was used (Alarm, Broken, no rate account, global pause,
    /// held or locked). `shares_debited > 0` means a conversion ran.
    pub rate: u64,
    /// The reading: 0 Valid, 1 Alarm, 2 Broken or no rate account yet.
    pub rate_state: u8,
}

/// A collateral registry entry created by `add_collateral_asset`.
#[event]
pub struct CollateralAssetAdded {
    pub vega_state: Pubkey,
    pub collateral_asset: Pubkey,
    pub mint: Pubkey,
    pub vault: Pubkey,
    pub settlement: bool,
    pub status: crate::state::CollateralStatus,
    pub decimals: u8,
    pub haircut_bps: u16,
    pub max_account_share_bps: u16,
    pub oracle: Pubkey,
    pub oracle_owner: Pubkey,
    pub max_staleness_secs: u32,
    pub max_conf_bps: u16,
    pub deposit_cap: u64,
    pub max_per_account: u64,
    pub freeze_authority: Option<Pubkey>,
    pub authority: Pubkey,
}

/// A registry entry's settings after `update_collateral_asset`.
#[event]
pub struct CollateralAssetUpdated {
    pub collateral_asset: Pubkey,
    pub mint: Pubkey,
    pub haircut_bps: u16,
    pub max_account_share_bps: u16,
    pub oracle: Pubkey,
    pub oracle_owner: Pubkey,
    pub max_staleness_secs: u32,
    pub max_conf_bps: u16,
    pub deposit_cap: u64,
    pub max_per_account: u64,
    pub freeze_authority: Option<Pubkey>,
    pub authority: Pubkey,
}

/// A registry entry moved between Active, WithdrawOnly and Disabled.
#[event]
pub struct CollateralStatusChanged {
    pub collateral_asset: Pubkey,
    pub mint: Pubkey,
    pub old: crate::state::CollateralStatus,
    pub new: crate::state::CollateralStatus,
    pub authority: Pubkey,
}

/// An empty, disabled registry entry and its vault closed.
#[event]
pub struct CollateralAssetRemoved {
    pub collateral_asset: Pubkey,
    pub mint: Pubkey,
    pub vault: Pubkey,
    pub receiver: Pubkey,
    pub authority: Pubkey,
}

/// Non-USDaf collateral moved from the trader into its vault.
#[event]
pub struct FundingCollateralDeposited {
    pub owner: Pubkey,
    pub trader_account: Pubkey,
    pub pool: Pubkey,
    pub mint: Pubkey,
    pub amount: u64,
    pub balance: u64,
    pub total_deposited: u64,
}

/// Non-USDaf collateral moved from its vault back to the trader.
#[event]
pub struct FundingCollateralWithdrawn {
    pub owner: Pubkey,
    pub trader_account: Pubkey,
    pub pool: Pubkey,
    pub mint: Pubkey,
    pub amount: u64,
    pub balance: u64,
    pub total_deposited: u64,
}

/// What `cover_pending_loss` did with a trader's uncovered cross loss.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum PendingLossCoverOutcome {
    /// Nothing was owed (after the trader's own pending gain was netted, under
    /// the netting policy).
    Covered,
    /// The debt pool lent the rest of the loss, which is now covered.
    Borrowed,
    /// The debt pool cannot lend now (disabled, paused, short of cash, below
    /// its minimum or above its per-record cap; `pool_error` says which). The
    /// rest of the loss stays pending.
    PoolUnavailable,
    /// The trader's equity with the new debt would be below initial margin.
    /// The rest of the loss stays pending (for the later collateral sale).
    MarginTooLow,
    /// The trader has no standing borrow consent. The rest of the loss
    /// stays pending.
    NoConsent,
    /// The borrow would leave the trader owing more than its consent's
    /// authorized limit. The rest of the loss stays pending.
    ConsentLimit,
    /// A market price or funding index the margin check needs cannot be
    /// used now (stale, not trading, too wide or implausible). Nothing is
    /// lent on it; the rest of the loss stays pending.
    PriceUnavailable,
    // The variants above stay because event tags are append-only (a
    // variant's Borsh tag is its position); the credit-line cover emits only
    // `Covered`, `Borrowed`, `PriceUnavailable` and the ones below
    // (`instructions::debt::cover_outcome::classify_cover`).
    /// The line could draw more, but the pool's unreserved cash ran out.
    /// The rest stays pending; never a reason to sell collateral.
    PoolShort,
    /// A step was skipped (`reason`). The rest stays pending and is retried
    /// at the next cover; never a reason to sell collateral.
    Deferred { reason: CoverDeferReason },
    /// The line cannot cover all of the rest (no consent, an expired
    /// consent, no authorization room, or a failed reassessment health
    /// test): the keeper may open a forced collateral sale for `sale` atoms;
    /// any rest beyond it stays a pending liability.
    SaleRequired,
}

/// Why `cover_pending_loss` left the rest of a loss pending without asking
/// for a sale.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoverDeferReason {
    /// Vega's soft pause: no reassessment reservation (it backs more debt).
    SoftPause,
    /// vega-liquidity's global or debt pause.
    PoolPaused,
    /// Borrowing is off or no rate is configured in vega-liquidity.
    BorrowDisabled,
    /// vega-liquidity's reservations are off, so the line cannot grow now.
    ReserveDisabled,
    /// vega-liquidity's settlement reassessment is off.
    ReassessDisabled,
    /// What is left (or what could be drawn) is below vega-liquidity's
    /// `min_borrow`; it waits until it grows or a deposit pays it.
    BelowMinimumDraw,
    /// A sale would be required, but `sale_for_uncovered_loss` is off and the
    /// account is at or above maintenance margin.
    SaleDisabled,
    /// vega-liquidity refused for a reason that is not the trader's limit
    /// (`pool_error` has its code), a vault could not take the transfer, or
    /// the consent and the line record disagree; nothing moved.
    LineUnavailable,
    /// vega-liquidity's per-record line cap (a protocol setting, not the
    /// trader's authorization) stopped the reassessment.
    LineCap,
    /// The trader's line belongs to another cash pool and still owes or
    /// holds something there: this pool's cover draws nothing on it.
    LineOtherPool,
    /// The trader's cash holds sUSDaf shares beside a USD loss (a deposit
    /// while the settlement rate was Broken). The cover takes no rate, so it
    /// neither nets the shares at par nor draws: the whole USD loss stays
    /// recorded until a converting instruction normalises the bucket at the
    /// rate.
    UnconvertedShares,
}

/// `cover_pending_loss` ran for one trader. A refusal to lend is reported
/// here, not as an error, so a fill bundled before it is never reverted.
#[event]
pub struct PendingLossCover {
    pub pool: Pubkey,
    pub trader_account: Pubkey,
    pub outcome: PendingLossCoverOutcome,
    /// Cross loss owed before this instruction (cash units).
    pub owed: u128,
    /// Of it, netted against the trader's own pending gain (cash units); 0
    /// while the netting policy is off.
    pub netted: u128,
    /// USDaf atoms drawn from the line in total (from the reservation and by
    /// the reassessment); a partial draw may leave a remainder.
    pub borrowed: u64,
    /// Everything the trader's line record owes after this instruction
    /// (principal, interest and reservation fee, to now), in USDaf atoms; 0
    /// without a record.
    pub debt_after: u64,
    /// Cross loss still pending after this instruction (cash units).
    pub remaining: u128,
    /// vega-liquidity's error code behind a `Deferred` or `PoolShort`
    /// outcome reported by its preflight, otherwise 0.
    pub pool_error: u32,
    /// Of `borrowed`, the USDaf atoms the settlement reassessment reserved
    /// and drew.
    pub reassessed: u64,
    /// `remaining` in whole USDaf atoms, rounded up (what a draw would need).
    pub remaining_atoms: u64,
    /// Of `remaining_atoms`, what a forced sale may be opened for (0 unless
    /// `SaleRequired`).
    pub sale: u64,
}

/// A USDaf deposit (`deposit_funding_quote`) or a release
/// (`release_credit_line`) left the trader's line owing nothing and holding
/// no reservation, so the debt marker was cleared.
#[event]
pub struct DebtMarkerCleared {
    pub pool: Pubkey,
    pub trader_account: Pubkey,
    /// No line record exists at the trader's address (a marker that
    /// predates the record); a line record is never closed.
    pub record_closed: bool,
}

/// The owner of `trader_account` set (or changed) its standing borrow consent.
#[event]
pub struct BorrowConsentSet {
    pub vega_state: Pubkey,
    pub trader_account: Pubkey,
    pub owner: Pubkey,
    /// A: the most the line may draw in total (USDaf atoms, cumulative
    /// principal), mirrored into the trader's line record.
    pub authorized_limit: u64,
    /// Unix second from which it allows no borrow; 0 never expires.
    pub expires_ts: i64,
    /// The consent's version after this write.
    pub seq: u64,
}

/// Why the settler changed a trader's funded reservation. Append-only.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum CreditLineChangeReason {
    /// `reserve_credit_line`: raised before the sequencer accepts a trade.
    PreTrade,
    /// `release_credit_line`: lowered after the floor and margin tests.
    SettlerRelease,
}

/// The settler moved a trader's funded reservation R to `after`.
#[event]
pub struct CreditLineChanged {
    pub trader_account: Pubkey,
    pub reason: CreditLineChangeReason,
    /// R before, USDaf atoms.
    pub before: u64,
    /// R after, USDaf atoms.
    pub after: u64,
    /// Release: the funding floor R had to stay at or above (USDaf atoms;
    /// 0 while the consent is absent or expired). 0 for a reservation.
    pub floor: u64,
    /// Release: cross equity with R = `after`, in exact units (cash units
    /// × 10^6, carry included). 0 for a reservation.
    pub equity_after: i128,
    /// Release: the cross initial margin that equity had to meet, in the
    /// same exact units. 0 for a reservation.
    pub threshold: i128,
}

/// A USDaf deposit of a trader with a credit line: after covering any
/// pending loss, it repaid the line (reservation fee, then interest, then
/// principal, as vega-liquidity booked it); the rest became free shares.
/// `free_added` (share units) = the deposit's shares less the shares the
/// loss took (`ceil(loss_covered / R)`, at most the shares held) less the
/// line's payment × 10^6, floored at 0. The floor applies only when shares
/// held before the deposit (beside a loss a deposit left while the rate was
/// Broken) paid part of the loss or the line; when it does not apply,
/// `deposit * 10^6 = shares taken by the loss + (fee_paid + interest_paid +
/// principal_paid) * 10^6 + free_added` exactly (at one share per dollar
/// the shares taken are `loss_covered`). Indexers can tell the floored case
/// by `QuoteDeposited.shares_debited + (fee_paid + interest_paid +
/// principal_paid) * 10^6 > QuoteDeposited.shares` in the same transaction.
#[event]
pub struct DepositRepaidDebt {
    pub pool: Pubkey,
    pub trader_account: Pubkey,
    /// The deposit, in USDaf atoms.
    pub deposit: u64,
    /// The trader's pending cross loss the deposit covered (USD, cash
    /// units).
    pub loss_covered: u128,
    /// Interest repaid, in USDaf atoms.
    pub interest_paid: u64,
    /// Principal repaid, in USDaf atoms.
    pub principal_paid: u64,
    /// The rest of the deposit, now free shares (share units).
    pub free_added: u128,
    /// What the line still owes after the payment: principal, interest and
    /// reservation fee (USDaf atoms).
    pub debt_after: u64,
    /// No line record exists at the trader's address (a marker that
    /// predates the record); a line record is never closed.
    pub record_closed: bool,
    /// Reservation fee repaid, in USDaf atoms. Appended last so decoders of
    /// the earlier fields keep working.
    pub fee_paid: u64,
}

/// `set_config_authority` proposed a new config authority, or (with
/// `proposed` = default) cancelled the pending proposal.
#[event]
pub struct ConfigAuthorityProposed {
    pub proposed: Pubkey,
    pub proposer: Pubkey,
}

/// The proposed key signed `accept_config_authority` and became the root's
/// config authority.
#[event]
pub struct ConfigAuthorityRotated {
    pub old: Pubkey,
    pub new: Pubkey,
}

/// A leader published a strategy: it is live and takes subscriptions in the
/// modes it allows.
#[event]
pub struct StrategyPublished {
    pub strategy: Pubkey,
    pub leader: Pubkey,
    pub account_index: u16,
    pub leader_trader_account: Pubkey,
    pub copy_allowed: bool,
    pub fade_allowed: bool,
    pub eligibility_version: u32,
    /// The publish slot and time: the start of the strategy's record. The
    /// leader's opening equity is read off chain as of this slot.
    pub slot: u64,
    pub unix_timestamp: i64,
}

/// The leader paused, resumed or wound down a strategy.
#[event]
pub struct StrategyStateChanged {
    pub strategy: Pubkey,
    pub leader: Pubkey,
    pub old: crate::state::copy::StrategyState,
    pub new: crate::state::copy::StrategyState,
    pub slot: u64,
}

/// The config authority held (`new` = true) or released a strategy. `old`
/// equal to `new` records a call that changed nothing.
#[event]
pub struct StrategyAuthorityPauseSet {
    pub strategy: Pubkey,
    pub leader: Pubkey,
    pub old: bool,
    pub new: bool,
    pub authority: Pubkey,
    pub slot: u64,
}

/// What a collateral lot sells for, as vega-liquidity records the lot.
/// Append-only; the tags follow vega-liquidity's lot kinds.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum CollateralSaleKind {
    /// A loss the credit line could not cover.
    ForcedUncoveredLoss,
    /// A liquidation.
    ForcedLiquidation,
    /// The trader's own sale.
    Voluntary,
}

/// Why a lot is cancelled before it sold out (`cancel_collateral_sale`).
/// Append-only.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum CollateralSaleCancelReason {
    /// The trader withdrew a voluntary lot.
    CancelledByOwner,
    /// The loss that forced the sale no longer exists.
    TriggerCleared,
    /// The forced lot can no longer fill at the current price (an
    /// uncovered-loss lot), or a liquidation lot's mint cannot sell now (its
    /// auction market disabled or its price unusable).
    Unfillable,
    /// A liquidation lot reached the end of its life.
    Expired,
}

/// A collateral lot opened: `quantity` raw units of `mint` are locked in the
/// trader's collateral list until sold or released.
#[event]
pub struct CollateralSaleOpened {
    pub trader_account: Pubkey,
    pub mint: Pubkey,
    pub kind: CollateralSaleKind,
    /// USDaf atoms a forced lot must raise; 0 for a voluntary lot.
    pub target: u64,
    pub quantity: u64,
    /// The oracle price read at opening (USD per whole token, 6 decimals);
    /// 0 when none is read, as for a voluntary lot.
    pub oracle_price: u64,
    /// The id vega-liquidity gave the lot, which a purchase names.
    pub lot_id: u64,
}

/// A lot was cancelled: its unsold `quantity_unlocked` units are free again.
#[event]
pub struct CollateralSaleCancelled {
    pub trader_account: Pubkey,
    pub mint: Pubkey,
    pub lot_id: u64,
    pub reason: CollateralSaleCancelReason,
    pub quantity_unlocked: u64,
    /// The liquidation key cancelled a voluntary lot (reason
    /// `CancelledByOwner`) because the trader's loss needs a forced sale.
    pub by_liquidation_key: bool,
}

/// A buyer took `quantity` raw units of `mint` from the trader's lot, in
/// one atomic exchange: the lot's price `payment` (USD atoms, what
/// vega-liquidity records) paid with `payment_shares` sUSDaf share atoms,
/// `ceil(payment / rate)`. The shares paid, in order, the trader's pending
/// loss (`loss_paid` USD, `loss_paid_shares` share atoms), then (voluntary
/// lots) the credit line's reservation fee, interest and principal (share
/// atoms, one per USD atom of debt until the debt pool converts); the rest
/// stayed as the trader's shares (`surplus_shares`, worth `surplus` USD
/// atoms rounded down). In share atoms, `payment_shares == loss_paid_shares
/// + fee_paid + interest_paid + principal_paid + surplus_shares`, plus, for
/// a liquidation or uncovered-loss lot, the sale fees, the loan part locked
/// and the repayments to the insurance fund and the debt pool
/// (`LiquidationInsuranceRepaid`, `LiquidationLenderLossRepaid`).
/// `sale_liquidation_fee` and `auction_fee` are USD atoms. `rate` is USDaf
/// per share × 10^9 and `rate_state` the reading's state (0 Valid, 1 Alarm).
/// No keeper reward is charged on a collateral sale.
#[event]
pub struct CollateralSold {
    pub trader_account: Pubkey,
    pub mint: Pubkey,
    pub buyer: Pubkey,
    pub quantity: u64,
    pub payment: u64,
    /// The discount in force, bps of the oracle price.
    pub discount_bps: u16,
    pub loss_paid: u64,
    pub fee_paid: u64,
    pub interest_paid: u64,
    pub principal_paid: u64,
    pub surplus: u64,
    pub lot_kind: CollateralSaleKind,
    /// A liquidation lot's sale liquidation fee, to the insurance fund.
    pub sale_liquidation_fee: u64,
    /// A liquidation lot's auction fee, into the debt pool.
    pub auction_fee: u64,
    pub payment_shares: u64,
    pub loss_paid_shares: u64,
    pub surplus_shares: u64,
    /// Share atoms of `sale_liquidation_fee` (the auction fee is paid one
    /// share atom per USD atom).
    pub sale_liquidation_fee_shares: u64,
    pub rate: u64,
    pub rate_state: u8,
}

// ── Liquidation policy, insurance and health snapshot ──

/// The liquidation policy changed; `revision` is the new revision. `kind` is
/// the update's variant index (`LiquidationPolicyUpdate`).
#[event]
pub struct LiquidationPolicyChanged {
    pub policy: Pubkey,
    pub pool: Pubkey,
    pub revision: u64,
    pub kind: u8,
    pub market: Pubkey,
    pub enabled: bool,
    pub pause_bits: u8,
    pub signer: Pubkey,
}

/// The insurance fund's settings changed.
#[event]
pub struct InsuranceConfigured {
    pub fund: Pubkey,
    pub enabled: bool,
    pub max_event_share_bps: u16,
    pub min_enable_balance: u64,
    pub revision: u64,
}

/// `amount` USDaf atoms entered the insurance vault (measured).
#[event]
pub struct InsuranceFunded {
    pub fund: Pubkey,
    pub contributor: Pubkey,
    pub amount: u64,
    pub balance: u64,
}

/// The config authority withdrew `amount` of surplus to the fee wallet.
#[event]
pub struct InsuranceSurplusWithdrawn {
    pub fund: Pubkey,
    pub destination: Pubkey,
    pub amount: u64,
    pub balance: u64,
}

/// A health snapshot part was written. `hold_until_ts` is non-zero when
/// this part 1 set the pre-liquidation hold.
#[event]
pub struct HealthSnapshotWritten {
    pub trader_account: Pubkey,
    pub snapshot_seq: u64,
    pub part: u8,
    pub writer: Pubkey,
    pub equity: i128,
    pub im: u128,
    pub mm: u128,
    pub hold_until_ts: i64,
}

/// A health snapshot was closed and its rent returned to its payer.
#[event]
pub struct HealthSnapshotClosed {
    pub trader_account: Pubkey,
    pub snapshot_seq: u64,
    pub closed_by: Pubkey,
}

/// A liquidation event opened (`begin_liquidation`).
#[event]
pub struct LiquidationBegun {
    pub trader_account: Pubkey,
    pub pool: Pubkey,
    pub event_seq: u64,
    /// `LiquidationStage` tag: Reduce, or Sale for a flat account.
    pub stage: u8,
    pub snapshot_seq: u64,
    /// Equity (credits, debit and interest since part 2 applied), MM, IM and
    /// the target, exact units.
    pub equity: i128,
    pub mm: u128,
    pub im: u128,
    pub target: u128,
    /// USDaf atoms.
    pub pending_loss: u64,
    pub budget: u64,
    /// Markets whose demand the event registered.
    pub markets: u8,
}

/// A liquidation round a hold interrupted is not counted as failed. Either
/// `next_liquidation_round` ended an open round early because a hold was on
/// inside it (`voided_ts` is then before `scheduled_end_ts`), or the next
/// open read from state that a hold overlapped the round (`voided_ts` is the
/// open's time). `filled_q` is what each side had filled (those fills
/// stand). A side in `voided` (quota of at least one lot, nothing filled)
/// gets quota zero, so its close changes no failure streak; a side with any
/// fill closes normally (its streak resets).
#[event]
pub struct LiquidationRoundVoided {
    pub pool: Pubkey,
    pub perp_market: Pubkey,
    pub round_seq: u64,
    pub round_started_ts: i64,
    pub scheduled_end_ts: i64,
    pub voided_ts: i64,
    pub filled_q: [u64; 2],
    /// Per side (bids, asks): whether the side's quota was voided.
    pub voided: [bool; 2],
    /// The hold (`math::liquidation::VOID_*`): 0 unusable prices, 1 the
    /// global pause, 2 the reduce-stage pause, 3 the market halted or in a
    /// status change's reopen delay, 4 the weekly window or its reopen delay.
    pub reason: u8,
}

/// A market's liquidation round opened (`next_liquidation_round`).
#[event]
pub struct LiquidationRoundOpened {
    pub pool: Pubkey,
    pub perp_market: Pubkey,
    /// Unchanged when neither side had a quota of at least one lot.
    pub round_seq: u64,
    pub round_started_ts: i64,
    pub round_ends_ts: i64,
    /// Per side (bids, asks): the keeper's declared depth, the quota, the
    /// demand at the open and the failure streak after closing the last round.
    pub declared_depth_q: [u64; 2],
    pub quota_q: [u64; 2],
    pub open_remaining_q: [u64; 2],
    pub fail_streak: [u32; 2],
    /// Events given a freed demand record.
    pub records_given: u8,
}

/// A round side's fair shares were allocated (`allocate_fair_shares`).
#[event]
pub struct FairSharesAllocated {
    pub pool: Pubkey,
    pub perp_market: Pubkey,
    pub side: u8,
    pub round_seq: u64,
    pub quota_q: u64,
    /// Records allocated, and the whole lots given one each after the
    /// pro-rata parts.
    pub events: u16,
    pub leftover_lots: u64,
}

/// The trader's own reducing fill lowered a liquidation event's demand.
#[event]
pub struct LiquidationDemandLowered {
    pub trader_account: Pubkey,
    pub event_seq: u64,
    pub perp_market: Pubkey,
    pub remaining: u64,
    /// The demand left this market (the position is closed).
    pub removed: bool,
}

/// A liquidation event ended (`finish_liquidation`).
#[event]
pub struct LiquidationClosed {
    pub trader_account: Pubkey,
    pub pool: Pubkey,
    pub event_seq: u64,
    /// 0 cured, 1 flat (settled or secured), 2 closed by the stage machine.
    pub reason: u8,
    /// `LiquidationStage` tag at the finish.
    pub stage: u8,
    /// Unspent insurance budget released, sUSDaf share atoms.
    pub budget_returned: u64,
    /// Liquidation fee collected (this event's accrued per-fill fee and any
    /// earlier junior fee), and what is left as the junior claim
    /// (`FundingCash.liquidation_fee_owed` after the finish).
    pub fees_collected: u64,
    pub fees_junior: u64,
    pub losses_realized: u64,
    pub residual: u64,
    /// Open event lots cancelled by this finish.
    pub lots_cancelled: u8,
    /// `budget_returned` is sUSDaf share atoms; `fees_collected` and
    /// `fees_junior` are USD atoms. The share atoms the fee moved to the
    /// insurance fund, and the rate and its state.
    pub fees_collected_shares: u64,
    pub rate: u64,
    pub rate_state: u8,
}

/// A loss inside a liquidation event was covered (`cover_liquidation_loss`).
#[event]
pub struct LiquidationLossCovered {
    pub trader_account: Pubkey,
    pub event_seq: u64,
    /// USDaf atoms: the trader's own queued gain applied, drawn from the
    /// reservation, and drawn by the reassessment.
    pub own_gain_applied: u64,
    pub drawn: u64,
    pub reassessed: u64,
    /// `LiquidationEvent::cover_outcome` code.
    pub outcome: u8,
    /// Equity after the cover and the target, exact units.
    pub equity: i128,
    pub target: u128,
    /// Markets whose demand left their rounds (the target was reached).
    pub demand_left_markets: u8,
}

/// A book maker's order closed part of a liquidated position
/// (`liquidation_fill`).
#[event]
pub struct LiquidationFilled {
    pub trader_account: Pubkey,
    pub event_seq: u64,
    pub perp_market: Pubkey,
    pub maker: Pubkey,
    /// Base atoms closed, and the fill price.
    pub quantity: u64,
    pub price: u64,
    /// The victim's cross cash change in this fill, exact units (a loss is
    /// negative; a gain waits in the settlement queue and is not in it).
    pub cash_delta: i128,
    /// The per-fill liquidation fee, USDaf atoms: nominal, accrued (capped
    /// at the equity after the fill) and waived.
    pub fee_nominal: u64,
    pub fee_accrued: u64,
    pub fee_waived: u64,
    /// Insurance budget reserved by a fill past the bankruptcy price, atoms.
    pub reserved_past_bankruptcy: u64,
    /// The event's remaining size in the market after the fill.
    pub remaining: u64,
    /// The snapshot equity after the fill (fee counted) and the target,
    /// exact units.
    pub equity: i128,
    pub target: u128,
    /// The event's demand left this market's round (closed or at target).
    pub demand_left: bool,
    /// The keeper's liquidation order this fill consumed and its filled
    /// size after the fill, and the settler that submitted it.
    pub order_id: u64,
    pub order_filled_after: u64,
    pub settler: Pubkey,
}

/// Leftover cash repaid the trader's loan inside a liquidation event
/// (`repay_liquidation_loan`).
#[event]
pub struct LiquidationLoanRepaid {
    pub trader_account: Pubkey,
    pub event_seq: u64,
    /// USDaf atoms paid, and vega-liquidity's split of them.
    pub paid: u64,
    pub fee_paid: u64,
    pub interest_paid: u64,
    pub principal_paid: u64,
    /// What the line owes afterwards and its reservation R, USDaf atoms.
    pub debt_after: u64,
    pub reserved_after: u64,
    /// The repayable cash and the cash kept back, USDaf atoms.
    pub repayable: u64,
    pub kept: u64,
    /// The event snapshot's equity afterwards, exact units.
    pub equity_after: i128,
    /// The trader's debt marker was cleared (nothing owed, nothing reserved).
    pub marker_cleared: bool,
}

/// A liquidation lot's purchase could not repay the loan part or pay the
/// auction fee while vega-liquidity's liquidation repayment path was closed:
/// both stay in the trader's cash, locked on the lot's mint until
/// `apply_locked_proceeds`. USDaf atoms.
#[event]
pub struct SaleProceedsLocked {
    pub trader_account: Pubkey,
    pub mint: Pubkey,
    pub loan: u64,
    pub auction_fee: u64,
}

/// Locked sale proceeds applied (`apply_locked_proceeds`): the loan part
/// repaid, the auction fee paid into the debt pool, and what the line no
/// longer owed released to the trader's free cash. USDaf atoms.
#[event]
pub struct LockedProceedsApplied {
    pub trader_account: Pubkey,
    pub mint: Pubkey,
    pub loan_repaid: u64,
    pub auction_fee_paid: u64,
    pub released: u64,
    pub lot_closed: bool,
}

/// Why a held mint was recorded as one the event can no longer sell.
/// Append-only.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnsellableReason {
    /// No auction market at the mint's canonical address.
    NoAuctionMarket,
    /// The mint's auction market is disabled.
    MarketDisabled,
    /// The mint's price feed was last published longer ago than a lot of it
    /// lives.
    FeedSilent,
    /// A lot of it reached the end of its life without a sale.
    ExpiredUnsold,
}

/// The event will no longer sell `mint`: its Sale exits treat the mint's
/// units as gone.
#[event]
pub struct CollateralMarkedUnsellable {
    pub trader_account: Pubkey,
    pub event_seq: u64,
    pub mint: Pubkey,
    pub reason: UnsellableReason,
}

/// Every unit the trader held of an unsellable mint moved to the mint's
/// recovery vault (`recover_unsellable_collateral`). Raw units.
#[event]
pub struct UnsellableCollateralRecovered {
    pub trader_account: Pubkey,
    pub event_seq: u64,
    pub mint: Pubkey,
    pub units: u64,
    /// What the recovery vault holds after the move.
    pub recovery_total: u64,
}

/// What a liquidated trader's line still owed after all of its collateral
/// was sold, written off as the lenders' loss
/// (`record_liquidation_lender_loss`). USDaf atoms.
#[event]
pub struct LiquidationLenderLossRecorded {
    pub trader_account: Pubkey,
    pub event_seq: u64,
    /// Principal, interest and reservation fee written off.
    pub written_off: u64,
    /// The line's reservation released with it.
    pub reservation_released: u64,
}

/// A flat account's credit-line reservation released when its liquidation
/// event finished (`finish_liquidation`).
#[event]
pub struct LiquidationReservationReleased {
    pub trader_account: Pubkey,
    pub event_seq: u64,
    /// USDaf atoms released.
    pub released: u64,
    /// What the line still owes, USDaf atoms.
    pub debt_after: u64,
    pub marker_cleared: bool,
}

/// A liquidation event changed stage (`advance_liquidation_stage`).
#[event]
pub struct LiquidationStageAdvanced {
    pub trader_account: Pubkey,
    pub event_seq: u64,
    /// `LiquidationStage` tags; equal for a resumed reduction.
    pub from: u8,
    pub to: u8,
    /// Equity with the pending loss counted, and the target, exact units.
    pub equity: i128,
    pub target: u128,
    pub pending_loss: u64,
    pub cover_outcome: u8,
    /// Markets whose demand left (or, resuming, re-entered) their rounds.
    pub demand_markets: u8,
}

/// A liquidation event took over the trader's running uncovered-loss or
/// voluntary lot (`take_over_collateral_lot`): it is now a liquidation lot
/// of the event. `target` is the event's sale target from now on (USDaf
/// atoms, on top of what the lot had raised), `quantity` the units locked
/// in the lot in total, `quantity_added` the free units of the mint locked
/// into it.
#[event]
pub struct CollateralSaleTakenOver {
    pub trader_account: Pubkey,
    pub event_seq: u64,
    pub mint: Pubkey,
    pub lot_id: u64,
    pub from_kind: CollateralSaleKind,
    pub target: u64,
    pub quantity: u64,
    pub quantity_added: u64,
}

/// The insurance fund paid a liquidation event's trading loss
/// (`apply_liquidation_insurance`), after the trader's own queued gain was
/// applied. USDaf atoms.
#[event]
pub struct LiquidationInsurancePaid {
    pub trader_account: Pubkey,
    pub event_seq: u64,
    pub paid: u64,
    pub own_gain_applied: u64,
    pub pending_loss_after: u64,
    /// The event's unspent budget after the payment.
    pub budget_left: u64,
    /// The fund's tracked balance after the payment.
    pub fund_balance: u64,
    /// Of `paid_usd`, what raises the event's held claim (`insurance_owed`,
    /// USD atoms): all of it after a release, 0 before.
    pub released_insured: u64,
    /// The USD loss the payment cleared, USD atoms rounded up (`paid` is
    /// the sUSDaf share atoms the fund moved; `budget_left` and
    /// `fund_balance` are share atoms too).
    pub paid_usd: u64,
    /// The rate the payment converted at (USDaf per share × 10^9) and its
    /// state (`RATE_VALID` or `RATE_ALARM`).
    pub rate: u64,
    pub rate_state: u8,
}

/// Position ADL (`position_adl`): `quantity` of the liquidated trader's
/// position in `perp_market` closed against `counterparty`'s opposing
/// position at the mark, with no fee. `score` is the counterparty's ADL
/// score (`U / equity`, fixed point) that the order check used;
/// `cash_delta` the trader's realized cash change (cash units).
#[event]
pub struct LiquidationPositionAdl {
    pub trader_account: Pubkey,
    pub event_seq: u64,
    pub perp_market: Pubkey,
    pub counterparty: Pubkey,
    pub quantity: u64,
    pub mark: u64,
    pub score: u128,
    pub cash_delta: i128,
    /// The event's remaining size in the market after it.
    pub remaining: u64,
    /// Whether the event's demand in the market left the round.
    pub demand_left: bool,
}

/// Loss ADL (`loss_adl`): `amount` USDaf atoms of the liquidated trader's
/// pending loss covered by lowering `winner`'s unrealized profit in
/// `perp_market` (its entry moved toward the mark; no cash moved).
/// `own_gain_applied` is the trader's own queued gain applied first.
#[event]
pub struct LiquidationLossAdl {
    pub trader_account: Pubkey,
    pub event_seq: u64,
    pub winner: Pubkey,
    pub perp_market: Pubkey,
    pub amount: u64,
    pub score: u128,
    pub own_gain_applied: u64,
    pub pending_loss_after: u64,
    /// The winner's loss ADL taken in the market after it.
    pub winner_adl_taken: u64,
    /// Of `amount`, what raises the event's held claim (`adl_owed`): all of
    /// it after a release, 0 before.
    pub released_adl: u64,
    /// The rate the step read cash at and its state (`amount` and the
    /// losses are USD atoms; no shares move).
    pub rate: u64,
    pub rate_state: u8,
}

/// The config authority's escape for a stalled liquidation event
/// (`escalate_liquidation`). `action` is the `EscalateAction` tag (0
/// `CloseStranded`, 1 `ReleaseMarket`); `market` is the released market
/// (the default key for `CloseStranded`). On `CloseStranded` the event is
/// closed: `carried_budget` is the unspent budget the next event of the
/// account is capped at, `residual` the event's recorded residual,
/// `pending_loss` the trader's pending loss left as it was (USDaf atoms).
#[event]
pub struct LiquidationEscalated {
    pub trader_account: Pubkey,
    pub pool: Pubkey,
    pub event_seq: u64,
    pub action: u8,
    pub market: Pubkey,
    /// `LiquidationStage` tag when the escape ran.
    pub stage: u8,
    pub residual: u64,
    pub carried_budget: u64,
    pub pending_loss: u64,
    /// Seconds since the event's last progress.
    pub stalled_secs: i64,
    /// Open event lots cancelled (`CloseStranded`).
    pub lots_cancelled: u8,
    /// USDaf atoms of the event's uncollected per-fill fee carried into the
    /// account's `liquidation_fee_owed` (`CloseStranded`; 0 for
    /// `ReleaseMarket`).
    pub fee_owed_carried: u64,
}

/// Part of the junior liquidation fee owed was paid into the insurance
/// fund, by a deposit's waterfall (`source` 0) or by
/// `collect_liquidation_fee_owed` (`source` 1). USDaf atoms.
#[event]
pub struct LiquidationFeeOwedPaid {
    pub trader_account: Pubkey,
    pub pool: Pubkey,
    pub source: u8,
    /// USD atoms of the fee owed paid (`owed_after` is USD too).
    pub paid: u64,
    pub owed_after: u64,
    /// The sUSDaf share atoms that paid it, and the rate and its state.
    pub paid_shares: u64,
    pub rate: u64,
    pub rate_state: u8,
}

/// A restored sale paid back part of the loan the debt pool wrote off for
/// the event (vega-liquidity `recover_lender_loss`). USDaf atoms.
#[event]
pub struct LiquidationLenderLossRepaid {
    pub trader_account: Pubkey,
    pub event_seq: u64,
    pub amount: u64,
    /// What the event's write-off still leaves unpaid.
    pub lender_loss_left: u64,
}

/// A sale of restored collateral paid the insurance fund back for what it
/// paid on the event (`insurance`) and what loss ADL covered (`adl_cover`),
/// into the insurance vault, booked as a repayment. The USD dues paid are
/// USD atoms; the share atoms that moved are `insurance_shares` and
/// `adl_cover_shares` (`ceil(usd / rate)` each, `rate` USDaf per share ×
/// 10^9).
#[event]
pub struct LiquidationInsuranceRepaid {
    pub trader_account: Pubkey,
    pub event_seq: u64,
    pub insurance: u64,
    pub adl_cover: u64,
    /// What the event still owes the fund for its payments and for the cover.
    pub insurance_left: u64,
    pub adl_left: u64,
    pub insurance_shares: u64,
    pub adl_cover_shares: u64,
    pub rate: u64,
}

/// Collateral recovered for an event went back to the trader's collateral
/// because its mint sells again (`restore_recovered_collateral`); the
/// event is back at Sale. `value` is what it had added to the event's
/// `recovered_value` (USDaf atoms).
#[event]
pub struct RecoveredCollateralRestored {
    pub trader_account: Pubkey,
    pub event_seq: u64,
    pub mint: Pubkey,
    pub units: u64,
    pub value: u64,
    /// The event's `recovered_value` after the restore.
    pub recovered_value_after: u64,
    /// The recovery ledger's total after the restore.
    pub recovery_total: u64,
    /// The `LiquidationStage` tag the event was at.
    pub from_stage: u8,
    /// The `LiquidationStage` tag it is at now: Sale while the trader still
    /// owes anything, else unchanged.
    pub to_stage: u8,
}

/// Recovered collateral that stayed unsellable through the hold stopped
/// backing the event's loss (`release_recovered_backing`): `released` of
/// the pending loss (USDaf atoms) moved to the insurance stage (0 when no
/// loss was backed), every record holding units names the insurance fund
/// as first claimant, and the event's held claim was created. No token
/// moved.
#[event]
pub struct RecoveredBackingReleased {
    pub trader_account: Pubkey,
    pub event_seq: u64,
    pub released: u64,
    /// The whole recovered value the event dropped (at least `released`;
    /// the rest had backed the loan).
    pub recovered_value_dropped: u64,
    pub records: u8,
    /// The `LiquidationStage` tag the event was at (it moves to Insurance
    /// only with a backed loss).
    pub from_stage: u8,
    /// Seconds since the event's last progress.
    pub held_secs: i64,
    /// `RECOVERY_RELEASED_BACKED` (1) or `RECOVERY_RELEASED_UNBACKED` (2).
    pub kind: u8,
    /// The event's `HeldClaim`, created by the release.
    pub held_claim: Pubkey,
    /// What it records as owed at the release: every insurance payment of
    /// the event, the loan written off and not recovered, every loss-ADL
    /// cover (USDaf atoms).
    pub insurance_owed: u64,
    pub lender_owed: u64,
    pub adl_owed: u64,
}

/// The liquidation key opened a held sale of one record's units
/// (`open_held_sale`): the curve, copied from the auction market and the
/// registry entry, runs from `opened_ts`. `owed` is what the event's held
/// claim still needs (USDaf atoms, the lenders' part at the trader's live
/// line record). No token moved.
#[event]
pub struct HeldSaleOpened {
    pub trader_account: Pubkey,
    pub pool: Pubkey,
    pub event_seq: u64,
    pub mint: Pubkey,
    pub opened_ts: i64,
    pub max_discount_bps: u16,
    pub ramp_secs: u32,
    pub haircut_bps: u16,
    pub units: u64,
    pub owed: u64,
}

/// A buyer bought `quantity` held units at the price `payment` (USD atoms)
/// with `payment_shares` sUSDaf share atoms, `ceil(payment / rate)`
/// (`buy_held_collateral`), split down the held claim in its order:
/// `insurance` and `adl_cover` into the insurance fund, `lenders` into the
/// debt pool (`recover_lender_loss`), the rest (`trader_shares`, the last
/// unit's overshoot) to the trader's shares. `insurance`, `lenders` and
/// `adl_cover` are the USD dues paid; `*_shares` the share atoms that moved
/// (the lenders' one per USD atom until the debt pool converts). The
/// `*_owed` fields are the claim after the sale (USD atoms). `trader` is the
/// USD value of `trader_shares` rounded down.
#[event]
pub struct HeldCollateralSold {
    pub trader_account: Pubkey,
    pub pool: Pubkey,
    pub event_seq: u64,
    pub mint: Pubkey,
    pub buyer: Pubkey,
    pub quantity: u64,
    pub payment: u64,
    pub unit_price: u64,
    pub discount_bps: u16,
    pub insurance: u64,
    pub lenders: u64,
    pub adl_cover: u64,
    pub trader: u64,
    pub units_left: u64,
    pub insurance_owed: u64,
    pub lender_owed: u64,
    pub adl_owed: u64,
    pub payment_shares: u64,
    pub insurance_shares: u64,
    pub lenders_shares: u64,
    pub adl_cover_shares: u64,
    pub trader_shares: u64,
    pub rate: u64,
    pub rate_state: u8,
}

/// Why no buyer could buy a held sale's units when the liquidation key
/// cancelled it. Append-only.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeldSaleBlock {
    /// No auction market at the mint's canonical address.
    NoAuctionMarket,
    /// The mint's auction market is disabled.
    MarketDisabled,
    /// The mint's price feed is silent for the policy's threshold.
    FeedSilent,
    /// The mint's price is not usable now (stale or too uncertain).
    PriceUnavailable,
    /// The policy's sale-stage pause is set.
    StagePaused,
    /// The trader is locked in a liquidation event.
    TraderLocked,
    /// The trader is held before a liquidation event.
    TraderHeld,
}

impl From<UnsellableReason> for HeldSaleBlock {
    fn from(r: UnsellableReason) -> Self {
        match r {
            UnsellableReason::NoAuctionMarket => Self::NoAuctionMarket,
            UnsellableReason::MarketDisabled => Self::MarketDisabled,
            // `unsellable_reason` never returns an unsold-lot streak; were it
            // to, the feed is the nearest block.
            UnsellableReason::FeedSilent | UnsellableReason::ExpiredUnsold => Self::FeedSilent,
        }
    }
}

/// The liquidation key cancelled a held sale while no buyer could buy it
/// (`cancel_held_sale`); a later open restarts the curve.
#[event]
pub struct HeldSaleCancelled {
    pub trader_account: Pubkey,
    pub pool: Pubkey,
    pub event_seq: u64,
    pub mint: Pubkey,
    pub reason: HeldSaleBlock,
}

/// Nothing was owed out of the held units any more, so the record's
/// `units` went back to the trader's collateral (`return_held_collateral`).
#[event]
pub struct HeldCollateralReturned {
    pub trader_account: Pubkey,
    pub pool: Pubkey,
    pub event_seq: u64,
    pub mint: Pubkey,
    pub units: u64,
    /// Records of the claim still holding units.
    pub records_left: u8,
}

/// The event's held claim and its emptied records were closed
/// (`close_held_claim`), rent back to who paid it. The `*_unpaid` amounts
/// are what the units could not pay (sold out short): the insurance fund
/// and the lenders keep that shortfall. `records` is how many records were
/// closed with it.
#[event]
pub struct HeldClaimClosed {
    pub trader_account: Pubkey,
    pub pool: Pubkey,
    pub event_seq: u64,
    pub records: u8,
    pub insurance_unpaid: u64,
    pub lender_unpaid: u64,
    pub adl_unpaid: u64,
    pub insurance_repaid: u64,
    pub lenders_repaid: u64,
    pub adl_repaid: u64,
    pub trader_paid: u64,
}

/// Why `resize_credit_line` moved a trader's line. Declared ahead of the
/// instruction that emits it; append-only (the Borsh tag is the index).
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum CreditLineResizeReason {
    /// The keeper's periodic resize (the ADL key).
    Hourly,
    /// The resize tried before a margin liquidation begins.
    PreLiquidation,
    /// The trader account's owner shrank its own line (decrease only).
    OwnerShrink,
}

/// A fill drew margin on the trader's line for a risk-increasing side: the
/// exact shortfall of its fee and initial margin. `drawn` and `fee_part` in
/// USDaf atoms; `im_after` and `equity_after` in exact units (cash units ×
/// 10^6, carry included); the `*_cash_units` fields in cash units
/// (USD / 10^12).
///
/// Reserved: no instruction emits this event; it stays in the IDL so the
/// event table does not change.
#[event]
pub struct TradeMarginDrawn {
    pub trader_account: Pubkey,
    pub market: Pubkey,
    pub drawn: u64,
    pub fee_part: u64,
    pub im_after: i128,
    pub equity_after: i128,
    /// Everything the line owes after the draw.
    pub debt_after_cash_units: u128,
    /// The borrow limit H the draw was bounded by.
    pub borrow_limit_cash_units: u128,
}

/// `resize_credit_line` drew (`drawn`) or repaid (`repaid`) on a trader's
/// line, USDaf atoms. The `*_cash_units` fields in cash units;
/// `equity_after` and `health_target` in exact units.
///
/// Reserved: no instruction emits this event; it stays in the IDL so the
/// event table does not change.
#[event]
pub struct CreditLineResized {
    pub trader_account: Pubkey,
    pub reason: CreditLineResizeReason,
    pub debt_before_cash_units: u128,
    pub debt_after_cash_units: u128,
    pub drawn: u64,
    pub repaid: u64,
    /// The borrow limit H.
    pub borrow_limit_cash_units: u128,
    /// The liquidation value L.
    pub liquidation_value_cash_units: u128,
    /// What the line owes above H.
    pub deficit_cash_units: u128,
    pub equity_after: i128,
    /// The resize's health target (between maintenance and initial margin).
    pub health_target: i128,
    pub ts: i64,
}

/// A vault-rate collateral entry's rate was read and its anchor kept or
/// moved. Rates are USDaf per share × 10^9.
///
/// Reserved: no instruction emits this event; it stays in the IDL so the
/// event table does not change.
#[event]
pub struct CollateralRateRefreshed {
    pub mint: Pubkey,
    pub rate_read: u64,
    pub anchor_before: u64,
    pub anchor_after: u64,
    pub ts: i64,
}

/// The config authority set a collateral entry's liquidation threshold
/// (bps; 0 = unset).
///
/// Reserved: no instruction emits this event; it stays in the IDL so the
/// event table does not change.
#[event]
pub struct CollateralLiquidationThresholdSet {
    pub mint: Pubkey,
    pub bps_before: u16,
    pub bps: u16,
}

/// `initialize_settlement_rate` bound the sUSDaf rate to the staking
/// program's accounts and anchored it at the first reading. Rates are USDaf
/// per sUSDaf × 10^9; `balance` is the staking vault's USDaf and `supply`
/// the sUSDaf supply, both in 6-decimal atoms.
#[event]
pub struct SettlementRateInitialized {
    pub settlement_rate: Pubkey,
    pub staking_program: Pubkey,
    pub staking_state: Pubkey,
    pub usdaf_mint: Pubkey,
    pub staking_vault: Pubkey,
    pub susdaf_mint: Pubkey,
    pub offset: u64,
    pub balance: u64,
    pub supply: u64,
    pub anchor: u64,
    pub max_growth_bps_per_year: u16,
    pub max_step_bps: u16,
    pub min_refresh_secs: u32,
    pub max_drop_bps: u16,
    pub authority: Pubkey,
    pub ts: i64,
}

/// `refresh_settlement_rate` read the rate and kept or raised the anchor
/// (never lowered). `anchor_ts` is when the anchor last moved; `alarm` is
/// set when the reading is below `floor`.
#[event]
pub struct SettlementRateRefreshed {
    pub settlement_rate: Pubkey,
    pub balance: u64,
    pub supply: u64,
    pub read: u64,
    pub floor: u64,
    pub anchor_before: u64,
    pub anchor_after: u64,
    pub anchor_ts: i64,
    pub alarm: bool,
    pub ts: i64,
}

/// `record_settlement_rate_state` (or a refresh) recorded a change in the
/// reading's class (`state`: 0 Valid, 1 Alarm, 2 Broken) and the rate
/// account's block marks after it: a Broken stretch blocks every collateral
/// purchase, a not-Valid one voluntary-lot purchases; a sale's discount
/// curve restarts at the recorded end of a block that touched its life.
#[event]
pub struct SettlementRateStateRecorded {
    pub settlement_rate: Pubkey,
    pub state: u8,
    pub broken_since_ts: i64,
    pub broken_ended_ts: i64,
    pub not_valid_since_ts: i64,
    pub not_valid_ended_ts: i64,
    pub ts: i64,
}

/// A refresh found the reading below the guard's drop floor: trading paths
/// refuse until the reading recovers or the anchor is lowered.
#[event]
pub struct SettlementRateAlarm {
    pub settlement_rate: Pubkey,
    pub read: u64,
    pub anchor: u64,
    pub floor: u64,
    pub ts: i64,
}

/// `set_settlement_rate_guard` changed the guard settings or lowered the
/// anchor (never below the reading). `read` is 0 when the reading was
/// Broken (`alarm` then unchanged, and the anchor could not change).
#[event]
pub struct SettlementRateGuardSet {
    pub settlement_rate: Pubkey,
    pub by: Pubkey,
    pub anchor_before: u64,
    pub anchor_after: u64,
    pub old_max_growth_bps_per_year: u16,
    pub new_max_growth_bps_per_year: u16,
    pub old_max_step_bps: u16,
    pub new_max_step_bps: u16,
    pub old_min_refresh_secs: u32,
    pub new_min_refresh_secs: u32,
    pub old_max_drop_bps: u16,
    pub new_max_drop_bps: u16,
    pub read: u64,
    pub alarm: bool,
    pub ts: i64,
}

/// `deposit_funding_quote` credited sUSDaf shares one for one and, when
/// the rate could be read, normalised the trader's cash at it.
/// - `shares`: share units credited (`amount × BASE_SCALE`);
/// - `usd_value`: their value at `rate`, rounded down (0 when Broken);
/// - `shares_debited` / `loss_cleared`: what the normalise took for an
///   uncovered USD loss and the USD loss it cleared (cash units);
/// - `rate`: the instruction's rate (× 10^9; 0 when Broken), `rate_state`
///   0 Valid, 1 Alarm (run at the read), 2 Broken (no normalise, no repay).
#[event]
pub struct QuoteDeposited {
    pub pool: Pubkey,
    pub trader_account: Pubkey,
    pub amount: u64,
    pub shares: u128,
    pub usd_value: u128,
    pub shares_debited: u128,
    pub loss_cleared: u128,
    pub rate: u64,
    pub rate_state: u8,
}

/// `withdraw_funding_quote` debited `shares` (share units, `amount ×
/// BASE_SCALE`) and sent `amount` sUSDaf atoms. `usd_value` is their value
/// at `rate`, rounded down; `usd_value` and `rate` are 0 when the flat,
/// debt-free account withdrew without a usable reading (`rate_state` 1
/// Alarm or 2 Broken).
/// `shares_debited` / `loss_cleared`: a USD loss beside shares (left by a
/// deposit while Broken) absorbed at the rate before the debit.
#[event]
pub struct QuoteWithdrawn {
    pub pool: Pubkey,
    pub trader_account: Pubkey,
    pub amount: u64,
    pub shares: u128,
    pub usd_value: u128,
    pub shares_debited: u128,
    pub loss_cleared: u128,
    pub rate: u64,
    pub rate_state: u8,
}

/// A funding deposit or withdrawal ran under a compliance approval: the
/// attester's Ed25519-signed approval for exactly this `action` (0 USDaf
/// deposit, 1 USDaf withdrawal, 2 collateral deposit, 3 collateral
/// withdrawal), `owner`, `mint`, `amount` and `token_account` (the source of
/// a deposit, the destination of a withdrawal). `action_id` is the compliance
/// service's identifier, carried unchecked so the action links to its
/// screening; an approval may be used again until `expires_at`, and each use
/// emits this event. Emitted once, after the instruction's own work; a
/// refused instruction emits nothing.
#[event]
pub struct KytApprovalUsed {
    pub action: u8,
    pub owner: Pubkey,
    pub trader_account: Pubkey,
    pub mint: Pubkey,
    pub amount: u64,
    pub token_account: Pubkey,
    pub action_id: [u8; 32],
    pub expires_at: i64,
    pub attester: Pubkey,
    pub slot: u64,
}
