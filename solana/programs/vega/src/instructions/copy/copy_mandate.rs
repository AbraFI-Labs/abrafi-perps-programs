//! Copy mandates: a follower's owner-signed, standing permission to copy or
//! fade one leader account within stated limits, without a key on any server.
//!
//! A mandate is data, not a key. It holds trade terms only, so it can never
//! authorize a withdrawal, transfer, mint, stake or vault deposit: every one of
//! those paths still requires the owner's own signature. Only the owner creates
//! or replaces it; each replacement takes the next version.
//!
//! A new subscription needs the leader's published `Strategy` live, not held
//! by the config authority, and allowing the mandate's mode; a replacement
//! needs the same only when it resumes a stopped subscription, so a follower
//! can still adjust a running one while the strategy is paused or winding
//! down. Revoke never reads the strategy.
//!
//! A mandate binds its follower trader account (`TraderAccount::copy_mandate`):
//! a sub-account follows one mandate at a time, starts flat, and stays bound
//! after a revoke until its owner releases it (`release_follower_account`).
//! Every unrevoked mandate is the binding of its account: a rebind needs the
//! old mandate revoked, a resume that un-revokes one rebinds it, and a
//! release revokes an expired mandate before it clears the binding.
//!
//! This module stores, versions and revokes the mandate. `settle_copy_chunk`
//! enforces it at fill time and keeps its progress fields (P&L, sequence
//! cursor, exposure, turnover). Create, replace and revoke run on the funding
//! domain, the only one a root can have.
use crate::clearing_core::{ClearingError, PositionEntry};
use crate::constants::{TRADER_SEED, VEGA_STATE_SEED};
use crate::events::{CopyMandateRevoked, CopyMandateSet, FollowerAccountReleased};
use crate::instructions::admin::clearing_funding_state::CASH_POOL_SEED;
use crate::instructions::admin::protocol::FUNDING_DOMAIN;
use crate::constants::FUNDING_PORTFOLIO_SEED;
use crate::state::copy::{CopyConfig, CopyMandate, Strategy, COPY_CONFIG_SEED, STRATEGY_SEED};
use crate::state::funding::{CashPool, FundingPortfolio};
use crate::state::restriction::{is_restricted, require_unrestricted};
use crate::state::{TraderAccount, VegaState};
use anchor_lang::prelude::*;

pub use crate::constants::COPY_MANDATE_SEED;
pub const MAX_TOLERANCE_BPS: u16 = 10_000;
pub const COPY_MANDATE_RESERVED: usize = 51;

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum CopyMode {
    Copy,
    Fade,
}

/// The follower's choice for its copied holdings if the leader's strategy
/// ends: keep them (manual takeover) or close them. Append-only: the Borsh tag
/// is the variant index, so an unknown tag is refused when the arguments are
/// decoded.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum CopyTermination {
    Keep,
    Close,
}

impl CopyMandate {
    pub const LEN: usize = 8 // discriminator
        + 32 // vega_state
        + 1 // accounting_version
        + 32 // owner
        + 2 // owner_index
        + 32 // trader_account
        + 32 // leader
        + 2 // leader_index
        + 32 // leader_trader_account
        + 4 // version
        + 1 // mode
        + 32 // markets
        + 2 // entry_tolerance_bps
        + 2 // exit_tolerance_bps
        + 8 // budget
        + 8 // max_position_notional
        + 8 // expiry_ts
        + 8 // revoked_at_slot
        + 1 // bump
        + 16 // cumulative_pnl
        + 4 // activation_version
        + 8 // last_sequence
        + 8 // open_notional
        + 8 // turnover_window_start
        + 8 // turnover_used
        + 4 // skipped_count
        + 8 // last_skipped_sequence
        + 1 // termination
        + 4 // strategy_version
        + 8 // activated_slot
        + COPY_MANDATE_RESERVED;

    pub fn is_active(&self, now_ts: i64) -> bool {
        self.revoked_at_slot == 0 && now_ts < self.expiry_ts
    }

    /// Whether the owner granted the market whose `market_index` is `index`;
    /// an index of 256 or more can never be granted.
    pub fn allows_market(&self, index: u16) -> bool {
        let i = usize::from(index);
        i < 256 && self.markets[i / 8] & (1u8 << (i % 8)) != 0
    }

    // Overwrites the owner-chosen terms and the accounting domain and clears any revocation;
    // identity, the sequence cursor and the turnover window stay. P&L resets only in `activate`.
    pub(crate) fn set_terms(&mut self, args: &CopyMandateArgs, accounting_version: u8) {
        self.accounting_version = accounting_version;
        self.version = args.version;
        self.mode = args.mode;
        self.markets = args.markets;
        self.entry_tolerance_bps = args.entry_tolerance_bps;
        self.exit_tolerance_bps = args.exit_tolerance_bps;
        self.budget = args.budget;
        self.max_position_notional = args.max_position_notional;
        self.expiry_ts = args.expiry_ts;
        self.termination = args.termination;
        self.strategy_version = args.strategy_version;
        self.revoked_at_slot = 0;
    }

    /// Starts a subscription at `version` in `slot`: no P&L yet, and holdings
    /// recorded under an earlier activation no longer count, so neither does
    /// their exposure; leader runs that started before `slot` are not copied
    /// as entries. The sequence cursor and the turnover window are kept: the
    /// cursor only grows, and a restart must not reset a protocol rate limit.
    pub(crate) fn activate(&mut self, version: u32, slot: u64) {
        self.cumulative_pnl = 0;
        self.activation_version = version;
        self.open_notional = 0;
        self.activated_slot = slot;
    }

    /// Whether a replacement with `args` makes a stopped (revoked or expired)
    /// mandate active again. Clearing a revocation always does; an expired
    /// mandate does only if the new expiry is in the future, so an expired
    /// mandate can still edit its exit terms without starting again.
    pub(crate) fn resumes(&self, args: &CopyMandateArgs, now_ts: i64) -> bool {
        self.revoked_at_slot != 0 || (!self.is_active(now_ts) && args.expiry_ts > now_ts)
    }

    /// Replacement: new terms, and a fresh subscription whenever it makes a
    /// stopped mandate active again. A revoked mandate always restarts
    /// (stop-and-keep left its positions to the follower). An expired one
    /// restarts when renewed, even on the same mode and budget: the follower
    /// was not subscribed while it was expired, so only leader runs from the
    /// renewal on are copied, as the strategy checks already treat it. An
    /// edit that keeps an expired mandate expired, or a replace of an active
    /// one, keeps its P&L and attribution.
    pub(crate) fn replace_terms(
        &mut self,
        args: &CopyMandateArgs,
        accounting_version: u8,
        now_ts: i64,
        slot: u64,
    ) {
        let restart = self.resumes(args, now_ts);
        self.set_terms(args, accounting_version);
        if restart {
            self.activate(args.version, slot);
        }
    }
}

/// The terms the owner reviewed and signed. `accounting_version` and `version`
/// are what the owner expects the program to find, not choices.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Debug, PartialEq, Eq)]
pub struct CopyMandateArgs {
    pub owner_index: u16,
    pub leader: Pubkey,
    pub leader_index: u16,
    pub accounting_version: u8,
    pub version: u32,
    pub mode: CopyMode,
    pub markets: [u8; 32],
    pub entry_tolerance_bps: u16,
    pub exit_tolerance_bps: u16,
    pub budget: u64,
    pub max_position_notional: u64,
    pub expiry_ts: i64,
    pub termination: CopyTermination,
    /// The leader strategy's `eligibility_version` the owner reviewed.
    pub strategy_version: u32,
}

#[error_code(offset = 9000)]
pub enum CopyMandateError {
    #[msg("Copy mandate account binding mismatch")]
    Binding,
    #[msg("Copy mandate names a different accounting domain than the live root")]
    Domain,
    #[msg("Copy mandate version must be exactly the next version")]
    Version,
    #[msg(
        "Retired: any existing trader account can follow or lead; kept so the code is never reused"
    )]
    AccountIndex,
    #[msg("A wallet cannot copy its own strategy from any of its trader accounts")]
    SelfCopy,
    #[msg("Copy mandate must allow at least one market")]
    NoMarkets,
    #[msg("Copy mandate tolerance exceeds 10,000 bps")]
    Tolerance,
    #[msg("Copy mandate budget and position limit must be positive")]
    Limits,
    #[msg("Copy mandate expiry must be in the future")]
    Expiry,
    #[msg(
        "An active copy mandate keeps its mode and budget; stop the subscription to change them"
    )]
    ActiveTermsLocked,
    #[msg("Copy mandate is already revoked")]
    AlreadyRevoked,
    #[msg("Copy mandate term exceeds a protocol copy ceiling")]
    AboveCeiling,
    #[msg("Copy mandate version is not the one the owner meant to revoke")]
    RevokeVersion,
    #[msg("The leader's strategy is not live (paused, winding down or held), so it takes no new subscriptions")]
    StrategyNotLive,
    #[msg("The leader's strategy does not allow this copy mode")]
    StrategyMode,
    #[msg("Copy mandate names a strategy eligibility version other than the one in force")]
    StrategyVersion,
    #[msg("A trader account that has published a strategy cannot follow another one")]
    FollowerIsStrategy,
    #[msg("The trader account is bound to another copy mandate; revoke that one first")]
    FollowerAccountBound,
    #[msg("The follower trader account holds a position; close every position first")]
    FollowerNotFlat,
    #[msg("Only a version-2 (cross-only) portfolio can follow a copy mandate")]
    FollowerPortfolioUnsupported,
    #[msg("The copy mandate is still active; revoke it before releasing the account")]
    MandateStillActive,
}

/// The owner's revocation of one mandate, named by its seeds.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Debug, PartialEq, Eq)]
pub struct RevokeCopyMandateArgs {
    pub owner_index: u16,
    pub leader: Pubkey,
    pub leader_index: u16,
    /// The version the owner saw, so a revoke never lands on terms it did not
    /// mean to stop.
    pub expected_version: u32,
}

/// Stop-and-keep: no new copies under this mandate; positions already copied
/// stay with the follower, who manages or closes them like any other position.
/// Advancing `version` refuses any replacement signed before the revocation.
/// An expired mandate can still be revoked, so the stop is explicit on chain.
pub(crate) fn revoke(m: &mut CopyMandate, expected_version: u32, slot: u64) -> Result<()> {
    require!(m.revoked_at_slot == 0, CopyMandateError::AlreadyRevoked);
    require!(
        m.version == expected_version,
        CopyMandateError::RevokeVersion
    );
    let version = m.version.checked_add(1).ok_or(CopyMandateError::Version)?;
    m.version = version;
    // `0` means active, so a revocation at slot 0 still records slot 1.
    m.revoked_at_slot = slot.max(1);
    Ok(())
}

/// Checks shared by create (`previous == None`) and replace.
pub(crate) fn check_terms(
    owner: &Pubkey,
    args: &CopyMandateArgs,
    live_domain: u8,
    previous: Option<&CopyMandate>,
    now_ts: i64,
) -> Result<()> {
    require!(
        args.accounting_version == live_domain,
        CopyMandateError::Domain
    );
    // Any existing trader account may follow or lead: the trader-account
    // seeds prove both exist, and accounts exist only below the cap. One
    // wallet never follows its own strategy, from any of its accounts.
    require!(owner != &args.leader, CopyMandateError::SelfCopy);
    let current = previous.map_or(0, |m| m.version);
    require!(
        current.checked_add(1) == Some(args.version),
        CopyMandateError::Version
    );
    require!(args.markets != [0; 32], CopyMandateError::NoMarkets);
    require!(
        args.entry_tolerance_bps <= MAX_TOLERANCE_BPS
            && args.exit_tolerance_bps <= MAX_TOLERANCE_BPS,
        CopyMandateError::Tolerance
    );
    require!(
        args.budget > 0 && args.max_position_notional > 0,
        CopyMandateError::Limits
    );
    // An expired, unrevoked mandate may be edited while it stays expired (its
    // exits still mirror the leader), as long as the expiry does not move later.
    let stays_expired = previous.is_some_and(|m| {
        m.revoked_at_slot == 0 && !m.is_active(now_ts) && args.expiry_ts <= m.expiry_ts
    });
    require!(
        args.expiry_ts > now_ts || stays_expired,
        CopyMandateError::Expiry
    );
    // By design: changing direction or budget means stopping and restarting the
    // subscription; protections can change while it runs. Only a replacement
    // that resumes a revoked or expired mandate (and so restarts it) may change
    // them. An edit that keeps an expired mandate expired is locked too: its
    // holdings still mirror the leader's exits under the terms they opened
    // with.
    if let Some(m) = previous.filter(|m| !m.resumes(args, now_ts)) {
        require!(
            args.mode == m.mode && args.budget == m.budget,
            CopyMandateError::ActiveTermsLocked
        );
    }
    Ok(())
}

/// Checks a new or resumed subscription against the leader's strategy:
/// taking entries, allowing the mode, and at the eligibility version the
/// owner reviewed.
pub(crate) fn check_strategy(strategy: &Strategy, args: &CopyMandateArgs) -> Result<()> {
    require!(
        strategy.accepts_entries(),
        CopyMandateError::StrategyNotLive
    );
    require!(strategy.allows(args.mode), CopyMandateError::StrategyMode);
    require!(
        args.strategy_version == strategy.eligibility_version,
        CopyMandateError::StrategyVersion
    );
    Ok(())
}

/// Whether the strategy admits new exposure in `mode`: live, not held and
/// allowing the mode.
pub(crate) fn strategy_admits(strategy: &Strategy, mode: CopyMode) -> bool {
    strategy.accepts_entries() && strategy.allows(mode)
}

/// Whether a replacement would let the mandate take more entry exposure than
/// `previous`: another mode, a market not granted before, a higher budget or
/// position limit, a wider entry tolerance or a later expiry. The exit
/// tolerance and the termination choice protect the follower, so they are
/// not counted.
pub(crate) fn widens_entries(previous: &CopyMandate, args: &CopyMandateArgs) -> bool {
    let new_market = args
        .markets
        .iter()
        .zip(previous.markets.iter())
        .any(|(new, old)| new & !old != 0);
    args.mode != previous.mode
        || new_market
        || args.budget > previous.budget
        || args.max_position_notional > previous.max_position_notional
        || args.entry_tolerance_bps > previous.entry_tolerance_bps
        || args.expiry_ts > previous.expiry_ts
}

/// The strategy checks a replacement needs. While the strategy admits the
/// mode, one that resumes a stopped subscription is a new subscription and
/// one that keeps it running or stopped keeps its eligibility version. While
/// it does not (paused, winding down, held, or the mode not allowed), a
/// replacement may only keep or narrow the entry terms, so a follower can
/// still adjust exit protection and the termination choice but never add
/// exposure to a strategy that takes none.
pub(crate) fn check_replace_strategy(
    strategy: &Strategy,
    previous: &CopyMandate,
    args: &CopyMandateArgs,
    now_ts: i64,
) -> Result<()> {
    let resumes = previous.resumes(args, now_ts);
    if strategy_admits(strategy, args.mode) && resumes {
        return check_strategy(strategy, args);
    }
    if !strategy_admits(strategy, args.mode) {
        // Name the cause: a live, unheld strategy refuses only the mode.
        let refusal = if strategy.accepts_entries() {
            CopyMandateError::StrategyMode
        } else {
            CopyMandateError::StrategyNotLive
        };
        if resumes || widens_entries(previous, args) {
            return Err(refusal.into());
        }
    }
    require!(
        args.strategy_version == previous.strategy_version,
        CopyMandateError::StrategyVersion
    );
    Ok(())
}

/// A trader account that leads a strategy trades only for that strategy, so
/// it cannot also copy another one (and two leaders cannot follow each other).
/// `follower_strategy` is the canonical strategy address of the follower's
/// trader account, checked by the context's seeds; only `publish_strategy`
/// can initialise it, as a Vega-owned account.
pub(crate) fn require_not_leading(follower_strategy: &AccountInfo) -> Result<()> {
    require!(
        !leads(follower_strategy),
        CopyMandateError::FollowerIsStrategy
    );
    Ok(())
}

/// Whether `follower_strategy`, already known to be the canonical strategy
/// address of a trader account, holds a published strategy.
pub(crate) fn leads(follower_strategy: &AccountInfo) -> bool {
    follower_strategy.owner == &crate::ID && !follower_strategy.data_is_empty()
}

/// Whether a mandate has ended (revoked, or expired without a revoke), so its
/// follower account may be released.
pub(crate) fn mandate_ended(m: &CopyMandate, now_ts: i64) -> bool {
    !m.is_active(now_ts)
}

/// The follower's binding for a new subscription: none (first follow, or a
/// released account) or a mandate the owner has revoked. `bound` is the
/// account's current binding and `bound_mandate` the mandate the caller
/// passed for it, with its address. An expired but unrevoked mandate still
/// owns the account: its exits keep mirroring the leader until a revoke stops
/// them.
pub(crate) fn check_rebind(
    bound: Pubkey,
    bound_mandate: Option<(Pubkey, &CopyMandate)>,
) -> Result<()> {
    if bound == Pubkey::default() {
        require!(bound_mandate.is_none(), CopyMandateError::Binding);
        return Ok(());
    }
    let (key, m) = bound_mandate.ok_or(CopyMandateError::Binding)?;
    require_keys_eq!(key, bound, CopyMandateError::Binding);
    require!(
        m.revoked_at_slot != 0,
        CopyMandateError::FollowerAccountBound
    );
    Ok(())
}

/// What a replacement does to its follower account's binding.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ReplaceBinding {
    /// The mandate is already the binding: no flat check, nothing written.
    Keep,
    /// The account is free or bound to another mandate: a resume binds it
    /// under create's rules (`check_rebind`, `require_flat`).
    Rebind,
}

/// Every unrevoked mandate is its account's binding and a revoked one always
/// resumes, so a replacement that does not resume and finds another binding
/// breaks that invariant; it is refused as a backstop.
pub(crate) fn replace_binding(
    resumes: bool,
    bound: Pubkey,
    mandate: Pubkey,
) -> Result<ReplaceBinding> {
    if bound == mandate {
        return Ok(ReplaceBinding::Keep);
    }
    require!(resumes, CopyMandateError::FollowerAccountBound);
    Ok(ReplaceBinding::Rebind)
}

/// `bound_mandate` as `check_rebind` reads it.
fn passed<'a>(m: &'a Option<Box<Account<'_, CopyMandate>>>) -> Option<(Pubkey, &'a CopyMandate)> {
    m.as_deref().map(|m| (m.key(), &**m))
}

/// The flat rule on a decoded portfolio: version 2, or version 3 only when
/// `composite` (release accepts isolated compartments; following does not,
/// since a version-3 portfolio is never copied), and every recorded position
/// exactly zero. Cross and isolated positions share the one array, so one scan
/// covers both. Any residue counts, even below the market's lot.
pub(crate) fn check_flat_positions(
    version: u8,
    composite: bool,
    position_count: u8,
    positions: &[PositionEntry],
) -> Result<()> {
    match version {
        2 => {}
        3 if composite => {}
        3 => return err!(CopyMandateError::FollowerPortfolioUnsupported),
        _ => return err!(ClearingError::Binding),
    }
    let held = positions
        .get(..usize::from(position_count))
        .ok_or(ClearingError::Binding)?;
    require!(
        held.iter().all(|p| p.quantity == 0),
        CopyMandateError::FollowerNotFlat
    );
    Ok(())
}

/// Refuses unless `trader` holds no position in `pool`, the root's funding
/// pool. The pool must sit at its canonical address for this root; its epoch
/// comes from the account, which is sound because a root has exactly one
/// cash pool: `initialize_cash_pool` is the only path that creates one
/// and it also `init`s the vault ledger `["vault", settlement_mint]`, which exists
/// once per mint, the root is the single `["vega"]` account and its USDaf mint
/// never changes, and neither account can be closed. The portfolio must sit at
/// `["funding_portfolio", pool, trader]`; an empty system account there
/// means the account never traded in the pool. Otherwise the portfolio's
/// binding is checked as the fill path checks it.
#[inline(never)]
pub(crate) fn require_flat(
    root: &Account<VegaState>,
    pool: &Account<CashPool>,
    portfolio: &AccountInfo,
    trader: Pubkey,
    composite: bool,
) -> Result<()> {
    let root_key = root.key();
    let pool_key = pool.key();
    let canonical_pool = Pubkey::create_program_address(
        &[
            CASH_POOL_SEED,
            root_key.as_ref(),
            root.settlement_mint.as_ref(),
            &pool.epoch.to_le_bytes(),
            &[pool.bump],
        ],
        &crate::ID,
    )
    .map_err(|_| error!(ClearingError::Binding))?;
    require!(
        pool_key == canonical_pool
            && pool.version == crate::state::funding::CASH_POOL_VERSION
            && pool.units == 1
            && pool.vega_state == root_key
            && pool.quote_mint == root.settlement_mint,
        ClearingError::Binding
    );
    let (canonical_portfolio, _) = Pubkey::find_program_address(
        &[FUNDING_PORTFOLIO_SEED, pool_key.as_ref(), trader.as_ref()],
        &crate::ID,
    );
    require_keys_eq!(portfolio.key(), canonical_portfolio, ClearingError::Binding);
    if portfolio.owner == &anchor_lang::system_program::ID && portfolio.data_is_empty() {
        return Ok(());
    }
    require!(
        portfolio.owner == &crate::ID
            && portfolio.data_len() == crate::state::funding::FundingPortfolio::LEN,
        ClearingError::Binding
    );
    let p = Box::new(
        FundingPortfolio::try_deserialize(&mut portfolio.try_borrow_data()?.as_ref())
            .map_err(|_| error!(ClearingError::Binding))?,
    );
    require!(
        p.units == 1
            && p.epoch == pool.epoch
            && p.state.pool == pool_key
            && p.state.trader_account == trader,
        ClearingError::Binding
    );
    check_flat_positions(
        p.version,
        composite,
        p.state.position_count,
        &p.state.positions,
    )
}

#[derive(Accounts)]
#[instruction(args: CopyMandateArgs)]
pub struct CreateCopyMandate<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    /// Writable: the new mandate becomes its binding.
    #[account(
        mut,
        seeds = [TRADER_SEED, owner.key().as_ref(), &args.owner_index.to_le_bytes()],
        bump,
        constraint = trader_account.owner == owner.key() @ CopyMandateError::Binding,
        constraint = trader_account.vega_state == vega_state.key() @ CopyMandateError::Binding,
    )]
    pub trader_account: Box<Account<'info, TraderAccount>>,
    #[account(
        seeds = [TRADER_SEED, args.leader.as_ref(), &args.leader_index.to_le_bytes()],
        bump,
        constraint = leader_trader_account.owner == args.leader @ CopyMandateError::Binding,
        constraint = leader_trader_account.vega_state == vega_state.key() @ CopyMandateError::Binding,
    )]
    pub leader_trader_account: Box<Account<'info, TraderAccount>>,
    #[account(
        init,
        payer = owner,
        space = CopyMandate::LEN,
        seeds = [COPY_MANDATE_SEED, owner.key().as_ref(), args.owner_index.to_le_bytes().as_ref(),
            args.leader.as_ref(), args.leader_index.to_le_bytes().as_ref()],
        bump,
    )]
    pub mandate: Box<Account<'info, CopyMandate>>,
    #[account(mut)]
    pub owner: Signer<'info>,
    pub system_program: Program<'info, System>,
    /// The protocol ceilings the terms must sit inside.
    #[account(
        seeds = [COPY_CONFIG_SEED, vega_state.key().as_ref()],
        bump = copy_config.bump,
    )]
    pub copy_config: Box<Account<'info, CopyConfig>>,
    /// The leader's published strategy; a leader that never published has
    /// none, and the subscription is refused.
    #[account(
        seeds = [STRATEGY_SEED, leader_trader_account.key().as_ref()],
        bump = strategy.bump,
        has_one = vega_state @ CopyMandateError::Binding,
        has_one = leader_trader_account @ CopyMandateError::Binding,
    )]
    pub strategy: Box<Account<'info, Strategy>>,
    /// CHECK: the follower trader account's own strategy address, canonical by
    /// these seeds; `require_not_leading` refuses it if it holds a strategy.
    #[account(
        seeds = [STRATEGY_SEED, trader_account.key().as_ref()],
        bump,
    )]
    pub follower_strategy: UncheckedAccount<'info>,
    /// The root's cash pool, for the flat check; bound by `require_flat`.
    pub pool: Box<Account<'info, CashPool>>,
    /// CHECK: the follower's portfolio in `pool`, or an empty system account if
    /// it never traded there; address and contents checked by `require_flat`.
    pub follower_portfolio: UncheckedAccount<'info>,
    /// The mandate the follower account is bound to; passed only when it is
    /// bound, and checked by `check_rebind`.
    pub bound_mandate: Option<Box<Account<'info, CopyMandate>>>,
    /// CHECK: the owner wallet's Vega compliance record address,
    /// derived and read by `require_unrestricted`.
    pub restriction: UncheckedAccount<'info>,
    /// CHECK: the leader wallet's Vega compliance record address,
    /// derived and read by `require_unrestricted`: a restricted leader is
    /// not newly followed.
    pub leader_restriction: UncheckedAccount<'info>,
}

#[derive(Accounts)]
#[instruction(args: CopyMandateArgs)]
pub struct ReplaceCopyMandate<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    #[account(
        mut,
        seeds = [COPY_MANDATE_SEED, owner.key().as_ref(), args.owner_index.to_le_bytes().as_ref(),
            args.leader.as_ref(), args.leader_index.to_le_bytes().as_ref()],
        bump = mandate.bump,
        has_one = owner @ CopyMandateError::Binding,
        has_one = vega_state @ CopyMandateError::Binding,
    )]
    pub mandate: Box<Account<'info, CopyMandate>>,
    pub owner: Signer<'info>,
    /// The protocol ceilings the terms must sit inside.
    #[account(
        seeds = [COPY_CONFIG_SEED, vega_state.key().as_ref()],
        bump = copy_config.bump,
    )]
    pub copy_config: Box<Account<'info, CopyConfig>>,
    /// The leader's strategy, named by the trader account the mandate bound.
    #[account(
        seeds = [STRATEGY_SEED, mandate.leader_trader_account.as_ref()],
        bump = strategy.bump,
        has_one = vega_state @ CopyMandateError::Binding,
        constraint = strategy.leader_trader_account == mandate.leader_trader_account
            @ CopyMandateError::Binding,
    )]
    pub strategy: Box<Account<'info, Strategy>>,
    /// CHECK: the follower trader account's own strategy address, canonical by
    /// these seeds; a replacement that resumes the subscription refuses it if
    /// it holds a strategy (`require_not_leading`).
    #[account(
        seeds = [STRATEGY_SEED, mandate.trader_account.as_ref()],
        bump,
    )]
    pub follower_strategy: UncheckedAccount<'info>,
    /// The follower trader account the mandate names. Writable: a resume that
    /// rebinds it writes the binding.
    #[account(
        mut,
        seeds = [TRADER_SEED, owner.key().as_ref(), &args.owner_index.to_le_bytes()],
        bump = trader_account.bump,
        constraint = trader_account.key() == mandate.trader_account @ CopyMandateError::Binding,
    )]
    pub trader_account: Box<Account<'info, TraderAccount>>,
    /// The root's cash pool, for the flat check: required when the
    /// replacement rebinds the account, refused otherwise.
    pub pool: Option<Box<Account<'info, CashPool>>>,
    /// CHECK: required when rebinding, refused otherwise; checked by
    /// `require_flat`.
    pub follower_portfolio: Option<UncheckedAccount<'info>>,
    /// The mandate the account is bound to; required only when rebinding an
    /// account bound to another mandate (`check_rebind`), refused otherwise.
    pub bound_mandate: Option<Box<Account<'info, CopyMandate>>>,
    /// CHECK: the owner wallet's Vega compliance record address,
    /// derived and read by `require_unrestricted`.
    pub restriction: UncheckedAccount<'info>,
    /// CHECK: the leader wallet's Vega compliance record address,
    /// derived and read by `require_unrestricted`: a restricted leader is
    /// not newly followed.
    pub leader_restriction: UncheckedAccount<'info>,
}

#[derive(Accounts)]
#[instruction(args: RevokeCopyMandateArgs)]
pub struct RevokeCopyMandate<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    #[account(
        mut,
        seeds = [COPY_MANDATE_SEED, owner.key().as_ref(), args.owner_index.to_le_bytes().as_ref(),
            args.leader.as_ref(), args.leader_index.to_le_bytes().as_ref()],
        bump = mandate.bump,
        has_one = owner @ CopyMandateError::Binding,
        has_one = vega_state @ CopyMandateError::Binding,
    )]
    pub mandate: Box<Account<'info, CopyMandate>>,
    pub owner: Signer<'info>,
    /// CHECK: derived and read by `is_restricted`.
    /// The owner wallet's Vega compliance record address. A restricted
    /// wallet may revoke only while its follower account is flat.
    pub restriction: UncheckedAccount<'info>,
    /// The root's cash pool, for the flat check of a restricted wallet's
    /// follower account; bound by `require_flat` only on that path.
    pub pool: Box<Account<'info, CashPool>>,
    /// CHECK: checked by `require_flat` on the restricted path.
    /// The mandate's follower account's portfolio in `pool`, or an empty
    /// system account if it never traded there.
    pub follower_portfolio: UncheckedAccount<'info>,
}

#[derive(Accounts)]
#[instruction(owner_index: u16)]
pub struct ReleaseFollowerAccount<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    /// The wallet. Agent keys sign orders only: the trader account below is
    /// derived from this signer, so no other key can release it.
    pub owner: Signer<'info>,
    #[account(
        mut,
        seeds = [TRADER_SEED, owner.key().as_ref(), &owner_index.to_le_bytes()],
        bump = trader_account.bump,
        constraint = trader_account.owner == owner.key() @ CopyMandateError::Binding,
        constraint = trader_account.vega_state == vega_state.key() @ CopyMandateError::Binding,
    )]
    pub trader_account: Box<Account<'info, TraderAccount>>,
    /// The mandate the account is bound to. An unbound account's binding is
    /// the default key, which no mandate has, so releasing it is refused.
    #[account(
        mut,
        constraint = bound_mandate.key() == trader_account.copy_mandate @ CopyMandateError::Binding,
        has_one = owner @ CopyMandateError::Binding,
        has_one = vega_state @ CopyMandateError::Binding,
        has_one = trader_account @ CopyMandateError::Binding,
    )]
    pub bound_mandate: Box<Account<'info, CopyMandate>>,
    /// The root's cash pool, for the flat check; bound by `require_flat`.
    pub pool: Box<Account<'info, CashPool>>,
    /// CHECK: the account's portfolio in `pool`, or an empty system account if
    /// it never traded there; checked by `require_flat`.
    pub follower_portfolio: UncheckedAccount<'info>,
    /// CHECK: not read; the wallet's registry record address by convention.
    /// Not read: the release moves no cash, collateral or lamports out of
    /// Vega, so a restricted wallet may send it; the account stays so the
    /// list is as integrators build it.
    pub restriction: UncheckedAccount<'info>,
}

/// Owner-signed: the terms must be version 1 and inside the protocol ceilings, and the
/// mandate binds the owner's and the leader's trader accounts before the subscription starts.
pub fn create_copy_mandate(ctx: Context<CreateCopyMandate>, args: CopyMandateArgs) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let domain = FUNDING_DOMAIN;
    let a = ctx.accounts;
    // A restricted wallet takes on no new copy exposure, and none may start
    // following a restricted leader.
    require_unrestricted(&a.restriction, &a.owner.key())?;
    require_unrestricted(&a.leader_restriction, &args.leader)?;
    check_terms(
        &a.owner.key(),
        &args,
        domain,
        None,
        Clock::get()?.unix_timestamp,
    )?;
    crate::instructions::copy::copy_config::check_args(&a.copy_config, &args)?;
    check_strategy(&a.strategy, &args)?;
    require_not_leading(&a.follower_strategy)?;
    // A sub-account follows one mandate at a time, and starts flat so every
    // holding it then has was copied under that mandate.
    let previous = a.trader_account.copy_mandate;
    check_rebind(previous, passed(&a.bound_mandate))?;
    require_flat(
        &a.vega_state,
        &a.pool,
        &a.follower_portfolio,
        a.trader_account.key(),
        false,
    )?;
    let m = &mut a.mandate;
    m.vega_state = a.vega_state.key();
    m.owner = a.owner.key();
    m.owner_index = args.owner_index;
    m.trader_account = a.trader_account.key();
    m.leader = args.leader;
    m.leader_index = args.leader_index;
    m.leader_trader_account = a.leader_trader_account.key();
    m.bump = ctx.bumps.mandate;
    m.set_terms(&args, domain);
    m.activate(args.version, Clock::get()?.slot);
    a.trader_account.copy_mandate = a.mandate.key();
    emit_mandate_set(&a.mandate, a.strategy.key(), true, previous);
    Ok(())
}

fn emit_mandate_set(m: &Account<CopyMandate>, strategy: Pubkey, restarted: bool, previous: Pubkey) {
    emit!(CopyMandateSet {
        mandate: m.key(),
        owner: m.owner,
        owner_index: m.owner_index,
        trader_account: m.trader_account,
        leader: m.leader,
        leader_index: m.leader_index,
        leader_trader_account: m.leader_trader_account,
        strategy,
        version: m.version,
        mode: m.mode,
        restarted,
        previous_mandate: previous,
    });
}

fn emit_mandate_revoked(m: &Account<CopyMandate>) {
    emit!(CopyMandateRevoked {
        mandate: m.key(),
        owner: m.owner,
        leader: m.leader,
        version: m.version,
        revoked_at_slot: m.revoked_at_slot,
        owner_index: m.owner_index,
        trader_account: m.trader_account,
        leader_index: m.leader_index,
        leader_trader_account: m.leader_trader_account,
    });
}

/// Owner-signed; the version must be exactly one higher. An active mandate cannot change mode
/// or budget. A revoked mandate, or an expired one renewed into the future, restarts (P&L and
/// exposure reset, only later leader runs copied); an edit that leaves it expired keeps both.
/// Resuming a stopped mandate needs the checks a new one does; while the strategy takes no
/// entries in this mode, only a replacement that does not widen the entry terms is accepted.
pub fn replace_copy_mandate(ctx: Context<ReplaceCopyMandate>, args: CopyMandateArgs) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let domain = FUNDING_DOMAIN;
    let a = ctx.accounts;
    // The leader is the one the mandate bound.
    require_unrestricted(&a.restriction, &a.owner.key())?;
    require_unrestricted(&a.leader_restriction, &a.mandate.leader)?;
    let clock = Clock::get()?;
    let now_ts = clock.unix_timestamp;
    check_terms(&a.owner.key(), &args, domain, Some(&a.mandate), now_ts)?;
    crate::instructions::copy::copy_config::check_args(&a.copy_config, &args)?;
    check_replace_strategy(&a.strategy, &a.mandate, &args, now_ts)?;
    let resumes = a.mandate.resumes(&args, now_ts);
    let key = a.mandate.key();
    let previous = a.trader_account.copy_mandate;
    if resumes {
        require_not_leading(&a.follower_strategy)?;
    }
    // Re-following under the bound mandate keeps the account's holdings in
    // the same strategy's sub-account, so it needs no flat check. A rebind
    // (the account was released, or is bound to another, revoked mandate) is
    // a new subscription on the account and follows create's rules.
    match replace_binding(resumes, previous, key)? {
        // As create refuses a bound mandate on a free account, a replacement
        // that binds nothing takes none of the rebind accounts, so the
        // account list always says which path ran.
        ReplaceBinding::Keep => require!(
            a.pool.is_none() && a.follower_portfolio.is_none() && a.bound_mandate.is_none(),
            CopyMandateError::Binding
        ),
        ReplaceBinding::Rebind => {
            check_rebind(previous, passed(&a.bound_mandate))?;
            let pool = a.pool.as_ref().ok_or(CopyMandateError::Binding)?;
            let portfolio = a
                .follower_portfolio
                .as_ref()
                .ok_or(CopyMandateError::Binding)?;
            let trader = a.trader_account.key();
            require_flat(&a.vega_state, pool, portfolio, trader, false)?;
            a.trader_account.copy_mandate = key;
        }
    }
    a.mandate.replace_terms(&args, domain, now_ts, clock.slot);
    emit_mandate_set(&a.mandate, a.strategy.key(), resumes, previous);
    Ok(())
}

/// Funding domain; not paused: an owner can stop copying at any time. A
/// wallet the registry restricts may stop only while its follower account
/// is flat: the sequencer refuses a restricted wallet's own orders, so the
/// leader's mirrored exits are the only way such a position closes, and a
/// revoke stops them.
pub fn revoke_copy_mandate(
    ctx: Context<RevokeCopyMandate>,
    args: RevokeCopyMandateArgs,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let a = &ctx.accounts;
    if is_restricted(&a.restriction, &a.owner.key())? {
        let not_flat = error!(CopyMandateError::FollowerNotFlat);
        require_flat(
            &a.vega_state,
            &a.pool,
            &a.follower_portfolio,
            a.mandate.trader_account,
            true,
        )
        .map_err(|e| {
            if e == not_flat {
                error!(crate::errors::ComplianceError::WalletRestricted)
            } else {
                e
            }
        })?;
    }
    let m = &mut ctx.accounts.mandate;
    revoke(m, args.expected_version, Clock::get()?.slot)?;
    emit_mandate_revoked(m);
    Ok(())
}

/// Wallet-signed; funding domain; not paused (it moves no money). Turns a
/// follower account back into an ordinary one once its mandate has ended and
/// it holds no position: an active mandate must be revoked first, and an
/// expired one is revoked here, so a cleared binding never leaves a mandate
/// that later copy slices would still mirror exits for. The mandate stays as
/// revoked history; only an owner-signed `replace_copy_mandate` can bind it
/// again. Pending losses, credit-line draws and collateral sales stay with
/// the account. Revoked and flat is the on-chain proof that the account has
/// no part in an open copy slice: later chunks skip a revoked mandate. A
/// restricted wallet may release: no cash, collateral or lamports leave
/// Vega. The release lifts the account's on-chain reduce-only order limit
/// (`FollowerOrderNotReduceOnly`) and the guard that a follower cannot lead;
/// publishing a strategy still reads the record, and for new orders the
/// sequencer is the only gate for a restricted wallet.
pub fn release_follower_account(
    ctx: Context<ReleaseFollowerAccount>,
    _owner_index: u16,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let a = ctx.accounts;
    let clock = Clock::get()?;
    require!(
        mandate_ended(&a.bound_mandate, clock.unix_timestamp),
        CopyMandateError::MandateStillActive
    );
    require_flat(
        &a.vega_state,
        &a.pool,
        &a.follower_portfolio,
        a.trader_account.key(),
        true,
    )?;
    let m = &mut a.bound_mandate;
    let revoked_here = m.revoked_at_slot == 0;
    if revoked_here {
        let version = m.version;
        revoke(m, version, clock.slot)?;
        emit_mandate_revoked(m);
    }
    a.trader_account.copy_mandate = Pubkey::default();
    emit!(FollowerAccountReleased {
        trader_account: a.trader_account.key(),
        owner: a.owner.key(),
        account_index: a.trader_account.account_index,
        mandate: m.key(),
        mandate_version: m.version,
        revoked_here,
        slot: clock.slot,
    });
    Ok(())
}
