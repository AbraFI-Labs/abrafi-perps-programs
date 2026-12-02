//! Copy-trading accounts: the follower's mandate, the protocol copy ceilings,
//! each leader's published strategy, each leader's record sequence, the shared
//! record of a leader order, and each mandate's attributed position per market.
//!
//! `settle_strategy_fill` writes `StrategyFill` and numbers each new run in
//! the leader's `Strategy::runs`; `open_copy_slice` writes `CopyLeader`,
//! marks the run opened in `Strategy::runs` and moves the run from
//! `StrategyFill` to its `CopySlice`;
//! `settle_copy_chunk` writes `CopyPosition` and the mandate's progress
//! fields; the owner's instructions write the
//! mandate terms; the leader's instructions write the `Strategy` lifecycle and
//! the config authority writes `CopyConfig` and the strategy's moderation hold.
//! `CopySlice` holds one slice's plan and progress between the instructions
//! that open, settle and close it.
use crate::instructions::copy::copy_mandate::{CopyMode, CopyTermination, COPY_MANDATE_RESERVED};
use anchor_lang::prelude::*;

/// PDA `[COPY_MANDATE_SEED, owner, owner_index, leader, leader_index]`:
/// one mandate per follower account per leader account. Direction is a term,
/// not part of the key: one follower account cannot copy and fade one leader
/// at once, while a wallet may do so from two of its sub-accounts.
#[account]
pub struct CopyMandate {
    pub vega_state: Pubkey,
    /// The approved accounting domain; consumers reject a mismatch.
    pub accounting_version: u8,
    pub owner: Pubkey,
    /// The follower's sub-account (`["trader", owner, owner_index]`), any
    /// index below the config's cap; while this mandate is unrevoked that
    /// trader account is bound to it (`TraderAccount::copy_mandate`).
    pub owner_index: u16,
    pub trader_account: Pubkey,
    pub leader: Pubkey,
    pub leader_index: u16,
    pub leader_trader_account: Pubkey,
    pub version: u32,
    pub mode: CopyMode,
    /// Bit `i % 8` of byte `i / 8` allows the market whose `market_index` is `i`.
    /// Markets with an index of 256 or more cannot be granted.
    pub markets: [u8; 32],
    pub entry_tolerance_bps: u16,
    pub exit_tolerance_bps: u16,
    /// Quote units, 6 decimals.
    pub budget: u64,
    /// Quote units, 6 decimals.
    pub max_position_notional: u64,
    pub expiry_ts: i64,
    /// `0` while active. Set by `revoke_copy_mandate`; a later version clears
    /// it. Revocation also advances `version`, so a replacement signed before
    /// the revocation cannot land after it.
    pub revoked_at_slot: u64,
    pub bump: u8,
    /// Subscription P&L (realized, fees, funding), signed, in cash units
    /// (USD / 10^12, the unit `math::copy::effective_budget` takes). Zero on
    /// creation; kept by a replacement while the subscription runs (by design:
    /// new protections do not reset P&L); reset when a revoked mandate
    /// restarts. `settle_copy_chunk` adds each copied leg's realized result
    /// less its fee.
    pub cumulative_pnl: i128,
    /// The version at which the subscription last (re)started: set on
    /// creation and on a restart after revocation. A `CopyPosition` recorded
    /// under an earlier activation is stale and counts as no holding.
    pub activation_version: u32,
    /// The latest leader record sequence (`StrategyFill.sequence`, per leader)
    /// of a slice this mandate was passed to, copied or skipped (not written
    /// for a mandate of another domain). A slice
    /// consumes only a later one. Replay safety comes from the per-slice
    /// leader sequence and the leader's signed order size, not from this
    /// cursor; it is the on-chain trail reconciliation reads. Survives
    /// restarts: sequences only grow.
    pub last_sequence: u64,
    /// Copied exposure of the current activation across markets, quote units
    /// (6 decimals): the entry notional of every attributed holding, reduced
    /// pro rata by exits. Reset on (re)activation.
    pub open_notional: u64,
    /// Start (unix seconds) of the current turnover window.
    pub turnover_window_start: i64,
    /// Copied notional traded in the current turnover window, quote units.
    pub turnover_used: u64,
    /// Slices that passed this mandate but did not mirror the leader in full
    /// (a skip, an entry not taken or an exit not completed, a sub-lot exit
    /// residue included; not a revoke, an entry too small to size, or a
    /// mandate of another domain, which is not written). Reconciliation data
    /// the settler can influence, not proof: the settler chooses which
    /// mandates a slice passes and the `mandate_version` it names, and a
    /// follower left out of a slice is not counted at all.
    pub skipped_count: u32,
    /// The sequence of the latest such slice; 0 before any.
    pub last_skipped_sequence: u64,
    /// What the follower chose for its copied holdings if the leader's
    /// strategy ends: keep them or close them. Stored at create and replace;
    /// the copy slice does not read it.
    pub termination: CopyTermination,
    /// The leader strategy's `eligibility_version` the subscription was
    /// started under. Only a replacement that resumes a stopped subscription
    /// moves it, so a later eligibility change is never applied silently.
    pub strategy_version: u32,
    /// The slot the current subscription started at: set on creation and on
    /// a restart, kept by a replacement that does not restart. Entries copy
    /// only leader runs that start at or after it, so a new subscription
    /// copies later leader fills only.
    pub activated_slot: u64,
    /// Zero on creation and untouched by replacement, so counters added here
    /// survive version changes.
    pub reserved: [u8; COPY_MANDATE_RESERVED],
}

pub use crate::constants::COPY_CONFIG_SEED;
pub const COPY_CONFIG_VERSION: u8 = 1;
pub const COPY_CONFIG_RESERVED: usize = 56;
/// A ceiling of `0` is off: it adds no limit. Every ceiling starts off.
pub const COPY_CEILING_OFF: u64 = 0;

/// Protocol-wide copy ceilings, set by the config authority. Each applies to
/// every mandate whatever its own terms; `0` means off. Mandate terms must sit
/// inside them at create and replace, and the slice checks them again at fill
/// time, so a ceiling lowered later wins. Every ceiling starts off; no value
/// here is a launch value.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CopyCeilings {
    /// Highest mandate entry tolerance allowed, bps (at most 10,000).
    pub max_entry_tolerance_bps: u16,
    /// Highest mandate exit tolerance allowed, bps (at most 10,000).
    pub max_exit_tolerance_bps: u16,
    /// Oldest leader run a slice may still open entries for, milliseconds
    /// from the run's first fill to the slice's opening; a slice of an older
    /// run mirrors exits only.
    pub max_signal_age_ms: u64,
    /// Largest copied notional in one follower order, quote units (6 decimals).
    pub max_order_notional: u64,
    /// Largest copied exposure of one mandate in one market, quote units.
    pub max_market_exposure: u64,
    /// Largest copied exposure of one mandate across markets, quote units.
    pub max_total_exposure: u64,
    /// Largest copied notional of one mandate per turnover window, quote
    /// units. Set together with `turnover_window_secs`, or both off.
    pub turnover_limit: u64,
    /// Length of the turnover window, seconds.
    pub turnover_window_secs: u32,
    /// Most followers settled in one slice.
    pub max_followers_per_slice: u16,
    /// Widest best bid and ask a slice may take its midpoint from, bps of the
    /// oracle index (at most 10,000).
    pub max_bbo_spread_bps: u16,
    /// Farthest a slice's midpoint or a reserved maker's price may sit from
    /// the oracle index, bps (at most 10,000).
    pub max_slice_band_bps: u16,
    /// Slots after opening before anyone may close a slice; 0 takes
    /// `DEFAULT_SLICE_LIFETIME_SLOTS`; at most `MAX_SLICE_LIFETIME_SLOTS`.
    pub slice_lifetime_slots: u32,
}

impl CopyCeilings {
    pub const SIZE: usize = 2 // max_entry_tolerance_bps
        + 2 // max_exit_tolerance_bps
        + 8 // max_signal_age_ms
        + 8 // max_order_notional
        + 8 // max_market_exposure
        + 8 // max_total_exposure
        + 8 // turnover_limit
        + 4 // turnover_window_secs
        + 2 // max_followers_per_slice
        + 2 // max_bbo_spread_bps
        + 2 // max_slice_band_bps
        + 4; // slice_lifetime_slots
}

/// PDA `[COPY_CONFIG_SEED, vega_state]`. Separate from `ProtocolConfig` so the
/// copy settings can grow without touching the settlement config.
#[account]
pub struct CopyConfig {
    pub version: u8,
    pub vega_state: Pubkey,
    pub bump: u8,
    pub ceilings: CopyCeilings,
    pub reserved: [u8; COPY_CONFIG_RESERVED],
}

impl CopyConfig {
    pub const LEN: usize = 8 // discriminator
        + 1 // version
        + 32 // vega_state
        + 1 // bump
        + CopyCeilings::SIZE
        + COPY_CONFIG_RESERVED;
}

pub use crate::constants::STRATEGY_SEED;
pub const STRATEGY_VERSION: u8 = 2;
/// The Copy/Fade eligibility every strategy is published with. Eligibility
/// cannot change after publishing yet, so this is the only version in use.
pub const STRATEGY_FIRST_ELIGIBILITY_VERSION: u32 = 1;
pub const STRATEGY_RESERVED: usize = 64;

/// The leader's lifecycle of a strategy. Append-only: the Borsh tag is the
/// variant index. `WindingDown` is final: the account is never closed and
/// cannot be published again, so its history stays with the trader account.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum StrategyState {
    Live,
    Paused,
    WindingDown,
}

/// PDA `[STRATEGY_SEED, leader_trader_account]`: the one strategy a leader's
/// trader account can publish. Only the leader's wallet changes `state`; only
/// the config authority changes `authority_paused`, and neither can undo the
/// other. Never closed.
#[account]
pub struct Strategy {
    pub version: u8,
    pub vega_state: Pubkey,
    /// The leader's wallet: the trader account's owner at publish.
    pub leader: Pubkey,
    pub account_index: u16,
    pub leader_trader_account: Pubkey,
    pub bump: u8,
    pub state: StrategyState,
    /// The config authority's moderation hold, independent of `state`.
    pub authority_paused: bool,
    pub copy_allowed: bool,
    pub fade_allowed: bool,
    /// Version of the Copy/Fade eligibility above. A mandate records the one
    /// it was started under.
    pub eligibility_version: u32,
    pub published_slot: u64,
    /// Slot of the latest change to `state` or `authority_paused`.
    pub updated_slot: u64,
    pub reserved: [u8; STRATEGY_RESERVED],
    /// The order of the leader's runs in each market it trades (`RunTable`):
    /// written by `settle_strategy_fill` and `open_copy_slice` only.
    pub runs: RunTable,
}

impl Strategy {
    pub const LEN: usize = 8 // discriminator
        + 1 // version
        + 32 // vega_state
        + 32 // leader
        + 2 // account_index
        + 32 // leader_trader_account
        + 1 // bump
        + 1 // state
        + 1 // authority_paused
        + 1 // copy_allowed
        + 1 // fade_allowed
        + 4 // eligibility_version
        + 8 // published_slot
        + 8 // updated_slot
        + STRATEGY_RESERVED
        + RunTable::SIZE;

    pub fn find_address(leader_trader_account: &Pubkey) -> (Pubkey, u8) {
        Pubkey::find_program_address(&[STRATEGY_SEED, leader_trader_account.as_ref()], &crate::ID)
    }

    /// New subscriptions need the leader's strategy live and not held.
    pub fn accepts_entries(&self) -> bool {
        self.state == StrategyState::Live && !self.authority_paused
    }

    pub fn allows(&self, mode: CopyMode) -> bool {
        match mode {
            CopyMode::Copy => self.copy_allowed,
            CopyMode::Fade => self.fade_allowed,
        }
    }
}

/// Markets a strategy tracks run order in at once (`RunTable`).
pub const RUN_TABLE_ENTRIES: usize = 8;

/// One market's run order in a `RunTable`. An entry in use has `started >= 1`
/// (it is created by the run it numbers); a free entry is all zero.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RunOrderEntry {
    pub market_index: u16,
    /// The ordinal of the latest run started in this market.
    pub started: u64,
    /// The ordinal of the latest run a slice opened; every run of this
    /// market up to it has been opened. Never above `started`.
    pub opened: u64,
}

impl RunOrderEntry {
    pub const SIZE: usize = 2 // market_index
        + 8 // started
        + 8; // opened

    fn in_use_for(&self, market_index: u16) -> bool {
        self.started != 0 && self.market_index == market_index
    }
}

/// The order in which a leader's runs started, per market, so slices open
/// them in that order. A leader may have several orders in one market, each
/// with its own `StrategyFill` run; a later run opened before an earlier one
/// would mirror the leader's moves out of order (followers left holding
/// exposure the leader has already closed). Kept on the leader's `Strategy`,
/// which both instructions already lock, so the check adds no account.
///
/// Ordinals are never reused in a market: a new entry starts at `high`, the
/// highest ordinal the strategy ever issued, and an entry only counts up. An
/// entry may be taken for another market only once every run it numbered has
/// been opened (`opened == started`), so a record holding an unopened ordinal
/// always finds its market's entry. Markets are independent: a run waiting
/// in one market never holds back another market's runs.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RunTable {
    /// The highest ordinal issued in any market; 0 before the first run.
    pub high: u64,
    pub entries: [RunOrderEntry; RUN_TABLE_ENTRIES],
}

impl RunTable {
    pub const SIZE: usize = 8 // high
        + RunOrderEntry::SIZE * RUN_TABLE_ENTRIES;

    /// Numbers a run starting in `market_index`: the market's entry, or else
    /// the lowest-index entry whose runs have all been opened (a free entry
    /// included), restarted at `high`. Every entry holding an unopened run
    /// and none for this market: `RunTableFull`. Returns the run's ordinal.
    pub fn start_run(&mut self, market_index: u16) -> Result<u64> {
        let at = match self.entries.iter().position(|e| e.in_use_for(market_index)) {
            Some(at) => at,
            None => {
                let at = self
                    .entries
                    .iter()
                    .position(|e| e.opened == e.started)
                    .ok_or_else(|| error!(crate::errors::CopyError::RunTableFull))?;
                self.entries[at] = RunOrderEntry {
                    market_index,
                    started: self.high,
                    opened: self.high,
                };
                at
            }
        };
        let e = &mut self.entries[at];
        let ordinal = e
            .started
            .checked_add(1)
            .ok_or_else(|| error!(crate::errors::VegaError::MathOverflow))?;
        e.started = ordinal;
        self.high = self.high.max(ordinal);
        Ok(ordinal)
    }

    /// The entry whose next unopened run is `ordinal` of `market_index`
    /// (`opened + 1`, at most `started`); anything else, a market without an
    /// entry included, is `RunOutOfOrder`. Reads only, so a handler can check
    /// before it writes.
    pub fn open_slot(&self, market_index: u16, ordinal: u64) -> Result<usize> {
        let at = self
            .entries
            .iter()
            .position(|e| e.in_use_for(market_index))
            .ok_or_else(|| error!(crate::errors::CopyError::RunOutOfOrder))?;
        let e = &self.entries[at];
        let next = e
            .opened
            .checked_add(1)
            .ok_or_else(|| error!(crate::errors::VegaError::MathOverflow))?;
        require!(
            ordinal == next && ordinal <= e.started,
            crate::errors::CopyError::RunOutOfOrder
        );
        Ok(at)
    }

    /// Marks the run `ordinal` of `market_index` opened (`open_slot`).
    pub fn open_run(&mut self, market_index: u16, ordinal: u64) -> Result<()> {
        let at = self.open_slot(market_index, ordinal)?;
        self.entries[at].opened = ordinal;
        Ok(())
    }

    /// A fill may join the open run `ordinal` of `market_index` only while
    /// it is the market's latest started run. A run is priced from the
    /// leader's position at its first fill, and a later run's start already
    /// counts the earlier run's fills so far; a fill added to the earlier run
    /// after that would be mirrored before the later run although the leader
    /// made it after, leaving followers with exposure the leader does not
    /// have. Otherwise `RunSuperseded`: the settler opens the earlier runs
    /// and resends, and the fill then starts a run of its own. Reads only.
    pub fn require_latest(&self, market_index: u16, ordinal: u64) -> Result<()> {
        let latest = self
            .entries
            .iter()
            .any(|e| e.in_use_for(market_index) && e.started == ordinal);
        require!(latest, crate::errors::CopyError::RunSuperseded);
        Ok(())
    }

    /// Whether a later run of the market of entry `at` is waiting behind the
    /// unopened run `ordinal`. A full table is not counted: no fill starts a
    /// run without a Valid reading, and at Valid the waiting runs open with
    /// their entries. Reads only.
    pub fn holds_back(&self, at: usize, ordinal: u64) -> bool {
        self.entries.get(at).is_some_and(|e| e.started > ordinal)
    }
}

pub use crate::constants::COPY_LEADER_SEED;
pub const COPY_LEADER_VERSION: u8 = 1;
pub const COPY_LEADER_RESERVED: usize = 32;

/// PDA `[COPY_LEADER_SEED, leader_trader_account]`: the leader's record
/// sequence. Every copy slice of this leader takes the next number, in any
/// market and for any order, so a mandate (bound to one leader) sees one
/// increasing sequence. Created by the first slice of the leader; the settler
/// pays its rent.
#[account]
pub struct CopyLeader {
    pub version: u8,
    pub vega_state: Pubkey,
    pub leader_trader_account: Pubkey,
    /// The sequence of the latest slice; 0 before the first.
    pub last_sequence: u64,
    pub bump: u8,
    pub reserved: [u8; COPY_LEADER_RESERVED],
}

impl CopyLeader {
    pub const LEN: usize = 8 // discriminator
        + 1 // version
        + 32 // vega_state
        + 32 // leader_trader_account
        + 8 // last_sequence
        + 1 // bump
        + COPY_LEADER_RESERVED;

    pub fn find_address(leader_trader_account: &Pubkey) -> (Pubkey, u8) {
        Pubkey::find_program_address(
            &[COPY_LEADER_SEED, leader_trader_account.as_ref()],
            &crate::ID,
        )
    }
}

pub use crate::constants::STRATEGY_FILL_SEED;
pub const STRATEGY_FILL_VERSION: u8 = 3;
pub const STRATEGY_FILL_RESERVED: usize = 4;
/// `StrategyFillRecorded.role`: the leader's order rested (maker) or took
/// liquidity (taker).
pub const STRATEGY_FILL_ROLE_MAKER: u8 = 0;
pub const STRATEGY_FILL_ROLE_TAKER: u8 = 1;

/// How a leader order ended. Append-only: the Borsh tag is the variant index.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum StrategyFillStatus {
    Open,
    Filled,
    Cancelled,
    Expired,
}

/// PDA `[STRATEGY_FILL_SEED, leader_trader_account, leader_order_digest]`: one
/// record per leader order, shared by every follower and accumulated across
/// every fill of the order. `cumulative_filled` follows the order's own
/// filled size from the record's first fill on: `settle_strategy_fill` checks
/// it against the signed prior filled size of each fill and books any part
/// settled without being recorded as `unrecorded_quantity`, never copied.
/// `Filled` is set when it reaches the order size, and nothing sets
/// `Cancelled` or `Expired` yet. It holds facts only; each follower's
/// progress lives in its own `CopyPosition`, so one follower consuming a
/// record never blocks another.
///
/// The uncopied run is `[copied_through, cumulative_filled)`: the fills a
/// slice has not copied yet. A fill recorded while the run is empty starts a
/// new run and sets the `run_*` "before" fields; later fills only add to
/// `run_notional`. The position after the run is not stored: it is
/// `run_position_before` moved by the run on the order's side, this order's
/// contribution only, so another order of the leader filling meanwhile does
/// not change what is copied.
///
/// Units: quantities are six-decimal base atoms, prices USD micro-units per
/// base unit, equity cash units (USD / 10^12), notional base atoms × price
/// micro-units.
#[account]
pub struct StrategyFill {
    pub version: u8,
    pub vega_state: Pubkey,
    pub leader_trader_account: Pubkey,
    pub leader_order_digest: [u8; 32],
    pub perp_market: Pubkey,
    pub market_index: u16,
    /// `settle::SIDE_BUY` or `settle::SIDE_SELL`, the leader's side.
    pub side: u8,
    /// The leader order's full size, base atoms.
    pub order_total: u64,
    /// The order's filled size as far as this record knows it, base atoms:
    /// `first_prior_filled`, then every recorded fill and every unrecorded
    /// gap; never above `order_total`.
    pub cumulative_filled: u64,
    /// `cumulative_filled` when the latest slice of this order opened, plus
    /// what is excluded from copying while no run was open: the part before
    /// the record and an unrecorded gap. A taker fill is copied like a
    /// resting one under the current policy (`policy::MARKETABLE_LEADER`).
    pub copied_through: u64,
    /// The leader's position in this market immediately before the run's
    /// first fill.
    pub run_position_before: i128,
    /// The leader's cross equity immediately before the run's first fill.
    pub run_equity_before: i128,
    /// Σ fill size × fill price over the run's recorded fills: the leader's
    /// own fill notional, reported, never used to price a follower. An
    /// unrecorded gap inside the run is not in it (its price is unknown), so
    /// it does not pair with `run_quantity` or `copyable_run_quantity`
    /// (the blocked part mixes held fills, which are in it, and gaps, which
    /// are not). A slice copies `copyable_run_quantity` at its own slice
    /// price and reports this as the recorded notional only.
    pub run_notional: u128,
    /// Unix seconds of the run's first fill: the signal age source.
    pub run_first_ts: i64,
    pub run_first_slot: u64,
    /// Fills of the order recorded here, for reconciliation.
    pub fill_count: u32,
    /// Base atoms of the order recorded with the leader resting (maker) and
    /// taking liquidity (taker); with `first_prior_filled` and
    /// `unrecorded_quantity` they sum to `cumulative_filled`.
    pub maker_filled: u64,
    pub taker_filled: u64,
    pub first_slot: u64,
    pub last_slot: u64,
    pub status: StrategyFillStatus,
    pub bump: u8,
    /// Base atoms of the uncopied run that no slice may copy as an entry:
    /// fills recorded while the strategy did not admit new entries (held by
    /// the config authority, Paused or WindingDown), so a fill made while
    /// restricted never creates a copy even if the strategy is live again
    /// when the slice opens; and fills of the order found settled without
    /// being recorded while the run was open, which stay in the run so that
    /// `run_position_before` moved by the run is still the leader's position
    /// after it. Entries exclude the whole blocked part; exits exclude only
    /// what was made during a hold (`run_exit_held_quantity`), so a leader's
    /// own pause or wind-down still lets followers leave with it. Reset when
    /// a new run starts.
    pub run_blocked_quantity: u64,
    /// Base atoms of the order settled without being recorded here, found
    /// from a later fill's signed prior filled size; never copied.
    pub unrecorded_quantity: u64,
    /// The order's filled size before the record's first fill: fills from
    /// before the record existed, never copied.
    pub first_prior_filled: u64,
    /// Base atoms of the run's exit part recorded while the config authority
    /// held the strategy (a held fill, or an unrecorded gap booked by one),
    /// all of them also inside `run_blocked_quantity`. The exit part is the
    /// run's first `|run_position_before|` atoms when the run reduces the
    /// leader's position (the rest of a flip is entry only, which
    /// `run_blocked_quantity` already keeps out), or the whole run when it
    /// only adds (a follower's forced exit of an opposite holding follows
    /// that entry). A compliance hold copies nothing from a fill made during
    /// it, exits included, even once the hold is lifted before the slice
    /// opens; a hold set later does not stop exits of fills made before it.
    /// Reset when a new run starts. Taken from the reserved bytes, so the
    /// record keeps its size.
    pub run_exit_held_quantity: u64,
    pub reserved: [u8; STRATEGY_FILL_RESERVED],
    /// The ordinal of the open run among the leader's runs in this market
    /// (`Strategy::runs`), stamped when the run starts; 0 while no run is
    /// open.
    pub run_ordinal: u64,
}

impl StrategyFill {
    pub const LEN: usize = 8 // discriminator
        + 1 // version
        + 32 // vega_state
        + 32 // leader_trader_account
        + 32 // leader_order_digest
        + 32 // perp_market
        + 2 // market_index
        + 1 // side
        + 8 // order_total
        + 8 // cumulative_filled
        + 8 // copied_through
        + 16 // run_position_before
        + 16 // run_equity_before
        + 16 // run_notional
        + 8 // run_first_ts
        + 8 // run_first_slot
        + 4 // fill_count
        + 8 // maker_filled
        + 8 // taker_filled
        + 8 // first_slot
        + 8 // last_slot
        + 1 // status
        + 1 // bump
        + 8 // run_blocked_quantity
        + 8 // unrecorded_quantity
        + 8 // first_prior_filled
        + 8 // run_exit_held_quantity
        + STRATEGY_FILL_RESERVED
        + 8; // run_ordinal

    pub fn find_address(
        leader_trader_account: &Pubkey,
        leader_order_digest: &[u8; 32],
    ) -> (Pubkey, u8) {
        Pubkey::find_program_address(
            &[
                STRATEGY_FILL_SEED,
                leader_trader_account.as_ref(),
                leader_order_digest.as_ref(),
            ],
            &crate::ID,
        )
    }

    /// Base atoms of the order not copied by any slice yet.
    pub fn run_quantity(&self) -> u64 {
        self.cumulative_filled.saturating_sub(self.copied_through)
    }

    /// Base atoms of the uncopied run a slice may copy as entries: the run
    /// less its blocked part.
    pub fn copyable_run_quantity(&self) -> u64 {
        self.run_quantity()
            .saturating_sub(self.run_blocked_quantity)
    }
}

pub use crate::constants::COPY_SLICE_SEED;
pub const COPY_SLICE_VERSION: u8 = 2;
pub const COPY_SLICE_RESERVED: usize = 7;
/// Most reserved maker orders one slice may hold. It sizes the account, not
/// one transaction: an open or add carries at most three signed orders in
/// the 1,232-byte packet, so the makers arrive over several calls
/// (measured on localnet: slice open).
pub const MAX_SLICE_MAKERS: usize = 8;
/// Most of a slice's makers one chunk may use: each maker group is seven
/// account locks and a maker leg is a full settlement, so two makers with
/// the chunk's leg limit fit (measured on localnet: chunk capacity).
pub const MAX_CHUNK_MAKERS: usize = 2;
/// Slots a slice stays open when `CopyCeilings.slice_lifetime_slots` is 0:
/// about a minute, long enough for every chunk of one slice and short enough
/// that a stuck slice's rent returns soon.
pub const DEFAULT_SLICE_LIFETIME_SLOTS: u32 = 150;
/// Most slots `CopyCeilings.slice_lifetime_slots` may be set to (about ten
/// minutes): a mistaken large value would hold an open slice's spare USDaf
/// and its rent until the deadline. The admin may set it lower.
pub const MAX_SLICE_LIFETIME_SLOTS: u32 = 1_500;
/// `CopySlice.excess_side` when buy and sell demand are equal.
pub const SLICE_NO_EXCESS: u8 = 2;
/// `CopySlice.entries_skip` of a slice that copies entries.
pub const SLICE_NO_SKIP: u8 = u8::MAX;
/// Index of the exit and entry phase in a slice's `[side][phase]` arrays.
pub const SLICE_EXIT: usize = 0;
pub const SLICE_ENTRY: usize = 1;

/// One maker order reserved by a slice for the excess side. The signature was
/// verified when it was added, so a chunk binds the order by `digest` alone.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SliceMaker {
    pub trader_account: Pubkey,
    pub digest: [u8; 32],
    /// The maker's own signed limit price: what every leg against it pays.
    pub price: u64,
    /// Base atoms reserved for the slice; a lot multiple.
    pub reserve: u64,
    /// The order's filled size on chain when it was reserved. A chunk finds
    /// it at `prior + consumed`, or the order was filled elsewhere.
    pub prior: u64,
    /// Base atoms used by the slice's chunks so far; never above `reserve`.
    pub consumed: u64,
    /// The order's agent and nonce: its slot in the maker's portfolio. Two
    /// signed orders with one agent and nonce share that slot, so only one of
    /// them can ever fill; a slice reserves at most one of them.
    pub agent: Pubkey,
    pub nonce: u64,
}

impl SliceMaker {
    pub const SIZE: usize = 32 // trader_account
        + 32 // digest
        + 8 // price
        + 8 // reserve
        + 8 // prior
        + 8 // consumed
        + 32 // agent
        + 8; // nonce
}

/// PDA `[COPY_SLICE_SEED, leader_trader_account, sequence (u64 LE)]`: one copy
/// slice of one leader run. Opening writes the run snapshot and the plan
/// inputs, sealing fixes the plan, each chunk adds its progress, and closing
/// after `deadline_slot` returns the rent to `rent_payer`. Fixed width, so the
/// layout is static.
///
/// Units as `StrategyFill`; `[side][phase]` arrays index `SIDE_BUY` /
/// `SIDE_SELL`, then `SLICE_EXIT` / `SLICE_ENTRY`. `price_residual` is in cash
/// numerator units (base atoms × price micro-units): what excess-side
/// followers paid beyond (or received short of) their counterparties' prices,
/// held for the venue until the slice closes.
#[account]
pub struct CopySlice {
    pub version: u8,
    pub bump: u8,
    pub vega_state: Pubkey,
    pub rent_payer: Pubkey,
    pub leader_trader_account: Pubkey,
    pub strategy_fill: Pubkey,
    pub perp_market: Pubkey,
    pub market_index: u16,
    pub sequence: u64,
    // The leader run copied, fixed at opening.
    pub leader_side: u8,
    pub leader_quantity: u64,
    pub leader_before: i128,
    pub leader_after: i128,
    pub leader_equity: i128,
    pub leader_notional: u128,
    pub signal_ts: i64,
    /// False when the slice copies no entries: `entries_skip` says why.
    /// Exits are not governed by this flag.
    pub entries_allowed: bool,
    // The plan, fixed once sealed.
    pub sealed: bool,
    pub opened_slot: u64,
    pub deadline_slot: u64,
    pub bid: u64,
    pub ask: u64,
    pub mid: u64,
    pub bid_digest: [u8; 32],
    pub ask_digest: [u8; 32],
    pub demand: [[u64; 2]; 2],
    /// `SIDE_BUY`, `SIDE_SELL` or `SLICE_NO_EXCESS`.
    pub excess_side: u8,
    pub cross: u64,
    pub maker_total: u64,
    pub slice_price: u64,
    /// Excess-side capacity for exits, then entries.
    pub served: [u64; 2],
    pub maker_count: u8,
    /// Each boxed so deserializing the slice stays within the 4 KB SBF stack
    /// frame; serialized exactly as an array of `SliceMaker`.
    pub makers: [Box<SliceMaker>; MAX_SLICE_MAKERS],
    // Progress, grown by each chunk up to the plan.
    pub cross_used: u64,
    pub served_used: [[u64; 2]; 2],
    pub demand_seen: [[u64; 2]; 2],
    pub price_residual: i128,
    pub chunks: u32,
    pub followers_settled: u32,
    pub followers_skipped: u32,
    /// The part of `leader_quantity` entries may copy: the run less the
    /// fills made while the strategy took no new entries and the fills
    /// settled without being recorded (the record's `copyable_run_quantity`).
    /// Exits follow the run less its held exit part
    /// (`leader_exit_held_quantity`).
    pub leader_entry_quantity: u64,
    /// Slot of the run's first fill: a mandate subscribed after it copies no
    /// entry from this slice.
    pub run_first_slot: u64,
    /// Why the slice copies no entries, as a `CopySkipReason` tag: the
    /// strategy's state when the slice opened (`strategy_skip`),
    /// else a run older than the signal-age ceiling (`SignalAge`).
    /// `SLICE_NO_SKIP` when entries are allowed.
    pub entries_skip: u8,
    /// The cash pool the slice's signed orders were verified in; every
    /// later instruction of the slice must name the same pool.
    pub pool: Pubkey,
    /// The market's lot (`min_order_size`) when the slice opened. Demand,
    /// reservations and the plan are whole lots of it, so every later
    /// instruction of the slice reads this one, not the market's current
    /// lot: a lot changed mid-slice cannot make the plan's own numbers
    /// invalid.
    pub lot: u64,
    /// The part of the run's exit part recorded while the config authority
    /// held the strategy (the record's `run_exit_held_quantity`): no follower
    /// exit mirrors it. Also inside `leader_quantity − leader_entry_quantity`,
    /// which keeps it out of entries.
    pub leader_exit_held_quantity: u64,
    /// The sUSDaf `price_residual` collected, share units (one atom is
    /// 10^6): each chunk adds its residual change converted at the chunk's
    /// rate, rounded against the fee reserve (`residual_collected`).
    /// A close books at most these shares, so a rate fall after a chunk
    /// never books more shares than the slice collected.
    pub residual_shares: i128,
    pub reserved: [u8; COPY_SLICE_RESERVED],
}

impl CopySlice {
    pub const LEN: usize = 8 // discriminator
        + 1 // version
        + 1 // bump
        + 32 // vega_state
        + 32 // rent_payer
        + 32 // leader_trader_account
        + 32 // strategy_fill
        + 32 // perp_market
        + 2 // market_index
        + 8 // sequence
        + 1 // leader_side
        + 8 // leader_quantity
        + 16 // leader_before
        + 16 // leader_after
        + 16 // leader_equity
        + 16 // leader_notional
        + 8 // signal_ts
        + 1 // entries_allowed
        + 1 // sealed
        + 8 // opened_slot
        + 8 // deadline_slot
        + 8 // bid
        + 8 // ask
        + 8 // mid
        + 32 // bid_digest
        + 32 // ask_digest
        + 32 // demand
        + 1 // excess_side
        + 8 // cross
        + 8 // maker_total
        + 8 // slice_price
        + 16 // served
        + 1 // maker_count
        + MAX_SLICE_MAKERS * SliceMaker::SIZE
        + 8 // cross_used
        + 32 // served_used
        + 32 // demand_seen
        + 16 // price_residual
        + 4 // chunks
        + 4 // followers_settled
        + 4 // followers_skipped
        + 8 // leader_entry_quantity
        + 8 // run_first_slot
        + 1 // entries_skip
        + 32 // pool
        + 8 // lot
        + 8 // leader_exit_held_quantity
        + 16 // residual_shares
        + COPY_SLICE_RESERVED;

    pub fn find_address(leader_trader_account: &Pubkey, sequence: u64) -> (Pubkey, u8) {
        Pubkey::find_program_address(
            &[
                COPY_SLICE_SEED,
                leader_trader_account.as_ref(),
                sequence.to_le_bytes().as_ref(),
            ],
            &crate::ID,
        )
    }
}

pub use crate::constants::COPY_POSITION_SEED;
pub const COPY_POSITION_VERSION: u8 = 1;
pub const COPY_POSITION_RESERVED: usize = 60;

/// PDA `[COPY_POSITION_SEED, mandate, market_index (u16 LE)]`: one mandate's
/// copied holding in one market and its subscription P&L. The holding is what
/// a leader exit reduces by fraction. Only `CopyMandate.cumulative_pnl` feeds
/// the effective budget; the P&L parts here are a per-market breakdown for
/// information.
///
/// Units: `attributed_quantity` signed base atoms; P&L parts signed cash
/// units (USD / 10^12), positive in the follower's favour.
#[account]
pub struct CopyPosition {
    pub version: u8,
    pub mandate: Pubkey,
    /// The follower's trader account, bound at creation.
    pub trader_account: Pubkey,
    pub market_index: u16,
    pub attributed_quantity: i128,
    pub realized_pnl: i128,
    pub fees: i128,
    pub funding: i128,
    pub last_slot: u64,
    pub bump: u8,
    /// The mandate's `activation_version` when this record was written.
    pub activation_version: u32,
    /// Entry notional of `attributed_quantity`, quote units (6 decimals),
    /// reduced pro rata by exits: this market's share of the mandate's
    /// `open_notional`.
    pub open_notional: u64,
    pub reserved: [u8; COPY_POSITION_RESERVED],
}

impl CopyPosition {
    pub const LEN: usize = 8 // discriminator
        + 1 // version
        + 32 // mandate
        + 32 // trader_account
        + 2 // market_index
        + 16 // attributed_quantity
        + 16 // realized_pnl
        + 16 // fees
        + 16 // funding
        + 8 // last_slot
        + 1 // bump
        + 4 // activation_version
        + 8 // open_notional
        + COPY_POSITION_RESERVED;

    pub fn find_address(mandate: &Pubkey, market_index: u16) -> (Pubkey, u8) {
        Pubkey::find_program_address(
            &[
                COPY_POSITION_SEED,
                mandate.as_ref(),
                market_index.to_le_bytes().as_ref(),
            ],
            &crate::ID,
        )
    }

    /// The holding attributed to the mandate's current activation. A record
    /// from any other activation (an earlier subscription, stopped by a
    /// revocation that left its positions to the follower) counts as none.
    pub fn attributed_for(&self, activation_version: u32) -> i128 {
        if self.is_current(activation_version) {
            self.attributed_quantity
        } else {
            0
        }
    }

    /// Per-market P&L of the current activation, for information: realized
    /// plus fees plus funding, each signed in the follower's favour; 0 for a
    /// record from another activation. `None` only on overflow.
    pub fn cumulative_pnl(&self, activation_version: u32) -> Option<i128> {
        if !self.is_current(activation_version) {
            return Some(0);
        }
        self.realized_pnl
            .checked_add(self.fees)?
            .checked_add(self.funding)
    }

    /// Entry notional of the current activation's holding; 0 for a record
    /// from another activation.
    pub fn open_notional_for(&self, activation_version: u32) -> u64 {
        if self.is_current(activation_version) {
            self.open_notional
        } else {
            0
        }
    }

    /// Written under the mandate's current activation. Any other version,
    /// including an unknown newer one, is stale.
    fn is_current(&self, activation_version: u32) -> bool {
        self.activation_version == activation_version
    }
}

#[cfg(test)]
mod tests;
