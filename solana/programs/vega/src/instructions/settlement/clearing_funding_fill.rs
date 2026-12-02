//! Domain-2 settlement, bound to the settler key in `ProtocolConfig`, with the
//! three settlement phases in `settlement_phases`.
//! The pooled accounts it loads are created by `initialize_cash_pool`,
//! `list_funding_market` and `create_trader_account`.
//! Remaining accounts are maker/taker nonce, current FundingMarket, then the
//! sorted complete union of other (PerpMarket, oracle, FundingMarket) triples.
//! While `ProtocolConfig.collateral_margin` is on, the bound routes then take
//! one (CollateralAsset, price account) pair per non-USDaf mint either trader
//! holds, sorted by mint (`collateral_value`); while it is off, none. When
//! either trader's line record is needed (`debt_margin::line_required`: its
//! debt marker `FundingCollateral::has_debt` is set, or
//! `ProtocolConfig.collateral_recognition` is on and its collateral counts),
//! they end with vega-liquidity's config, its debt pool and each such
//! trader's borrow record, maker first (`debt_margin::read_debts`);
//! otherwise none.
//!
//! A group fill (`FillArgs::extra_makers`, at most
//! `MAX_GROUP_LEGS` legs in all) settles one taker order against the named
//! maker and each further maker in turn, in one instruction or not at all.
//! The Ed25519 instruction carries the leg-0 maker's, the taker's, then each
//! further maker's signed order. The taker's order is staged once with the
//! group's total (its TIF, including a FOK's whole size, is checked against
//! that total), each maker's with its own leg and stated prior; each leg is
//! admitted (tick, lot, minimum, dust) as the pair it is, the taker at its
//! position after the legs before it, and then settles through the kernel
//! with its own phases, fees, health and caps. Remaining accounts: the two
//! nonces and the funding market (and both compartments) as above, then per
//! further maker its group (`GROUP_MAKER_ACCOUNTS`, plus its compartment on
//! the compartment route), then the tail shared by every party
//! (`party_tail`: the sorted union of every party's other-market triples,
//! the union collateral pairs, then the debt accounts with each marked
//! party's borrow record in party order: leg-0 maker, taker, further
//! makers). Every account of every leg is distinct (`Dependencies`).
use crate::constants::{
    AGENT_AUTH_SEED, AGENT_NONCE_SEED, FUNDING_BOOK_SEED, FUNDING_PORTFOLIO_SEED, PERP_MARKET_SEED,
    TRADER_SEED, VAULT_AUTHORITY_SEED, VAULT_LEDGER_SEED, VEGA_STATE_SEED,
};
use crate::instructions::settlement::clearing_funding_fees::{FeeRole, FeeSchedule};
use crate::instructions::settlement::clearing_funding_isolated as compartments;
use crate::instructions::settlement::party_tail::{shared_tail_with, Tail, TailParty};
use crate::instructions::settlement::rate_accounts::{
    SettlementRateAccounts, SettlementRateAccountsBumps,
    __client_accounts_settlement_rate_accounts, __cpi_client_accounts_settlement_rate_accounts,
};
use crate::instructions::liquidation::event_lock::{
    lower_demand, refuse_locked_leg, OwnFill, require_locked_leg_reduces, split_demand_accounts,
    DemandAccounts, LockedParty,
};
use crate::instructions::settlement::fee_wallet::{
    send_booked_fees, FeeKeys, FeeWalletAccounts, FeeWalletAccountsBumps,
    __client_accounts_fee_wallet_accounts, __cpi_client_accounts_fee_wallet_accounts,
};
use crate::instructions::settlement::settlement_phases::PhaseState;
use crate::state::funding::{FundingBook, FundingPortfolio};
use crate::state::{FundingSettlement, FundingSettlementLedger};
use crate::{
    clearing::MarketTotals, clearing_core::*, errors::VegaError, events::ClearingOrdersCancelled,
    instructions::admin::clearing_funding_state::*, instructions::settlement::auth::admission,
    instructions::settlement::auth::order::*, instructions::settlement::auth::settle_order::*,
    instructions::settlement::auth::signed_fill::*, math::clearing_funding::*, state::*,
};
use anchor_lang::prelude::*;
use anchor_lang::AccountsExit;

#[derive(Accounts)]
pub struct SettleFundingFill<'info> {
    #[account(
        mut,
        seeds = [VEGA_STATE_SEED],
        bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    #[account(
        mut,
        seeds = [PERP_MARKET_SEED, &perp_market.market_index.to_le_bytes()],
        bump,
    )]
    pub perp_market: Box<Account<'info, PerpMarket>>,
    /// CHECK: the instructions sysvar (address constraint); `verify_orders_prior`
    /// reads the Ed25519 instruction before this one from it.
    #[account(address = anchor_lang::solana_program::sysvar::instructions::ID)]
    pub instructions_sysvar: AccountInfo<'info>,
    #[account(
        seeds = [TRADER_SEED, maker_trader_account.owner.as_ref(), &maker_trader_account.account_index.to_le_bytes()],
        bump,
    )]
    pub maker_trader_account: Box<Account<'info, TraderAccount>>,
    #[account(
        seeds = [AGENT_AUTH_SEED, maker_agent_auth.trader.as_ref(), maker_agent_auth.agent.as_ref()],
        bump,
    )]
    pub maker_agent_auth: Box<Account<'info, AgentAuth>>,
    #[account(
        mut,
        seeds = [FUNDING_CASH_SEED, pool.key().as_ref(), maker_trader_account.key().as_ref()],
        bump,
    )]
    pub maker_cash: Box<Account<'info, FundingCash>>,
    #[account(
        mut,
        seeds = [FUNDING_PORTFOLIO_SEED, pool.key().as_ref(), maker_trader_account.key().as_ref()],
        bump,
    )]
    pub maker_portfolio: Box<Account<'info, FundingPortfolio>>,
    #[account(
        seeds = [TRADER_SEED, taker_trader_account.owner.as_ref(), &taker_trader_account.account_index.to_le_bytes()],
        bump,
    )]
    pub taker_trader_account: Box<Account<'info, TraderAccount>>,
    #[account(
        seeds = [AGENT_AUTH_SEED, taker_agent_auth.trader.as_ref(), taker_agent_auth.agent.as_ref()],
        bump,
    )]
    pub taker_agent_auth: Box<Account<'info, AgentAuth>>,
    #[account(
        mut,
        seeds = [FUNDING_CASH_SEED, pool.key().as_ref(), taker_trader_account.key().as_ref()],
        bump,
    )]
    pub taker_cash: Box<Account<'info, FundingCash>>,
    #[account(
        mut,
        seeds = [FUNDING_PORTFOLIO_SEED, pool.key().as_ref(), taker_trader_account.key().as_ref()],
        bump,
    )]
    pub taker_portfolio: Box<Account<'info, FundingPortfolio>>,
    #[account(
        mut,
        seeds = [CASH_POOL_SEED, vega_state.key().as_ref(), vega_state.settlement_mint.as_ref(), &pool.epoch.to_le_bytes()],
        bump,
    )]
    pub pool: Box<Account<'info, CashPool>>,
    #[account(
        mut,
        seeds = [FUNDING_BOOK_SEED, pool.key().as_ref(), perp_market.key().as_ref()],
        bump,
    )]
    pub book: Box<Account<'info, FundingBook>>,
    /// CHECK: owner, binding, timestamp and layout validated by trusted_market.
    pub oracle: AccountInfo<'info>,
    /// Writable: the fill's fees leave the vault for the fee wallet, so the
    /// ledger's deposits fall with them.
    #[account(
        mut,
        seeds = [VAULT_LEDGER_SEED, vega_state.settlement_mint.as_ref()],
        bump,
    )]
    pub vault_ledger: Box<Account<'info, VaultLedger>>,
    pub sequencer: Signer<'info>,
}

/// The public fill entrypoints: the shared fill accounts plus the protocol
/// config, which binds the submitter to the settler role. Without this check
/// any key holding two signed orders could land or replay them.
#[derive(Accounts)]
pub struct SettleFundingFillBound<'info> {
    pub fill: SettleFundingFill<'info>,
    #[account(
        seeds = [PROTOCOL_CONFIG_SEED, fill.vega_state.key().as_ref()],
        bump = config.bump,
        constraint = is_settler(&config, &fill.sequencer.key())
            @ crate::errors::SettlementError::UnauthorizedSubmitter,
    )]
    pub config: Box<Account<'info, ProtocolConfig>>,
    /// Canonical address and binding checked by `require_bound` (9107).
    #[account(mut)]
    pub maker_settlement: Box<Account<'info, FundingSettlement>>,
    #[account(mut)]
    pub taker_settlement: Box<Account<'info, FundingSettlement>>,
    #[account(mut)]
    pub settlement_ledger: Box<Account<'info, FundingSettlementLedger>>,
    /// Each side's non-USDaf collateral list, which counts toward its cross
    /// margin; binding checked by `require_collateral_list`.
    #[account(
        seeds = [FUNDING_COLLATERAL_SEED, fill.pool.key().as_ref(), fill.maker_trader_account.key().as_ref()],
        bump = maker_collateral.bump,
    )]
    pub maker_collateral: Box<Account<'info, FundingCollateral>>,
    #[account(
        seeds = [FUNDING_COLLATERAL_SEED, fill.pool.key().as_ref(), fill.taker_trader_account.key().as_ref()],
        bump = taker_collateral.bump,
    )]
    pub taker_collateral: Box<Account<'info, FundingCollateral>>,
    /// The pool vault, the fee wallet, the vault authority and SPL Token:
    /// the fill's fees go to the fee wallet in this instruction.
    pub fees: FeeWalletAccounts<'info>,
    /// The sUSDaf settlement rate (`SettlementRate`, the staking vault, the
    /// sUSDaf mint), read-only: every leg converts at its one Valid reading.
    pub rate: SettlementRateAccounts<'info>,
}

/// Owner-only permission reduction (`cancel_funding_orders_through`),
/// including while paused: the tombstone binds every agent of the wallet, so
/// no agent may set it. No account close, initializer or reset: the
/// portfolio-wide nonce tombstone survives every agent.
#[derive(Accounts)]
pub struct FundingOwnerLifecycle<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    #[account(
        seeds = [CASH_POOL_SEED, vega_state.key().as_ref(), vega_state.settlement_mint.as_ref(), &pool.epoch.to_le_bytes()],
        bump,
    )]
    pub pool: Box<Account<'info, CashPool>>,
    pub owner: Signer<'info>,
    #[account(
        seeds = [TRADER_SEED, owner.key().as_ref(), &trader_account.account_index.to_le_bytes()],
        bump,
    )]
    pub trader_account: Box<Account<'info, TraderAccount>>,
    #[account(
        mut,
        seeds = [FUNDING_PORTFOLIO_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump,
    )]
    pub portfolio: Box<Account<'info, FundingPortfolio>>,
    /// CHECK: not read: a restricted wallet may cancel. Kept so the account
    /// list stays as integrators build it (the owner wallet's registry
    /// record address by convention); it must still differ from every other
    /// account of the instruction.
    pub restriction: UncheckedAccount<'info>,
}

/// Cancel all agents' nonces <= nonce permanently. Equal/lower retries reject
/// with Replay and no writes; u64::MAX irreversibly disables future fills.
/// Their order slots and their execution history entries outside an OCO
/// group are removed; OCO entries stay until they expire. A wallet
/// restricted in the registry may still cancel: cancelling only takes risk
/// away, so the record is not read.
pub fn cancel_funding_orders_through(
    ctx: Context<FundingOwnerLifecycle>,
    epoch: u64,
    nonce: u64,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    funding_owner_lifecycle(ctx, epoch, nonce)
}

/// Slot retirement: signed by the settler, the trader account's owner, or an
/// active trade agent of the owner's wallet whose authorization is
/// `agent_auth`. It removes only slots that can never fill again, so any of
/// them may free the space a full portfolio needs.
#[derive(Accounts)]
pub struct FundingSlotRetirement<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    #[account(
        seeds = [PROTOCOL_CONFIG_SEED, vega_state.key().as_ref()],
        bump = config.bump,
    )]
    pub config: Box<Account<'info, ProtocolConfig>>,
    #[account(
        seeds = [CASH_POOL_SEED, vega_state.key().as_ref(), vega_state.settlement_mint.as_ref(), &pool.epoch.to_le_bytes()],
        bump,
    )]
    pub pool: Box<Account<'info, CashPool>>,
    pub authority: Signer<'info>,
    #[account(
        seeds = [TRADER_SEED, trader_account.owner.as_ref(), &trader_account.account_index.to_le_bytes()],
        bump,
    )]
    pub trader_account: Box<Account<'info, TraderAccount>>,
    #[account(
        mut,
        seeds = [FUNDING_PORTFOLIO_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump,
    )]
    pub portfolio: Box<Account<'info, FundingPortfolio>>,
    /// The signing agent's authorization when an agent signs (the program id
    /// otherwise).
    #[account(
        seeds = [AGENT_AUTH_SEED, trader_account.owner.as_ref(), authority.key().as_ref()],
        bump = agent_auth.bump,
    )]
    pub agent_auth: Option<Box<Account<'info, AgentAuth>>>,
    /// CHECK: the owner wallet's Vega compliance record address,
    /// derived and read by `require_unrestricted` when the owner or an agent
    /// signs; not read when the settler signs.
    pub restriction: UncheckedAccount<'info>,
}

/// Refuses a signer that is neither `owner` nor an active, unexpired trade
/// agent of `owner`'s wallet (`agent_auth`, at its canonical address for the
/// signer; checked by the context's seeds).
fn require_owner_or_agent(
    owner: Pubkey,
    signer: Pubkey,
    agent_auth: Option<&AgentAuth>,
    now: i64,
) -> Result<()> {
    if signer == owner {
        return Ok(());
    }
    let auth = agent_auth.ok_or_else(|| error!(VegaError::Unauthorized))?;
    require!(
        auth.trader == owner
            && auth.agent == signer
            && auth.active
            && auth.permissions == crate::instructions::settlement::auth::agent::PERM_TRADE
            && (auth.expiry_ts == 0 || now < auth.expiry_ts),
        VegaError::Unauthorized
    );
    Ok(())
}

/// Frees the trader's order slots and execution history entries that can
/// never fill again: an order whose expiry has passed (validation refuses
/// it), whose nonce is at or below the portfolio's cancel-through nonce
/// (`ClearingError::Replay`), or at or below its agent's cancel watermark,
/// read from that agent's `AgentNonce` in the remaining accounts
/// (`NonceBelowWatermark`). A history entry in an OCO group stays until it
/// expires, since its siblings may hold higher nonces. A live slot or entry
/// is kept as it is. The expiry floor rises to the largest expiry removed
/// because it passed, never from a cancelled order, so a retired order stays
/// refused even if the clock goes back. Remaining accounts: a version-3
/// portfolio's compartment first, then any number of the owner's agents'
/// `AgentNonce` accounts (read-only, each once). Not pause-gated: no money
/// moves.
pub fn retire_funding_order_slots(ctx: Context<FundingSlotRetirement>, epoch: u64) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let a = ctx.accounts;
    let now = Clock::get()?.unix_timestamp;
    let owner = a.trader_account.owner;
    let signer = a.authority.key();
    let settler = a.config.settler != Pubkey::default() && signer == a.config.settler;
    if !settler {
        require_owner_or_agent(owner, signer, a.agent_auth.as_deref().map(|x| &**x), now)?;
        // The wallet starts this one; the settler's own cleanup reads nothing.
        crate::state::restriction::require_unrestricted(&a.restriction, &owner)?;
    }
    let composite = a.portfolio.version == 3;
    let (compartment, nonces) = if composite {
        let (c, rest) = ctx
            .remaining_accounts
            .split_first()
            .ok_or_else(|| error!(ClearingError::Dependencies))?;
        (Some(c), rest)
    } else {
        (None, ctx.remaining_accounts)
    };
    let mut keys = vec![
        a.vega_state.key(),
        a.config.key(),
        a.pool.key(),
        signer,
        a.trader_account.key(),
        a.portfolio.key(),
        a.restriction.key(),
    ];
    keys.extend(a.agent_auth.as_ref().map(|x| x.key()));
    keys.extend(ctx.remaining_accounts.iter().map(|x| x.key()));
    bind_lifecycle(
        (&a.vega_state, &a.pool, &a.trader_account, &a.portfolio),
        [
            ctx.bumps.vega_state,
            ctx.bumps.pool,
            ctx.bumps.trader_account,
            ctx.bumps.portfolio,
        ],
        epoch,
        compartment,
        keys,
    )?;
    let mut watermarks: Vec<(Pubkey, u64)> = Vec::with_capacity(nonces.len());
    for ai in nonces {
        require!(
            *ai.owner == crate::ID && !ai.executable && !ai.is_writable,
            ClearingError::Dependencies
        );
        let n = AgentNonce::try_deserialize(&mut ai.try_borrow_data()?.as_ref())?;
        let (key, bump) = Pubkey::find_program_address(
            &[AGENT_NONCE_SEED, owner.as_ref(), n.agent.as_ref()],
            &crate::ID,
        );
        require!(
            key == ai.key() && n.initialized() && n.trader == owner && n.bump == bump,
            ClearingError::Binding
        );
        watermarks.push((n.agent, n.cancel_watermark));
    }
    let p = &mut a.portfolio.state;
    let old_count = p.order_count;
    let mut retained = 0usize;
    let mut expired = i64::MIN;
    for i in 0..usize::from(old_count) {
        let entry = p.orders[i];
        if !slot_retirable(&entry, now, p.cancel_through, &watermarks) {
            p.orders[retained] = entry;
            retained += 1;
        } else if entry.expiry <= now {
            expired = expired.max(entry.expiry);
        }
    }
    for entry in &mut p.orders[retained..] {
        *entry = OrderConsumption::default();
    }
    p.order_count = retained as u8;
    p.history_expiry_floor = p.history_expiry_floor.max(expired);
    let history_before = p.history_count;
    crate::clearing_lifecycle::prune_expired(p, now);
    let cancel_through = p.cancel_through;
    crate::clearing_lifecycle::drop_cancelled(p, cancel_through, &watermarks);
    let (history_retained, history_expiry_floor) = (p.history_count, p.history_expiry_floor);
    emit!(crate::events::OrderSlotsRetired {
        portfolio: a.portfolio.key(),
        authority: signer,
        removed: old_count - retained as u8,
        retained: retained as u8,
        history_removed: history_before - history_retained,
        history_retained,
        history_expiry_floor,
    });
    Ok(())
}

/// Whether an order slot can never fill again: its order has expired (an
/// order is refused from its expiry on), or its nonce is at or below the
/// portfolio's cancel-through nonce or its agent's cancel watermark (one of
/// `watermarks`, by agent). Its fill progress does not matter.
pub(crate) fn slot_retirable(
    slot: &OrderConsumption,
    now: i64,
    cancel_through: u64,
    watermarks: &[(Pubkey, u64)],
) -> bool {
    slot.expiry <= now
        || slot.nonce <= cancel_through
        || watermarks
            .iter()
            .any(|(agent, mark)| *agent == slot.agent && slot.nonce <= *mark)
}

/// The binding every order-lifecycle instruction checks: every account
/// distinct (`keys`), the root, pool, trader account and portfolio canonical
/// and bound to each other at `epoch`, and a version-3 portfolio's
/// compartment (`compartment`) valid; a version-2 portfolio passes none.
fn bind_lifecycle(
    (vega_state, pool, trader_account, portfolio): (
        &Account<VegaState>,
        &Account<CashPool>,
        &Account<TraderAccount>,
        &Account<FundingPortfolio>,
    ),
    [vega_bump, pool_bump, trader_bump, portfolio_bump]: [u8; 4],
    epoch: u64,
    compartment: Option<&AccountInfo>,
    mut keys: Vec<Pubkey>,
) -> Result<()> {
    require!(
        compartment.is_some() == (portfolio.version == 3),
        ClearingError::Dependencies
    );
    keys.ssort();
    require!(
        keys.windows(2).all(|w| w[0] != w[1]),
        ClearingError::Dependencies
    );
    require!(
        vega_state.bump == vega_bump
            && pool.bump == pool_bump
            && trader_account.bump == trader_bump
            && portfolio.state.bump == portfolio_bump
            && pool.version == crate::state::funding::CASH_POOL_VERSION
            && pool.units == 1
            && pool.epoch == epoch
            && pool.vega_state == vega_state.key()
            && pool.quote_mint == vega_state.settlement_mint
            && pool.vault_ledger
                == Pubkey::find_program_address(
                    &[VAULT_LEDGER_SEED, vega_state.settlement_mint.as_ref()],
                    &crate::ID
                )
                .0
            && pool.vault_token_account != Pubkey::default()
            && trader_account.vega_state == vega_state.key()
            && (portfolio.version == 2 || portfolio.version == 3)
            && portfolio.units == 1
            && portfolio.epoch == epoch
            && portfolio.state.pool == pool.key()
            && portfolio.state.trader_account == trader_account.key()
            && portfolio.to_account_info().data_len() == CLEARING_PORTFOLIO_LEN + 10 + 128,
        ClearingError::Binding
    );
    match compartment {
        Some(c) => {
            compartments::load(c, portfolio, portfolio.key(), false)?;
        }
        None => validate_funded(portfolio)?,
    }
    Ok(())
}

// Owner-signed cancel-through: binds pool, trader and portfolio to the signer; a version-3
// portfolio passes its compartment as the only extra.
fn funding_owner_lifecycle(
    ctx: Context<FundingOwnerLifecycle>,
    epoch: u64,
    nonce: u64,
) -> Result<()> {
    let a = ctx.accounts;
    require!(
        ctx.remaining_accounts.len() == if a.portfolio.version == 3 { 1 } else { 0 },
        ClearingError::Dependencies
    );
    let mut keys = vec![
        a.vega_state.key(),
        a.pool.key(),
        a.owner.key(),
        a.trader_account.key(),
        a.portfolio.key(),
        a.restriction.key(),
    ];
    keys.extend(ctx.remaining_accounts.iter().map(|a| a.key()));
    bind_lifecycle(
        (&a.vega_state, &a.pool, &a.trader_account, &a.portfolio),
        [
            ctx.bumps.vega_state,
            ctx.bumps.pool,
            ctx.bumps.trader_account,
            ctx.bumps.portfolio,
        ],
        epoch,
        ctx.remaining_accounts.first(),
        keys,
    )?;
    require!(
        a.trader_account.owner == a.owner.key(),
        ClearingError::Binding
    );
    let p = &mut a.portfolio.state;
    require!(nonce > p.cancel_through, ClearingError::Replay);
    let previous = p.cancel_through;
    let old_count = p.order_count;
    let mut retained = 0usize;
    let mut partials = 0u8;
    for i in 0..usize::from(old_count) {
        let entry = p.orders[i];
        if entry.nonce > nonce {
            p.orders[retained] = entry;
            retained += 1;
        } else if entry.filled_size < entry.order_size {
            partials += 1;
        }
    }
    for entry in &mut p.orders[retained..] {
        *entry = OrderConsumption::default();
    }
    p.order_count = retained as u8;
    p.cancel_through = nonce;
    crate::clearing_lifecycle::drop_cancelled(p, nonce, &[]);
    emit!(ClearingOrdersCancelled {
        owner: a.owner.key(),
        portfolio: a.portfolio.key(),
        previous_cancel_through: previous,
        cancel_through: nonce,
        retired_count: old_count - retained as u8,
        retained_count: retained as u8,
        cancelled_partial_count: partials
    });
    Ok(())
}

// The portfolio and funding-index readers live in the shared
// `instructions::settlement::funded_health`; re-exported for their existing callers.
pub(crate) use crate::instructions::settlement::funded_health::{index_for, validate_funded};
fn entry(p: &FundingPortfolio, key: Pubkey) -> i128 {
    p.state.positions[..usize::from(p.state.position_count)]
        .iter()
        .position(|p| p.market == key)
        .map(|i| p.entries[i])
        .unwrap_or(0)
}

fn funding_position(p: PositionEntry, f: i128) -> FundingPosition {
    FundingPosition {
        quantity: p.quantity,
        basis_numerator: p.basis_numerator,
        entry: FundingIndex { numerator: f },
    }
}

fn position_entry(key: Pubkey, p: FundingPosition) -> PositionEntry {
    PositionEntry {
        market: key,
        quantity: p.quantity,
        basis_numerator: p.basis_numerator,
        funding_index: 0,
    }
}

fn commit_funded(p: &mut FundingPortfolio, x: PositionEntry, floor: u16, f: i128) {
    let i = p.state.positions[..usize::from(p.state.position_count)]
        .iter()
        .position(|v| v.market == x.market);
    if let Some(i) = i {
        if x.quantity == 0 {
            let last = usize::from(p.state.position_count) - 1;
            p.entries[i] = p.entries[last];
            p.entries[last] = 0;
        } else {
            p.entries[i] = f;
        }
    } else if x.quantity != 0 {
        p.entries[usize::from(p.state.position_count)] = f;
    }
    // Account-owned cash/carry survives flat and reopen. Flat q contributes no H.
    commit_position(&mut p.state, x, floor);
}

use crate::instructions::collateral::collateral_value::{
    cross_equity, require_collateral_list, FillCollateral,
};
use crate::instructions::debt::debt_margin::LineMargin;
use crate::instructions::settlement::settlement_phases::maintenance_credit;
use crate::math::collateral::CollateralValue;
/// Uncovered loss of a trader's compartments other than `market`'s, which a
/// fill on `market` leaves as they are.
#[inline(never)]
fn other_compartment_loss(
    p: &FundingPortfolio,
    c: &Option<Box<crate::state::funding::FundingCompartmentCarry>>,
    market: Pubkey,
) -> Result<u128> {
    crate::state::trader_loss(0, 0, p, c.as_ref().map(|c| &c.isolated_carry), Some(market))
}

/// Phases 1 to 3 with each side's other-compartment loss, outside the kernel's
/// stack frame.
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn phases_with_loss(
    ph: &mut crate::instructions::settlement::settlement_phases::PhaseState,
    a: &FundedPairAccounts<'_, '_>,
    maker_companion: &Option<Box<crate::state::funding::FundingCompartmentCarry>>,
    taker_companion: &Option<Box<crate::state::funding::FundingCompartmentCarry>>,
    market: Pubkey,
    selected: [&mut FundingCashState; 2],
    cross: [&mut FundingCashState; 2],
    isolated: [bool; 2],
    totals: &mut FundingTotals,
) -> Result<()> {
    ph.other_loss = [
        other_compartment_loss(&a.maker_portfolio, maker_companion, market)?,
        other_compartment_loss(&a.taker_portfolio, taker_companion, market)?,
    ];
    crate::instructions::settlement::settlement_phases::apply(ph, selected, cross, isolated, totals)
}

/// The final recorded loss of both traders from their committed state.
#[inline(never)]
fn reconcile_committed(
    ph: &mut crate::instructions::settlement::settlement_phases::PhaseState,
    a: &FundedPairAccounts<'_, '_>,
    maker_companion: &Option<Box<crate::state::funding::FundingCompartmentCarry>>,
    taker_companion: &Option<Box<crate::state::funding::FundingCompartmentCarry>>,
    cross: [FundingCashState; 2],
) -> Result<()> {
    let loss = [
        committed_loss(cross[0], &a.maker_portfolio, maker_companion)?,
        committed_loss(cross[1], &a.taker_portfolio, taker_companion)?,
    ];
    crate::instructions::settlement::settlement_phases::reconcile(ph, loss)
}

/// A trader's whole uncovered loss from the committed cross cash, portfolio and
/// compartment carry.
#[inline(never)]
fn committed_loss(
    cross: FundingCashState,
    p: &FundingPortfolio,
    c: &Option<Box<crate::state::funding::FundingCompartmentCarry>>,
) -> Result<u128> {
    crate::state::trader_loss(
        cross.cash_numerator,
        cross.remainder,
        p,
        c.as_ref().map(|c| &c.isolated_carry),
        None,
    )
}

/// A side's unpaid pending gain after the phases.
fn pending_gain(mode: &ExecutionMode<'_>, side: usize) -> u128 {
    mode.phases().report.gain[side]
}

/// A side's non-USDaf collateral values.
fn collateral_values<'m>(mode: &'m ExecutionMode<'_>, side: usize) -> &'m [CollateralValue] {
    &mode.phases().collateral.values[side]
}

/// A side's credit line (debt owed and the cap on its collateral credit).
fn line_of(mode: &ExecutionMode<'_>, side: usize) -> LineMargin {
    mode.phases().collateral.line[side]
}

/// Compartment-route health of one side with its pending gain credited
/// toward maintenance, outside the kernel's stack frame (the leg is read by
/// reference; the credited copy lives here).
#[inline(never)]
fn credited_leg_health(
    p: &FundingPortfolio,
    c: &Option<Box<crate::state::funding::FundingCompartmentCarry>>,
    leg: Option<&compartments::Leg>,
    gain: u128,
    collateral: &[CollateralValue],
    line: LineMargin,
    markets: &[TrustedMarket],
    indices: &[(Pubkey, i128)],
) -> Result<LocalHealth> {
    let mut leg = *leg.ok_or_else(|| error!(ClearingError::Binding))?;
    // Collateral and debt-pool debt count in cross margin only; an isolated
    // compartment stands alone.
    leg.cross = cross_equity(leg.cross, collateral, &line)?;
    compartments::health(p, c, maintenance_credit_leg(leg, gain)?, markets, indices)
}

/// Cross-only health of one side with its collateral credited and its
/// debt-pool debt charged toward initial and maintenance margin, and its
/// pending gain credited toward maintenance, outside the kernel's stack frame.
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn credited_cash_health(
    p: &FundingPortfolio,
    cash: FundingCashState,
    gain: u128,
    collateral: &[CollateralValue],
    line: LineMargin,
    markets: &[TrustedMarket],
    indices: &[(Pubkey, i128)],
    replacement: PositionEntry,
    floor: u16,
    increase: bool,
) -> Result<LocalHealth> {
    let cash = cross_equity(cash, collateral, &line)?;
    funded_health(
        p,
        maintenance_credit(cash, gain, increase)?,
        markets,
        indices,
        replacement,
        floor,
        increase,
    )
}

fn maintenance_credit_leg(mut l: compartments::Leg, gain: u128) -> Result<compartments::Leg> {
    // Only cross cash gets the credit: an isolated compartment stands alone, so
    // a pending gain (owed to the trader, not to the compartment) never props
    // up a compartment's own margin.
    l.cross = maintenance_credit(l.cross, gain, l.increase)?;
    Ok(l)
}

#[inline(never)]
fn funded_health(
    p: &FundingPortfolio,
    cash: FundingCashState,
    markets: &[TrustedMarket],
    indices: &[(Pubkey, i128)],
    replacement: PositionEntry,
    floor: u16,
    increase: bool,
) -> Result<LocalHealth> {
    let h = complete_local_health(
        &p.state,
        cash.cash_numerator,
        markets,
        Some((replacement, floor)),
    )?;
    // Compare exact USD/1e18, including opposing signs; never round pending debt away.
    let mut equity =
        checked(checked(h.equity.checked_mul(1_000_000))?.checked_add(cash.remainder))?;
    for (i, x) in p.state.positions[..usize::from(p.state.position_count)]
        .iter()
        .enumerate()
    {
        if x.market == replacement.market {
            continue;
        } // Already whole-old-q synced.
        let f = indices
            .iter()
            .find(|(k, _)| *k == x.market)
            .ok_or_else(|| error!(ClearingError::Dependencies))?
            .1;
        let pending = checked(
            x.quantity
                .checked_mul(checked(f.checked_sub(p.entries[i]))?),
        )?;
        equity = checked(equity.checked_sub(pending))?;
    }
    let required = if increase {
        h.initial_margin
    } else {
        h.maintenance_margin
    };
    require!(
        equity >= checked(required.checked_mul(1_000_000))?,
        ClearingError::Health
    );
    Ok(h)
}

/// Whether `signer` is the configured settler: the only key that submits
/// fills. Unset (the default key) admits no one.
pub(crate) fn is_settler(config: &ProtocolConfig, signer: &Pubkey) -> bool {
    config.settler != Pubkey::default() && *signer == config.settler
}

/// `is_settler` as a check (`UnauthorizedSubmitter`), for the fill paths
/// that bind their submitter in the handler.
pub(crate) fn require_settler(config: &ProtocolConfig, signer: &Pubkey) -> Result<()> {
    require!(
        is_settler(config, signer),
        crate::errors::SettlementError::UnauthorizedSubmitter
    );
    Ok(())
}

/// The market's name as signed orders carry it: the bytes up to the first
/// zero, valid UTF-8, and canonical (`market_name_matches`), else `Binding`.
pub(crate) fn market_name(market: &PerpMarket) -> Result<String> {
    let end = market.name.iter().position(|b| *b == 0).unwrap_or(32);
    let name = std::str::from_utf8(&market.name[..end])
        .map_err(|_| error!(ClearingError::Binding))?
        .to_owned();
    require!(
        crate::utils::market_name::market_name_matches(&market.name, &name),
        ClearingError::Binding
    );
    Ok(name)
}

fn digest(a: &SettleFundingFill, o: &SignedOrder) -> Result<[u8; 32]> {
    funding_domain_digest(
        &a.vega_state.to_account_info(),
        (&a.pool.key(), &a.pool),
        &a.perp_market.key(),
        o,
    )
}

/// Signing primitive only: financial entry guards remain exact domain2.
/// The domain comes from the canonical raw root, never a caller version.
/// Market PDA/name and semantic admission remain owned by Anchor/authorize.
#[inline(never)]
pub(crate) fn funding_domain_digest(
    root: &AccountInfo<'_>,
    pool: (&Pubkey, &CashPool),
    market: &Pubkey,
    o: &SignedOrder,
) -> Result<[u8; 32]> {
    use crate::accounting_version::{validate_prefix_identity, LEGACY_PREFIX_LEN};
    validate_prefix_identity(root)?;
    require!(!root.executable, ClearingError::Binding);
    let data = root.try_borrow_data()?;
    require!(data.len() == LEGACY_PREFIX_LEN + 1, ClearingError::Binding);
    let version = data[LEGACY_PREFIX_LEN];
    require!(version == 2 || version == 3, ClearingError::Unsupported);
    let state = VegaState::try_deserialize(&mut data.as_ref())?;
    let (pool_key, pool) = pool;
    let (expected, bump) = Pubkey::find_program_address(
        &[
            CASH_POOL_SEED,
            root.key.as_ref(),
            pool.quote_mint.as_ref(),
            &pool.epoch.to_le_bytes(),
        ],
        &crate::ID,
    );
    require!(
        pool.version == crate::state::funding::CASH_POOL_VERSION
            && pool.units == 1
            && pool.vega_state == *root.key
            && pool.quote_mint == state.settlement_mint
            && *pool_key == expected
            && pool.bump == bump,
        ClearingError::Binding
    );
    // The identical canonical message written directly (same validator
    // order, same bytes) instead of 22 Strings joined by "|".
    let inner = crate::instructions::settlement::auth::order_message::order_digest(o)?;
    Ok(solana_sha256_hasher::hashv(&[
        b"vega-funded-order\0",
        crate::ID.as_ref(),
        root.key.as_ref(),
        pool_key.as_ref(),
        pool.quote_mint.as_ref(),
        market.as_ref(),
        &[version, pool.units],
        &pool.epoch.to_le_bytes(),
        &inner,
    ])
    .to_bytes())
}

// Verifies every signed order of this fill (the leg-0 maker, the taker and each further maker of
// a group) and records each order's consumption and history in its portfolio, checked against
// the stated prior filled sizes (replay guard). The taker is staged once with the group's total.
// Returns the makers' side, the leg-0 maker's and the taker's effective IM bps, and each further
// maker's.
#[inline(never)]
fn authorize<'info>(
    a: &mut SettleFundingFill<'info>,
    fill: &FillArgs,
    remaining: &[AccountInfo<'info>],
    makers: &mut [Box<GroupMaker<'info>>],
    current: TrustedMarket,
    rules: &crate::state::market_rules::MarketRules,
    now: i64,
) -> Result<(u8, u16, u16, Vec<u16>)> {
    let name = market_name(&a.perp_market)?;
    let maker = expand_order(
        &fill.maker,
        name.clone(),
        a.maker_trader_account.owner,
        a.maker_trader_account.account_index,
        a.maker_agent_auth.agent,
    );
    let taker = expand_order(
        &fill.taker,
        name.clone(),
        a.taker_trader_account.owner,
        a.taker_trader_account.account_index,
        a.taker_agent_auth.agent,
    );
    validate_order(&maker, now, 0)?;
    validate_order(&taker, now, 0)?;
    assert_fill_pair(&maker, &taker, fill.fill_price, fill.fill_size)?;
    // Each further maker against the same taker, at its own leg's price and
    // size; the group total is what the taker's order is staged with.
    let mut total = fill.fill_size;
    let mut extra = Vec::with_capacity(makers.len());
    for (g, leg) in makers.iter().zip(&fill.extra_makers) {
        let o = expand_order(
            &leg.maker,
            name.clone(),
            g.trader.owner,
            g.trader.account_index,
            g.auth.agent,
        );
        validate_order(&o, now, 0)?;
        assert_fill_pair(&o, &taker, leg.fill_price, leg.fill_size)?;
        total = total
            .checked_add(leg.fill_size)
            .ok_or_else(|| error!(SignedOrderError::ArithmeticOverflow))?;
        extra.push(o);
    }
    let md = digest(a, &maker)?;
    let td = digest(a, &taker)?;
    let mut pairs = vec![(maker.agent, md), (taker.agent, td)];
    let mut extra_digests = Vec::with_capacity(extra.len());
    for o in &extra {
        let d = digest(a, o)?;
        pairs.push((o.agent, d));
        extra_digests.push(d);
    }
    verify_orders_prior(&a.instructions_sysvar, fill.verify_ix, &pairs)?;
    // Every party, each authenticated once: the leg-0 maker, the taker (for
    // the group total) and each further maker.
    let mut parties: Vec<(
        &SignedOrder,
        &TraderAccount,
        &AgentAuth,
        &crate::clearing_core::ClearingPortfolio,
        &AccountInfo,
        FillRole,
        u8,
        u64,
    )> = vec![
        (
            &maker,
            &a.maker_trader_account,
            &a.maker_agent_auth,
            &a.maker_portfolio.state,
            &remaining[0],
            FillRole::Maker,
            a.maker_portfolio.version,
            fill.fill_size,
        ),
        (
            &taker,
            &a.taker_trader_account,
            &a.taker_agent_auth,
            &a.taker_portfolio.state,
            &remaining[1],
            FillRole::Taker,
            a.taker_portfolio.version,
            total,
        ),
    ];
    for ((o, g), leg) in extra.iter().zip(makers.iter()).zip(&fill.extra_makers) {
        parties.push((
            o,
            &g.trader,
            &g.auth,
            &g.portfolio.state,
            g.nonce,
            FillRole::Maker,
            g.portfolio.version,
            leg.fill_size,
        ));
    }
    for (o, t, auth, p, nonce, role, version, size) in parties {
        require!(
            o.margin_mode == MARGIN_CROSS || version == 3,
            ClearingError::Unsupported
        );
        admission::admit_signed_party(
            o,
            t,
            auth,
            nonce,
            a.vega_state.key(),
            &a.perp_market,
            role,
            now,
        )?;
        let (source, price, published) = if o.trigger_source == TRIGGER_SOURCE_INDEX {
            (
                TRIGGER_SOURCE_INDEX,
                current.index,
                current.index_publish_time,
            )
        } else {
            (TRIGGER_SOURCE_MARK, current.mark, current.mark_publish_time)
        };
        assert_trigger_crossed(o, source, price, published, now)?;
        admission::assert_reduce_only_quantity(
            o.reduce_only,
            position(p, a.perp_market.key()).quantity,
            o.side,
            size,
        )?;
    }
    // The IOC lifetime, then tick, lot, minimum and dust, only once every
    // party is authenticated.
    for o in [&maker, &taker].into_iter().chain(extra.iter()) {
        assert_ioc_lifetime(o, now, rules.max_ioc_lifetime_secs)?;
    }
    let key = a.perp_market.key();
    let party = |o: &SignedOrder, at: i128| crate::state::market_rules::PartyOrder {
        side: o.side,
        size: o.size,
        limit_price: o.limit_price,
        limit_execution: is_limit_execution(o.otype),
        reduce_only: o.reduce_only,
        position: at,
    };
    // Each leg is admitted as the pair it is, the taker at its position
    // after the legs before it, so a group admits exactly what the same
    // pairs settled one after another would.
    let step = |at: i128, size: u64| -> Result<i128> {
        let signed = i128::from(size);
        if taker.side == SIDE_BUY {
            at.checked_add(signed)
        } else {
            at.checked_sub(signed)
        }
        .ok_or_else(|| error!(SignedOrderError::ArithmeticOverflow))
    };
    let mut taker_at = position(&a.taker_portfolio.state, key).quantity;
    let lot = a.perp_market.min_order_size;
    let legs = std::iter::once((
        &maker,
        &a.maker_portfolio.state,
        fill.fill_price,
        fill.fill_size,
    ))
    .chain(
        extra
            .iter()
            .zip(makers.iter())
            .zip(&fill.extra_makers)
            .map(|((o, g), leg)| (o, &g.portfolio.state, leg.fill_price, leg.fill_size)),
    );
    for (o, p, price, size) in legs {
        rules.admit_fill(
            lot,
            price,
            size,
            [
                &party(o, position(p, key).quantity),
                &party(&taker, taker_at),
            ],
        )?;
        taker_at = step(taker_at, size)?;
    }
    let mo = admission::stage_order_at_prior(
        &a.maker_portfolio.state,
        &maker,
        fill.fill_size,
        md,
        fill.maker_prior_filled,
    )?;
    let to = admission::stage_order_at_prior(
        &a.taker_portfolio.state,
        &taker,
        total,
        td,
        fill.taker_prior_filled,
    )?;
    admission::record_staged(&mut a.maker_portfolio.state, &maker, key, md, mo, now)?;
    admission::record_staged(&mut a.taker_portfolio.state, &taker, key, td, to, now)?;
    let mut extra_bps = Vec::with_capacity(extra.len());
    for (((o, d), g), leg) in extra
        .iter()
        .zip(&extra_digests)
        .zip(makers.iter_mut())
        .zip(&fill.extra_makers)
    {
        let p = &mut g.portfolio.state;
        let staged =
            admission::stage_order_at_prior(p, o, leg.fill_size, *d, leg.maker_prior_filled)?;
        admission::record_staged(p, o, key, *d, staged, now)?;
        extra_bps.push(admission::admit_semantics(o, &a.perp_market)?);
    }
    Ok((
        maker.side,
        admission::admit_semantics(&maker, &a.perp_market)?,
        admission::admit_semantics(&taker, &a.perp_market)?,
        extra_bps,
    ))
}

/// The most legs one group fill settles: the leg-0 maker and
/// `MAX_GROUP_LEGS - 1` further makers against one taker order. Two legs fit
/// one transaction's 1,232 bytes, 64 account locks and 1.30M compute units in
/// the light shapes measured (`LOCALNET.md`, group fill capacity); a third
/// leg's signed order, arguments and accounts are estimated (not measured)
/// to add about 256 bytes, past the 1,232.
pub const MAX_GROUP_LEGS: usize = 2;
/// Accounts per further maker of a group fill: trader account, agent
/// authorization, agent nonce (`["agent_nonce", wallet, agent]`), cash
/// (writable), portfolio (writable), settlement (writable), collateral list;
/// on the compartment route, then its compartment (writable for a
/// version-3 portfolio, read-only for version 2, as for the named parties).
pub const GROUP_MAKER_ACCOUNTS: usize = 7;
const G_TRADER: usize = 0;
const G_AUTH: usize = 1;
const G_NONCE: usize = 2;
const G_CASH: usize = 3;
const G_PORTFOLIO: usize = 4;
const G_SETTLEMENT: usize = 5;
const G_COLLATERAL: usize = 6;
const G_COMPARTMENT: usize = 7;

/// A further maker of a group fill, bound with the checks the fill applies to
/// its named maker.
pub(crate) struct GroupMaker<'info> {
    pub(crate) trader: Box<Account<'info, TraderAccount>>,
    pub(crate) auth: Box<Account<'info, AgentAuth>>,
    pub(crate) nonce: &'info AccountInfo<'info>,
    pub(crate) cash: Box<Account<'info, FundingCash>>,
    pub(crate) portfolio: Box<Account<'info, FundingPortfolio>>,
    pub(crate) settlement: Box<Account<'info, FundingSettlement>>,
    pub(crate) collateral: Box<Account<'info, FundingCollateral>>,
    /// The maker's compartment, on the compartment route only.
    pub(crate) compartment: Option<&'info AccountInfo<'info>>,
}

/// Loads one further maker's group: each account at its canonical address,
/// with exactly the cash, portfolio and settlement writable, and the fill
/// path's field checks on each.
#[inline(never)]
fn load_group_maker<'info>(
    group: &'info [AccountInfo<'info>],
    root: Pubkey,
    pool: Pubkey,
    epoch: u64,
    composite: bool,
) -> Result<Box<GroupMaker<'info>>> {
    use crate::instructions::copy::follower::{boxed, load_party, Party};
    // The compartment's writability depends on the portfolio's version and
    // is checked when it is loaded (`compartments::load`).
    for (i, ai) in group.iter().enumerate() {
        let writable = matches!(i, G_CASH | G_PORTFOLIO | G_SETTLEMENT);
        require!(
            (i == G_COMPARTMENT || ai.is_writable == writable) && !ai.executable,
            ClearingError::Binding
        );
    }
    let trader = boxed::<TraderAccount>(&group[G_TRADER])?;
    let t = group[G_TRADER].key();
    let (key, bump) = Pubkey::find_program_address(
        &[
            TRADER_SEED,
            trader.owner.as_ref(),
            &trader.account_index.to_le_bytes(),
        ],
        &crate::ID,
    );
    require!(
        key == t && trader.bump == bump && trader.vega_state == root,
        ClearingError::Binding
    );
    let auth = boxed::<AgentAuth>(&group[G_AUTH])?;
    let (key, bump) = Pubkey::find_program_address(
        &[AGENT_AUTH_SEED, auth.trader.as_ref(), auth.agent.as_ref()],
        &crate::ID,
    );
    require!(
        key == group[G_AUTH].key() && auth.bump == bump,
        ClearingError::Binding
    );
    let Party {
        cash,
        portfolio,
        settlement,
        collateral,
    } = load_party(
        [
            &group[G_CASH],
            &group[G_PORTFOLIO],
            &group[G_SETTLEMENT],
            &group[G_COLLATERAL],
        ],
        pool,
        epoch,
        t,
        composite,
        || error!(ClearingError::Binding),
    )?;
    if portfolio.version == 2 {
        validate_funded(&portfolio)?;
    } else {
        validate_portfolio(&portfolio.state)?;
    }
    Ok(Box::new(GroupMaker {
        trader,
        auth,
        nonce: &group[G_NONCE],
        cash,
        portfolio,
        settlement,
        collateral,
        compartment: composite.then(|| &group[G_COMPARTMENT]),
    }))
}

/// The leg-0 pair's other markets (sorted), their triples and its margin
/// accounts (collateral pairs, then debt accounts) in the remaining accounts
/// of a fill on the cross-margin route, for a reader that runs before the
/// fill does (a strategy fill's leader equity). A pair's sit straight after
/// the funding market; a group's are read from its shared tail, sized from
/// each further maker's portfolio and collateral list as stored. The fill
/// checks every account again when it runs.
pub(crate) fn pair_accounts_before_fill<'info>(
    a: &SettleFundingFill<'info>,
    collateral: [&FundingCollateral; 2],
    flags: (bool, u8),
    remaining: &'info [AccountInfo<'info>],
    extra: usize,
) -> Result<(
    Vec<Pubkey>,
    Vec<AccountInfo<'info>>,
    Vec<AccountInfo<'info>>,
)> {
    use crate::instructions::copy::follower::boxed;
    let key = a.perp_market.key();
    let union = market_union(&a.maker_portfolio.state, &a.taker_portfolio.state, key)?;
    let missing = || error!(ClearingError::Dependencies);
    let groups_end = extra
        .checked_mul(GROUP_MAKER_ACCOUNTS)
        .and_then(|n| n.checked_add(3))
        .ok_or_else(missing)?;
    if extra == 0 {
        let end = groups_end + union.len() * 3;
        let triples = remaining.get(groups_end..end).ok_or_else(missing)?;
        let margin = remaining.get(end..).ok_or_else(missing)?;
        return Ok((union, triples.to_vec(), margin.to_vec()));
    }
    let groups = remaining.get(3..groups_end).ok_or_else(missing)?;
    let mut held = Vec::with_capacity(extra);
    for g in groups.chunks_exact(GROUP_MAKER_ACCOUNTS) {
        held.push((
            g[G_TRADER].key(),
            boxed::<FundingPortfolio>(&g[G_PORTFOLIO])?,
            boxed::<FundingCollateral>(&g[G_COLLATERAL])?,
        ));
    }
    let mut parties: Vec<TailParty> = vec![
        (
            a.maker_trader_account.key(),
            &a.maker_portfolio.state,
            collateral[0],
        ),
        (
            a.taker_trader_account.key(),
            &a.taker_portfolio.state,
            collateral[1],
        ),
    ];
    for (t, p, c) in &held {
        parties.push((*t, &p.state, &***c));
    }
    let tail = shared_tail_with(&remaining[groups_end..], key, flags, &parties, missing)?;
    let (triples, margin) = tail.leg(
        &union,
        (a.maker_trader_account.key(), collateral[0]),
        (a.taker_trader_account.key(), collateral[1]),
        flags,
    )?;
    Ok((union, triples, margin))
}

/// What a group fill's further legs need once its leg 0 has settled.
pub(crate) struct GroupLegs<'info> {
    makers: Vec<Box<GroupMaker<'info>>>,
    /// Each further maker's effective IM bps.
    im_bps: Vec<u16>,
    tail: Tail<'info>,
    current: TrustedMarket,
    f: i128,
    now: i64,
    side: u8,
    taker_im_bps: u16,
    /// The taker's compartment, on the compartment route only.
    taker_compartment: Option<&'info AccountInfo<'info>>,
}

/// `FundingSettlementApplied` for one settled pair of the fill (also the
/// liquidation fill's and position ADL's).
pub(crate) fn emit_settlement(
    pool: Pubkey,
    perp_market: Pubkey,
    maker: Pubkey,
    taker: Pubkey,
    phases: &PhaseState,
) -> Result<()> {
    let (maker_loss, taker_loss) = (phases.maker.recorded_loss, phases.taker.recorded_loss);
    let (maker_gain, taker_gain) = (phases.maker.pending_gain()?, phases.taker.pending_gain()?);
    let fee_part = |s: &FundingSettlement, gain: u128| -> Result<u128> {
        s.pending_total()?
            .checked_sub(gain)
            .ok_or_else(|| error!(VegaError::MathOverflow))
    };
    let (maker_fee, taker_fee) = (
        fee_part(&phases.maker, maker_gain)?,
        fee_part(&phases.taker, taker_gain)?,
    );
    emit!(crate::events::FundingSettlementApplied {
        pool,
        perp_market,
        maker,
        taker,
        maker_pnl: phases.report.pnl[0],
        taker_pnl: phases.report.pnl[1],
        maker_paid: phases.report.paid[0],
        taker_paid: phases.report.paid[1],
        maker_pending_gain: maker_gain,
        taker_pending_gain: taker_gain,
        maker_pending_loss: maker_loss,
        taker_pending_loss: taker_loss,
        head_ticket: phases.ledger.head_ticket,
        next_ticket: phases.ledger.next_ticket,
        maker_pending_fee: maker_fee,
        taker_pending_fee: taker_fee,
        rate: phases.rated.rate,
        maker_loss_shares: phases.rated.loss_shares[0],
        taker_loss_shares: phases.rated.loss_shares[1],
        maker_paid_shares: phases.rated.paid_shares[0],
        taker_paid_shares: phases.rated.paid_shares[1],
        maker_queued_fee_atoms: phases.report.queued_fee_atoms[0],
        taker_queued_fee_atoms: phases.report.queued_fee_atoms[1],
    });
    Ok(())
}

/// One further leg of a group fill: the leg's maker against the taker,
/// through the kernel and the three settlement phases exactly as leg 0, with
/// the taker's cash, portfolio, settlement and compartment as the legs
/// before it left them.
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn settle_group_leg<'info>(
    a: &mut SettleFundingFill<'info>,
    taker_collateral: &FundingCollateral,
    flags: (bool, u8),
    phases: &mut PhaseState,
    g: &mut GroupMaker<'info>,
    leg: &MakerLeg,
    im_bps: u16,
    rest: &GroupLegs<'info>,
    taker_mode: u8,
    composite: bool,
) -> Result<()> {
    let key = a.perp_market.key();
    let (root, pool, epoch) = (a.vega_state.key(), a.pool.key(), a.pool.epoch);
    let (maker, taker) = (g.trader.key(), a.taker_trader_account.key());
    let union = market_union(&g.portfolio.state, &a.taker_portfolio.state, key)?;
    let (triples, margin) = rest.tail.leg(
        &union,
        (maker, &g.collateral),
        (taker, taker_collateral),
        flags,
    )?;
    let (markets, indices) = crate::instructions::copy::leader::load_markets(
        rest.current,
        rest.f,
        &union,
        &triples,
        root,
        pool,
        epoch,
        rest.now,
    )?;
    // Every leg converts at the one rate leg 0 read.
    let mut ph = PhaseState::boxed(
        &g.settlement,
        &phases.taker,
        &phases.ledger,
        a.vault_ledger.total_deposited,
        a.vega_state.total_fees_collected,
        phases.rated.rate,
    );
    ph.collateral = crate::instructions::collateral::collateral_value::FillCollateral::new(
        flags.0,
        flags.1,
        &g.collateral,
        taker_collateral,
    );
    ph.collateral.load(
        root,
        a.vega_state.settlement_mint,
        [maker, taker],
        &margin,
        rest.now,
    )?;
    // On the compartment route the kernel stores both compartments, the
    // maker's then the taker's; the taker's is read again here, as the leg
    // before this one stored it.
    let companions: Vec<AccountInfo<'info>> = match (g.compartment, rest.taker_compartment) {
        (Some(m), Some(t)) => vec![m.clone(), t.clone()],
        _ => vec![],
    };
    let (maker_companion, taker_companion) = if composite {
        require!(companions.len() == 2, ClearingError::Dependencies);
        (
            compartments::load(&companions[0], &g.portfolio, g.portfolio.key(), true)?,
            compartments::load(
                &companions[1],
                &a.taker_portfolio,
                a.taker_portfolio.key(),
                true,
            )?,
        )
    } else {
        (None, None)
    };
    // A further maker cannot carry a liquidation event's demand accounts.
    refuse_locked_leg(
        &g.cash,
        position(&g.portfolio.state, a.perp_market.key()).quantity,
        rest.side == SIDE_BUY,
        leg.fill_size,
    )?;
    let fields = ExecutionFields {
        size: leg.fill_size,
        price: leg.fill_price,
        peer_price: leg.fill_price,
        maker_fee_role: FeeRole::Maker,
        maker_side: rest.side,
        maker_mode: leg.maker.margin_mode,
        peer_mode: taker_mode,
        maker_im_bps: im_bps,
        peer_im_bps: rest.taker_im_bps,
    };
    let mut pair = FundedPairAccounts {
        vega_state: &mut a.vega_state,
        perp_market: &mut a.perp_market,
        maker_cash: &mut g.cash,
        maker_portfolio: &mut g.portfolio,
        taker_cash: &mut a.taker_cash,
        taker_portfolio: &mut a.taker_portfolio,
        pool: &mut a.pool,
        book: &mut a.book,
        vault_ledger: &a.vault_ledger,
    };
    execute_funded_kernel(
        &mut pair,
        fields,
        &companions,
        0,
        composite,
        rest.current,
        &markets,
        &indices,
        rest.f,
        maker_companion,
        taker_companion,
        ExecutionMode::PairSigned(&mut ph),
    )?;
    emit_settlement(pool, key, maker, taker, &ph)?;
    let PhaseState {
        maker: settled,
        taker: carried,
        ledger,
        ..
    } = *ph;
    **g.settlement = settled;
    phases.taker = carried;
    phases.ledger = ledger;
    Ok(())
}

// Ordinary cross-margin fill: both portfolios must be version 2, so no compartment companions
// are loaded and every order must be cross-margined.
pub fn settle_funding_fill<'info>(
    ctx: Context<'_, '_, 'info, 'info, SettleFundingFillBound<'info>>,
    epoch: u64,
    fill: FillArgs,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.fill.vega_state.to_account_info())?;
    settle_bound(ctx, epoch, fill, false).map(|_| ())
}

// The `composite` route: one or both portfolios are version 3, isolated legs are allowed, and
// both compartment companions follow the two nonces and funding market in remaining accounts.
pub fn settle_funding_compartment_fill<'info>(
    ctx: Context<'_, '_, 'info, 'info, SettleFundingFillBound<'info>>,
    epoch: u64,
    fill: FillArgs,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.fill.vega_state.to_account_info())?;
    settle_bound(ctx, epoch, fill, true).map(|_| ())
}

/// The one settlement implementation of both bound fill routes and of a copy
/// slice's leader leg: the shared fill with the three settlement phases, then
/// the settlement accounts are written back and the phases reported. A group
/// fill settles leg 0 here and then each further maker's leg in order, the
/// taker carried from leg to leg; any leg failing refuses the whole fill.
/// Returns leg 0's margin inputs besides cash, which a copy slice reads to
/// size its followers from the leader's equity.
#[inline(never)]
pub(crate) fn settle_bound<'info>(
    ctx: Context<'_, '_, 'info, 'info, SettleFundingFillBound<'info>>,
    epoch: u64,
    fill: FillArgs,
    composite: bool,
) -> Result<FillCollateral> {
    let fill = Box::new(fill);
    let b = &ctx.accounts;
    let pool = b.fill.pool.key();
    // Bound to the pool's own epoch; the epoch argument is checked against the
    // pool by the shared fill, which reports that mismatch first.
    let pool_epoch = b.fill.pool.epoch;
    b.maker_settlement.require_bound(
        b.maker_settlement.key(),
        pool,
        pool_epoch,
        b.fill.maker_trader_account.key(),
    )?;
    b.taker_settlement.require_bound(
        b.taker_settlement.key(),
        pool,
        pool_epoch,
        b.fill.taker_trader_account.key(),
    )?;
    // One trader on both sides would write one settlement account twice.
    require!(
        b.maker_settlement.key() != b.taker_settlement.key(),
        crate::errors::SettlementError::SettlementBinding
    );
    let l = &b.settlement_ledger;
    l.require_bound(l.key(), pool, pool_epoch)?;
    require_collateral_list(
        &b.maker_collateral,
        pool,
        pool_epoch,
        b.fill.maker_trader_account.key(),
    )?;
    require_collateral_list(
        &b.taker_collateral,
        pool,
        pool_epoch,
        b.fill.taker_trader_account.key(),
    )?;
    let (remaining, demand, maker_locked) =
        split_fill_demand(&b.fill, ctx.remaining_accounts, &fill)?;
    // Every fill converts at the settlement rate and needs a Valid reading:
    // in Alarm it refuses like a soft pause of trading, reductions included
    // (the program cannot tell a reduce-only group from its accounts), and
    // nothing converts while it is Broken.
    let rate = b.rate.read(&b.fill.vega_state.key())?.valid()?;
    // Cross cash of the maker and the taker before the fill (exact units,
    // valued at the rate): a locked party's snapshot delta needs what the
    // fill moved.
    let cash_before = [
        cash_value(&b.fill.maker_cash, rate)?,
        cash_value(&b.fill.taker_cash, rate)?,
    ];
    let [rate_key, staking_vault_key, susdaf_mint_key] = b.rate.keys();
    let own = [
        b.maker_settlement.key(),
        b.taker_settlement.key(),
        l.key(),
        b.maker_collateral.key(),
        b.taker_collateral.key(),
        rate_key,
        staking_vault_key,
        susdaf_mint_key,
    ];
    require!(
        remaining.iter().all(|x| !own.contains(x.key)),
        ClearingError::Dependencies
    );
    bind_fill_fees(&b.fees, &b.config, &b.fill.pool, &b.fill.vault_ledger, remaining)?;
    let fees_before = b.fill.vega_state.total_fees_collected;
    let fee_bump = ctx.bumps.fees.vault_authority;
    let mut phases = crate::instructions::settlement::settlement_phases::PhaseState::boxed(
        &b.maker_settlement,
        &b.taker_settlement,
        &b.settlement_ledger,
        b.fill.vault_ledger.total_deposited,
        b.fill.vega_state.total_fees_collected,
        rate,
    );
    phases.collateral = FillCollateral::new(
        b.config.collateral_margin,
        b.config.collateral_recognition,
        &b.maker_collateral,
        &b.taker_collateral,
    );
    let flags = (b.config.collateral_margin, b.config.collateral_recognition);
    let accounts = ctx.accounts;
    let inner = Context::new(ctx.program_id, &mut accounts.fill, remaining, ctx.bumps.fill);
    let rest = settle_funding_fill_core(
        inner,
        epoch,
        &fill,
        composite,
        flags,
        [&accounts.maker_collateral, &accounts.taker_collateral],
        &mut phases,
    )?;
    // Every phase has run for both accounts here, once per settled fill: the
    // place a later per-account credit-line recompute belongs (shrink the
    // line to what the account now needs after settlement; a new trade only
    // grows it). Nothing is recomputed yet.
    emit_settlement(
        pool,
        accounts.fill.perp_market.key(),
        accounts.fill.maker_trader_account.key(),
        accounts.fill.taker_trader_account.key(),
        &phases,
    )?;
    if let Some(rest) = rest {
        let mut rest = rest;
        let mut makers = std::mem::take(&mut rest.makers);
        for ((g, leg), bps) in makers
            .iter_mut()
            .zip(&fill.extra_makers)
            .zip(rest.im_bps.iter())
        {
            settle_group_leg(
                &mut accounts.fill,
                &accounts.taker_collateral,
                flags,
                &mut phases,
                g,
                leg,
                *bps,
                &rest,
                fill.taker.margin_mode,
                composite,
            )?;
        }
        for g in makers {
            g.cash.exit(&crate::ID)?;
            g.portfolio.exit(&crate::ID)?;
            g.settlement.exit(&crate::ID)?;
        }
    }
    if let Some(d) = demand {
        apply_fill_demand(&mut accounts.fill, d, maker_locked, cash_before, rate)?;
    }
    **accounts.maker_settlement = phases.maker;
    **accounts.taker_settlement = phases.taker;
    **accounts.settlement_ledger = phases.ledger;
    let keys = FeeKeys {
        fee_wallet: accounts.config.fee_wallet,
        root: accounts.fill.vega_state.key(),
        config: accounts.config.key(),
        pool: accounts.fill.pool.key(),
    };
    send_fill_fees(&accounts.fees, fee_bump, &keys, &mut accounts.fill, fees_before)?;
    Ok(phases.collateral)
}

/// A cash account's cross balance valued at `rate` (rounded down), with its
/// carry, in exact units (USD / 10^18).
pub(crate) fn cash_value(cash: &FundingCash, rate: u64) -> Result<i128> {
    compartments::exact(FundingCashState {
        cash_numerator: cash.bucket().view(rate)?,
        remainder: cash.carry,
    })
}

/// The fee accounts bound to the config and the pool, and none of them
/// among the fill's remaining accounts (out of line: `settle_bound`'s frame
/// is near the SBF limit).
#[inline(never)]
fn bind_fill_fees(
    fees: &FeeWalletAccounts,
    config: &ProtocolConfig,
    pool: &CashPool,
    vault_ledger: &VaultLedger,
    remaining: &[AccountInfo],
) -> Result<()> {
    fees.bind(config, pool, vault_ledger)?;
    let keys = fees.keys();
    require!(
        remaining.iter().all(|x| !keys.contains(x.key)),
        ClearingError::Dependencies
    );
    Ok(())
}

/// Sends what the whole fill (every leg) added to the fee reserve, after
/// every leg and write: the transfer and the ledger move together.
#[inline(never)]
fn send_fill_fees<'info>(
    fees: &FeeWalletAccounts<'info>,
    bump: Option<u8>,
    keys: &FeeKeys,
    fill: &mut SettleFundingFill<'info>,
    before: u64,
) -> Result<()> {
    send_booked_fees(fees, bump, keys, &mut fill.vega_state, &mut fill.vault_ledger, before)?;
    Ok(())
}

/// After the fill, for each locked named party: the fill's delta into its
/// event's snapshot and its event demand lowered to the live size; a party
/// whose snapshot could not take the delta has its `health_seq` advanced
/// (out of line: `settle_bound`'s frame is near the SBF limit).
#[inline(never)]
fn apply_fill_demand<'info>(
    f: &mut SettleFundingFill<'info>,
    d: DemandAccounts<'info, 'info>,
    maker_locked: bool,
    cash_before: [i128; 2],
    rate: u64,
) -> Result<()> {
    let market = f.perp_market.key();
    let pool = f.pool.key();
    let lot = f.perp_market.min_order_size;
    for (i, (party, event)) in d.events.iter().enumerate() {
        let maker = i == 0 && maker_locked;
        let (portfolio, cash) = if maker {
            (&f.maker_portfolio, &mut f.maker_cash)
        } else {
            (&f.taker_portfolio, &mut f.taker_cash)
        };
        let x = position(&portfolio.state, market);
        let after = cash_value(cash, rate)?;
        let fill = OwnFill {
            quantity: x.quantity,
            basis: x.basis_numerator,
            cash_delta: after
                .checked_sub(cash_before[usize::from(!maker)])
                .ok_or_else(|| error!(VegaError::MathOverflow))?,
            rate,
            shares: cash.shares,
        };
        if !lower_demand(*party, event, d.round, &pool, &market, lot, fill)? {
            cash.bump_health_seq()?;
        }
    }
    Ok(())
}

/// The fill's remaining accounts without the demand accounts of its locked
/// named parties, and those accounts. A locked party's whole part of the
/// fill (the taker's across a group) must only reduce (`EventLocked`), and
/// its event and the market's round must close the remaining accounts
/// (`DemandStale`). Returns whether the maker is locked (its event comes
/// first).
#[allow(clippy::type_complexity)]
#[inline(never)]
pub(crate) fn split_fill_demand<'info>(
    f: &SettleFundingFill<'info>,
    remaining: &'info [AccountInfo<'info>],
    fill: &FillArgs,
) -> Result<(
    &'info [AccountInfo<'info>],
    Option<DemandAccounts<'info, 'info>>,
    bool,
)> {
    let market = f.perp_market.key();
    let maker_buys = fill.maker.side == SIDE_BUY;
    let taker_size = fill
        .extra_makers
        .iter()
        .try_fold(fill.fill_size, |acc, m| acc.checked_add(m.fill_size))
        .ok_or_else(|| error!(VegaError::MathOverflow))?;
    let mut parties = vec![];
    let mut maker_locked = false;
    for (cash, portfolio, trader, buys, size, is_maker) in [
        (&f.maker_cash, &f.maker_portfolio, f.maker_trader_account.key(), maker_buys, fill.fill_size, true),
        (&f.taker_cash, &f.taker_portfolio, f.taker_trader_account.key(), !maker_buys, taker_size, false),
    ] {
        if cash.liquidation_event_seq == 0 {
            continue;
        }
        require_locked_leg_reduces(cash, position(&portfolio.state, market).quantity, buys, size)?;
        maker_locked |= is_maker;
        parties.push(LockedParty {
            trader_account: trader,
            event_seq: cash.liquidation_event_seq,
        });
    }
    let (rest, demand) =
        split_demand_accounts(remaining, &parties, &f.pool.key(), &market)?;
    Ok((rest, demand, maker_locked))
}

// Every check of the whole fill, then leg 0; a group's further legs are returned for
// `settle_bound` to settle. `flags` is (collateral margin, collateral recognition) and
// `collateral` the named maker's and taker's collateral lists.
#[inline(never)]
fn settle_funding_fill_core<'info>(
    ctx: Context<'_, '_, 'info, 'info, SettleFundingFill<'info>>,
    epoch: u64,
    fill: &FillArgs,
    composite: bool,
    flags: (bool, u8),
    collateral: [&FundingCollateral; 2],
    phases: &mut PhaseState,
) -> Result<Option<Box<GroupLegs<'info>>>> {
    let remaining: &'info [AccountInfo<'info>] = ctx.remaining_accounts;
    let a = ctx.accounts;
    require!(
        !composite || a.maker_portfolio.version == 3 || a.taker_portfolio.version == 3,
        ClearingError::Binding
    );
    let root = a.vega_state.key();
    let pool = a.pool.key();
    let key = a.perp_market.key();
    require!(!a.vega_state.global_pause, VegaError::Paused);

    require!(
        a.vega_state.bump == ctx.bumps.vega_state
            && a.perp_market.bump == ctx.bumps.perp_market
            && a.pool.bump == ctx.bumps.pool
            && a.book.bump == ctx.bumps.book
            && a.vault_ledger.bump == ctx.bumps.vault_ledger,
        ClearingError::Binding
    );
    require_fill_bindings(&FillBindings {
        root,
        epoch,
        settlement_mint: a.vega_state.settlement_mint,
        pool_key: pool,
        pool: &a.pool,
        vault_ledger_key: a.vault_ledger.key(),
        vault_ledger: &a.vault_ledger,
        book: &a.book,
        market_key: key,
        market: &a.perp_market,
    })?;
    let mut keys = vec![
        root,
        key,
        a.instructions_sysvar.key(),
        a.maker_trader_account.key(),
        a.maker_agent_auth.key(),
        a.maker_cash.key(),
        a.maker_portfolio.key(),
        a.taker_trader_account.key(),
        a.taker_agent_auth.key(),
        a.taker_cash.key(),
        a.taker_portfolio.key(),
        pool,
        a.book.key(),
        a.oracle.key(),
        a.vault_ledger.key(),
        a.sequencer.key(),
    ];
    // A group is its leg-0 maker and at most `MAX_GROUP_LEGS - 1` further
    // makers, each with its own account group after the funding market (and
    // the two compartments on that route).
    let extra = fill.extra_makers.len();
    require!(extra < MAX_GROUP_LEGS, SignedOrderError::TooManyGroupLegs);
    let start = if composite { 5 } else { 3 };
    let stride = GROUP_MAKER_ACCOUNTS + usize::from(composite);
    let groups_end = start + extra * stride;
    // Every account is distinct, except a further maker's agent
    // authorization and agent nonce: two makers of one wallet (its
    // sub-accounts) may trade through the same agent, and both accounts are
    // read-only identities checked at their canonical addresses.
    let shared_identity = |i: usize| {
        (start..groups_end).contains(&i) && matches!((i - start) % stride, G_AUTH | G_NONCE)
    };
    keys.extend(
        ctx.remaining_accounts
            .iter()
            .enumerate()
            .filter(|(i, _)| !shared_identity(*i))
            .map(|(_, x)| x.key()),
    );
    keys.ssort();
    require!(
        keys.windows(2).all(|w| w[0] != w[1]),
        ClearingError::Dependencies
    );
    for (t, c, p, tb, cb, pb, auth, ab) in [
        (
            &a.maker_trader_account,
            &a.maker_cash,
            &a.maker_portfolio,
            ctx.bumps.maker_trader_account,
            ctx.bumps.maker_cash,
            ctx.bumps.maker_portfolio,
            &a.maker_agent_auth,
            ctx.bumps.maker_agent_auth,
        ),
        (
            &a.taker_trader_account,
            &a.taker_cash,
            &a.taker_portfolio,
            ctx.bumps.taker_trader_account,
            ctx.bumps.taker_cash,
            ctx.bumps.taker_portfolio,
            &a.taker_agent_auth,
            ctx.bumps.taker_agent_auth,
        ),
    ] {
        require!(
            t.bump == tb
                && c.bump == cb
                && p.state.bump == pb
                && auth.bump == ab
                && c.version == crate::state::funding::FUNDING_CASH_VERSION
                && c.units == 1
                && c.epoch == epoch
                && (p.version == 2 || (composite && p.version == 3))
                && p.units == 1
                && p.epoch == epoch
                && c.pool == pool
                && p.state.pool == pool
                && c.trader_account == t.key()
                && p.state.trader_account == t.key(),
            ClearingError::Binding
        );
        require!(c.carry.unsigned_abs() < 1_000_000, ClearingError::Binding);
        require!(
            p.to_account_info().data_len() == CLEARING_PORTFOLIO_LEN + 10 + 128,
            ClearingError::Binding
        );
        if p.version == 2 {
            validate_funded(p)?;
        } else {
            validate_portfolio(&p.state)?;
        }
    }
    let now = Clock::get()?.unix_timestamp;
    let current = trusted_funded_market(key, &a.perp_market, &a.oracle, root, now)?;
    // Only a market with written rules trades: a compact market, or one whose
    // rules region was never written, is refused here.
    let rules = {
        let info = a.perp_market.to_account_info();
        let data = info.try_borrow_data()?;
        crate::state::market_rules::read_rules(&data)?
    };
    // A halted market refuses every fill, reductions included, before any
    // order is read.
    require!(
        rules.status != crate::state::market_rules::MarketStatus::Halted,
        crate::errors::MarketRulesError::MarketHalted
    );
    // The lot, tick and minimum are checked per order after each party is
    // authenticated (`authorize`).
    // Each leg's price is within the market's fill band of the index.
    for (price, size) in std::iter::once((fill.fill_price, fill.fill_size)).chain(
        fill.extra_makers
            .iter()
            .map(|leg| (leg.fill_price, leg.fill_size)),
    ) {
        require!(size > 0 && price > 0, VegaError::FillInconsistent);
        require!(
            u128::from(price.abs_diff(current.index)) * 10000
                <= u128::from(current.index) * u128::from(rules.max_fill_deviation_bps),
            VegaError::InvalidOracle
        );
    }
    require!(remaining.len() >= groups_end, ClearingError::Dependencies);
    let root_key = root;
    let mut makers = remaining[start..groups_end]
        .chunks_exact(stride)
        .map(|g| load_group_maker(g, root_key, pool, epoch, composite))
        .collect::<Result<Vec<_>>>()?;
    let union = market_union(&a.maker_portfolio.state, &a.taker_portfolio.state, key)?;
    // A pair takes its other-market triples and collateral set straight after
    // its accounts, as it always has; a group takes the tail shared by all its
    // parties, from which each leg reads its own pair's part.
    let (tail, leg0) = if extra == 0 {
        (None, None)
    } else {
        let mut parties: Vec<TailParty> = vec![
            (
                a.maker_trader_account.key(),
                &a.maker_portfolio.state,
                collateral[0],
            ),
            (
                a.taker_trader_account.key(),
                &a.taker_portfolio.state,
                collateral[1],
            ),
        ];
        for g in &makers {
            parties.push((g.trader.key(), &g.portfolio.state, &**g.collateral));
        }
        let tail = shared_tail_with(&remaining[groups_end..], key, flags, &parties, || {
            error!(ClearingError::Dependencies)
        })?;
        let leg0 = tail.leg(
            &union,
            (a.maker_trader_account.key(), collateral[0]),
            (a.taker_trader_account.key(), collateral[1]),
            flags,
        )?;
        (Some(tail), Some(leg0))
    };
    let markets_end = groups_end + union.len() * 3;
    // Every account after the market triples is the fill's collateral set,
    // checked by `FillCollateral::load`.
    let (triples, margin): (&[AccountInfo<'info>], &[AccountInfo<'info>]) = match &leg0 {
        Some((t, m)) => (t, m),
        None => {
            require!(remaining.len() >= markets_end, ClearingError::Dependencies);
            (
                &remaining[groups_end..markets_end],
                &remaining[markets_end..],
            )
        }
    };
    let maker_companion = if composite {
        compartments::load(
            &remaining[3],
            &a.maker_portfolio,
            a.maker_portfolio.key(),
            true,
        )?
    } else {
        None
    };
    let taker_companion = if composite {
        compartments::load(
            &remaining[4],
            &a.taker_portfolio,
            a.taker_portfolio.key(),
            true,
        )?
    } else {
        None
    };
    let f = index_for(
        &remaining[2],
        pool,
        key,
        epoch,
        now,
        a.perp_market.funding_period_secs,
    )?;
    let mut markets = vec![current];
    let mut indices = vec![(key, f)];
    push_other_markets(root, pool, epoch, now, &union, triples, &mut markets, &mut indices)?;
    let traders = [a.maker_trader_account.key(), a.taker_trader_account.key()];
    phases
        .collateral
        .load(root, a.vega_state.settlement_mint, traders, margin, now)?;
    let (side, mbps, tbps, im_bps) =
        authorize(a, fill, remaining, &mut makers, current, &rules, now)?;
    execute_funded(
        a,
        fill,
        remaining,
        composite,
        current,
        &markets,
        &indices,
        f,
        side,
        mbps,
        tbps,
        maker_companion,
        taker_companion,
        phases,
    )?;
    let taker_compartment = composite.then(|| &remaining[4]);
    Ok(tail.map(|tail| {
        Box::new(GroupLegs {
            makers,
            im_bps,
            tail,
            current,
            f,
            now,
            side,
            taker_im_bps: tbps,
            taker_compartment,
        })
    }))
}
/// The accounts every funded fill binds before reading either party: the
/// pool, its vault ledger, the market's book and the traded market.
pub(crate) struct FillBindings<'a> {
    pub(crate) root: Pubkey,
    pub(crate) epoch: u64,
    pub(crate) settlement_mint: Pubkey,
    pub(crate) pool_key: Pubkey,
    pub(crate) pool: &'a CashPool,
    pub(crate) vault_ledger_key: Pubkey,
    pub(crate) vault_ledger: &'a VaultLedger,
    pub(crate) book: &'a FundingBook,
    pub(crate) market_key: Pubkey,
    pub(crate) market: &'a PerpMarket,
}

/// The pool of this root, epoch and USDaf mint with its ledger and vault;
/// the ledger at Vega's vault authority with every claim settled; the
/// market's book of this pool (`Binding`); no book quantity or AMM reserves
/// (`Unsupported`). Shared by the pair, group and liquidation fills.
#[inline(never)]
pub(crate) fn require_fill_bindings(b: &FillBindings) -> Result<()> {
    require!(
        b.pool.version == crate::state::funding::CASH_POOL_VERSION
            && b.pool.units == 1
            && b.pool.epoch == b.epoch
            && b.pool.vega_state == b.root
            && b.pool.quote_mint == b.settlement_mint
            && b.pool.vault_ledger == b.vault_ledger_key
            && b.pool.vault_token_account != Pubkey::default(),
        ClearingError::Binding
    );
    require!(
        b.vault_ledger.vega_state == b.root
            && b.vault_ledger.mint == b.pool.quote_mint
            && b.vault_ledger.vault_authority
                == Pubkey::find_program_address(&[VAULT_AUTHORITY_SEED], &crate::ID).0,
        ClearingError::Binding
    );
    require!(
        b.vault_ledger.total_locked == 0
            && b.vault_ledger.total_claimed == b.vault_ledger.total_deposited,
        ClearingError::Unsupported
    );
    require!(
        b.book.version == 2
            && b.book.units == 1
            && b.book.epoch == b.epoch
            && b.book.pool == b.pool_key
            && b.book.perp_market == b.market_key,
        ClearingError::Binding
    );
    require!(
        b.book.quantity == 0
            && b.market.base_reserves == 0
            && b.market.quote_reserves == 0
            && b.market.sqrt_k == 0,
        ClearingError::Unsupported
    );
    Ok(())
}

/// Reads a party's other markets from their (`PerpMarket`, mark feed,
/// `FundingMarket`) triples in `union` order: each market read-only,
/// program-owned and not executable, its feed read-only (`Dependencies`),
/// no AMM reserves (`Unsupported`), a trusted mark and a fresh funding
/// index. Appends each to `markets` and `indices`.
#[inline(never)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn push_other_markets(
    root: Pubkey,
    pool: Pubkey,
    epoch: u64,
    now: i64,
    union: &[Pubkey],
    triples: &[AccountInfo],
    markets: &mut Vec<TrustedMarket>,
    indices: &mut Vec<(Pubkey, i128)>,
) -> Result<()> {
    for (expected, triple) in union.iter().zip(triples.chunks_exact(3)) {
        require!(
            *expected == triple[0].key()
                && *triple[0].owner == crate::ID
                && !triple[0].executable
                && !triple[0].is_writable
                && !triple[1].is_writable,
            ClearingError::Dependencies
        );
        let m = Box::new(PerpMarket::try_deserialize(&mut triple[0].try_borrow_data()?.as_ref())?);
        require!(
            m.base_reserves == 0 && m.quote_reserves == 0 && m.sqrt_k == 0,
            ClearingError::Unsupported
        );
        markets.push(trusted_funded_market(*expected, &m, &triple[1], root, now)?);
        indices.push((
            *expected,
            index_for(&triple[2], pool, *expected, epoch, now, m.funding_period_secs)?,
        ));
    }
    Ok(())
}

pub(crate) struct FundedPairAccounts<'a, 'info> {
    pub(crate) vega_state: &'a mut Account<'info, VegaState>,
    pub(crate) perp_market: &'a mut Account<'info, PerpMarket>,
    pub(crate) maker_cash: &'a mut Account<'info, FundingCash>,
    pub(crate) maker_portfolio: &'a mut Account<'info, FundingPortfolio>,
    pub(crate) taker_cash: &'a mut Account<'info, FundingCash>,
    pub(crate) taker_portfolio: &'a mut Account<'info, FundingPortfolio>,
    pub(crate) pool: &'a mut Account<'info, CashPool>,
    pub(crate) book: &'a mut Account<'info, FundingBook>,
    pub(crate) vault_ledger: &'a Account<'info, VaultLedger>,
}
// Invocation-local, never Borsh or caller-supplied authority.
#[derive(Clone, Copy)]
pub(crate) struct ExecutionFields {
    pub(crate) size: u64,
    /// The maker slot's price: the resting order's own price.
    pub(crate) price: u64,
    /// The taker slot's price. Equal to `price` on every signed fill and
    /// liquidation fill; a copy leg may book its follower at the slice price
    /// while the maker keeps its own.
    pub(crate) peer_price: u64,
    /// How the maker slot's fee is charged (`FeeRole::Taker` when both
    /// parties take liquidity, so no rebate is paid).
    pub(crate) maker_fee_role: FeeRole,
    pub(crate) maker_side: u8,
    pub(crate) maker_mode: u8,
    pub(crate) peer_mode: u8,
    pub(crate) maker_im_bps: u16,
    pub(crate) peer_im_bps: u16,
}

pub(crate) enum ExecutionMode<'a> {
    /// A signed pair, with its settlement phases (every fill route is bound).
    PairSigned(&'a mut crate::instructions::settlement::settlement_phases::PhaseState),
    /// A mandate-authorized copy leg: the maker's signed order against a
    /// follower who signs nothing, authorized by its copy mandate. Built only
    /// by the copy instructions, after their mandate checks; no fill entrypoint
    /// can reach it, so an ordinary fill always needs two signed orders. It
    /// settles exactly as a bound signed pair: the same three phases, fees,
    /// health and caps. The maker slot may itself be a mandate follower (two
    /// copy participants crossed with each other); the caller then sets
    /// `maker_fee_role` to `FeeRole::Taker`.
    MandateCopyLeg(&'a mut crate::instructions::settlement::settlement_phases::PhaseState),
    /// A liquidation event's fill (`liquidation_fill`): a maker's signed
    /// order against the locked victim in the taker slot, who signs nothing.
    /// Built only by `liquidation_fill` after its event, round, price and
    /// order checks. It settles as a bound signed pair (the same three
    /// phases for both sides, the maker's fee, health and caps) except: the
    /// victim pays no taker fee and the maker earns no rebate (no taker fee
    /// backs one); the victim's health is not read here (the caller judges
    /// it on the event's snapshot, reading only the traded market); and the
    /// soft pause does not refuse the maker's increasing leg, since it stops
    /// no liquidation stage.
    EventFill(&'a mut crate::instructions::settlement::settlement_phases::PhaseState),
    /// As `EventFill`, for a maker read through its own health snapshot
    /// (any unlocked maker may be, whether or not its whole read would
    /// fit): its health is judged by the caller on the snapshot with the
    /// fill's delta (`liquidation_fill`), so the kernel reads none of the
    /// maker's other markets. The portfolio check, the eight-market limit
    /// (`require_snapshot_maker_room`) and the per-user notional cap
    /// (`entry_notional_after`) still apply, on its stored positions.
    EventFillMakerSnapshot(&'a mut crate::instructions::settlement::settlement_phases::PhaseState),
    /// Position ADL (`position_adl`): the locked victim in the taker slot
    /// closes against an opposing position (the counterparty, maker slot) at
    /// the mark. Built only by `position_adl` after its event, round, price
    /// and ranking checks; neither party signs. Both legs only reduce. It
    /// settles as `EventFill` except: no fee on either side (ADL charges
    /// none), and neither party's health is read here (the caller judged
    /// both on their snapshots; a reduction at the mark cannot lower either
    /// party's equity and only lowers its requirement).
    PositionAdl(&'a mut crate::instructions::settlement::settlement_phases::PhaseState),
}

impl ExecutionMode<'_> {
    /// The fill's settlement phases: every mode carries them.
    fn phases(&self) -> &crate::instructions::settlement::settlement_phases::PhaseState {
        match self {
            Self::PairSigned(ph)
            | Self::MandateCopyLeg(ph)
            | Self::EventFill(ph)
            | Self::EventFillMakerSnapshot(ph)
            | Self::PositionAdl(ph) => ph,
        }
    }

    fn phases_mut(&mut self) -> &mut crate::instructions::settlement::settlement_phases::PhaseState {
        match self {
            Self::PairSigned(ph)
            | Self::MandateCopyLeg(ph)
            | Self::EventFill(ph)
            | Self::EventFillMakerSnapshot(ph)
            | Self::PositionAdl(ph) => ph,
        }
    }
}
// Every mode runs the three settlement phases, fee staging, health, OI and
// store.
#[inline(never)]
fn execute_funded(
    a: &mut SettleFundingFill,
    fill: &FillArgs,
    remaining: &[AccountInfo],
    composite: bool,
    current: TrustedMarket,
    markets: &[TrustedMarket],
    indices: &[(Pubkey, i128)],
    f: i128,
    side: u8,
    mbps: u16,
    tbps: u16,
    maker_companion: Option<Box<crate::state::funding::FundingCompartmentCarry>>,
    taker_companion: Option<Box<crate::state::funding::FundingCompartmentCarry>>,
    phases: &mut crate::instructions::settlement::settlement_phases::PhaseState,
) -> Result<[(i128, i128); 2]> {
    let fields = ExecutionFields {
        size: fill.fill_size,
        price: fill.fill_price,
        peer_price: fill.fill_price,
        maker_fee_role: FeeRole::Maker,
        maker_side: side,
        maker_mode: fill.maker.margin_mode,
        peer_mode: fill.taker.margin_mode,
        maker_im_bps: mbps,
        peer_im_bps: tbps,
    };
    let mut pair = FundedPairAccounts {
        vega_state: &mut a.vega_state,
        perp_market: &mut a.perp_market,
        maker_cash: &mut a.maker_cash,
        maker_portfolio: &mut a.maker_portfolio,
        taker_cash: &mut a.taker_cash,
        taker_portfolio: &mut a.taker_portfolio,
        pool: &mut a.pool,
        book: &mut a.book,
        vault_ledger: &a.vault_ledger,
    };
    execute_funded_kernel(
        &mut pair,
        fields,
        remaining,
        3,
        composite,
        current,
        markets,
        indices,
        f,
        maker_companion,
        taker_companion,
        ExecutionMode::PairSigned(phases),
    )
    .map(|outcome| outcome.allocations)
}

/// A leg's (buyer price, seller price): the maker slot trades at `price` and
/// the taker slot at `peer_price`, whichever side the maker is on.
pub(crate) fn leg_prices(maker_side: u8, price: u64, peer_price: u64) -> (u64, u64) {
    if maker_side == SIDE_BUY {
        (price, peer_price)
    } else {
        (peer_price, price)
    }
}

/// The written rules of the market a signed or copy leg trades. A compact
/// market, or one whose rules were never written, is refused on every such
/// leg.
#[inline(never)]
pub(crate) fn leg_rules(
    m: &Account<PerpMarket>,
) -> Result<crate::state::market_rules::MarketRules> {
    let info = m.to_account_info();
    let data = info.try_borrow_data()?;
    crate::state::market_rules::read_rules(&data)
}

/// Refuses an increasing side whose entry notional in this market would pass
/// its per-account cap. A side that does not increase is never checked, so
/// the cap never blocks a reduction, even after it is lowered.
fn check_account_cap(
    rules: &crate::state::market_rules::MarketRules,
    max_oi_per_side: u64,
    trader_account: &Pubkey,
    next: PositionEntry,
    increase: bool,
) -> Result<()> {
    if !increase {
        return Ok(());
    }
    if let Some(cap) = rules.account_cap(max_oi_per_side, trader_account) {
        require!(
            atoms_up(checked(next.basis_numerator.checked_abs())?)? <= cap,
            crate::errors::MarketRulesError::AccountMarketCapExceeded
        );
    }
    Ok(())
}

/// The entry notional (cash numerator units) of a party after the fill:
/// every held position's `|basis|`, with the traded leg replaced by `next`
/// (or added when not held), summed exactly as the whole health read sums
/// it. It needs no price, so a maker judged on its health snapshot, whose
/// other markets the kernel does not read, still meets the per-user
/// notional cap on the same figure as a maker read whole.
pub(crate) fn entry_notional_after(held: &[PositionEntry], next: PositionEntry) -> Result<i128> {
    let magnitude = |x: &PositionEntry| checked(x.basis_numerator.checked_abs());
    let mut total = magnitude(&next)?;
    for x in held.iter().filter(|x| x.market != next.market) {
        total = checked(total.checked_add(magnitude(x)?))?;
    }
    Ok(total)
}

/// A maker read through its health snapshot has room for the fill's leg as
/// a whole read would (`ClearingError::Capacity` otherwise): a ninth market
/// is refused, a held market or a closing leg always fits.
pub(crate) fn require_snapshot_maker_room(
    held: &[PositionEntry],
    next: PositionEntry,
) -> Result<()> {
    require!(
        next.quantity == 0 || held.len() < 8 || held.iter().any(|x| x.market == next.market),
        ClearingError::Capacity
    );
    Ok(())
}

/// `FillFeesApplied` for one signed or copy leg: what each slot was charged
/// (as staged), whether the maker slot earned the designated rate, and the
/// fee revision the rates came from.
#[inline(never)]
fn emit_fill_fees(
    a: &FundedPairAccounts,
    fields: &ExecutionFields,
    schedule: &FeeSchedule,
    charged: crate::instructions::settlement::clearing_funding_fees::SlotFees,
    fee_revision: u64,
    rate: u64,
    atoms: [u64; 2],
) -> Result<()> {
    let maker_role_taker = fields.maker_fee_role == FeeRole::Taker;
    emit!(crate::events::FillFeesApplied {
        perp_market: a.perp_market.key(),
        maker: a.maker_portfolio.state.trader_account,
        taker: a.taker_portfolio.state.trader_account,
        size: fields.size,
        maker_price: fields.price,
        taker_price: fields.peer_price,
        taker_fee: charged.taker_slot,
        maker_fee: charged.maker_slot,
        maker_rebate: charged.maker_rebate,
        designated: schedule.designated && !maker_role_taker,
        maker_role_taker,
        fee_revision,
        rate,
        taker_fee_atoms: atoms[1],
        maker_fee_atoms: atoms[0],
    });
    Ok(())
}

/// What one kernel leg returns to its caller.
pub(crate) struct KernelOutcome {
    /// Maker then taker slot: exact isolated allocation and release (zero
    /// when the slot did not stage a compartment).
    pub(crate) allocations: [(i128, i128); 2],
    /// The rates the leg was charged at, for callers that report its fees.
    pub(crate) fees: FeeSchedule,
    /// `size × (buyer price − seller price)` in cash numerator units; zero
    /// when both slots share one price. The kernel does not book it: the
    /// caller that set two prices owns the gap and must account for it.
    pub(crate) price_gap_numerator: i128,
}
/// Refuses a leg that opens, increases or flips an isolated position unless
/// the pool's `isolated_opens_enabled` is set (false at creation, written by
/// no instruction until isolated liquidation exists). A flip counts as an
/// increase: it opens the other direction. An existing position's mode
/// always equals the leg's (`compartments::selected` refuses a mismatch), so
/// `mode` is the position's mode after the fill.
pub(crate) fn require_isolated_opens_allowed(
    enabled: bool,
    mode: u8,
    increases: bool,
) -> Result<()> {
    require!(
        enabled || mode != MARGIN_ISOLATED || !increases,
        crate::errors::LiquidationError::IsolatedOpensDisabled
    );
    Ok(())
}

// Shared by every fill mode; only mode-specific fee/victim/event seams differ.
#[inline(never)]
pub(crate) fn execute_funded_kernel(
    a: &mut FundedPairAccounts<'_, '_>,
    fields: ExecutionFields,
    remaining: &[AccountInfo],
    companion_offset: usize,
    composite: bool,
    current: TrustedMarket,
    markets: &[TrustedMarket],
    indices: &[(Pubkey, i128)],
    f: i128,
    mut maker_companion: Option<Box<crate::state::funding::FundingCompartmentCarry>>,
    mut taker_companion: Option<Box<crate::state::funding::FundingCompartmentCarry>>,
    mut mode: ExecutionMode<'_>,
) -> Result<KernelOutcome> {
    // Only a copy leg may price its two slots apart or charge its maker slot
    // as a taker; a signed fill and a liquidation fill settle both slots at
    // the one book price with the maker's own fee.
    if !matches!(mode, ExecutionMode::MandateCopyLeg(_)) {
        require!(
            fields.peer_price == fields.price && fields.maker_fee_role == FeeRole::Maker,
            ClearingError::Unsupported
        );
    }
    // A party held for liquidation fills nothing until the hold ends (at
    // most the snapshot's max age), reducing fills included: otherwise a
    // stream of tiny fills could keep its health snapshot moving.
    let now = Clock::get()?.unix_timestamp;
    require!(
        !a.maker_cash.held(now) && !a.taker_cash.held(now),
        crate::errors::LiquidationError::LiquidationHold
    );
    // A party locked in a liquidation event may only reduce; its caller
    // carries (or refuses) the event's demand update.
    {
        let market = a.perp_market.key();
        let maker_buys = fields.maker_side == SIDE_BUY;
        let held_m = position(&a.maker_portfolio.state, market).quantity;
        let held_t = position(&a.taker_portfolio.state, market).quantity;
        require_locked_leg_reduces(a.maker_cash, held_m, maker_buys, fields.size)?;
        require_locked_leg_reduces(a.taker_cash, held_t, !maker_buys, fields.size)?;
    }
    // Every leg trades only a market with written rules, never a halted one.
    let rules = leg_rules(a.perp_market)?;
    require!(
        rules.status != crate::state::market_rules::MarketStatus::Halted,
        crate::errors::MarketRulesError::MarketHalted
    );
    let ExecutionFields {
        maker_side: side,
        maker_im_bps: mbps,
        peer_im_bps: tbps,
        ..
    } = fields;
    let select = compartments::selected;
    let stage = compartments::stage;
    let key = a.perp_market.key();
    let old_m = position(&a.maker_portfolio.state, key);
    let old_t = position(&a.taker_portfolio.state, key);
    // Both cross balances at the fill's rate: the kernel works on their
    // values, and `RatedCross` converts its USD changes back into shares.
    let (views, opening_total) = mode.phases_mut().rated.load(
        [a.maker_cash.bucket(), a.taker_cash.bucket()],
        a.pool.totals(),
    )?;
    let mc = FundingCashState {
        cash_numerator: views[0],
        remainder: a.maker_cash.carry,
    };
    let tc = FundingCashState {
        cash_numerator: views[1],
        remainder: a.taker_cash.carry,
    };
    let mp = funding_position(old_m, entry(&a.maker_portfolio, key));
    let tp = funding_position(old_t, entry(&a.taker_portfolio, key));
    let mut cross_m = mc;
    let mut cross_t = tc;
    let mc = select(
        &a.maker_portfolio,
        &maker_companion,
        key,
        mc,
        fields.maker_mode,
    )?;
    let tc = select(
        &a.taker_portfolio,
        &taker_companion,
        key,
        tc,
        fields.peer_mode,
    )?;
    mode.phases_mut().before = [mc, tc];
    let (buyer_cash, buyer_position, seller_cash, seller_position) = if side == SIDE_BUY {
        (mc, mp, tc, tp)
    } else {
        (tc, tp, mc, mp)
    };
    let (buyer_price, seller_price) = leg_prices(side, fields.price, fields.peer_price);
    let (mut next, price_gap_numerator) = apply_funded_pair_priced(
        FundedPairState {
            buyer_cash,
            buyer_position,
            seller_cash,
            seller_position,
            market: FundingMarketTotals {
                clearing: MarketTotals {
                    quantity: a.book.quantity,
                    basis_numerator: a.book.basis_numerator,
                },
                funding_basis_numerator: a.book.funding_basis_numerator,
            },
            totals: FundingTotals {
                cash_numerator: opening_total,
                remainder: a.pool.aggregate_carry,
            },
        },
        FundingIndex { numerator: f },
        i128::from(fields.size),
        i128::from(buyer_price),
        i128::from(seller_price),
    )
    .map_err(|_| error!(VegaError::MathOverflow))?;
    let (mut mc, mp, mut tc, tp) = if side == SIDE_BUY {
        (
            next.buyer_cash,
            next.buyer_position,
            next.seller_cash,
            next.seller_position,
        )
    } else {
        (
            next.seller_cash,
            next.seller_position,
            next.buyer_cash,
            next.buyer_position,
        )
    };
    // Unpaid pending gain counts toward maintenance margin only, never toward
    // the initial margin of a risk-increasing fill.
    // Every fill moves equal and opposite quantity, so long and short
    // exposure must still net to zero before the phases move any cash.
    require!(
        next.market.clearing.quantity == 0,
        ClearingError::Unsupported
    );
    phases_with_loss(
        mode.phases_mut(),
        a,
        &maker_companion,
        &taker_companion,
        key,
        [&mut mc, &mut tc],
        [&mut cross_m, &mut cross_t],
        [fields.maker_mode == 1, fields.peer_mode == 1],
        &mut next.totals,
    )?;
    // Moved up from after the fee, unchanged and pure (no account reads or
    // writes): `stage_fees` needs to know which sides increase their risk.
    let nm = position_entry(key, mp);
    let nt = position_entry(key, tp);
    let mi = increases(old_m.quantity, nm.quantity)?;
    let ti = increases(old_t.quantity, nt.quantity)?;
    // Every fill route reaches this point (pair, compartment, group legs,
    // strategy, copy legs, liquidation fills and ADL), so no route can open
    // isolated exposure the liquidation stages do not yet cover.
    let isolated_opens = a.pool.isolated_opens_enabled;
    require_isolated_opens_allowed(isolated_opens, fields.maker_mode, mi)?;
    require_isolated_opens_allowed(isolated_opens, fields.peer_mode, ti)?;
    // A fresh isolated leg has no selected cash yet: fund its charge from
    // unrestricted cash before reserving the signed opening allocation. An
    // existing isolated leg (including a flip) must pay from its own synced
    // cash/PnL before any release or new allocation can mask a shortfall.
    // A signed pair or copy leg (always with settlement phases) stages it through `stage_fees`,
    // which may leave a non-increasing side's unpaid fee in one of that
    // trader's queued entries.
    // A liquidation fill charges the victim's slot nothing and the maker at
    // most its ordinary rate (never a rebate); position ADL charges no fee;
    // a signed or copy leg's maker slot may earn the designated rate.
    let event_fill = matches!(mode, ExecutionMode::EventFill(_) | ExecutionMode::EventFillMakerSnapshot(_) | ExecutionMode::PositionAdl(_));
    let position_adl = matches!(mode, ExecutionMode::PositionAdl(_));
    let schedule = if position_adl {
        FeeSchedule::none()
    } else if event_fill {
        FeeSchedule::liquidation(a.perp_market)
    } else {
        FeeSchedule::for_maker(
            a.perp_market,
            &rules,
            &a.maker_portfolio.state.trader_account,
        )
    };
    let fee_revision = rules.fee_revision;
    let fees = crate::instructions::settlement::settlement_phases::stage_fees(
        mode.phases_mut(),
        &schedule,
        fields.size,
        [fields.price, fields.peer_price],
        fields.maker_fee_role,
        &mut mc,
        &mut tc,
        if composite && fields.maker_mode == 1 && old_m.quantity == 0 {
            Some(&mut cross_m)
        } else {
            None
        },
        if composite && fields.peer_mode == 1 && old_t.quantity == 0 {
            Some(&mut cross_t)
        } else {
            None
        },
        &mut next.totals.cash_numerator,
        a.vault_ledger.total_deposited,
        [mi, ti],
    )?;
    emit_fill_fees(
        a,
        &fields,
        &schedule,
        mode.phases().report.fees,
        fee_revision,
        mode.phases().rated.rate,
        mode.phases().report.fee_atoms,
    )?;
    require!(
        event_fill || !a.vega_state.paused || (!mi && !ti),
        VegaError::NewOrdersPaused
    );
    // A reduce-only market admits a leg only when neither side adds risk.
    require!(
        rules.status != crate::state::market_rules::MarketStatus::ReduceOnly || (!mi && !ti),
        crate::errors::MarketRulesError::MarketReduceOnly
    );
    let mf = next_im_bps(
        old_m.quantity,
        nm.quantity,
        position_margin(&a.maker_portfolio.state, key),
        mbps,
    )?;
    let tf = next_im_bps(
        old_t.quantity,
        nt.quantity,
        position_margin(&a.taker_portfolio.state, key),
        tbps,
    )?;
    let mut ml = if composite {
        Some(stage(
            &a.maker_portfolio,
            &maker_companion,
            cross_m,
            old_m,
            nm,
            mc,
            fields.maker_mode,
            mbps,
            current,
            fields.price,
            f,
            &mut next.totals,
        )?)
    } else {
        None
    };
    let mut tl = if composite {
        Some(stage(
            &a.taker_portfolio,
            &taker_companion,
            cross_t,
            old_t,
            nt,
            tc,
            fields.peer_mode,
            tbps,
            current,
            fields.peer_price,
            f,
            &mut next.totals,
        )?)
    } else {
        None
    };
    // Every cash change of the fill is made: both cross balances are
    // converted at the rate, and health below reads the value of exactly
    // the buckets the fill writes.
    let pool_totals = {
        let mut cm = ml.as_ref().map(|l| l.cross).unwrap_or(mc);
        let mut ct = tl.as_ref().map(|l| l.cross).unwrap_or(tc);
        let totals = mode
            .phases_mut()
            .rated
            .pool_totals([&mut cm, &mut ct], &mut next.totals)?;
        match ml.as_mut() {
            Some(l) => l.cross = cm,
            None => mc = cm,
        }
        match tl.as_mut() {
            Some(l) => l.cross = ct,
            None => tc = ct,
        }
        totals
    };
    // Position ADL and a maker read through its snapshot read none of the
    // maker slot's other markets: the caller judges that party's health on
    // its snapshot (an ADL counterparty's leg only reduces at the mark). The
    // per-user notional cap below needs no price, so a snapshot maker's
    // entry notional is summed from its stored positions as a whole read
    // would sum it.
    let mh = if position_adl {
        LocalHealth::default()
    } else if matches!(mode, ExecutionMode::EventFillMakerSnapshot(_)) {
        // The portfolio checks a whole read makes: well-formed, and room
        // for a ninth market refused.
        validate_portfolio(&a.maker_portfolio.state)?;
        let held = a
            .maker_portfolio
            .state
            .positions
            .get(..usize::from(a.maker_portfolio.state.position_count))
            .ok_or_else(|| error!(ClearingError::Binding))?;
        require_snapshot_maker_room(held, nm)?;
        LocalHealth {
            entry_notional: entry_notional_after(held, nm)?,
            ..LocalHealth::default()
        }
    } else if a.maker_portfolio.version == 3 {
        credited_leg_health(
            &a.maker_portfolio,
            &maker_companion,
            ml.as_ref(),
            pending_gain(&mode, 0),
            collateral_values(&mode, 0),
            line_of(&mode, 0),
            &markets,
            &indices,
        )?
    } else {
        credited_cash_health(
            &a.maker_portfolio,
            mc,
            pending_gain(&mode, 0),
            collateral_values(&mode, 0),
            line_of(&mode, 0),
            &markets,
            &indices,
            nm,
            mf,
            mi,
        )?
    };
    // An event fill's victim (and a position-ADL party) is judged by its
    // caller on the event's snapshot, not read here.
    let th = match &mode {
        ExecutionMode::EventFill(_) | ExecutionMode::EventFillMakerSnapshot(_) | ExecutionMode::PositionAdl(_) => LocalHealth::default(),
        ExecutionMode::PairSigned(_) | ExecutionMode::MandateCopyLeg(_) => {
            if a.taker_portfolio.version == 3 {
                credited_leg_health(
                    &a.taker_portfolio,
                    &taker_companion,
                    tl.as_ref(),
                    pending_gain(&mode, 1),
                    collateral_values(&mode, 1),
                    line_of(&mode, 1),
                    &markets,
                    &indices,
                )?
            } else {
                credited_cash_health(
                    &a.taker_portfolio,
                    tc,
                    pending_gain(&mode, 1),
                    collateral_values(&mode, 1),
                    line_of(&mode, 1),
                    &markets,
                    &indices,
                    nt,
                    tf,
                    ti,
                )?
            }
        }
    };
    for (h, inc) in [(&mh, mi), (&th, ti)] {
        if inc {
            crate::math::risk::check_per_user_cap(
                0,
                atoms_up(h.entry_notional)?,
                a.vega_state.per_user_notional_cap,
            )?;
        }
    }
    let cap = a.perp_market.max_oi_per_side;
    check_account_cap(&rules, cap, &a.maker_portfolio.state.trader_account, nm, mi)?;
    check_account_cap(&rules, cap, &a.taker_portfolio.state.trader_account, nt, ti)?;
    let long = next_oi(a.perp_market.oi_long, [old_m, old_t], [nm, nt], true)?;
    let short = next_oi(a.perp_market.oi_short, [old_m, old_t], [nm, nt], false)?;
    // Each increasing slot adds its own notional, at its own price.
    let notional = |price: u64| -> Result<u64> {
        atoms_up(checked(
            i128::from(fields.size).checked_mul(i128::from(price)),
        )?)
    };
    let (maker_notional, taker_notional) = (notional(fields.price)?, notional(fields.peer_price)?);
    let added = maker_notional
        .checked_mul(u64::from(mi))
        .and_then(|m| {
            taker_notional
                .checked_mul(u64::from(ti))
                .and_then(|t| m.checked_add(t))
        })
        .ok_or_else(|| error!(VegaError::MathOverflow))?;
    crate::math::risk::check_global_oi_cap(
        a.vega_state.current_total_oi,
        added,
        a.vega_state.global_oi_cap,
    )?;
    require!(
        (long <= a.perp_market.max_oi_per_side || long <= a.perp_market.oi_long)
            && (short <= a.perp_market.max_oi_per_side || short <= a.perp_market.oi_short),
        ClearingError::Health
    );
    let old_total = a
        .perp_market
        .oi_long
        .checked_add(a.perp_market.oi_short)
        .ok_or_else(|| error!(VegaError::MathOverflow))?;
    let new_total = long
        .checked_add(short)
        .ok_or_else(|| error!(VegaError::MathOverflow))?;
    let global = a
        .vega_state
        .current_total_oi
        .checked_sub(old_total)
        .and_then(|x| x.checked_add(new_total))
        .ok_or_else(|| error!(VegaError::MathOverflow))?;
    if global > a.vega_state.current_total_oi {
        crate::math::risk::check_global_oi_cap(
            a.vega_state.current_total_oi,
            global - a.vega_state.current_total_oi,
            a.vega_state.global_oi_cap,
        )?;
        require!(global <= a.vega_state.max_total_oi, ClearingError::Health);
    }
    // Loss ADL taken from a position leaves with the part that closes; the
    // pool's deferred backing follows (every fill route commits here). The
    // backing is the sum of every account's records: at 0 none holds any.
    if a.pool.adl_deferred_backing > 0 {
        let index = a.perp_market.market_index;
        let released = a
            .maker_cash
            .follow_adl_taken(index, old_m.quantity, nm.quantity)?
            .checked_add(a.taker_cash.follow_adl_taken(index, old_t.quantity, nt.quantity)?)
            .ok_or_else(|| error!(VegaError::MathOverflow))?;
        a.pool.adl_deferred_backing = a
            .pool
            .adl_deferred_backing
            .checked_sub(released)
            .ok_or_else(|| error!(VegaError::MathOverflow))?;
    }
    // All account exits are atomic; no custody CPI and native claims unchanged.
    if let Some(l) = ml {
        compartments::commit(&mut a.maker_portfolio, &mut maker_companion, l);
    } else {
        commit_funded(&mut a.maker_portfolio, nm, mf, mp.entry.numerator);
    }
    if let Some(l) = tl {
        compartments::commit(&mut a.taker_portfolio, &mut taker_companion, l);
    } else {
        commit_funded(&mut a.taker_portfolio, nt, tf, tp.entry.numerator);
    }
    if composite {
        if let Some(c) = &maker_companion {
            compartments::validate(&a.maker_portfolio, c)?;
        }
        if let Some(c) = &taker_companion {
            compartments::validate(&a.taker_portfolio, c)?;
        }
        compartments::store(&remaining[companion_offset], &maker_companion)?;
        compartments::store(&remaining[companion_offset + 1], &taker_companion)?;
    }
    let mc = ml.map(|l| l.cross).unwrap_or(mc);
    let tc = tl.map(|l| l.cross).unwrap_or(tc);
    let buckets = mode.phases().rated.bucket;
    // The committed loss reads each converted bucket's USD loss (its value
    // when it holds shares only, which owes nothing).
    let committed = [
        FundingCashState {
            cash_numerator: crate::math::share_ledger::loss_view(&buckets[0], None)?,
            remainder: mc.remainder,
        },
        FundingCashState {
            cash_numerator: crate::math::share_ledger::loss_view(&buckets[1], None)?,
            remainder: tc.remainder,
        },
    ];
    reconcile_committed(
        mode.phases_mut(),
        a,
        &maker_companion,
        &taker_companion,
        committed,
    )?;
    a.maker_cash.store_bucket(buckets[0])?;
    a.maker_cash.carry = mc.remainder;
    a.taker_cash.store_bucket(buckets[1])?;
    a.taker_cash.carry = tc.remainder;
    // A fill changes both parties' positions and cash: any health snapshot
    // of either taken before it is void. A party locked in a liquidation
    // event only reduces here, and its caller writes the fill's delta into
    // the event's snapshot instead (or bumps when it cannot).
    for cash in [&mut *a.maker_cash, &mut *a.taker_cash] {
        if cash.liquidation_event_seq == 0 {
            cash.bump_health_seq()?;
        }
    }
    a.pool.store_totals(pool_totals)?;
    a.book.quantity = next.market.clearing.quantity;
    a.book.basis_numerator = next.market.clearing.basis_numerator;
    a.book.funding_basis_numerator = next.market.funding_basis_numerator;
    a.perp_market.oi_long = long;
    a.perp_market.oi_short = short;
    // The maker slot's price: a resting maker's own book price, never the
    // blended slice price. A copy leg crossing two followers records the
    // midpoint, the price the follower in the maker slot traded at. Nothing
    // in the program reads this field to price or margin anything.
    a.perp_market.last_mark_price = fields.price;
    a.vega_state.current_total_oi = global;
    a.vega_state.total_fees_collected = fees;
    Ok(KernelOutcome {
        fees: schedule,
        allocations: [
            ml.map(|l| (l.allocation_exact, l.release_exact))
                .unwrap_or((0, 0)),
            tl.map(|l| (l.allocation_exact, l.release_exact))
                .unwrap_or((0, 0)),
        ],
        price_gap_numerator,
    })
}

#[cfg(test)]
mod funding_binding_tests;
#[cfg(test)]
mod tests;
use crate::math::ssort::SSort as _; // one sort body per element type (code size)
