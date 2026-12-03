//! `settle_copy_chunk`: one chunk of a sealed copy slice, settled by the
//! settler key with no follower signature. A slice's followers are settled in
//! as many chunks as fit in a transaction; each chunk is checked whole
//! against the slice's plan and refused whole when any part of it fails.
//!
//! Order of work, every check before any write:
//! 1. Root, pause, domain and settler; the slice (canonical address at its
//!    sequence, sealed), the leader's strategy and trader account (bound,
//!    not read), the market and oracle (fresh
//!    index), the market's written rules (a halted market refuses the chunk,
//!    `MarketHalted`), the pool the slice was opened in, its book, vault
//!    ledger and settlement ledger; the sUSDaf settlement rate accounts
//!    (`RateSourceInvalid` when refused, `SettlementRateUnavailable` when
//!    absent), read once: every leg converts at the chunk's one rate,
//!    chosen from its legs after step 5 (`chunk_rate`).
//! 2. Shape: follower, leg and maker counts within the program's limits
//!    (`CopyCeilings.max_followers_per_slice` can only lower the follower
//!    limit); each group's size; no maker slot or account twice; no follower
//!    is the leader or a maker of the chunk.
//! 3. Makers: each the slice's reserved order, still able to fill and not
//!    filled elsewhere since (`load_maker`).
//! 4. Followers: each follower's accounts (`follower::load_follower`), not
//!    copied in this slice yet (`FollowerAlreadyCopied`: a chunk resent after
//!    it landed is refused whole), then what the follower is allowed: its
//!    side's price (the slice price on the excess side, the midpoint on the
//!    deficit side), its exit and entry sized and checked at that price with
//!    the leader's strategy read again now, and on the excess side its
//!    pro-rata share of the slice's capacity. The quantities the settler
//!    gives must be within it (`FollowerIneligible`, `AboveFairShare`).
//!    The market's rules skip an entry instead of refusing the chunk: on a
//!    reduce-only market (`MarketReduceOnly`), below the minimum notional
//!    (`BelowMinimum`), or past the follower's per-account cap
//!    (`AccountMarketCap`). Exits are exempt from all three. Copied sizes
//!    are whole lots: an entry is sized down to the lot, and an exit is a
//!    lot multiple unless it closes the follower's whole attributed holding.
//!    The legs' prices are averages, not signed prices, so they are not
//!    held to the tick.
//! 5. Legs (`check_legs`): sides, indices, sums, order and each maker's
//!    remaining reservation (`LegInvalid`). Then the reading the legs need
//!    (`chunk_rate`): a chunk that enters anywhere (an entry, a flip, a
//!    counterparty's entry) needs a Valid reading (`SettlementRateAlarm` in
//!    Alarm, `SettlementRateUnavailable` when Broken); a chunk whose every
//!    leg is an exit only reduces followers and runs in Alarm at the read,
//!    as liquidation does (Broken refuses it); a chunk with no leg converts
//!    nothing and runs at any reading.
//! 6. The slice totals with this chunk: crossing, served capacity and demand
//!    seen within the plan's commitments (`SliceOverCommitted`).
//! 7. Every leg's prices are within the market's fill band of the index
//!    (`InvalidOracle`), and the price residual with every leg's gap stays
//!    at or above zero (`PriceResidual`), from the legs' prices alone.
//! 8. The shared tail is exactly the accounts the parties' legs need
//!    (`SliceAccounts`).
//!
//! Writes: every exit leg, then every entry leg, through the fill kernel and
//! the three settlement phases (`FundingSettlementApplied` per leg); per
//! follower its records and cursor (`CopyFollowerSettled`, or
//! `CopyFollowerSkipped` for a follower given no leg); each maker's
//! consumption; the slice's progress and residual (USD, and the shares it
//! collected at the chunk's rate) and the pool's open residual; last, the
//! exposure offset (`ExposureMismatch`). Event
//! `CopyChunkSettled`. The residual stays with the slice until it is closed;
//! no trader is ever paid from it.
//!
//! Remaining accounts: the slice market's `FundingMarket`; per maker its
//! group (`CHUNK_MAKER_ACCOUNTS`): trader account, agent authorization,
//! agent nonce (`["agent_nonce", wallet, agent]`), cash (writable), portfolio
//! (writable), settlement (writable), collateral list; per follower its
//! group (`CHUNK_FOLLOWER_ACCOUNTS`): the seven of `follower` in order
//! (mandate, trader account, cash, portfolio, settlement, collateral, copy
//! position), then the follower's own strategy address (read-only); then the
//! shared tail (`Tail`). The three rate accounts are fixed accounts (after
//! the fee group) and may not appear among them (`DuplicateSliceAccount`).
use crate::instructions::liquidation::event_lock::{
    lower_demand, refuse_locked_leg, require_locked_leg_reduces, LockedParty, OwnFill,
};
use crate::constants::{
    AGENT_AUTH_SEED, FUNDING_BOOK_SEED, TRADER_SEED, VAULT_AUTHORITY_SEED, VAULT_LEDGER_SEED,
    VEGA_STATE_SEED,
};
use crate::{
    clearing_core::{
        market_union, order_prior, position, trusted_funded_market, ClearingError, TrustedMarket,
    },
    errors::{CopyError, SettlementError, VegaError},
    events::{
        CopyChunkSettled, CopyFollowerSettled, CopyFollowerSkipped, CopySkipReason,
        FundingSettlementApplied,
    },
    instructions::admin::clearing_funding_state::CASH_POOL_SEED,
    instructions::collateral::collateral_value::FillCollateral,
    instructions::copy::follower::boxed,
    instructions::copy::follower::{
        self, follower_leads, follower_skip, load_follower, load_party, Follower, FollowerResult,
        Party, SliceFacts, StrategyGate, FOLLOWER_FIXED_ACCOUNTS, MANDATE, TRADER,
    },
    instructions::copy::leader::{load_markets, market_name},
    instructions::copy::policy,
    instructions::settlement::auth::admission,
    instructions::settlement::auth::order::{validate_order, SignedOrder},
    instructions::settlement::auth::order::{MARGIN_CROSS, SIDE_BUY, SIDE_SELL},
    instructions::settlement::auth::signed_fill::{expand_order, SignedOrderFields},
    instructions::settlement::clearing_funding_fees::{charges_priced, FeeRole},
    instructions::settlement::clearing_funding_fill::{
        cash_value, execute_funded_kernel, ExecutionFields, ExecutionMode, FundedPairAccounts,
    },
    instructions::settlement::clearing_funding_fill::{funding_domain_digest, leg_rules},
    instructions::settlement::funded_health::{index_for, validate_funded},
    instructions::settlement::party_tail::{shared_tail_with, Tail, TailParty},
    instructions::settlement::fee_wallet::{
        send_booked_fees, FeeKeys, FeeWalletAccounts, FeeWalletAccountsBumps,
        __client_accounts_fee_wallet_accounts, __cpi_client_accounts_fee_wallet_accounts,
    },
    instructions::settlement::rate_accounts::{
        RateRead, SettlementRateAccounts, SettlementRateAccountsBumps, RATE_ALARM,
        __client_accounts_settlement_rate_accounts, __cpi_client_accounts_settlement_rate_accounts,
    },
    instructions::settlement::settlement_phases::PhaseState,
    math::copy::{self as sizing, CopyDecision, CopyLegs},
    math::copy_slice::{allowed_share, leg_gap},
    math::share_ledger::residual_collected,
    math::ssort::SSort as _,
    state::market_rules::{MarketRules, MarketStatus},
    state::{
        copy::{
            CopyConfig, CopySlice, SliceMaker, Strategy, COPY_CONFIG_SEED, COPY_SLICE_SEED,
            COPY_SLICE_VERSION, MAX_CHUNK_MAKERS, SLICE_ENTRY, SLICE_EXIT, SLICE_NO_EXCESS,
            STRATEGY_SEED,
        },
        AgentAuth, FundingBook, FundingCash, FundingCollateral, CashPool, FundingPortfolio,
        FundingSettlement, FundingSettlementLedger, PerpMarket, ProtocolConfig, TraderAccount,
        VaultLedger, VegaState, FUNDING_SETTLEMENT_LEDGER_SEED, PROTOCOL_CONFIG_SEED,
    },
};
use anchor_lang::prelude::*;
use anchor_lang::AccountsExit;

/// The most followers one chunk settles; a fourth does not fit the 64
/// account locks of one transaction (measured on localnet: chunk capacity).
/// The three settlement-rate accounts add 3 locks to every chunk: with two
/// makers, collateral margin on and every party with a leg in debt, the
/// widest three-follower shape needs 65 locks without the fee group (64 for
/// the next widest, which then fits with its fees held), so the settler
/// sends that shape with two followers and the third in the next chunk;
/// every other shape at the limits fits. The leader's trader account is no
/// longer passed, which freed one lock; a follower group is 8 accounts, so
/// that does not make room for a fourth follower.
pub const MAX_CHUNK_FOLLOWERS: usize = 3;
/// The most legs one chunk runs; each is a full settlement of one pair. Two
/// legs at the follower and maker limits stay under 1.30M compute units
/// with collateral margin on and every party in debt; a third leg does not
/// (measured on localnet: chunk capacity). Other markets the parties hold add
/// to each leg's compute and to the tail's locks, so the settler sizes each
/// chunk within these limits and simulates it before sending.
pub const MAX_CHUNK_LEGS: usize = 2;
/// Accounts per maker group (module doc).
pub const CHUNK_MAKER_ACCOUNTS: usize = 7;
const M_TRADER: usize = 0;
const M_AUTH: usize = 1;
const M_NONCE: usize = 2;
const M_CASH: usize = 3;
const M_PORTFOLIO: usize = 4;
const M_SETTLEMENT: usize = 5;
const M_COLLATERAL: usize = 6;
/// Accounts per follower group: the seven fixed follower accounts, then the
/// follower's own strategy address.
pub const CHUNK_FOLLOWER_ACCOUNTS: usize = FOLLOWER_FIXED_ACCOUNTS + 1;
const FOLLOWER_STRATEGY: usize = FOLLOWER_FIXED_ACCOUNTS;
/// A follower locked in a liquidation event whose exit is mirrored: its
/// group carries its event (writable) after the strategy address, and the
/// market's liquidation round closes the remaining accounts.
pub const CHUNK_LOCKED_FOLLOWER_ACCOUNTS: usize = CHUNK_FOLLOWER_ACCOUNTS + 1;
const FOLLOWER_EVENT: usize = CHUNK_FOLLOWER_ACCOUNTS;

/// The follower limit in force: `CopyCeilings.max_followers_per_slice` can
/// only lower the program's own limit; 0 (off) leaves it.
pub fn chunk_follower_cap(ceiling: u16) -> usize {
    match usize::from(ceiling) {
        0 => MAX_CHUNK_FOLLOWERS,
        n => n.min(MAX_CHUNK_FOLLOWERS),
    }
}

/// Who a leg's follower trades with.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Counter {
    /// Index into this chunk's makers.
    Maker(u8),
    /// Index into this chunk's followers: a follower on the deficit side.
    Follower(u8),
}

/// Whether a leg reduces the follower's attributed holding or adds to it.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Exit,
    Entry,
}

/// One of the slice's reserved makers used by this chunk.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Debug, PartialEq, Eq)]
pub struct ChunkMaker {
    /// Index into the slice's makers.
    pub slot: u8,
    /// The maker's signed order, as reserved.
    pub order: SignedOrderFields,
    pub accounts: u8,
}

/// One follower of the chunk and the quantities the settler gives it.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Debug, PartialEq, Eq)]
pub struct ChunkFollower {
    /// Accounts in the follower's group: `CHUNK_FOLLOWER_ACCOUNTS`, or
    /// `CHUNK_LOCKED_FOLLOWER_ACCOUNTS` for a follower locked in a
    /// liquidation event whose exit the chunk mirrors (its event follows).
    pub accounts: u8,
    /// The mandate version the settler sized against; another version takes
    /// no entry.
    pub mandate_version: u32,
    /// Base atoms the follower exits and enters in this chunk; 0 and 0 for a
    /// follower recorded without legs.
    pub exit: u64,
    pub entry: u64,
}

/// One leg: an excess-side follower against a deficit-side follower or a
/// maker.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Debug, PartialEq, Eq)]
pub struct ChunkLeg {
    /// Index into this chunk's followers: the excess-side follower.
    pub follower: u8,
    pub counter: Counter,
    /// The phase of `follower`'s quantity this leg fills.
    pub phase: Phase,
    pub quantity: u64,
}

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Debug, PartialEq, Eq)]
pub struct CopyChunkArgs {
    /// The slice's sequence (its address seed).
    pub sequence: u64,
    /// The settler's chunk number, for events and its ledger only: never
    /// checked, so chunks may land in any order. Replay is stopped per
    /// follower (`FollowerAlreadyCopied`) and per maker (`SliceMakerMoved`).
    pub chunk_index: u32,
    pub makers: Vec<ChunkMaker>,
    pub followers: Vec<ChunkFollower>,
    pub legs: Vec<ChunkLeg>,
}

#[derive(Accounts)]
#[instruction(args: CopyChunkArgs)]
pub struct SettleCopyChunk<'info> {
    /// Pays rent for the copy positions a chunk creates.
    #[account(
        mut,
        address = protocol_config.settler @ SettlementError::UnauthorizedSubmitter,
    )]
    pub settler: Signer<'info>,
    #[account(
        mut,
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
    /// The protocol copy ceilings, read again at chunk time so a ceiling
    /// lowered after a mandate was written still binds it.
    #[account(
        seeds = [COPY_CONFIG_SEED, vega_state.key().as_ref()],
        bump = copy_config.bump,
    )]
    pub copy_config: Box<Account<'info, CopyConfig>>,
    /// The slice's market; canonical address and root checked by
    /// `trusted_funded_market`.
    #[account(
        mut,
        address = copy_slice.perp_market @ CopyError::SliceBinding,
    )]
    pub perp_market: Box<Account<'info, PerpMarket>>,
    /// CHECK: the market's vega-oracle feed, read by `trusted_funded_market`.
    #[account(address = perp_market.oracle @ CopyError::SliceBinding)]
    pub oracle: AccountInfo<'info>,
    /// The pool the slice's orders were verified in.
    #[account(
        mut,
        address = copy_slice.pool @ CopyError::SliceBinding,
        seeds = [CASH_POOL_SEED, vega_state.key().as_ref(), vega_state.settlement_mint.as_ref(), &pool.epoch.to_le_bytes()],
        bump = pool.bump,
    )]
    pub pool: Box<Account<'info, CashPool>>,
    #[account(
        mut,
        seeds = [FUNDING_BOOK_SEED, pool.key().as_ref(), perp_market.key().as_ref()],
        bump = book.bump,
    )]
    pub book: Box<Account<'info, FundingBook>>,
    /// Writable: the chunk's fees leave the vault for the fee wallet.
    #[account(
        mut,
        seeds = [VAULT_LEDGER_SEED, vega_state.settlement_mint.as_ref()],
        bump = vault_ledger.bump,
    )]
    pub vault_ledger: Box<Account<'info, VaultLedger>>,
    #[account(
        mut,
        seeds = [FUNDING_SETTLEMENT_LEDGER_SEED, pool.key().as_ref()],
        bump = settlement_ledger.bump,
    )]
    pub settlement_ledger: Box<Account<'info, FundingSettlementLedger>>,
    /// The leader's strategy, read again at every chunk: a strategy paused,
    /// held, wound down or led by a role key since the slice opened copies no
    /// more entries. Exits do not read its current state
    /// (`policy::held_exit_skip`).
    #[account(
        seeds = [STRATEGY_SEED, copy_slice.leader_trader_account.as_ref()],
        bump = strategy.bump,
        has_one = vega_state @ CopyError::SliceBinding,
    )]
    pub strategy: Box<Account<'info, Strategy>>,
    #[account(
        mut,
        seeds = [COPY_SLICE_SEED, copy_slice.leader_trader_account.as_ref(), &args.sequence.to_le_bytes()],
        bump = copy_slice.bump,
        has_one = vega_state @ CopyError::SliceBinding,
        constraint = copy_slice.sealed @ CopyError::SliceNotSealed,
    )]
    pub copy_slice: Box<Account<'info, CopySlice>>,
    pub system_program: Program<'info, System>,
    /// The pool vault, the fee wallet, the vault authority and SPL Token:
    /// every leg's fees go to the fee wallet at the end of the chunk.
    pub fees: FeeWalletAccounts<'info>,
    /// The sUSDaf settlement rate (`SettlementRate`, the staking vault, the
    /// sUSDaf mint), read-only: every leg of the chunk converts at its one
    /// Valid reading.
    pub rate: SettlementRateAccounts<'info>,
}

/// What the sealed plan fixes for every follower of the slice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SliceTerms {
    /// `None` when both sides' demand is equal.
    pub(crate) excess_side: Option<u8>,
    pub(crate) mid: u64,
    pub(crate) slice_price: u64,
    pub(crate) cross: u64,
    pub(crate) served: [u64; 2],
    pub(crate) demand: [[u64; 2]; 2],
    pub(crate) lot: u64,
}

impl SliceTerms {
    pub(crate) fn of(s: &CopySlice) -> Self {
        Self {
            excess_side: (s.excess_side != SLICE_NO_EXCESS).then_some(s.excess_side),
            mid: s.mid,
            slice_price: s.slice_price,
            cross: s.cross,
            served: s.served,
            demand: s.demand,
            lot: s.lot,
        }
    }
}

/// Where a follower trading on `side` sits in the slice: `Some((excess,
/// price))`, or `None` when nothing in the slice can take that side. The
/// excess side trades at the slice price against the crossing and the
/// makers; the other side trades at the midpoint and only against the
/// crossing, so it has a counterparty only when the slice crosses.
pub(crate) fn side_terms(t: &SliceTerms, side: u8) -> Option<(bool, u64)> {
    if t.excess_side == Some(side) {
        (t.slice_price != 0).then_some((true, t.slice_price))
    } else {
        (t.cross != 0 && t.mid != 0).then_some((false, t.mid))
    }
}

/// A follower's share of one phase: `(allowed, fair)`. On the deficit side
/// the whole sized quantity (ratio one). On the excess side, short of
/// capacity, the pro-rata share plus one lot for largest-remainder rounding
/// (`allowed_share`), and `fair` the share without that lot: a follower given
/// less than `fair` was under-allocated (`NotAllocated`).
pub(crate) fn phase_share(
    t: &SliceTerms,
    side: u8,
    excess: bool,
    phase: usize,
    sized: u64,
) -> Result<(u64, u64)> {
    if !excess || sized == 0 {
        return Ok((sized, sized));
    }
    let served = t.served[phase];
    let demand = t.demand[usize::from(side)][phase];
    let allowed = allowed_share(sized, served, demand, t.lot)?;
    if demand == 0 || served >= demand {
        return Ok((allowed, allowed));
    }
    // Rounded down, then down to a lot, as `allowed_share` before its lot.
    let fair =
        crate::math::copy::mul_div_floor(u128::from(sized), u128::from(served), u128::from(demand))
            .ok_or_else(|| error!(VegaError::MathOverflow))?;
    let fair = sizing::round_down_to_lot(fair, t.lot)?;
    let fair = u64::try_from(fair).map_err(|_| error!(VegaError::MathOverflow))?;
    Ok((allowed, fair.min(allowed)))
}

/// Why the slice itself copies no entry for anyone, decided at opening: the
/// strategy's state or a stale run (`entries_skip`), or a run whose every
/// fill was made while the strategy took no new entries (nothing copyable).
pub(crate) fn slice_entry_skip(
    entries_allowed: bool,
    entries_skip: u8,
    leader_entry_quantity: u64,
) -> Option<CopySkipReason> {
    if !entries_allowed {
        // A tag the program wrote at opening; an unknown one still stops
        // entries, reported as the stale-run reason.
        Some(CopySkipReason::try_from_slice(&[entries_skip]).unwrap_or(CopySkipReason::SignalAge))
    } else if leader_entry_quantity == 0 {
        Some(CopySkipReason::NothingToCopy)
    } else {
        None
    }
}

/// The leader quantity an entry mirrors: the entry part of the run less the
/// fills entries may not copy (`leader_quantity − leader_entry_quantity`).
/// The record does not say where in the run those fills were, so they are
/// taken from the entry part: an entry never mirrors a blocked fill.
pub(crate) fn copyable_entry(
    entry_leader_quantity: u128,
    leader_quantity: u64,
    leader_entry_quantity: u64,
) -> u128 {
    let blocked = leader_quantity.saturating_sub(leader_entry_quantity);
    entry_leader_quantity.saturating_sub(u128::from(blocked))
}

/// The exit share a follower mirrors once the part of the run made during a
/// compliance hold is taken out, or `None` when nothing is left to mirror
/// (`StrategyHeld`). `share` is the exit the run asks for, `intent` the
/// run's, `before` the leader's position before it, `quantity` the whole run
/// and `held` its held exit part (`CopySlice::leader_exit_held_quantity`).
///
/// For a decrease, close or flip the record counts exactly the held atoms of
/// the reducing part, so the share is the unheld reduction over `|before|`,
/// which `exit_quantity` rounds down: a follower never exits more than its
/// share of what the leader reduced outside the hold. A flip's held entry
/// atoms are not in `held`; entries exclude them as blocked
/// (`copyable_entry`). For an open or increase the share is a forced exit of
/// an opposite holding, which follows the entry: kept while any of the run
/// was made outside the hold.
pub(crate) fn unheld_exit_share(
    share: sizing::ExitShare,
    intent: sizing::Intent,
    before: i128,
    quantity: u64,
    held: u64,
) -> Option<sizing::ExitShare> {
    if held == 0 {
        return Some(share);
    }
    let unheld = sizing::unheld_exit_part(intent, before, quantity, held);
    if unheld == 0 {
        return None;
    }
    Some(match intent {
        sizing::Intent::Open | sizing::Intent::Increase => share,
        sizing::Intent::Decrease | sizing::Intent::Close | sizing::Intent::Flip => {
            sizing::ExitShare::Fraction {
                reduced: unheld,
                of: before.unsigned_abs(),
            }
        }
    })
}

/// Whether a quantity the settler gives is a valid amount of a phase: none,
/// or at least a lot and a whole number of lots, unless it is the follower's
/// whole sized quantity (a full exit takes the exact holding, which a lot
/// need not divide).
pub(crate) fn whole_lots(q: u64, sized: u64, lot: u64) -> bool {
    q == 0 || (q >= lot && (q % lot == 0 || q == sized))
}

/// What one follower may take in this chunk.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Allowance {
    pub(crate) exit: u64,
    pub(crate) entry: u64,
    /// Set when the follower is not copied at all (`follower_skip`).
    pub(crate) skip: Option<CopySkipReason>,
    pub(crate) excess: bool,
    /// The price its legs trade at and are sized and checked at.
    pub(crate) price: u64,
}

/// A follower's state, decisions and results through a chunk.
struct Plan<'info> {
    f: Follower<'info>,
    group: &'info [AccountInfo<'info>],
    args: ChunkFollower,
    leads: bool,
    allowance: Allowance,
    legs: Option<CopyLegs>,
    side: Option<u8>,
    actual_before: i128,
    stored_open: u64,
    holding: i128,
    open: u64,
    window_start: i64,
    turnover: u64,
    /// What the follower's checks and sizing asked for, before the share:
    /// the demand it adds to the slice.
    sized_exit: u64,
    sized_entry: u64,
    fair_exit: u64,
    fair_entry: u64,
    exit_skipped: Option<CopySkipReason>,
    entry_skipped: Option<CopySkipReason>,
    exit_slippage_bps: u64,
    /// The legs' realized result before fees (cash units) and their fees
    /// (whole USD atoms), summed as the legs run.
    pnl: i128,
    fee: u64,
    /// What the legs moved in sUSDaf: whole share atoms paid into the fee
    /// reserve, and share units taken for losses and paid for gains.
    fee_atoms: u64,
    loss_shares: u128,
    paid_shares: u128,
    /// The follower's liquidation event when it is locked and its exit is
    /// mirrored (its group's last account).
    event: Option<&'info AccountInfo<'info>>,
}

/// What every follower of the chunk is read against.
struct Chunk {
    root: Pubkey,
    pool: Pubkey,
    epoch: u64,
    market: Pubkey,
    market_index: u16,
    now: i64,
    slot: u64,
    sequence: u64,
    current: TrustedMarket,
    /// The slice market's funding index (not the oracle price).
    funding_index: i128,
    settlement_mint: Pubkey,
    terms: SliceTerms,
    leader: Pubkey,
    leader_before: i128,
    leader_after: i128,
    leader_quantity: u64,
    leader_entry_quantity: u64,
    leader_exit_held_quantity: u64,
    equity: Option<u128>,
    run_first_slot: u64,
    slice_skip: Option<CopySkipReason>,
    copy_paused: bool,
    new_orders_paused: bool,
    /// The market's written rules, read at this chunk.
    rules: MarketRules,
    max_oi_per_side: u64,
    /// The chunk's reading, read once in `bind`.
    read: RateRead,
    /// The chunk's settlement rate (USDaf per share × 10^9), chosen from its
    /// legs (`chunk_rate`) after `check_legs`, before any write: every leg
    /// converts at it. `None` until then, and for a chunk without a leg
    /// read at Alarm or Broken, which converts nothing (`leg_rate`).
    rate: Option<u64>,
}

impl Chunk {
    /// The rate a leg converts at. Only a chunk with a leg runs one, and
    /// `chunk_rate` gives every such chunk a rate; without one a conversion
    /// is `ShareConversion`.
    fn leg_rate(&self) -> Result<u64> {
        self.rate
            .ok_or_else(|| error!(crate::errors::SettlementRateError::ShareConversion))
    }

    /// The rate the events record: 0 when the chunk converts nothing.
    fn event_rate(&self) -> u64 {
        self.rate.unwrap_or(0)
    }

    fn facts(&self, price: u64) -> SliceFacts {
        SliceFacts {
            root: self.root,
            pool: self.pool,
            epoch: self.epoch,
            market: self.market,
            market_index: self.market_index,
            lot: self.terms.lot,
            now: self.now,
            sequence: self.sequence,
            price,
            index_price: self.current.index,
            maintenance_bps: self.current.maintenance_bps,
            equity: self.equity,
            copy_paused: self.copy_paused,
            new_orders_paused: self.new_orders_paused,
            market_reduce_only: self.rules.status == MarketStatus::ReduceOnly,
        }
    }
}

/// Settles one chunk of a sealed slice (module doc).
pub fn settle_copy_chunk<'info>(
    ctx: Context<'_, '_, 'info, 'info, SettleCopyChunk<'info>>,
    args: CopyChunkArgs,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    require!(!ctx.accounts.vega_state.global_pause, VegaError::Paused);
    let remaining: &'info [AccountInfo<'info>] = ctx.remaining_accounts;
    let fee_bump = ctx.bumps.fees.vault_authority;
    let a = &mut *ctx.accounts;
    let clock = Clock::get()?;
    let mut chunk = bind(a, &args, remaining, &clock)?;
    a.fees.bind(&a.protocol_config, &a.pool, &a.vault_ledger)?;
    let fees_before = a.vega_state.total_fees_collected;

    // Shape.
    require!(!args.followers.is_empty(), CopyError::NoFollowers);
    require!(
        args.followers.len() <= chunk_follower_cap(a.copy_config.ceilings.max_followers_per_slice),
        CopyError::TooManyFollowers
    );
    require!(args.legs.len() <= MAX_CHUNK_LEGS, CopyError::TooManyLegs);
    require!(
        args.makers.len() <= MAX_CHUNK_MAKERS,
        CopyError::TooManyMakers
    );
    let (maker_groups, groups, tail, demand_round) =
        chunk_groups(&args.makers, &args.followers, remaining)?;
    if let Some(round) = demand_round {
        let (key, _) = crate::state::liquidation_round_address(&a.pool.key(), &a.perp_market.key());
        require!(
            round.key() == key && round.is_writable && *round.owner == crate::ID,
            crate::errors::LiquidationError::DemandStale
        );
    }
    let mut slots: Vec<u8> = args.makers.iter().map(|m| m.slot).collect();
    slots.ssort();
    require!(
        slots.windows(2).all(|w| w[0] != w[1]),
        CopyError::DuplicateSliceAccount
    );
    let maker_traders: Vec<Pubkey> = maker_groups.iter().map(|g| g[M_TRADER].key()).collect();
    require_distinct(a, remaining, &groups, chunk.leader, &maker_traders)?;

    // Makers.
    let mut makers: Vec<Box<Maker<'info>>> = Vec::with_capacity(maker_groups.len());
    for (group, m) in maker_groups.iter().zip(&args.makers) {
        makers.push(load_maker(a, &chunk, m, group)?);
    }

    // Followers.
    let mut plans: Vec<Box<Plan<'info>>> = Vec::with_capacity(groups.len());
    for (group, fa) in groups.iter().zip(&args.followers) {
        plans.push(plan_follower(a, group, fa, &chunk)?);
    }

    // Legs.
    let parties: Vec<LegParty> = plans
        .iter()
        .map(|p| LegParty {
            side: p.side,
            exit: p.args.exit,
            entry: p.args.entry,
            owner: p.f.trader.owner,
        })
        .collect();
    let lead = chunk.terms.excess_side.unwrap_or(SIDE_BUY);
    let available: Vec<LegMaker> = makers
        .iter()
        .map(|m| LegMaker {
            available: m.stored.reserve.saturating_sub(m.stored.consumed),
            owner: m.trader.owner,
        })
        .collect();
    let legs = check_legs(
        lead,
        chunk.terms.excess_side.is_some(),
        &parties,
        &available,
        &args.legs,
    )?;
    chunk.rate = chunk_rate(&chunk.read, &legs.run)?;

    // Slice totals.
    let s = &a.copy_slice;
    let mut demand_seen = s.demand_seen;
    for p in &plans {
        add_demand(&mut demand_seen, p)?;
    }
    for (seen, committed) in demand_seen.iter().flatten().zip(s.demand.iter().flatten()) {
        require!(seen <= committed, CopyError::SliceOverCommitted);
    }
    let cross_used = s.cross_used.checked_add(legs.cross).ok_or_else(overflow)?;
    require!(cross_used <= s.cross, CopyError::SliceOverCommitted);
    let mut served_used = s.served_used;
    for (side, used) in [(lead, legs.lead_used), (opposite(lead), legs.counter_used)] {
        let row = &mut served_used[usize::from(side)];
        for phase in [SLICE_EXIT, SLICE_ENTRY] {
            row[phase] = row[phase].checked_add(used[phase]).ok_or_else(overflow)?;
        }
    }
    if let Some(excess) = chunk.terms.excess_side {
        let row = served_used[usize::from(excess)];
        require!(
            row[SLICE_EXIT] <= s.served[SLICE_EXIT] && row[SLICE_ENTRY] <= s.served[SLICE_ENTRY],
            CopyError::SliceOverCommitted
        );
    }

    // Price residual, from the legs' own prices, before any leg runs.
    let prices = leg_prices_of(&legs.run, &plans, &makers, &chunk)?;
    let gaps = residual_check(s.price_residual, &prices)?;
    let residual_before = s.price_residual;
    let residual_shares = residual_change(residual_before, gaps.residual, chunk.rate)
        .and_then(|d| s.residual_shares.checked_add(d).ok_or_else(overflow))?;

    // The shared tail of every party with a leg: makers, then followers.
    let parties: Vec<TailParty> = makers
        .iter()
        .map(|m| (m.trader.key(), &m.portfolio.state, &**m.collateral))
        .chain(
            plans
                .iter()
                .filter(|p| p.args.exit != 0 || p.args.entry != 0)
                .map(|p| {
                    (
                        p.group[TRADER].key(),
                        &p.f.portfolio.state,
                        &**p.f.collateral,
                    )
                }),
        )
        .collect();
    let tail = shared_tail(
        tail,
        chunk.market,
        (
            a.protocol_config.collateral_margin,
            a.protocol_config.collateral_recognition,
        ),
        &parties,
    )?;
    let makers_before: Vec<i128> = makers
        .iter()
        .map(|m| position(&m.portfolio.state, chunk.market).quantity)
        .collect();

    // Writes. The positive gaps are held from free USDaf before any leg
    // runs and the negative ones released only after the last, so no leg's
    // settlement ever counts this slice's residual as free.
    let l = &mut a.settlement_ledger;
    l.open_residual = l
        .open_residual
        .checked_add(gaps.held)
        .ok_or_else(overflow)?;
    for (leg, price) in legs.run.iter().zip(&prices) {
        match leg.counter {
            Counter::Follower(_) => {
                run_cross_leg(a, &chunk, &tail, demand_round, &mut plans, leg, *price)?
            }
            Counter::Maker(k) => {
                let maker = &mut makers[usize::from(k)];
                run_maker_leg(
                    a,
                    &chunk,
                    &tail,
                    demand_round,
                    maker,
                    &mut plans[leg.follower],
                    leg,
                    *price,
                )?
            }
        }
    }
    let l = &mut a.settlement_ledger;
    l.open_residual = l
        .open_residual
        .checked_sub(gaps.released)
        .ok_or_else(overflow)?;

    let strategy_fill = a.copy_slice.strategy_fill;
    let (mut settled, mut skipped) = (0u32, 0u32);
    let mut moved: i128 = 0;
    for p in plans.iter_mut() {
        if p.args.exit == 0 && p.args.entry == 0 {
            finish_skipped(p, &chunk, strategy_fill)?;
            // A mandate of another domain is never written, so nothing would
            // stop it being listed in every chunk: it is not counted.
            if p.allowance.skip != Some(CopySkipReason::Domain) {
                skipped += 1;
            }
        } else {
            let d = finish_settled(a, p, &chunk, strategy_fill)?;
            moved = moved.checked_add(d).ok_or_else(overflow)?;
            settled += 1;
        }
    }
    for (m, before) in makers.iter_mut().zip(&makers_before) {
        let after = position(&m.portfolio.state, chunk.market).quantity;
        moved = after
            .checked_sub(*before)
            .and_then(|d| moved.checked_add(d))
            .ok_or_else(overflow)?;
        m.cash.exit(&crate::ID)?;
        m.portfolio.exit(&crate::ID)?;
        m.settlement.exit(&crate::ID)?;
    }
    require_flat_exposure(moved, a.book.quantity)?;

    let s = &mut a.copy_slice;
    let mut maker_use = [0u64; MAX_CHUNK_MAKERS];
    for ((m, used), out) in makers.iter().zip(&legs.maker_use).zip(maker_use.iter_mut()) {
        let stored = &mut s.makers[m.slot];
        // Within the reservation: `check_legs` bounds each use by what is
        // left of it.
        stored.consumed = stored.consumed.checked_add(*used).ok_or_else(overflow)?;
        *out = *used;
    }
    s.demand_seen = demand_seen;
    s.cross_used = cross_used;
    s.served_used = served_used;
    s.price_residual = gaps.residual;
    s.residual_shares = residual_shares;
    s.chunks = s.chunks.checked_add(1).ok_or_else(overflow)?;
    s.followers_settled = s
        .followers_settled
        .checked_add(settled)
        .ok_or_else(overflow)?;
    s.followers_skipped = s
        .followers_skipped
        .checked_add(skipped)
        .ok_or_else(overflow)?;
    emit!(CopyChunkSettled {
        copy_slice: s.key(),
        sequence: s.sequence,
        chunk_index: args.chunk_index,
        followers: u8::try_from(plans.len()).map_err(|_| overflow())?,
        legs: u8::try_from(legs.run.len()).map_err(|_| overflow())?,
        crossed: legs.cross,
        maker_use,
        residual_before,
        residual_after: gaps.residual,
        rate: chunk.event_rate(),
        rate_state: chunk.read.state_code(),
        residual_shares,
    });
    // After every leg and write: the chunk's fees, all legs together.
    send_booked_fees(
        &a.fees,
        fee_bump,
        &FeeKeys {
            fee_wallet: a.protocol_config.fee_wallet,
            root: a.vega_state.key(),
            config: a.protocol_config.key(),
            pool: a.pool.key(),
        },
        &mut a.vega_state,
        &mut a.vault_ledger,
        fees_before,
    )?;
    Ok(())
}

fn overflow() -> Error {
    error!(VegaError::MathOverflow)
}

/// The rate a chunk's legs convert at, from the legs alone (each checked by
/// `check_legs` against its follower's exit and entry, and each exit by
/// `plan_follower` within the follower's attributed holding, reducing it):
/// - no leg: nothing converts, so the chunk runs at any reading (its
///   accounts were still checked) and records its skips; the Valid rate,
///   else `None`;
/// - every leg an exit, and no cross leg's counterparty entering: the chunk
///   only reduces followers and runs as liquidation does, at the protective
///   reading (Valid: the guarded rate; Alarm: the read; Broken:
///   `SettlementRateUnavailable`), so a leader's exit is still mirrored
///   during an Alarm;
/// - any leg that enters (an entry, a flip, a counterparty's entry): a
///   Valid reading, as an ordinary fill (`SettlementRateAlarm` in Alarm,
///   `SettlementRateUnavailable` when Broken).
///
/// A maker's side of a leg is its own signed order and is not part of the
/// test, as in a liquidation fill.
pub(crate) fn chunk_rate(read: &RateRead, run: &[RunLeg]) -> Result<Option<u64>> {
    if run.is_empty() {
        return Ok(read.valid().ok());
    }
    if run
        .iter()
        .all(|l| l.phase == Phase::Exit && l.counter_entry == 0)
    {
        return read.protective().map(Some);
    }
    read.valid().map(Some)
}

/// The shares a chunk's residual change from `before` to `after` (cash
/// units) adds to what the slice collected, at the chunk's `rate`
/// (`share_ledger::residual_collected`). No change needs no rate; a change
/// without one (a chunk with no leg never has one) is `ShareConversion`.
pub(crate) fn residual_change(before: i128, after: i128, rate: Option<u64>) -> Result<i128> {
    let delta = after.checked_sub(before).ok_or_else(overflow)?;
    if delta == 0 {
        return Ok(0);
    }
    let rate =
        rate.ok_or_else(|| error!(crate::errors::SettlementRateError::ShareConversion))?;
    residual_collected(delta, rate)
}

/// Step 1: the slice and every fixed account bound as the fill path binds
/// them, and the facts every follower is read against.
#[inline(never)]
fn bind<'info>(
    a: &SettleCopyChunk<'info>,
    args: &CopyChunkArgs,
    remaining: &'info [AccountInfo<'info>],
    clock: &Clock,
) -> Result<Box<Chunk>> {
    let now = clock.unix_timestamp;
    let root = a.vega_state.key();
    let pool = a.pool.key();
    let market = a.perp_market.key();
    let s = &a.copy_slice;
    require!(
        s.version == COPY_SLICE_VERSION
            && s.sequence == args.sequence
            && s.market_index == a.perp_market.market_index
            && a.strategy.leader_trader_account == s.leader_trader_account,
        CopyError::SliceBinding
    );
    // A slice settles only within its lifetime; from the slot after its
    // deadline it may only be closed, so chunks and close never overlap.
    require!(clock.slot <= s.deadline_slot, CopyError::SliceExpired);
    let epoch = a.pool.epoch;
    require!(
        a.pool.version == crate::state::funding::CASH_POOL_VERSION
            && a.pool.units == 1
            && a.pool.vega_state == root
            && a.pool.quote_mint == a.vega_state.settlement_mint
            && a.pool.vault_ledger == a.vault_ledger.key()
            && a.pool.vault_token_account != Pubkey::default(),
        ClearingError::Binding
    );
    require!(
        a.vault_ledger.vega_state == root
            && a.vault_ledger.mint == a.pool.quote_mint
            && a.vault_ledger.vault_authority
                == Pubkey::find_program_address(&[VAULT_AUTHORITY_SEED], &crate::ID).0,
        ClearingError::Binding
    );
    require!(
        a.vault_ledger.total_locked == 0
            && a.vault_ledger.total_claimed == a.vault_ledger.total_deposited,
        ClearingError::Unsupported
    );
    require!(
        a.book.version == 2
            && a.book.units == 1
            && a.book.epoch == epoch
            && a.book.pool == pool
            && a.book.perp_market == market,
        ClearingError::Binding
    );
    require!(
        a.book.quantity == 0
            && a.perp_market.base_reserves == 0
            && a.perp_market.quote_reserves == 0
            && a.perp_market.sqrt_k == 0,
        ClearingError::Unsupported
    );
    let l = &a.settlement_ledger;
    l.require_bound(l.key(), pool, epoch)?;
    let current = trusted_funded_market(market, &a.perp_market, &a.oracle, root, now)?;
    let rules = leg_rules(&a.perp_market)?;
    require!(
        rules.status != MarketStatus::Halted,
        crate::errors::MarketRulesError::MarketHalted
    );
    let index = remaining
        .first()
        .ok_or_else(|| error!(CopyError::SliceAccounts))?;
    let funding_index = index_for(
        index,
        pool,
        market,
        epoch,
        now,
        a.perp_market.funding_period_secs,
    )?;
    // Refused or absent rate accounts refuse every chunk; which reading the
    // chunk may run on is decided from its legs (`chunk_rate`).
    let read = a.rate.read(&root)?;
    Ok(Box::new(Chunk {
        root,
        pool,
        epoch,
        market,
        market_index: s.market_index,
        now,
        slot: clock.slot,
        sequence: s.sequence,
        current,
        funding_index,
        settlement_mint: a.vega_state.settlement_mint,
        terms: SliceTerms::of(s),
        leader: s.leader_trader_account,
        leader_before: s.leader_before,
        leader_after: s.leader_after,
        leader_quantity: s.leader_quantity,
        leader_entry_quantity: s.leader_entry_quantity,
        leader_exit_held_quantity: s.leader_exit_held_quantity,
        equity: (s.leader_equity > 0).then(|| s.leader_equity.unsigned_abs()),
        run_first_slot: s.run_first_slot,
        slice_skip: slice_entry_skip(s.entries_allowed, s.entries_skip, s.leader_entry_quantity),
        copy_paused: a.protocol_config.copy_paused,
        new_orders_paused: a.vega_state.paused,
        rules,
        max_oi_per_side: a.perp_market.max_oi_per_side,
        read,
        rate: None,
    }))
}

/// The maker groups (`CHUNK_MAKER_ACCOUNTS` each) after the slice market's
/// `FundingMarket`, then the follower groups (`CHUNK_FOLLOWER_ACCOUNTS`
/// each), then the shared tail; a group of another size, or fewer accounts
/// than the groups need, is `SliceAccounts`.
fn chunk_groups<'info>(
    makers: &[ChunkMaker],
    followers: &[ChunkFollower],
    remaining: &'info [AccountInfo<'info>],
) -> Result<ChunkGroups<'info>> {
    let maker_len = makers.len() * CHUNK_MAKER_ACCOUNTS;
    let sizes_ok = makers
        .iter()
        .all(|m| usize::from(m.accounts) == CHUNK_MAKER_ACCOUNTS)
        && followers.iter().all(|f| {
            let n = usize::from(f.accounts);
            n == CHUNK_FOLLOWER_ACCOUNTS || n == CHUNK_LOCKED_FOLLOWER_ACCOUNTS
        });
    let follower_len = followers
        .iter()
        .try_fold(0usize, |acc, f| acc.checked_add(usize::from(f.accounts)));
    let end = follower_len.and_then(|n| n.checked_add(1 + maker_len));
    // A locked follower's mirrored exit needs the market's round, last.
    let round = usize::from(
        followers
            .iter()
            .any(|f| usize::from(f.accounts) == CHUNK_LOCKED_FOLLOWER_ACCOUNTS),
    );
    require!(
        sizes_ok && end.is_some_and(|e| e + round <= remaining.len()),
        CopyError::SliceAccounts
    );
    let (groups, rest) = remaining[1..].split_at(end.unwrap_or(1) - 1);
    let (tail, round) = rest.split_at(rest.len() - round);
    let (maker_groups, mut follower_groups) = groups.split_at(maker_len);
    let mut followers_out = Vec::with_capacity(followers.len());
    for f in followers {
        let (g, next) = follower_groups.split_at(usize::from(f.accounts));
        followers_out.push(g);
        follower_groups = next;
    }
    Ok((
        maker_groups.chunks_exact(CHUNK_MAKER_ACCOUNTS).collect(),
        followers_out,
        tail,
        round.first(),
    ))
}

/// The maker groups, the follower groups, the shared tail after them and,
/// when a locked follower's exit is mirrored, the market's round (last).
type ChunkGroups<'info> = (
    Vec<&'info [AccountInfo<'info>]>,
    Vec<&'info [AccountInfo<'info>]>,
    &'info [AccountInfo<'info>],
    Option<&'info AccountInfo<'info>>,
);

/// No follower is the leader or a maker of the chunk (`FollowerIsParty`,
/// also the same-account self-trade rule), and no account appears twice
/// among the chunk's fixed accounts and its remaining accounts
/// (`DuplicateSliceAccount`). Wallets are compared once the accounts are
/// loaded: `follower_allowance` compares a follower that is not skipped with
/// the leader, and `check_legs` compares each leg's two sides.
fn require_distinct(
    a: &SettleCopyChunk,
    remaining: &[AccountInfo],
    groups: &[&[AccountInfo]],
    leader: Pubkey,
    makers: &[Pubkey],
) -> Result<()> {
    for g in groups {
        let t = g[TRADER].key();
        require!(
            t != leader && !makers.contains(&t),
            CopyError::FollowerIsParty
        );
    }
    let mut keys = vec![
        a.settler.key(),
        a.vega_state.key(),
        a.protocol_config.key(),
        a.copy_config.key(),
        a.perp_market.key(),
        a.oracle.key(),
        a.pool.key(),
        a.book.key(),
        a.vault_ledger.key(),
        a.settlement_ledger.key(),
        a.strategy.key(),
        a.copy_slice.key(),
        a.system_program.key(),
    ];
    keys.extend(a.fees.keys());
    keys.extend(a.rate.keys());
    keys.extend(remaining.iter().map(|x| x.key()));
    keys.ssort();
    require!(
        keys.windows(2).all(|w| w[0] != w[1]),
        CopyError::DuplicateSliceAccount
    );
    Ok(())
}

/// Loads one follower, refuses one already copied in this slice, and decides
/// what it may take; checks the settler's quantities against it. Writes
/// nothing.
#[inline(never)]
fn plan_follower<'info>(
    a: &SettleCopyChunk<'info>,
    group: &'info [AccountInfo<'info>],
    fa: &ChunkFollower,
    c: &Chunk,
) -> Result<Box<Plan<'info>>> {
    let f = load_follower(group, &c.facts(0), c.leader)?;
    // A follower is copied in one chunk of a slice: a second chunk naming it
    // (a resend of a chunk that landed) is refused whole, since its legs
    // would no longer balance against the rest of the chunk.
    require!(
        f.mandate.last_sequence < c.sequence,
        CopyError::FollowerAlreadyCopied
    );
    require!(
        !group[FOLLOWER_STRATEGY].is_writable,
        CopyError::FollowerBinding
    );
    let leads = follower_leads(&group[FOLLOWER_STRATEGY], &group[TRADER].key())?;
    let mut p = Box::new(Plan {
        window_start: f.mandate.turnover_window_start,
        turnover: f.mandate.turnover_used,
        f,
        group,
        args: fa.clone(),
        leads,
        allowance: Allowance::default(),
        legs: None,
        side: None,
        actual_before: 0,
        stored_open: 0,
        holding: 0,
        open: 0,
        sized_exit: 0,
        sized_entry: 0,
        fair_exit: 0,
        fair_entry: 0,
        exit_skipped: None,
        entry_skipped: None,
        exit_slippage_bps: 0,
        pnl: 0,
        fee: 0,
        fee_atoms: 0,
        loss_shares: 0,
        paid_shares: 0,
        event: group.get(FOLLOWER_EVENT),
    });
    if let Some(event) = p.event {
        // Only a locked follower carries its event: its canonical address,
        // writable and owned here (`DemandStale`); its sequence is checked
        // against the lock when the exit lowers its demand.
        require!(
            p.f.cash.liquidation_event_seq != 0,
            CopyError::SliceAccounts
        );
        let (key, _) = crate::state::liquidation_event_address(&group[TRADER].key());
        require!(
            event.key() == key && event.is_writable && *event.owner == crate::ID,
            crate::errors::LiquidationError::DemandStale
        );
    }
    follower_allowance(a, &mut p, c)?;
    let al = p.allowance;
    for (given, allowed, sized) in [
        (fa.exit, al.exit, p.sized_exit),
        (fa.entry, al.entry, p.sized_entry),
    ] {
        require!(given == 0 || allowed != 0, CopyError::FollowerIneligible);
        require!(
            given <= allowed && whole_lots(given, sized, c.terms.lot),
            CopyError::AboveFairShare
        );
    }
    Ok(p)
}

/// The follower's allowance (module doc, step 3), with its exit applied
/// before its entry is sized, as the legs will run: the entry is sized from
/// the holding, open notional and turnover the given exit leaves.
#[inline(never)]
fn follower_allowance(a: &SettleCopyChunk, p: &mut Plan, c: &Chunk) -> Result<()> {
    let base = c.facts(0);
    // A follower held for liquidation settles nothing in this chunk, exits
    // included (its fills would move the snapshot the hold protects), and
    // keeps its cursor: the settler sends it again once the hold ends. A
    // follower locked in a liquidation event takes no entry; its exit is
    // mirrored only when the chunk carries its event and the market's round
    // (its reduction lowers the event's demand, as a pair fill's does) and
    // the settler gives it one. Otherwise it is skipped whole and keeps its
    // cursor, so one locked follower never refuses the chunk. Carrying the
    // exit costs the chunk one more account per locked follower (its event)
    // and one for the round: at the account caps that can pass 64 locks, so
    // the SDK's chunk builder counts the real keys and refuses above 64, and
    // the settler then moves one follower to the next chunk. A locked
    // follower alone fits only while the parties hold no other market; past
    // that the settler sends it with its 8 accounts and no exit (skipped
    // here) and the event's own liquidation fill closes the position.
    let now = Clock::get()?.unix_timestamp;
    let locked = p.f.cash.liquidation_event_seq != 0;
    let liquidation = if locked {
        (p.event.is_none() || p.args.exit == 0).then_some(CopySkipReason::LiquidationLock)
    } else {
        p.f.cash.held(now).then_some(CopySkipReason::LiquidationHold)
    };
    if let Some(reason) = liquidation.or_else(|| follower_skip(&p.f, &base))
    {
        p.allowance.skip = Some(reason);
        return Ok(());
    }
    // Backstop: `create_copy_mandate` already refuses a wallet copying its
    // own strategy from another account. Checked after the skip, so a
    // revoked or released mandate is skipped with no leg instead of
    // refusing the whole chunk.
    require!(
        p.f.trader.owner != a.strategy.leader,
        CopyError::FollowerIsParty
    );
    validate_funded(&p.f.portfolio)?;
    let legs = sizing::copy_legs(c.leader_before, c.leader_after, p.f.mandate.mode)?;
    let activation = p.f.mandate.activation_version;
    let (stored_holding, stored_open) =
        p.f.record
            .as_ref()
            .map(|r| {
                (
                    r.attributed_for(activation),
                    r.open_notional_for(activation),
                )
            })
            .unwrap_or((0, 0));
    p.stored_open = stored_open;
    p.actual_before = position(&p.f.portfolio.state, c.market).quantity;
    (p.holding, p.open) = sizing::clamp_to_actual(stored_holding, stored_open, p.actual_before)?;
    (p.window_start, p.turnover) = sizing::turnover_window(
        p.f.mandate.turnover_window_start,
        p.f.mandate.turnover_used,
        a.copy_config.ceilings.turnover_window_secs,
        c.now,
    );
    let mut exit_share = legs.exit;
    if let Some(e) = legs.entry {
        if exit_share.is_none() && sizing::holds_opposite(p.holding, e.side) {
            // A holding left on the other side is exited whole first, as the
            // exit leg of a flip; the entry runs only if it completes.
            exit_share = Some(sizing::ExitShare::All);
        }
    }
    // A fill made while the strategy was held is mirrored by no exit, even
    // when the hold has been lifted since; the share is what the leader's
    // unheld fills ask for, else the exit is skipped below.
    let mut held_at_fill = false;
    if let Some(share) = exit_share {
        match unheld_exit_share(
            share,
            legs.intent,
            c.leader_before,
            c.leader_quantity,
            c.leader_exit_held_quantity,
        ) {
            Some(unheld) => exit_share = Some(unheld),
            None => held_at_fill = true,
        }
    }
    p.legs = Some(legs);
    // One side per follower: an exit reduces the holding, and an entry only
    // follows an exit on the same side (a flip, or an opposite holding).
    let exit_side = sizing::exit_side(p.holding).filter(|_| exit_share.is_some());
    let side = legs.entry.map(|e| e.side).or(exit_side);
    p.side = side;
    let Some(side) = side else {
        return Ok(());
    };
    let role = side_terms(&c.terms, side);
    let (excess, price) = role.unwrap_or((false, 0));
    p.allowance.excess = excess;
    p.allowance.price = price;
    let facts = c.facts(price);

    // Exit: mirrored whatever the strategy's state now, copy pauses, expiry,
    // version or ceilings; stopped by a revoke (above), a run whose exit part
    // was made during a hold, the exit tolerance, or nothing on the slice to
    // take it. A follower with nothing to exit reports that first.
    if let Some((xside, wanted)) =
        follower::planned_exit(exit_share, p.holding, p.actual_before, &facts)?
    {
        p.exit_skipped = if wanted == 0 {
            Some(CopySkipReason::NothingToCopy)
        } else if let Some(reason) = policy::held_exit_skip(&a.strategy) {
            Some(reason)
        } else if held_at_fill {
            Some(CopySkipReason::StrategyHeld)
        } else if role.is_none() || xside != side {
            Some(CopySkipReason::NoLiquidity)
        } else {
            p.exit_slippage_bps = sizing::adverse_slippage_bps(price, c.current.index, xside)?;
            if !follower::exit_within(&p.f.mandate, &facts, xside) {
                Some(CopySkipReason::Tolerance)
            } else if wanted < c.terms.lot {
                Some(CopySkipReason::NothingToCopy)
            } else {
                None
            }
        };
        if p.exit_skipped.is_none() {
            p.sized_exit = wanted;
            (p.allowance.exit, p.fair_exit) =
                phase_share(&c.terms, side, excess, SLICE_EXIT, wanted)?;
        }
    }
    // The settler's exit, as the exit leg will leave the follower.
    let given = p.args.exit;
    if given != 0 && given <= p.allowance.exit {
        (p.holding, p.open) = sizing::after_exit(p.holding, p.open, u128::from(given))?;
        p.turnover = p
            .turnover
            .checked_add(sizing::notional_up(u128::from(given), price)?)
            .ok_or_else(overflow)?;
    }

    // Entry: every entry condition, the strategy read now and the slice's
    // own verdict at opening, sized at the follower's price.
    let Some(e) = legs.entry else {
        return Ok(());
    };
    if locked {
        p.entry_skipped = Some(CopySkipReason::LiquidationLock);
        return Ok(());
    }
    let gate = StrategyGate {
        strategy: &a.strategy,
        root: &a.vega_state,
        config: &a.protocol_config,
        follower_leads: p.leads,
        run_first_slot: c.run_first_slot,
    };
    p.entry_skipped = c.slice_skip.or_else(|| {
        follower::entry_skip(
            &p.f,
            &a.copy_config,
            &facts,
            e.side,
            p.args.mandate_version,
            p.holding,
            role.is_some(),
            Some(&gate),
        )
    });
    if p.entry_skipped.is_some() {
        return Ok(());
    }
    let equity = c
        .equity
        .ok_or_else(|| error!(CopyError::NonPositiveEquity))?;
    let leader_quantity = copyable_entry(
        e.leader_quantity,
        c.leader_quantity,
        c.leader_entry_quantity,
    );
    let (decision, _) = follower::size_entry(
        &p.f.mandate,
        &a.copy_config.ceilings,
        leader_quantity,
        equity,
        price,
        c.terms.lot,
        p.stored_open,
        p.open,
        p.turnover,
    )?;
    let q = match decision {
        CopyDecision::Skip => {
            p.entry_skipped = Some(CopySkipReason::NothingToCopy);
            return Ok(());
        }
        CopyDecision::Full(q) | CopyDecision::Partial(q) => q,
    };
    let sized = u64::try_from(q).map_err(|_| overflow())?;
    if !meets_minimum(sized, price, c.rules.min_notional) {
        p.entry_skipped = Some(CopySkipReason::BelowMinimum);
        return Ok(());
    }
    let (allowed, fair) = phase_share(&c.terms, side, excess, SLICE_ENTRY, sized)?;
    let held = position(&p.f.portfolio.state, c.market);
    let cap = c
        .rules
        .account_cap(c.max_oi_per_side, &p.group[TRADER].key());
    if !entry_within_cap(
        (held.quantity, held.basis_numerator),
        side,
        p.args.exit.min(p.allowance.exit),
        allowed,
        price,
        cap,
    )? {
        p.entry_skipped = Some(CopySkipReason::AccountMarketCap);
        return Ok(());
    }
    p.sized_entry = sized;
    (p.allowance.entry, p.fair_entry) = (allowed, fair);
    Ok(())
}

/// Whether a copied entry of `quantity` at `price` is at least the market's
/// minimum notional (`min_notional` USDaf atoms), compared unscaled so
/// nothing is rounded, as the fill path compares a signed order.
pub(crate) fn meets_minimum(quantity: u64, price: u64, min_notional: u64) -> bool {
    u128::from(quantity) * u128::from(price) >= u128::from(min_notional) * 1_000_000
}

/// Whether a follower holding `held` (quantity, basis numerator) in the slice
/// market stays within its per-account cap after its exit of `exit` and its
/// entry of `entry`, both on `side` at `price`, as the kernel will check it:
/// the position's entry notional rounded up, checked only when the entry
/// adds risk. The kernel may split the legs; each split reduction rounds the
/// removed basis toward zero, so up to one numerator unit per leg is added
/// before comparing, and the check never admits an entry the kernel would
/// refuse. `cap` of `None` is no cap.
pub(crate) fn entry_within_cap(
    held: (i128, i128),
    side: u8,
    exit: u64,
    entry: u64,
    price: u64,
    cap: Option<u64>,
) -> Result<bool> {
    let Some(cap) = cap else {
        return Ok(true);
    };
    if entry == 0 {
        return Ok(true);
    }
    let signed = |q: u64| -> i128 {
        if side == SIDE_BUY {
            i128::from(q)
        } else {
            -i128::from(q)
        }
    };
    let leg = |p: crate::clearing::CashPosition, q: u64| {
        if q == 0 {
            return Ok(p);
        }
        crate::clearing::apply_leg(p, signed(q), i128::from(price))
            .map(|(next, _)| next)
            .map_err(|_| overflow())
    };
    let start = crate::clearing::CashPosition {
        cash_numerator: 0,
        quantity: held.0,
        basis_numerator: held.1,
    };
    let after_exit = leg(start, exit)?;
    let after_entry = leg(after_exit, entry)?;
    if !crate::clearing_core::increases(after_exit.quantity, after_entry.quantity)? {
        return Ok(true);
    }
    let rounding = i128::try_from(MAX_CHUNK_LEGS).map_err(|_| overflow())?;
    let basis = after_entry
        .basis_numerator
        .checked_abs()
        .and_then(|b| b.checked_add(rounding))
        .ok_or_else(overflow)?;
    Ok(crate::clearing_core::atoms_up(basis)? <= cap)
}

/// Adds a follower's sized exit and entry to the demand seen on its side.
fn add_demand(seen: &mut [[u64; 2]; 2], p: &Plan) -> Result<()> {
    let Some(side) = p.side else {
        return Ok(());
    };
    let row = &mut seen[usize::from(side)];
    row[SLICE_EXIT] = row[SLICE_EXIT]
        .checked_add(p.sized_exit)
        .ok_or_else(overflow)?;
    row[SLICE_ENTRY] = row[SLICE_ENTRY]
        .checked_add(p.sized_entry)
        .ok_or_else(overflow)?;
    Ok(())
}

/// Why a follower's exit and entry fell short, beyond its own checks: an
/// exit given less than it mirrors did not reduce the holding in full
/// (`NotAllocated` below its fair share, else `NoLiquidity`: the slice's
/// capacity ran out); an entry given less than its fair share was
/// under-allocated. One rule for followers with and without legs, so a
/// shortfall always counts as a divergence.
fn shortfall(p: &Plan) -> (Option<CopySkipReason>, Option<CopySkipReason>) {
    let (exit, entry) = (p.args.exit, p.args.entry);
    let exit_skipped = p.exit_skipped.or(if exit < p.sized_exit {
        Some(if exit < p.fair_exit {
            CopySkipReason::NotAllocated
        } else {
            CopySkipReason::NoLiquidity
        })
    } else {
        None
    });
    let entry_skipped = p.entry_skipped.or(if entry < p.fair_entry {
        Some(CopySkipReason::NotAllocated)
    } else {
        None
    });
    (exit_skipped, entry_skipped)
}

/// Records a follower that runs no leg: its cursor and skip trail, and
/// `CopyFollowerSkipped`. A mandate of another accounting domain is not
/// written.
#[inline(never)]
fn finish_skipped(p: &mut Plan, c: &Chunk, strategy_fill: Pubkey) -> Result<()> {
    let mandate = p.group[MANDATE].key();
    let trader = p.group[TRADER].key();
    let (exit_skipped, entry_skipped) = shortfall(p);
    let reason = p
        .allowance
        .skip
        .or(entry_skipped)
        .or(exit_skipped)
        .unwrap_or(CopySkipReason::NothingToCopy);
    let keeps_cursor = matches!(
        p.allowance.skip,
        Some(CopySkipReason::Domain)
            | Some(CopySkipReason::LiquidationHold)
            | Some(CopySkipReason::LiquidationLock)
    );
    if !keeps_cursor {
        let diverged = match p.allowance.skip {
            Some(CopySkipReason::Revoked) => false,
            Some(_) => true,
            None => {
                exit_skipped.is_some()
                    || entry_skipped.is_some_and(|r| r != CopySkipReason::NothingToCopy)
            }
        };
        follower::advance_cursor(&mut p.f.mandate, c.sequence, diverged);
        p.f.mandate.exit(&crate::ID)?;
    }
    if matches!(
        p.allowance.skip,
        Some(CopySkipReason::LiquidationHold) | Some(CopySkipReason::LiquidationLock)
    ) {
        follower::record_skip(&mut p.f.mandate, c.sequence);
        p.f.mandate.exit(&crate::ID)?;
    }
    emit!(CopyFollowerSkipped {
        strategy_fill,
        mandate,
        trader_account: trader,
        sequence: c.sequence,
        reason,
        exit_skipped,
        exit_slippage_bps: p.exit_slippage_bps,
    });
    Ok(())
}

fn opposite(side: u8) -> u8 {
    if side == SIDE_BUY {
        SIDE_SELL
    } else {
        SIDE_BUY
    }
}

/// What the leg check reads of one follower: its side in the slice (`None`
/// when it has nothing to trade), the quantities the settler gives it, and
/// its wallet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LegParty {
    pub(crate) side: Option<u8>,
    pub(crate) exit: u64,
    pub(crate) entry: u64,
    pub(crate) owner: Pubkey,
}

/// What the leg check reads of one chunk maker: what is left of its
/// reservation and its wallet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LegMaker {
    pub(crate) available: u64,
    pub(crate) owner: Pubkey,
}

/// One leg in the order it runs, with its counterparty's share of it: a
/// follower on the other side fills its exit first, then its entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RunLeg {
    pub(crate) follower: usize,
    pub(crate) counter: Counter,
    pub(crate) phase: Phase,
    pub(crate) quantity: u64,
    /// Of `quantity`, what goes to a follower counterparty's exit, then its
    /// entry (both 0 for a maker).
    pub(crate) counter_exit: u64,
    pub(crate) counter_entry: u64,
}

/// The chunk's legs checked and in run order, with what they use.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LegPlan {
    pub(crate) run: Vec<RunLeg>,
    /// Base atoms crossed between followers.
    pub(crate) cross: u64,
    /// Per phase, what the lead-side followers take, and what the followers
    /// on the other side give.
    pub(crate) lead_used: [u64; 2],
    pub(crate) counter_used: [u64; 2],
    /// Per chunk maker, base atoms used.
    pub(crate) maker_use: Vec<u64>,
}

fn phase_index(p: Phase) -> usize {
    match p {
        Phase::Exit => SLICE_EXIT,
        Phase::Entry => SLICE_ENTRY,
    }
}

/// Step 5: every leg joins a follower on the lead side (the excess side, or
/// the buy side of a balanced slice) with a follower on the other side or,
/// when the slice has an excess side, a maker; each lead follower's legs sum
/// to its exit and entry, its exit legs listed before its entry legs; each
/// follower on the other side is only ever a counterparty, its legs summing
/// to its exit plus entry; each maker is used, within `makers[k]` (what is
/// left of its reservation). Anything else is `LegInvalid`. A leg whose two
/// sides belong to one wallet is `SelfTrade`: a wallet may copy a strategy
/// from one account and fade it from another, but the two never cross, and a
/// follower never meets its own wallet's order. Legs run every exit first,
/// then every entry, each in the order listed.
pub(crate) fn check_legs(
    lead: u8,
    has_excess: bool,
    followers: &[LegParty],
    makers: &[LegMaker],
    legs: &[ChunkLeg],
) -> Result<LegPlan> {
    let bad = || error!(CopyError::LegInvalid);
    let n = followers.len();
    let other = opposite(lead);
    let mut lead_sum = vec![[0u64; 2]; n];
    let mut counter_sum = vec![0u64; n];
    let mut entered = vec![false; n];
    let mut maker_use = vec![0u64; makers.len()];
    for l in legs {
        let i = usize::from(l.follower);
        let f = followers.get(i).ok_or_else(bad)?;
        require!(
            l.quantity != 0 && f.side == Some(lead),
            CopyError::LegInvalid
        );
        match l.phase {
            Phase::Exit => require!(!entered[i], CopyError::LegInvalid),
            Phase::Entry => entered[i] = true,
        }
        let sum = &mut lead_sum[i][phase_index(l.phase)];
        *sum = sum.checked_add(l.quantity).ok_or_else(overflow)?;
        match l.counter {
            Counter::Follower(j) => {
                let j = usize::from(j);
                let c = followers.get(j).ok_or_else(bad)?;
                require!(c.side == Some(other), CopyError::LegInvalid);
                require!(c.owner != f.owner, CopyError::SelfTrade);
                counter_sum[j] = counter_sum[j]
                    .checked_add(l.quantity)
                    .ok_or_else(overflow)?;
            }
            Counter::Maker(k) => {
                let k = usize::from(k);
                require!(has_excess && k < makers.len(), CopyError::LegInvalid);
                require!(makers[k].owner != f.owner, CopyError::SelfTrade);
                maker_use[k] = maker_use[k].checked_add(l.quantity).ok_or_else(overflow)?;
            }
        }
    }
    for (i, f) in followers.iter().enumerate() {
        let total = f.exit.checked_add(f.entry).ok_or_else(overflow)?;
        let ok = if f.side == Some(lead) {
            lead_sum[i] == [f.exit, f.entry] && counter_sum[i] == 0
        } else if f.side == Some(other) {
            counter_sum[i] == total
        } else {
            total == 0
        };
        require!(ok, CopyError::LegInvalid);
    }
    for (used, m) in maker_use.iter().zip(makers) {
        require!(*used != 0 && *used <= m.available, CopyError::LegInvalid);
    }
    // Run order: every exit, then every entry, each as listed. A follower on
    // the other side fills its exit first, so its own exit precedes its
    // entry too.
    let mut left_exit: Vec<u64> = followers.iter().map(|f| f.exit).collect();
    let mut run = Vec::with_capacity(legs.len());
    let (mut cross, mut lead_used, mut counter_used) = (0u64, [0u64; 2], [0u64; 2]);
    for phase in [Phase::Exit, Phase::Entry] {
        for l in legs.iter().filter(|l| l.phase == phase) {
            let mut r = RunLeg {
                follower: usize::from(l.follower),
                counter: l.counter,
                phase,
                quantity: l.quantity,
                counter_exit: 0,
                counter_entry: 0,
            };
            if let Counter::Follower(j) = l.counter {
                let j = usize::from(j);
                r.counter_exit = left_exit[j].min(l.quantity);
                r.counter_entry = l
                    .quantity
                    .checked_sub(r.counter_exit)
                    .ok_or_else(overflow)?;
                left_exit[j] = left_exit[j]
                    .checked_sub(r.counter_exit)
                    .ok_or_else(overflow)?;
                cross = cross.checked_add(l.quantity).ok_or_else(overflow)?;
                for (used, q) in counter_used
                    .iter_mut()
                    .zip([r.counter_exit, r.counter_entry])
                {
                    *used = used.checked_add(q).ok_or_else(overflow)?;
                }
            }
            let used = &mut lead_used[phase_index(phase)];
            *used = used.checked_add(l.quantity).ok_or_else(overflow)?;
            run.push(r);
        }
    }
    Ok(LegPlan {
        run,
        cross,
        lead_used,
        counter_used,
        maker_use,
    })
}

/// One leg's prices: the counterparty's (the maker slot) and the lead
/// follower's (the taker slot), and the gap it adds to the residual.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LegPrice {
    pub(crate) counter: u64,
    pub(crate) lead: u64,
    pub(crate) gap: i128,
}

/// A leg's prices from the parties' roles, never from an argument: a
/// follower at its side's price, a maker at its own signed price. Each is
/// held to the market's fill band around the index (`band_bps`, the rules'
/// `max_fill_deviation_bps`), as any fill is.
pub(crate) fn leg_price(
    lead_side: u8,
    lead: u64,
    counter: u64,
    quantity: u64,
    index: u64,
    band_bps: u16,
) -> Result<LegPrice> {
    for p in [lead, counter] {
        require!(
            u128::from(p.abs_diff(index)) * 10_000 <= u128::from(index) * u128::from(band_bps),
            VegaError::InvalidOracle
        );
    }
    let (buyer, seller) = if lead_side == SIDE_BUY {
        (lead, counter)
    } else {
        (counter, lead)
    };
    Ok(LegPrice {
        counter,
        lead,
        gap: leg_gap(quantity, buyer, seller)?,
    })
}

fn leg_prices_of(
    run: &[RunLeg],
    plans: &[Box<Plan>],
    makers: &[Box<Maker>],
    c: &Chunk,
) -> Result<Vec<LegPrice>> {
    run.iter()
        .map(|r| {
            let lead = &plans[r.follower];
            let counter = match r.counter {
                Counter::Follower(j) => plans[usize::from(j)].allowance.price,
                Counter::Maker(k) => makers[usize::from(k)].stored.price,
            };
            // A lead follower always has a side (checked with the legs).
            let side = lead.side.ok_or_else(|| error!(CopyError::LegInvalid))?;
            leg_price(
                side,
                lead.allowance.price,
                counter,
                r.quantity,
                c.current.index,
                c.rules.max_fill_deviation_bps,
            )
        })
        .collect()
}

/// The slice residual after a chunk's gaps, and what the chunk holds from
/// free USDaf while its legs run (`held`, every positive gap) and releases
/// after (`released`, every negative one).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Gaps {
    pub(crate) residual: i128,
    pub(crate) held: u128,
    pub(crate) released: u128,
}

/// Step 7: the slice's residual with every gap of the chunk may not go below
/// zero (`PriceResidual`). A leg priced above the slice price (a maker
/// dearer than the average) has a negative gap that the slice's earlier
/// positive gaps cover; the slice as a whole never pays a follower's price
/// from the venue. Checked from the legs' prices before any leg runs.
pub(crate) fn residual_check(residual: i128, prices: &[LegPrice]) -> Result<Gaps> {
    let mut g = Gaps {
        residual,
        held: 0,
        released: 0,
    };
    for p in prices {
        g.residual = g.residual.checked_add(p.gap).ok_or_else(overflow)?;
        let size = p.gap.unsigned_abs();
        if p.gap >= 0 {
            g.held = g.held.checked_add(size).ok_or_else(overflow)?;
        } else {
            g.released = g.released.checked_add(size).ok_or_else(overflow)?;
        }
    }
    require!(g.residual >= 0, CopyError::PriceResidual);
    Ok(g)
}

/// The accounts after the parties' groups, shared by every leg
/// (`party_tail`); a tail of the wrong length is `SliceAccounts`.
fn shared_tail<'info>(
    tail: &'info [AccountInfo<'info>],
    current: Pubkey,
    flags: (bool, u8),
    parties: &[TailParty],
) -> Result<Tail<'info>> {
    shared_tail_with(tail, current, flags, parties, || {
        error!(CopyError::SliceAccounts)
    })
}

/// One slot of a leg: the party's settled accounts.
struct Slot<'a, 'info> {
    cash: &'a mut Account<'info, FundingCash>,
    portfolio: &'a mut Account<'info, FundingPortfolio>,
    settlement: &'a mut Account<'info, FundingSettlement>,
    collateral: &'a FundingCollateral,
    trader: Pubkey,
    /// The party's liquidation event, for a locked follower whose exit the
    /// chunk mirrors.
    event: Option<&'info AccountInfo<'info>>,
}

impl<'a, 'info> Slot<'a, 'info> {
    fn follower(f: &'a mut Follower<'info>, event: Option<&'info AccountInfo<'info>>) -> Self {
        Slot {
            trader: f.trader.key(),
            cash: &mut f.cash,
            portfolio: &mut f.portfolio,
            settlement: &mut f.settlement,
            collateral: &f.collateral,
            event,
        }
    }
}

/// What one leg did for each slot (maker slot, then taker slot): the realized
/// result before fees (cash units), the fee (whole USD atoms; 0 for a
/// rebate) and the whole share atoms it cost (0 for a rebate), the share
/// units taken for the slot's loss and paid for its gain, and the leg's
/// price gap (cash numerator units). The fee is the whole
/// charge, and none of it ever leaves cash negative: `stage_fees` defers
/// only the part a side that does not increase its risk cannot pay, and only
/// into one of its queued pending gains that can hold it (a fee part taken
/// from that gain when it is paid); every other part is debited from cash by
/// `debit`, which refuses the leg (`ClearingError::Health`, so the whole
/// chunk) rather than take cash below zero. Charged to cash plus deferred
/// against a queued gain is always the charge.
pub(crate) struct LegResult {
    pub(crate) pnl: [i128; 2],
    pub(crate) fee: [u64; 2],
    pub(crate) fee_atoms: [u64; 2],
    pub(crate) loss_shares: [u128; 2],
    pub(crate) paid_shares: [u128; 2],
    pub(crate) gap: i128,
}

/// One leg through the fill kernel with the three settlement phases, as an
/// ordinary bound fill: the maker slot at `fields.price`, the taker slot at
/// `fields.peer_price`, authorized as a mandate copy leg.
#[inline(never)]
fn run_kernel_leg<'info>(
    a: &mut SettleCopyChunk<'info>,
    c: &Chunk,
    tail: &Tail<'info>,
    round: Option<&'info AccountInfo<'info>>,
    m: Slot<'_, 'info>,
    t: Slot<'_, 'info>,
    fields: ExecutionFields,
) -> Result<LegResult> {
    let counts = a.protocol_config.collateral_margin;
    let recognition = a.protocol_config.collateral_recognition;
    let union = market_union(&m.portfolio.state, &t.portfolio.state, c.market)?;
    let (triples, margin) = tail.leg(
        &union,
        (m.trader, m.collateral),
        (t.trader, t.collateral),
        (counts, recognition),
    )?;
    let (markets, indices) = load_markets(
        c.current,
        c.funding_index,
        &union,
        &triples,
        c.root,
        c.pool,
        c.epoch,
        c.now,
    )?;
    let mut ph = PhaseState::boxed(
        &m.settlement,
        &t.settlement,
        &a.settlement_ledger,
        a.vault_ledger.total_deposited,
        a.vega_state.total_fees_collected,
        c.leg_rate()?,
    );
    ph.collateral = FillCollateral::new(counts, recognition, m.collateral, t.collateral);
    // An exit-only chunk in Alarm runs at the read: it pays no queued gain
    // (they wait for a Valid reading), as a path that releases value would
    // refuse an Alarm.
    ph.hold_gains = c.read.state_code() == RATE_ALARM;
    ph.collateral.load(
        c.root,
        c.settlement_mint,
        [m.trader, t.trader],
        &margin,
        c.now,
    )?;
    // A locked party carries its event only as a follower whose exit the
    // chunk mirrors: that leg must only reduce (`EventLocked`) and lowers the
    // event's demand after the kernel. Any other locked party is refused
    // (`EventLocked` for added risk, else `DemandStale`); the settler leaves
    // it out.
    let market = a.perp_market.key();
    let maker_buys = fields.maker_side == crate::instructions::settlement::auth::order::SIDE_BUY;
    let mut demand: [Option<(LockedParty, &'info AccountInfo<'info>, i128)>; 2] = [None, None];
    for (i, (slot, buys)) in [(&m, maker_buys), (&t, !maker_buys)]
        .into_iter()
        .enumerate()
    {
        let held = crate::clearing_core::position(&slot.portfolio.state, market).quantity;
        match (slot.event, round) {
            (Some(event), Some(_)) if slot.cash.liquidation_event_seq != 0 => {
                require_locked_leg_reduces(slot.cash, held, buys, fields.size)?;
                let before = cash_value(slot.cash, c.leg_rate()?)?;
                demand[i] = Some((
                    LockedParty {
                        trader_account: slot.trader,
                        event_seq: slot.cash.liquidation_event_seq,
                    },
                    event,
                    before,
                ));
            }
            _ => refuse_locked_leg(slot.cash, held, buys, fields.size)?,
        }
    }
    let mut pair = FundedPairAccounts {
        vega_state: &mut a.vega_state,
        perp_market: &mut a.perp_market,
        maker_cash: &mut *m.cash,
        maker_portfolio: &mut *m.portfolio,
        taker_cash: &mut *t.cash,
        taker_portfolio: &mut *t.portfolio,
        pool: &mut a.pool,
        book: &mut a.book,
        vault_ledger: &a.vault_ledger,
    };
    let outcome = execute_funded_kernel(
        &mut pair,
        fields,
        &[],
        3,
        false,
        c.current,
        &markets,
        &indices,
        c.funding_index,
        None,
        None,
        ExecutionMode::MandateCopyLeg(&mut ph),
    )?;
    // A locked follower's mirrored exit: the fill's delta into its event's
    // snapshot and its demand lowered to the live size, as a pair fill does;
    // a snapshot that cannot take the delta is voided (`health_seq`).
    if let Some(round) = round {
        let lot = a.perp_market.min_order_size;
        for (i, d) in demand.into_iter().enumerate() {
            let Some((party, event, before)) = d else {
                continue;
            };
            let (portfolio, cash) = if i == 0 {
                (&m.portfolio, &mut *m.cash)
            } else {
                (&t.portfolio, &mut *t.cash)
            };
            let x = crate::clearing_core::position(&portfolio.state, market);
            let after = cash_value(cash, c.leg_rate()?)?;
            let fill = OwnFill {
                quantity: x.quantity,
                basis: x.basis_numerator,
                cash_delta: after.checked_sub(before).ok_or_else(overflow)?,
                rate: c.leg_rate()?,
                shares: cash.shares,
            };
            if !lower_demand(party, event, round, &c.pool, &market, lot, fill)? {
                cash.bump_health_seq()?;
            }
        }
    }
    let (maker_loss, taker_loss) = (ph.maker.recorded_loss, ph.taker.recorded_loss);
    let (maker_gain, taker_gain) = (ph.maker.pending_gain()?, ph.taker.pending_gain()?);
    let fee_part = |x: &FundingSettlement, gain: u128| -> Result<u128> {
        x.pending_total()?.checked_sub(gain).ok_or_else(overflow)
    };
    emit!(FundingSettlementApplied {
        pool: c.pool,
        perp_market: c.market,
        maker: m.trader,
        taker: t.trader,
        maker_pnl: ph.report.pnl[0],
        taker_pnl: ph.report.pnl[1],
        maker_paid: ph.report.paid[0],
        taker_paid: ph.report.paid[1],
        maker_pending_gain: maker_gain,
        taker_pending_gain: taker_gain,
        maker_pending_loss: maker_loss,
        taker_pending_loss: taker_loss,
        head_ticket: ph.ledger.head_ticket,
        next_ticket: ph.ledger.next_ticket,
        maker_pending_fee: fee_part(&ph.maker, maker_gain)?,
        taker_pending_fee: fee_part(&ph.taker, taker_gain)?,
        rate: ph.rated.rate,
        maker_loss_shares: ph.rated.loss_shares[0],
        taker_loss_shares: ph.rated.loss_shares[1],
        maker_paid_shares: ph.rated.paid_shares[0],
        taker_paid_shares: ph.rated.paid_shares[1],
        maker_queued_fee_atoms: ph.report.queued_fee_atoms[0],
        taker_queued_fee_atoms: ph.report.queued_fee_atoms[1],
    });
    let pnl = ph.report.pnl;
    let (fee_atoms, loss_shares, paid_shares) = (
        ph.report.fee_atoms,
        ph.rated.loss_shares,
        ph.rated.paid_shares,
    );
    let PhaseState {
        maker,
        taker,
        ledger,
        ..
    } = *ph;
    **m.settlement = maker;
    **t.settlement = taker;
    **a.settlement_ledger = ledger;
    let fees = charges_priced(
        &outcome.fees,
        fields.size,
        fields.price,
        fields.peer_price,
        fields.maker_fee_role,
    )?;
    Ok(LegResult {
        pnl,
        fee: [
            if fees.maker_rebate {
                0
            } else {
                fees.maker_slot
            },
            fees.taker_slot,
        ],
        // The maker slot's atoms are a rebate paid out of the reserve when
        // the leg has one; the slot then paid nothing. Only a maker leg at a
        // negative maker fee earns one, and its maker slot is the slice
        // maker, whose result no follower adds (a maker leg adds slot 1; a
        // cross leg charges both slots the taker fee), so a follower never
        // counts a rebate as atoms it paid.
        fee_atoms: [
            if fees.maker_rebate { 0 } else { fee_atoms[0] },
            fee_atoms[1],
        ],
        loss_shares,
        paid_shares,
        gap: outcome.price_gap_numerator,
    })
}

/// Two distinct elements of `v`, mutably.
fn pair_mut<T>(v: &mut [T], i: usize, j: usize) -> (&mut T, &mut T) {
    if i < j {
        let (a, b) = v.split_at_mut(j);
        (&mut a[i], &mut b[0])
    } else {
        let (a, b) = v.split_at_mut(i);
        (&mut b[0], &mut a[j])
    }
}

/// A crossing between two followers: the follower on the other side in the
/// maker slot at its price (the midpoint), the lead follower in the taker
/// slot at its own (the slice price on the excess side). Both took
/// liquidity from the slice, so both pay the taker fee and neither earns a
/// rebate; neither signed a leverage, so the market's initial margin
/// applies to both.
#[inline(never)]
fn run_cross_leg<'info>(
    a: &mut SettleCopyChunk<'info>,
    c: &Chunk,
    tail: &Tail<'info>,
    round: Option<&'info AccountInfo<'info>>,
    plans: &mut [Box<Plan<'info>>],
    leg: &RunLeg,
    price: LegPrice,
) -> Result<()> {
    let Counter::Follower(j) = leg.counter else {
        return err!(CopyError::LegInvalid);
    };
    let (lead, counter) = pair_mut(plans, leg.follower, usize::from(j));
    let counter_side = counter.side.ok_or_else(|| error!(CopyError::LegInvalid))?;
    let fields = ExecutionFields {
        size: leg.quantity,
        price: price.counter,
        peer_price: price.lead,
        maker_fee_role: FeeRole::Taker,
        maker_side: counter_side,
        maker_mode: MARGIN_CROSS,
        peer_mode: MARGIN_CROSS,
        maker_im_bps: 0,
        peer_im_bps: 0,
    };
    let (counter_event, lead_event) = (counter.event, lead.event);
    let r = run_kernel_leg(
        a,
        c,
        tail,
        round,
        Slot::follower(&mut counter.f, counter_event),
        Slot::follower(&mut lead.f, lead_event),
        fields,
    )?;
    // The kernel's gap is the one the residual check counted.
    require!(r.gap == price.gap, CopyError::PriceResidual);
    for (p, slot) in [(&mut **counter, 0), (&mut **lead, 1)] {
        p.add_leg(&r, slot)?;
    }
    Ok(())
}

/// One of the slice's makers used by the chunk, bound and checked.
struct Maker<'info> {
    slot: usize,
    stored: SliceMaker,
    order: SignedOrder,
    digest: [u8; 32],
    im_bps: u16,
    trader: Box<Account<'info, TraderAccount>>,
    cash: Box<Account<'info, FundingCash>>,
    portfolio: Box<Account<'info, FundingPortfolio>>,
    settlement: Box<Account<'info, FundingSettlement>>,
    collateral: Box<Account<'info, FundingCollateral>>,
    /// Base atoms this chunk has staged on the order so far.
    used: u64,
}

/// Step 3, per maker: the group is the reserved maker's (its trader account
/// and canonical accounts, the fill path's account checks), the order is the
/// reserved one (its digest under this root, pool and market equals the
/// stored digest, which binds price, side and size to the signature verified
/// when it was reserved), the order may still fill (`authenticate`: agent
/// active, nonce above both watermarks; not expired), and nobody filled it
/// since: its filled size on chain is the reserved prior plus what this
/// slice used (`SliceMakerMoved`). One order reserved by two slices fills
/// for whichever slice's chunk lands first; the other then finds it moved.
#[inline(never)]
fn load_maker<'info>(
    a: &SettleCopyChunk<'info>,
    c: &Chunk,
    m: &ChunkMaker,
    group: &'info [AccountInfo<'info>],
) -> Result<Box<Maker<'info>>> {
    let s = &a.copy_slice;
    let slot = usize::from(m.slot);
    require!(slot < usize::from(s.maker_count), CopyError::SliceBinding);
    let stored = *s.makers[slot];
    let bad: fn() -> Error = || error!(ClearingError::Binding);
    for (i, ai) in group.iter().enumerate() {
        let writable = matches!(i, M_CASH | M_PORTFOLIO | M_SETTLEMENT);
        require!(
            ai.is_writable == writable && !ai.executable,
            ClearingError::Binding
        );
    }
    let trader = boxed::<TraderAccount>(&group[M_TRADER])?;
    let t = group[M_TRADER].key();
    require_keys_eq!(t, stored.trader_account, CopyError::SliceBinding);
    let (key, bump) = Pubkey::find_program_address(
        &[
            TRADER_SEED,
            trader.owner.as_ref(),
            &trader.account_index.to_le_bytes(),
        ],
        &crate::ID,
    );
    require!(
        key == t && trader.bump == bump && trader.vega_state == c.root,
        ClearingError::Binding
    );
    let auth = boxed::<AgentAuth>(&group[M_AUTH])?;
    let (key, bump) = Pubkey::find_program_address(
        &[AGENT_AUTH_SEED, auth.trader.as_ref(), auth.agent.as_ref()],
        &crate::ID,
    );
    require!(
        key == group[M_AUTH].key() && auth.bump == bump && auth.trader == trader.owner,
        ClearingError::Binding
    );
    let order = expand_order(
        &m.order,
        market_name(&a.perp_market)?,
        trader.owner,
        trader.account_index,
        auth.agent,
    );
    let digest = funding_domain_digest(
        &a.vega_state.to_account_info(),
        (&c.pool, &a.pool),
        &c.market,
        &order,
    )?;
    require!(
        digest == stored.digest && order.agent == stored.agent && order.nonce == stored.nonce,
        CopyError::SliceBinding
    );
    admission::authenticate(&order, &trader, &auth, &group[M_NONCE], c.root, c.now)?;
    validate_order(&order, c.now, 0)?;

    let Party {
        cash,
        portfolio,
        settlement,
        collateral,
    } = load_party(
        [
            &group[M_CASH],
            &group[M_PORTFOLIO],
            &group[M_SETTLEMENT],
            &group[M_COLLATERAL],
        ],
        c.pool,
        c.epoch,
        t,
        false,
        bad,
    )?;
    validate_funded(&portfolio)?;

    let (_, filled) = order_prior(
        &portfolio.state,
        order.agent,
        order.nonce,
        order.size,
        order.expiry,
        digest,
    )?;
    let expected = stored
        .prior
        .checked_add(stored.consumed)
        .ok_or_else(overflow)?;
    require!(filled == expected, CopyError::SliceMakerMoved);
    let im_bps = admission::admit_semantics(&order, &a.perp_market)?;
    Ok(Box::new(Maker {
        slot,
        stored,
        order,
        digest,
        im_bps,
        trader,
        cash,
        portfolio,
        settlement,
        collateral,
        used: 0,
    }))
}

/// A maker leg: `quantity` more of the maker's reserved order is staged with
/// the fill path's order checks (reduce-only against its position, TIF
/// progress from the expected prior, its execution history), then the maker
/// settles in the maker slot at its own signed price with its own fee or
/// rebate, and the excess-side follower in the taker slot at the slice
/// price. While new orders are paused, the kernel refuses a leg that
/// increases the maker, as for any fill.
#[inline(never)]
fn run_maker_leg<'info>(
    a: &mut SettleCopyChunk<'info>,
    c: &Chunk,
    tail: &Tail<'info>,
    round: Option<&'info AccountInfo<'info>>,
    m: &mut Maker<'info>,
    lead: &mut Plan<'info>,
    leg: &RunLeg,
    price: LegPrice,
) -> Result<()> {
    // Reserved makers rest (GTC), so this binds nothing today; it keeps the
    // chunk on the rule every maker call site applies.
    crate::instructions::settlement::auth::settle_order::assert_ioc_lifetime(
        &m.order,
        c.now,
        c.rules.max_ioc_lifetime_secs,
    )?;
    let p = &mut m.portfolio.state;
    admission::assert_reduce_only_quantity(
        m.order.reduce_only,
        position(p, c.market).quantity,
        m.order.side,
        leg.quantity,
    )?;
    let prior = m
        .stored
        .prior
        .checked_add(m.stored.consumed)
        .and_then(|v| v.checked_add(m.used))
        .ok_or_else(overflow)?;
    let (i, consumed) =
        admission::stage_order_at_prior(p, &m.order, leg.quantity, m.digest, prior)?;
    crate::clearing_lifecycle::record(
        p,
        &m.order,
        c.market,
        m.digest,
        consumed.filled_size,
        c.now,
    )?;
    p.orders[i] = consumed;
    p.order_count = p.order_count.max((i + 1) as u8);
    m.used = m.used.checked_add(leg.quantity).ok_or_else(overflow)?;

    let fields = ExecutionFields {
        size: leg.quantity,
        price: price.counter,
        peer_price: price.lead,
        maker_fee_role: FeeRole::Maker,
        maker_side: m.order.side,
        maker_mode: MARGIN_CROSS,
        peer_mode: MARGIN_CROSS,
        maker_im_bps: m.im_bps,
        peer_im_bps: 0,
    };
    let slot = Slot {
        trader: m.trader.key(),
        cash: &mut m.cash,
        portfolio: &mut m.portfolio,
        settlement: &mut m.settlement,
        collateral: &m.collateral,
        event: None,
    };
    let lead_event = lead.event;
    let r = run_kernel_leg(
        a,
        c,
        tail,
        round,
        slot,
        Slot::follower(&mut lead.f, lead_event),
        fields,
    )?;
    require!(r.gap == price.gap, CopyError::PriceResidual);
    lead.add_leg(&r, 1)
}

impl Plan<'_> {
    /// Adds slot `slot` of a leg's result to the follower's totals.
    fn add_leg(&mut self, r: &LegResult, slot: usize) -> Result<()> {
        self.pnl = self.pnl.checked_add(r.pnl[slot]).ok_or_else(overflow)?;
        self.fee = self.fee.checked_add(r.fee[slot]).ok_or_else(overflow)?;
        self.fee_atoms = self
            .fee_atoms
            .checked_add(r.fee_atoms[slot])
            .ok_or_else(overflow)?;
        self.loss_shares = self
            .loss_shares
            .checked_add(r.loss_shares[slot])
            .ok_or_else(overflow)?;
        self.paid_shares = self
            .paid_shares
            .checked_add(r.paid_shares[slot])
            .ok_or_else(overflow)?;
        Ok(())
    }
}

/// Records a follower whose legs ran: its holding and open notional, P&L,
/// turnover, copy position and cursor (`finish_follower_records`), and
/// `CopyFollowerSettled`. A follower given less than its fair share, or an
/// exit short of what it mirrors, has diverged and is counted. Returns the
/// change of its position.
#[inline(never)]
fn finish_settled<'info>(
    a: &SettleCopyChunk<'info>,
    p: &mut Plan<'info>,
    c: &Chunk,
    strategy_fill: Pubkey,
) -> Result<i128> {
    let side = p.side.ok_or_else(|| error!(CopyError::LegInvalid))?;
    let price = p.allowance.price;
    let (exit, entry) = (p.args.exit, p.args.entry);
    // The exit is already in the holding (`follower_allowance`).
    if entry != 0 {
        let added = sizing::notional_up(u128::from(entry), price)?;
        (p.holding, p.open) =
            sizing::after_entry(p.holding, p.open, side, u128::from(entry), added)?;
        p.turnover = p.turnover.checked_add(added).ok_or_else(overflow)?;
    }
    let actual_after = position(&p.f.portfolio.state, c.market).quantity;
    (p.holding, p.open) = sizing::clamp_to_actual(p.holding, p.open, actual_after)?;
    let (exit_skipped, entry_skipped) = shortfall(p);
    let diverged =
        exit_skipped.is_some() || entry_skipped.is_some_and(|r| r != CopySkipReason::NothingToCopy);
    follower::advance_cursor(&mut p.f.mandate, c.sequence, diverged);
    let mandate_key = p.group[MANDATE].key();
    let trader_key = p.group[TRADER].key();
    let payer = a.settler.to_account_info();
    let system = a.system_program.to_account_info();
    let result = follower::finish_follower_records(
        &mut p.f,
        &FollowerResult {
            holding: p.holding,
            open: p.open,
            stored_open: p.stored_open,
            pnl: p.pnl,
            fee: p.fee,
            window_start: p.window_start,
            turnover: p.turnover,
        },
        mandate_key,
        trader_key,
        c.market_index,
        c.slot,
        a.copy_config.ceilings.turnover_window_secs,
        &payer,
        &system,
    )?;
    // A follower with legs was planned with the leader's legs.
    let intent = p
        .legs
        .map(|l| l.intent)
        .ok_or_else(|| error!(CopyError::LegInvalid))?;
    emit!(CopyFollowerSettled {
        strategy_fill,
        mandate: mandate_key,
        trader_account: trader_key,
        sequence: c.sequence,
        intent,
        price,
        index_price: c.current.index,
        exit_quantity: exit,
        exit_skipped,
        exit_slippage_bps: p.exit_slippage_bps,
        entry_quantity: entry,
        entry_partial: entry != 0 && entry < p.sized_entry,
        entry_skipped,
        pnl: result,
        fee: p.fee,
        attributed_after: p.holding,
        slice_price: price,
        excess: p.allowance.excess,
        allowed_exit: p.allowance.exit,
        allowed_entry: p.allowance.entry,
        rate: c.event_rate(),
        fee_atoms: p.fee_atoms,
        loss_shares: p.loss_shares,
        paid_shares: p.paid_shares,
        rate_state: c.read.state_code(),
    });
    actual_after
        .checked_sub(p.actual_before)
        .ok_or_else(overflow)
}

/// Every leg moved equal and opposite quantity: the followers' and the
/// makers' summed position change (`moved`) nets to zero and the book stays
/// flat (`CopyError::ExposureMismatch`). A backstop, unreachable by
/// construction: the kernel moves both sides of every leg.
pub(crate) fn require_flat_exposure(moved: i128, book_quantity: i128) -> Result<()> {
    require!(
        moved == 0 && book_quantity == 0,
        CopyError::ExposureMismatch
    );
    Ok(())
}

#[cfg(test)]
mod tests;
