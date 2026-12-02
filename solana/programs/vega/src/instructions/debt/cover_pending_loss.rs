//! `cover_pending_loss`: settler-only Phase 2 for one trader, after the fill
//! that left the loss (bundled in the same transaction when the accounts fit).
//!
//! In the agreed order: the trader's USDaf is already netted (a pending loss
//! is the negative part of cross cash); the trader's own queued gain is
//! netted only while `policy::NET_LOSS_AGAINST_OWN_GAIN` is on (newest
//! first, `FundingSettlement::offset`); then the trader's credit line:
//!
//! 1. **Draw from the reservation.** With a live consent (present, not
//!    expired, its `seq` the line record's) and vega-liquidity's borrow path
//!    open, `min(need, R)` is drawn (`draw_line`, reason `SettlementLoss`);
//!    a partial draw is allowed. The draw is skipped (the loss waits) when it
//!    is below vega-liquidity's `min_borrow` and is not the whole reservation.
//! 2. **Reassess.** If loss remains, the reassessment is on, the soft pause
//!    is off and vega-liquidity's reservations are open, the line may grow
//!    by `Δ = min(rest, A − C − R (− Q while re-reservation is off), the
//!    per-record cap's room, the pool's unreserved cash)`, never below
//!    `min_borrow`. With fresh prices, the account after reserving and
//!    drawing Δ, the part Δ cannot cover left out, must have cross equity of
//!    at least `MM + reassess_health_bps × (IM − MM) / 10,000`; then Vega
//!    reserves Δ (`reserve_line`, reason `SettlementReassessment`) and draws
//!    it in the same instruction.
//! 3. **Classify** what is left (`cover_outcome::classify_cover`) and report
//!    it in `PendingLossCover`: `Deferred`, `PoolShort` and
//!    `PriceUnavailable` never ask for a sale; `SaleRequired` only when the
//!    line itself cannot grow.
//!
//! The line belongs to one cash pool (the marker that makes margin checks
//! read it lives on that pool's collateral list). In another pool, while
//! the line still owes or holds anything there, the cover runs the USDaf
//! and own-gain steps and skips every line step
//! (`Deferred { LineOtherPool }`). The first draw binds an unbound line,
//! or moves an empty one, to this pool.
//!
//! The cover takes no settlement rate. A trader whose cash holds sUSDaf
//! shares beside a USD loss (a deposit while the rate was Broken) is not
//! netted at par and nothing is drawn or sold. Inside a liquidation event
//! the trader's own queued gain is still applied first, against the USD
//! part only (both are USD, no rate is needed). The USD loss left stays
//! recorded and the outcome is `Deferred { UnconvertedShares }`, never a
//! sale (`Covered` when the own gain cleared the whole USD part). The rest
//! is covered once the bucket is converted: by `reconcile_funding_settlement`
//! at a Valid reading (permissionless; bundle it before this cover), or by
//! the trader's next converting instruction.
//!
//! No business reason ever fails the instruction, so a fill bundled before it
//! is never reverted; only a malformed account set or a broken invariant
//! refuses.
//!
//! Settler rule (compute): the cover never depends on being bundled. Bundle
//! it after a fill only when the fill plus the cover's worst case (8
//! positions, 8 collateral mints, a draw, a failed reassessment and the
//! maintenance read, about 0.7 M CU) stays at least 150,000 CU under the
//! 1.4 M limit; otherwise send it in its own transaction. Nothing is ever
//! drawn on stale prices, and no collateral is sold here.
//!
//! A draw is one balanced step: the pool's vault pays Vega's pooled USDaf
//! vault, the custody mirror rises by the same atoms, and the trader's cross
//! cash rises by them, which covers the loss. The trader's debt marker is set
//! so every later margin check counts the debt.
//!
//! Remaining accounts (read only when the reassessment or the sale switch
//! needs a health test): one (PerpMarket, oracle, FundingMarket) triple per
//! position, sorted by market (the PerpMarket and oracle may be writable, as
//! a bundled fill makes the filled market; `MarketReads::Cover`); then, while
//! collateral counts for margin, one (CollateralAsset, price account) pair
//! per held mint, sorted by mint.
use crate::constants::{TRADER_SEED, VAULT_AUTHORITY_SEED, VAULT_LEDGER_SEED, VEGA_STATE_SEED};
use crate::clearing::BASE_SCALE;
use crate::clearing_core::ClearingError;
use crate::errors::{SettlementError, VegaError};
use crate::events::{CoverDeferReason, PendingLossCover};
use crate::instructions::admin::clearing_funding_state::CASH_POOL_SEED;
use crate::instructions::collateral::collateral_value::require_collateral_list;
use crate::instructions::debt::cover_outcome::CoverOutcome;
use crate::instructions::settlement::claim_pending_gain::bind_trader_state;
use crate::instructions::settlement::funded_health::require_distinct_except_feeds;
use crate::instructions::settlement::policy::NET_LOSS_AGAINST_OWN_GAIN;
use crate::math::clearing_funding::FundingCashState;
use crate::spl;
use crate::state::{
    exact_debt, trader_loss, FundingCollateral, SnapshotData, FundingSettlement,
    FundingSettlementLedger, ProtocolConfig, TraderAccount, VaultLedger, VegaState,
    FUNDING_COLLATERAL_SEED, PROTOCOL_CONFIG_SEED,
};
use crate::state::funding::{FundingCash, FundingCompartmentCarry, CashPool, FundingPortfolio};
use anchor_lang::prelude::*;
use vega_liquidity::instructions::DrawReason;
#[cfg(feature = "borrow-auction")]
use crate::errors::CreditLineError;
#[cfg(feature = "borrow-auction")]
use crate::instructions::collateral::collateral_value::{
    balance_values, cross_equity, read_quotes_priced,
};
#[cfg(feature = "borrow-auction")]
use crate::instructions::debt::debt_margin::{self, atoms_to_cash, LineAccounts, LineMargin};
#[cfg(feature = "borrow-auction")]
use crate::instructions::settlement::funded_health::{
    cross_initial_margin, price_unavailable, CrossMargin, MarketReads,
};
#[cfg(feature = "borrow-auction")]
use crate::state::{BorrowConsent, BORROW_CONSENT_SEED};
#[cfg(feature = "borrow-auction")]
use vega_liquidity::constants::{INTERFACE_VERSION, POOL_AUTHORITY_SEED, VEGA_LIQUIDITY_CALLER_SEED};
#[cfg(feature = "borrow-auction")]
use vega_liquidity::instructions::{DrawLineArgs, ReserveReason};
#[cfg(feature = "borrow-auction")]
use vega_liquidity::preflight::{draw_quote, reserve_quote};
#[cfg(feature = "borrow-auction")]
use vega_liquidity::state::{BorrowRecord, DebtPool};
#[cfg(feature = "borrow-auction")]
use crate::instructions::collateral::collateral_custody::token_amount;
#[cfg(feature = "borrow-auction")]
use crate::instructions::debt::cover_outcome::{
    classify_cover, cover_facts_for, limit_of_line_refusal, needs_maintenance, refusal_code,
    CoverFacts, CoverLimit,
};
#[cfg(feature = "borrow-auction")]
use crate::instructions::debt::credit_line::LineCpi;
#[cfg(feature = "borrow-auction")]
use crate::instructions::settlement::funded_health::require_withdrawal_portfolio;
#[cfg(feature = "borrow-auction")]
use crate::math::collateral::CollateralValue;
#[cfg(feature = "borrow-auction")]
use vega_liquidity::errors::LiquidityError;
#[cfg(feature = "borrow-auction")]
use vega_liquidity::token::ACCOUNT_STATE_INITIALIZED;

#[cfg(feature = "borrow-auction")]
#[derive(Accounts)]
pub struct CoverPendingLoss<'info> {
    /// The protocol root (global and soft pause, USDaf mint), at the address
    /// of its stored bump.
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump = vega_state.bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    /// The root's protocol config: its settler covers an ordinary loss (the
    /// liquidation key one inside an event; each handler checks its own
    /// signer); its `collateral_margin`, `collateral_recognition`,
    /// `reassess_health_bps` and `sale_for_uncovered_loss` shape the
    /// reassessment and the outcome.
    #[account(
        seeds = [PROTOCOL_CONFIG_SEED, vega_state.key().as_ref()],
        bump = config.bump,
    )]
    pub config: Box<Account<'info, ProtocolConfig>>,
    /// The root's USDaf cash pool; its aggregate cash follows the trader's.
    #[account(
        mut,
        seeds = [CASH_POOL_SEED, vega_state.key().as_ref(), vega_state.settlement_mint.as_ref(), &pool.epoch.to_le_bytes()],
        bump = pool.bump,
    )]
    pub pool: Box<Account<'info, CashPool>>,
    /// Canonical address and binding checked by `require_bound` (9107), as
    /// for the settlement, cash, portfolio and compartment accounts below.
    #[account(mut)]
    pub settlement_ledger: Box<Account<'info, FundingSettlementLedger>>,
    /// The trader's settlement account (its pending gains and recorded loss).
    #[account(mut)]
    pub settlement: Box<Account<'info, FundingSettlement>>,
    /// The trader's cross cash, whose negative part is the pending loss.
    #[account(mut)]
    pub cash: Box<Account<'info, FundingCash>>,
    /// The trader's positions, for the reassessment's health test.
    pub portfolio: Box<Account<'info, FundingPortfolio>>,
    /// CHECK: the portfolio's compartment carry companion, checked by
    /// `compartments::load_read` (an empty system account for a version-2 portfolio).
    pub compartment: UncheckedAccount<'info>,
    /// Holds the trader's collateral and the debt marker a draw sets.
    #[account(
        mut,
        seeds = [FUNDING_COLLATERAL_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump = funding_collateral.bump,
    )]
    pub funding_collateral: Box<Account<'info, FundingCollateral>>,
    /// The trader the loss belongs to; vega-liquidity keys the line record
    /// by this account.
    #[account(
        seeds = [TRADER_SEED, trader_account.owner.as_ref(), &trader_account.account_index.to_le_bytes()],
        bump = trader_account.bump,
    )]
    pub trader_account: Box<Account<'info, TraderAccount>>,
    #[account(
        mut,
        seeds = [VAULT_LEDGER_SEED, vega_state.settlement_mint.as_ref()],
        bump = vault_ledger.bump,
    )]
    /// The custody mirror of Vega's pooled USDaf vault; a draw raises it.
    pub vault_ledger: Box<Account<'info, VaultLedger>>,
    /// CHECK: the pool's USDaf vault, where a draw lands; must be the pool's
    /// and vega-liquidity's configured Vega vault (checked in the handler).
    #[account(
        mut,
        address = pool.vault_token_account @ ClearingError::Binding,
    )]
    pub vault_token_account: UncheckedAccount<'info>,
    /// CHECK: canonical PDA that owns Vega's vaults.
    #[account(
        seeds = [VAULT_AUTHORITY_SEED],
        bump,
    )]
    pub vault_authority: UncheckedAccount<'info>,
    pub settler: Signer<'info>,
    /// CHECK: Vega's data-less PDA that signs the line CPIs; vega-liquidity
    /// accepts only this key.
    #[account(
        seeds = [VEGA_LIQUIDITY_CALLER_SEED],
        bump,
    )]
    pub liquidity_caller: UncheckedAccount<'info>,
    /// CHECK: the vega-liquidity program of this build.
    #[account(
        address = vega_liquidity::ID @ SettlementError::LiquidityBinding,
        executable,
    )]
    pub liquidity_program: UncheckedAccount<'info>,
    /// CHECK: vega-liquidity's config; checked by `debt_margin::load_line_accounts`.
    pub liquidity_config: UncheckedAccount<'info>,
    /// CHECK: the debt pool of the settlement mint; checked by
    /// `debt_margin::load_line_accounts`.
    #[account(mut)]
    pub debt_pool: UncheckedAccount<'info>,
    /// CHECK: the pool's vault authority PDA; address checked in the handler.
    pub pool_authority: UncheckedAccount<'info>,
    /// CHECK: the pool's vault; must be `debt_pool.vault` (checked in the handler).
    #[account(mut)]
    pub pool_vault: UncheckedAccount<'info>,
    /// CHECK: the trader's line record (created by the owner's consent);
    /// address and contents checked by `debt_margin::load_line_accounts`.
    #[account(mut)]
    pub borrow_record: UncheckedAccount<'info>,
    /// CHECK: the trader's standing borrow consent at its canonical address
    /// (an empty system account when there is none); read by `load_consent`.
    /// Writable: the first draw binds the line to this cash pool.
    #[account(
        mut,
        seeds = [BORROW_CONSENT_SEED, vega_state.key().as_ref(), trader_account.key().as_ref()],
        bump,
    )]
    pub borrow_consent: UncheckedAccount<'info>,
    /// CHECK: the root's settlement mint.
    #[account(address = vega_state.settlement_mint @ ClearingError::Binding)]
    pub settlement_mint: UncheckedAccount<'info>,
    /// CHECK: classic SPL Token only, as Vega's USDaf vault.
    #[account(
        address = spl::SPL_TOKEN_PROGRAM_ID @ VegaError::InvalidTokenProgram,
        executable,
    )]
    pub token_program: UncheckedAccount<'info>,
}

/// The core build's cover accounts: the full build's without the eight
/// credit-line accounts (the vega-liquidity program, its caller PDA, config,
/// debt pool, pool authority and vault, the line record and the consent).
/// The core build has no credit line, so the cover draws nothing and needs
/// no vega-liquidity deployment; only `cover_liquidation_loss` embeds it.
#[cfg(not(feature = "borrow-auction"))]
#[derive(Accounts)]
pub struct CoverPendingLoss<'info> {
    /// The protocol root (global and soft pause, USDaf mint), at the address
    /// of its stored bump.
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump = vega_state.bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    /// The root's protocol config: inside an event the liquidation key signs
    /// (the event cover checks it). With no credit line there is no
    /// reassessment and no forced sale, so its line and sale settings have
    /// no effect here.
    #[account(
        seeds = [PROTOCOL_CONFIG_SEED, vega_state.key().as_ref()],
        bump = config.bump,
    )]
    pub config: Box<Account<'info, ProtocolConfig>>,
    /// The root's USDaf cash pool; its aggregate cash follows the trader's.
    #[account(
        mut,
        seeds = [CASH_POOL_SEED, vega_state.key().as_ref(), vega_state.settlement_mint.as_ref(), &pool.epoch.to_le_bytes()],
        bump = pool.bump,
    )]
    pub pool: Box<Account<'info, CashPool>>,
    /// Canonical address and binding checked by `require_bound` (9107), as
    /// for the settlement, cash, portfolio and compartment accounts below.
    #[account(mut)]
    pub settlement_ledger: Box<Account<'info, FundingSettlementLedger>>,
    /// The trader's settlement account (its pending gains and recorded loss).
    #[account(mut)]
    pub settlement: Box<Account<'info, FundingSettlement>>,
    /// The trader's cross cash, whose negative part is the pending loss.
    #[account(mut)]
    pub cash: Box<Account<'info, FundingCash>>,
    /// The trader's positions (bound to the trader; read for its carry).
    pub portfolio: Box<Account<'info, FundingPortfolio>>,
    /// CHECK: the portfolio's compartment carry companion, checked by
    /// `compartments::load_read` (an empty system account for a version-2 portfolio).
    pub compartment: UncheckedAccount<'info>,
    /// The trader's collateral list: bound to the trader. No draw can set
    /// its debt marker in this build.
    #[account(
        mut,
        seeds = [FUNDING_COLLATERAL_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump = funding_collateral.bump,
    )]
    pub funding_collateral: Box<Account<'info, FundingCollateral>>,
    /// The trader the loss belongs to.
    #[account(
        seeds = [TRADER_SEED, trader_account.owner.as_ref(), &trader_account.account_index.to_le_bytes()],
        bump = trader_account.bump,
    )]
    pub trader_account: Box<Account<'info, TraderAccount>>,
    #[account(
        mut,
        seeds = [VAULT_LEDGER_SEED, vega_state.settlement_mint.as_ref()],
        bump = vault_ledger.bump,
    )]
    /// The custody mirror of Vega's pooled USDaf vault: the cover checks the
    /// vault holds at least what it records.
    pub vault_ledger: Box<Account<'info, VaultLedger>>,
    /// CHECK: the pool's USDaf vault (its address here; its owner, mint and
    /// authority checked by the handler before its balance is read).
    #[account(
        mut,
        address = pool.vault_token_account @ ClearingError::Binding,
    )]
    pub vault_token_account: UncheckedAccount<'info>,
    /// CHECK: canonical PDA that owns Vega's vaults.
    #[account(
        seeds = [VAULT_AUTHORITY_SEED],
        bump,
    )]
    pub vault_authority: UncheckedAccount<'info>,
    pub settler: Signer<'info>,
    /// CHECK: the root's settlement mint.
    #[account(address = vega_state.settlement_mint @ ClearingError::Binding)]
    pub settlement_mint: UncheckedAccount<'info>,
    /// CHECK: classic SPL Token only, as Vega's USDaf vault.
    #[account(
        address = spl::SPL_TOKEN_PROGRAM_ID @ VegaError::InvalidTokenProgram,
        executable,
    )]
    pub token_program: UncheckedAccount<'info>,
}

/// Every vega-liquidity account is the canonical one for this root's USDaf
/// mint and this trader, and the config names this program's caller PDA and
/// this pool's USDaf vault, so a CPI cannot fail on a binding and a draw can
/// only land where this instruction books it.
#[cfg(feature = "borrow-auction")]
#[inline(never)]
fn load_line(a: &CoverPendingLoss) -> Result<Box<LineAccounts>> {
    let line = Box::new(debt_margin::load_line_accounts(
        &a.vega_state.settlement_mint,
        &a.trader_account.key(),
        &a.liquidity_caller.key(),
        &a.liquidity_config,
        &a.debt_pool,
        &a.borrow_record,
    )?);
    let pool_authority = Pubkey::create_program_address(
        &[
            POOL_AUTHORITY_SEED,
            a.debt_pool.key().as_ref(),
            &[line.pool.authority_bump],
        ],
        &vega_liquidity::ID,
    )
    .ok();
    require!(
        line.config.vega_settlement_vault == a.vault_token_account.key()
            && line.config.settlement_token_program == a.token_program.key()
            && line.pool.vault == a.pool_vault.key()
            && pool_authority == Some(a.pool_authority.key()),
        SettlementError::LiquidityBinding
    );
    Ok(line)
}

/// The trader's consent, if any (`Binding` for an account that is not this
/// root's and trader's consent). Expiry is judged by the caller.
#[cfg(feature = "borrow-auction")]
#[inline(never)]
fn load_consent(a: &CoverPendingLoss) -> Result<Option<BorrowConsent>> {
    debt_margin::load_consent(
        &a.borrow_consent,
        &a.vega_state.key(),
        &a.trader_account.key(),
        &a.trader_account.owner,
    )
}

/// The pooled root, pool, vault ledger, vault and the trader's settlement
/// state are this pool's and this trader's, and no account is passed twice
/// (price feeds may repeat: `require_distinct_except_feeds`). The root, pool
/// and vault ledger addresses were derived with their stored bumps by the
/// account constraints.
#[inline(never)]
fn bind(a: &CoverPendingLoss, remaining: &[AccountInfo]) -> Result<()> {
    let root = a.vega_state.key();
    let pool = a.pool.key();
    let epoch = a.pool.epoch;
    require!(
        a.pool.version == crate::state::funding::CASH_POOL_VERSION
            && a.pool.units == 1
            && a.pool.vega_state == root
            && a.pool.quote_mint == a.vega_state.settlement_mint
            && a.pool.vault_ledger == a.vault_ledger.key()
            && a.vault_ledger.vega_state == root
            && a.vault_ledger.mint == a.pool.quote_mint
            && a.vault_ledger.vault_authority == a.vault_authority.key()
            && a.vault_ledger.total_locked == 0
            && a.vault_ledger.total_claimed == a.vault_ledger.total_deposited
            && a.trader_account.vega_state == root,
        ClearingError::Binding
    );
    let trader = a.trader_account.key();
    a.settlement
        .require_bound(a.settlement.key(), pool, epoch, trader)?;
    a.settlement_ledger
        .require_bound(a.settlement_ledger.key(), pool, epoch)?;
    require_collateral_list(&a.funding_collateral, pool, epoch, trader)?;
    require_distinct_except_feeds(
        &a.to_account_infos(),
        remaining,
        usize::from(a.portfolio.state.position_count),
    )
}

/// The cover's netting step: with `net` on, nets up to `owed` of the
/// trader's own queued gain, newest first, and moves it into the trader's
/// cash and the pool aggregate; off, nets nothing. Returns the netted amount.
/// Taking the switch as an argument keeps both settings testable.
#[inline(never)]
pub(crate) fn net_own_gain(
    net: bool,
    settlement: &mut FundingSettlement,
    ledger: &mut FundingSettlementLedger,
    cash: &mut FundingCashState,
    aggregate: &mut i128,
    owed: u128,
) -> Result<u128> {
    if !net {
        return Ok(0);
    }
    let overflow = || error!(VegaError::MathOverflow);
    let netted = settlement.offset(ledger, owed)?;
    let n = i128::try_from(netted).map_err(|_| overflow())?;
    cash.cash_numerator = cash.cash_numerator.checked_add(n).ok_or_else(overflow)?;
    *aggregate = aggregate.checked_add(n).ok_or_else(overflow)?;
    Ok(netted)
}

/// The USDaf atoms a cross loss of `owed` cash units needs: rounded up, so a
/// draw covers the loss's carry too (the sub-atom excess stays as the
/// trader's positive cash).
pub(crate) fn atoms_needed(owed: u128) -> Result<u64> {
    let scale = BASE_SCALE as u128;
    u64::try_from(owed / scale + u128::from(owed % scale != 0))
        .map_err(|_| error!(VegaError::MathOverflow))
}

/// The cash a reassessment's health test judges: the trader's cross cash
/// after drawing Δ, with the part of the loss Δ cannot cover left out (it is
/// what a collateral sale would be asked to cover), so a partial reassessment
/// draw is judged on what it leaves the account holding. Never above the
/// cash itself.
#[cfg(feature = "borrow-auction")]
pub(crate) fn reassess_test_cash(after_draw: FundingCashState) -> Result<FundingCashState> {
    if exact_debt(after_draw.cash_numerator, after_draw.remainder)? == 0 {
        Ok(after_draw)
    } else {
        Ok(FundingCashState {
            cash_numerator: 0,
            remainder: 0,
        })
    }
}

/// The health a reassessment needs, in exact units: maintenance margin plus
/// `bps` / 10,000 of the gap up to initial margin (0 = maintenance, 10,000 =
/// initial), rounded up against the trader.
#[cfg(feature = "borrow-auction")]
pub(crate) fn reassess_threshold(maintenance: i128, initial: i128, bps: u16) -> Result<i128> {
    let overflow = || error!(VegaError::MathOverflow);
    let gap = initial
        .checked_sub(maintenance)
        .ok_or_else(overflow)?
        .max(0);
    let part = gap
        .checked_mul(i128::from(bps))
        .and_then(|x| x.checked_add(9_999))
        .ok_or_else(overflow)?
        / 10_000;
    maintenance.checked_add(part).ok_or_else(overflow)
}

/// What the cover's line steps read besides the line itself: the trader's
/// state and, when money may move, the two vaults a draw goes through.
/// Shared with the forced collateral sale's trigger, which judges the same
/// state the same way without moving anything (`vaults` is `None`).
#[cfg(feature = "borrow-auction")]
pub(crate) struct CoverView<'a, 'info> {
    pub(crate) root: Pubkey,
    pub(crate) pool: Pubkey,
    pub(crate) trader: Pubkey,
    pub(crate) settlement_mint: Pubkey,
    pub(crate) debt_pool: Pubkey,
    /// Vega's soft pause, which stops the reassessment.
    pub(crate) soft_paused: bool,
    pub(crate) config: &'a ProtocolConfig,
    pub(crate) portfolio: &'a Account<'info, FundingPortfolio>,
    pub(crate) collateral: &'a FundingCollateral,
    pub(crate) vaults: Option<CoverVaults<'a, 'info>>,
    /// The caller passed no market triples: a health read, which needs
    /// them, then refuses (`CollateralSetIncomplete`) instead of reading the
    /// collateral pairs in their place. Never set by the cover.
    pub(crate) markets_omitted: bool,
    /// Inside a liquidation event: the event's fresh snapshot, from which a
    /// health read takes the positions and collateral instead of reading
    /// every market and collateral account again (which would not fit the
    /// account-lock limit at eight markets and eight mints). `None`: read
    /// the accounts.
    pub(crate) snapshot: Option<&'a SnapshotData>,
    /// Exact units added to a health read from `snapshot`: for the
    /// trader's own `HealthSnapshot`, the snapshot's equity now
    /// (`event_steps::snapshot_equity`: credits and debits since, the
    /// interest bound, the shares at the instruction's rate) less what
    /// `snapshot_margin` makes of the same snapshot with the cash and line
    /// as they are now, so a read with the cash and line now is exactly that
    /// equity and a read with a planned draw moves from it by the draw's
    /// own effect. 0 for an event's snapshot, whose own steps keep it
    /// current.
    pub(crate) snapshot_credit: i128,
}

/// The debt pool's vault and Vega's USDaf vault, which a draw moves USDaf
/// between.
#[cfg(feature = "borrow-auction")]
pub(crate) struct CoverVaults<'a, 'info> {
    pub(crate) pool_vault: &'a AccountInfo<'info>,
    pub(crate) vega_vault: &'a AccountInfo<'info>,
    /// USDaf's token program, which owns both vaults.
    pub(crate) token_program: Pubkey,
}

#[cfg(feature = "borrow-auction")]
fn cover_view<'a, 'info>(
    a: &'a CoverPendingLoss<'info>,
    snapshot: Option<&'a SnapshotData>,
) -> CoverView<'a, 'info> {
    CoverView {
        root: a.vega_state.key(),
        pool: a.pool.key(),
        trader: a.trader_account.key(),
        settlement_mint: a.vega_state.settlement_mint,
        debt_pool: a.debt_pool.key(),
        soft_paused: a.vega_state.paused,
        config: &a.config,
        portfolio: &a.portfolio,
        collateral: &a.funding_collateral,
        vaults: Some(CoverVaults {
            pool_vault: &a.pool_vault,
            vega_vault: &a.vault_token_account,
            token_program: a.token_program.key(),
        }),
        markets_omitted: false,
        snapshot,
        snapshot_credit: 0,
    }
}

/// The trader's cross equity and margins with cash `cash` and line `line`,
/// every margin account bound first; `None` when a market price, a funding
/// index or a counting collateral price cannot be used now. An isolated leg
/// is read and bound but does not count (the line backs cross only). Any
/// other failure is a malformed account set and refuses.
#[inline(never)]
#[cfg(feature = "borrow-auction")]
fn cover_margin(
    v: &CoverView,
    remaining: &[AccountInfo],
    carry: Option<&FundingCompartmentCarry>,
    cash: FundingCashState,
    line: &LineMargin,
    now: i64,
) -> Result<Option<CrossMargin>> {
    if let Some(snapshot) = v.snapshot {
        let mut m = snapshot_margin(snapshot, cash, line)?;
        m.equity = m
            .equity
            .checked_add(v.snapshot_credit)
            .ok_or_else(|| error!(VegaError::MathOverflow))?;
        return Ok(Some(m));
    }
    require!(
        !v.markets_omitted,
        crate::errors::CollateralError::CollateralSetIncomplete
    );
    let p = v.portfolio;
    require_withdrawal_portfolio(p, carry)?;
    let markets_end = 3 * usize::from(p.state.position_count);
    require!(remaining.len() >= markets_end, ClearingError::Dependencies);
    // While collateral counts, all of it counts here (a flat trader too):
    // it is what the line recognizes.
    let balances = if v.config.collateral_margin {
        v.collateral.balances.clone()
    } else {
        Vec::new()
    };
    let mints: Vec<Pubkey> = balances.iter().map(|b| b.mint).collect();
    let (quotes, all_priced) = read_quotes_priced(v.root, &mints, &remaining[markets_end..], now)?;
    let values = balance_values(&quotes, &balances, None)?;
    let margin = match cross_initial_margin(
        v.root,
        v.pool,
        p,
        cash,
        carry,
        &remaining[..markets_end],
        &values,
        line,
        false,
        MarketReads::Cover,
        now,
    ) {
        Ok(m) => m,
        Err(e) if price_unavailable(&e) => return Ok(None),
        Err(e) => return Err(e),
    };
    Ok(all_priced.then_some(margin))
}

/// The trader's cross equity and margins with cash `cash` and line `line`,
/// the positions and collateral taken from a liquidation event's fresh
/// snapshot: each cross leg's unrealized P&L at its anchor price and its
/// requirements as the snapshot (and the fill deltas since) hold them, and
/// each counted mint's haircut value as part 2 read it (deposits since
/// added). The same sum `cross_initial_margin` makes from the accounts;
/// isolated legs do not count.
#[cfg(feature = "borrow-auction")]
pub(crate) fn snapshot_margin(
    snapshot: &SnapshotData,
    cash: FundingCashState,
    line: &LineMargin,
) -> Result<CrossMargin> {
    let overflow = || error!(VegaError::MathOverflow);
    let values: Vec<CollateralValue> = if snapshot.collateral_counts {
        snapshot
            .mints
            .iter()
            .map(|m| CollateralValue {
                value: m.value,
                share_bps: m.share_bps,
            })
            .collect()
    } else {
        Vec::new()
    };
    let base = crate::instructions::settlement::clearing_funding_isolated::exact(cross_equity(
        cash, &values, line,
    )?)?;
    let equity = snapshot
        .markets
        .iter()
        .filter(|m| m.cross)
        .try_fold(base, |acc, m| acc.checked_add(m.upnl))
        .ok_or_else(overflow)?;
    Ok(CrossMargin {
        equity,
        required: i128::try_from(snapshot.im).map_err(|_| overflow())?,
        maintenance: i128::try_from(snapshot.mm).map_err(|_| overflow())?,
    })
}

/// The line as a health check counts it now: what the record owes to `now`,
/// plus `extra` atoms drawn on top (the reassessment's Δ, at this same
/// moment, so no further interest or fee), its principal plus `extra`, its
/// reservation unchanged.
#[inline(never)]
#[cfg(feature = "borrow-auction")]
pub(crate) fn line_margin(v: &CoverView, line: &LineAccounts, extra: u64, now: i64) -> Result<LineMargin> {
    let recognition = v.config.collateral_recognition;
    let Some(r) = line.record.as_ref() else {
        return Ok(LineMargin::none(recognition));
    };
    let overflow = || error!(VegaError::MathOverflow);
    let owed = debt_margin::current_owed(&line.config, &line.pool, r, now)?
        .checked_add(extra)
        .ok_or_else(overflow)?;
    Ok(LineMargin {
        debt: atoms_to_cash(owed)?,
        principal: r
            .principal_outstanding
            .checked_add(extra)
            .ok_or_else(overflow)?,
        reserved: r.reserved,
        recognition,
    })
}

/// What the cover has moved so far, written to the accounts at the end.
pub(crate) struct Books {
    pub(crate) cash: FundingCashState,
    aggregate: i128,
    /// Vega's USDaf vault balance now (read by the draw; the core build has none).
    #[cfg_attr(not(feature = "borrow-auction"), allow(dead_code))]
    vault: u64,
    drawn: u64,
    reassessed: u64,
    /// Atoms the authorization room cannot cover (the reassessment's
    /// `Room::sale`), else 0 (always 0 in the core build).
    #[cfg_attr(not(feature = "borrow-auction"), allow(dead_code))]
    sale: u64,
    /// vega-liquidity's refusal code behind the limit, else 0.
    pool_error: u32,
    /// Inside a liquidation event the soft pause does not stop the
    /// reassessment: it never stops a liquidation stage. Read only by the
    /// reassessment, which the core build does not have.
    #[cfg_attr(not(feature = "borrow-auction"), allow(dead_code))]
    soft_pause_ignored: bool,
    /// vega-liquidity's reason for every draw: a liquidation event's draws
    /// are `LiquidationLoss`, which its liquidation switch gates. Read only
    /// by the draw, which the core build does not have.
    #[cfg_attr(not(feature = "borrow-auction"), allow(dead_code))]
    reason: DrawReason,
}

impl Books {
    /// The atoms the remaining cross loss needs.
    fn need(&self) -> Result<u64> {
        atoms_needed(exact_debt(self.cash.cash_numerator, self.cash.remainder)?)
    }

    /// The limit a vega-liquidity preflight refusal stands for, its code kept.
    #[cfg(feature = "borrow-auction")]
    fn refused(&mut self, e: Error) -> CoverLimit {
        self.pool_error = refusal_code(&e);
        limit_of_line_refusal(self.pool_error)
    }
}

/// Whether a draw could land: the pool vault initialised (not frozen) and
/// holding at least the pool's tracked cash, and Vega's USDaf vault
/// initialised (not frozen), as vega-liquidity checks before it moves
/// money. `Some(Deferred { LineUnavailable })`, with vega-liquidity's code,
/// when not: the cover then reserves and draws nothing rather than fail.
#[inline(never)]
#[cfg(feature = "borrow-auction")]
fn vaults_closed(
    v: &CoverView,
    vaults: &CoverVaults,
    line: &LineAccounts,
    books: &mut Books,
) -> Result<Option<CoverLimit>> {
    let (program, mint) = (vaults.token_program, v.settlement_mint);
    let read = |ai: &AccountInfo| {
        vega_liquidity::token::read_token_account(ai, &program, &mint)
            .map_err(|_| error!(SettlementError::LiquidityBinding))
    };
    let pool_vault = read(vaults.pool_vault)?;
    let vega_vault = read(vaults.vega_vault)?;
    let closed = if pool_vault.state != ACCOUNT_STATE_INITIALIZED
        || vega_vault.state != ACCOUNT_STATE_INITIALIZED
    {
        Some(u32::from(LiquidityError::InvalidTokenAccount))
    } else {
        line.pool
            .require_vault_covers_cash(pool_vault.amount)
            .err()
            .map(|e| refusal_code(&e))
    };
    Ok(closed.map(|code| {
        books.pool_error = code;
        CoverLimit::Skipped(CoverDeferReason::LineUnavailable)
    }))
}

/// Vega's USDaf vault balance, initialised and frozen alike: the vault of
/// this root's mint owned by the vault authority (as `token_amount`
/// checks), but a frozen vault does not refuse here, so the cover can defer
/// (`vaults_closed`) instead of failing a bundled fill.
fn vega_vault_balance(a: &CoverPendingLoss) -> Result<u64> {
    let ai = &a.vault_token_account;
    spl::require_token_account_owned_by(ai, &spl::SPL_TOKEN_PROGRAM_ID)?;
    let data = ai.try_borrow_data()?;
    require!(
        data.len() == spl::SPL_TOKEN_ACCOUNT_MIN_LEN && (data[108] == 1 || data[108] == 2),
        VegaError::InvalidTokenAccount
    );
    require_keys_eq!(
        spl::token_account_mint(&data)?,
        a.vega_state.settlement_mint,
        VegaError::TokenMintMismatch
    );
    require_keys_eq!(
        spl::token_account_owner(&data)?,
        a.vault_authority.key(),
        VegaError::VaultAuthorityMismatch
    );
    spl::token_account_amount(&data)
}

/// Re-reads the debt pool and the line record after a CPI. Their addresses,
/// owners and the config were checked by `load_line` on these same account
/// infos, so only the data is decoded again (and the record's binding).
#[cfg(feature = "borrow-auction")]
#[inline(never)]
fn reload_line(a: &CoverPendingLoss, line: &mut LineAccounts) -> Result<()> {
    let binding = || error!(SettlementError::LiquidityBinding);
    line.pool = DebtPool::try_deserialize(&mut a.debt_pool.try_borrow_data()?.as_ref())
        .map_err(|_| binding())?;
    let record = BorrowRecord::try_deserialize(&mut a.borrow_record.try_borrow_data()?.as_ref())
        .map_err(|_| binding())?;
    require!(
        record.pool == a.debt_pool.key() && record.trader_account == a.trader_account.key(),
        SettlementError::LiquidityBinding
    );
    line.record = Some(record);
    Ok(())
}

/// `draw_line(atoms, reason, consent_seq)`, Vega's caller PDA
/// signing. vega-liquidity declares its caller as an unchecked account and
/// checks the signature itself, so its generated client would pass the
/// caller unsigned: the caller's meta is marked signer here.
#[cfg(feature = "borrow-auction")]
#[inline(never)]
fn draw_cpi<'info>(
    a: &CoverPendingLoss<'info>,
    caller_bump: u8,
    atoms: u64,
    consent_seq: u64,
    reason: DrawReason,
) -> Result<()> {
    use anchor_lang::{InstructionData, ToAccountInfos, ToAccountMetas};
    let accounts = vega_liquidity::cpi::accounts::DrawLine {
        config: a.liquidity_config.to_account_info(),
        vega_caller: a.liquidity_caller.to_account_info(),
        debt_pool: a.debt_pool.to_account_info(),
        pool_authority: a.pool_authority.to_account_info(),
        pool_vault: a.pool_vault.to_account_info(),
        trader_account: a.trader_account.to_account_info(),
        borrow_record: a.borrow_record.to_account_info(),
        vega_settlement_vault: a.vault_token_account.to_account_info(),
        settlement_mint: a.settlement_mint.to_account_info(),
        token_program: a.token_program.to_account_info(),
    };
    let mut metas = accounts.to_account_metas(None);
    let caller = a.liquidity_caller.key();
    for m in metas.iter_mut().filter(|m| m.pubkey == caller) {
        m.is_signer = true;
    }
    let ix = anchor_lang::solana_program::instruction::Instruction {
        program_id: vega_liquidity::ID,
        accounts: metas,
        data: vega_liquidity::instruction::DrawLine {
            args: DrawLineArgs {
                interface_version: INTERFACE_VERSION,
                amount: atoms,
                reason,
                consent_seq,
            },
        }
        .data(),
    };
    let mut infos = accounts.to_account_infos();
    infos.push(a.liquidity_program.to_account_info());
    let seeds: &[&[u8]] = &[VEGA_LIQUIDITY_CALLER_SEED, &[caller_bump]];
    anchor_lang::solana_program::program::invoke_signed(&ix, &infos, &[seeds]).map_err(Into::into)
}

/// Draws `atoms` the preflight accepted, then checks what the CPI did:
/// Vega's vault rose by exactly `atoms` (`CustodyMismatch`) and the record's
/// principal rose and its reservation fell by exactly `atoms`
/// (`CreditLineMismatch`). Credits the trader's cross cash, the pool
/// aggregate and the custody mirror, sets the debt marker, and reloads the
/// line.
#[cfg(feature = "borrow-auction")]
#[inline(never)]
fn draw<'info>(
    a: &mut CoverPendingLoss<'info>,
    caller_bump: u8,
    line: &mut Box<LineAccounts>,
    books: &mut Books,
    atoms: u64,
    consent_seq: u64,
) -> Result<()> {
    let overflow = || error!(VegaError::MathOverflow);
    let (p0, r0) = line
        .record
        .as_ref()
        .map(|r| (r.principal_outstanding, r.reserved))
        .ok_or_else(|| error!(CreditLineError::CreditLineMismatch))?;
    draw_cpi(a, caller_bump, atoms, consent_seq, books.reason)?;
    let vault = token_amount(
        &a.vault_token_account,
        &spl::SPL_TOKEN_PROGRAM_ID,
        a.vega_state.settlement_mint,
        a.vault_authority.key(),
    )?;
    require!(
        vault == books.vault.checked_add(atoms).ok_or_else(overflow)?,
        SettlementError::CustodyMismatch
    );
    books.vault = vault;
    reload_line(a, line)?;
    let drawn_ok = line.record.as_ref().is_some_and(|r| {
        p0.checked_add(atoms) == Some(r.principal_outstanding)
            && r0.checked_sub(atoms) == Some(r.reserved)
    });
    require!(drawn_ok, CreditLineError::CreditLineMismatch);
    crate::instructions::debt::deposit_repay::book_cash_credit_to(
        &mut books.cash.cash_numerator,
        &mut books.aggregate,
        &mut a.vault_ledger,
        atoms,
    )?;
    a.funding_collateral.has_debt = true;
    Ok(())
}

/// The reassessment's gates beyond the draw path: vega-liquidity's
/// settlement reassessment on, Vega's soft pause off (a reassessment backs
/// more debt), and vega-liquidity's reservations open. `Some` names the first
/// closed one. Kept out of line: it runs twice and its refusal mapping
/// should not grow the caller's frame.
#[inline(never)]
#[cfg(feature = "borrow-auction")]
fn reassessment_closed(
    v: &CoverView,
    line: &LineAccounts,
    books: &mut Books,
) -> Option<CoverLimit> {
    if !line.config.settle_reassess_enabled {
        return Some(CoverLimit::Skipped(CoverDeferReason::ReassessDisabled));
    }
    if v.soft_paused && !books.soft_pause_ignored {
        return Some(CoverLimit::Skipped(CoverDeferReason::SoftPause));
    }
    line.config
        .require_reserve_open()
        .err()
        .map(|e| books.refused(e))
}

/// How far the line may grow now for a remaining need of `need` atoms.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg(feature = "borrow-auction")]
pub(crate) struct Room {
    /// Δ: bounded by the authorization room (A − C − R, less Q while
    /// re-reservation is off), the per-record cap's room when set, and the
    /// pool's unreserved cash.
    pub(crate) delta: u64,
    /// What the line itself cannot cover, `need − authorization room` (0
    /// when the room is enough): the only part a sale may be asked for.
    pub(crate) sale: u64,
    /// Why the rest of `need − Δ − sale` would be left: the per-record cap
    /// (`Deferred { LineCap }`, a protocol limit) or the pool's cash
    /// (`PoolShort`), whichever binds first; `None` when nothing else is
    /// left.
    pub(crate) rest: Option<CoverLimit>,
}

#[cfg(feature = "borrow-auction")]
pub(crate) fn reassessment_room(
    need: u64,
    authorized_limit: u64,
    used: u64,
    consumed_and_reserved: u64,
    max_line_per_record: u64,
    free_cash: u64,
) -> Room {
    let authorization = authorized_limit.saturating_sub(used);
    let cap = if max_line_per_record > 0 {
        max_line_per_record.saturating_sub(consumed_and_reserved)
    } else {
        u64::MAX
    };
    let delta = need.min(authorization).min(cap).min(free_cash);
    let sale = need.saturating_sub(authorization);
    let rest = if need - delta > sale {
        Some(if cap < free_cash {
            CoverLimit::Skipped(CoverDeferReason::LineCap)
        } else {
            CoverLimit::PoolShort
        })
    } else {
        None
    };
    Room { delta, sale, rest }
}

/// Why the loss is left when Δ is not reserved (0 or below `min_borrow`):
/// the limit that bound Δ (`PoolShort`, `Deferred { LineCap }`) when the
/// authorization covers the need; with a sale part, what Δ could have drawn
/// waits below the minimum draw beside the sale; otherwise (Δ is the whole
/// rest, below the minimum) `BelowMinimumDraw`.
#[cfg(feature = "borrow-auction")]
pub(crate) fn unreserved_limit(room: &Room) -> Option<CoverLimit> {
    match room.rest {
        Some(rest) if room.sale == 0 => Some(rest),
        _ if room.delta > 0 => Some(CoverLimit::Skipped(CoverDeferReason::BelowMinimumDraw)),
        rest => rest,
    }
}

/// One step of the cover's line, as `plan_line` decides it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg(feature = "borrow-auction")]
pub(crate) enum LineStep {
    Stop(Option<CoverLimit>),
    Draw {
        atoms: u64,
        seq: u64,
    },
    Reassess {
        delta: u64,
        seq: u64,
        left: Option<CoverLimit>,
    },
}

/// The cover's next line step for the loss left in `books`, decided from
/// the accounts alone (only vega-liquidity's pure preflights run): stop, with
/// why the loss is left (`None`: nothing left); draw `atoms` from the
/// reservation; or reserve and draw Δ by the settlement reassessment, `left`
/// being why loss would still be left after it. Every business stop is a
/// limit, not an error; an error is a malformed account or a broken
/// invariant.
///
/// With `v.vaults` absent (a caller that moves nothing) a draw from the
/// reservation is reported without reading the vaults or the preflight, and
/// the reassessment without the vault check: none of those can turn a step
/// that draws into a sale.
#[inline(never)]
#[allow(clippy::too_many_arguments)]
#[cfg(feature = "borrow-auction")]
pub(crate) fn plan_line(
    v: &CoverView,
    remaining: &[AccountInfo],
    carry: Option<&FundingCompartmentCarry>,
    line: &LineAccounts,
    consent: Option<&BorrowConsent>,
    books: &mut Books,
    now: i64,
) -> Result<LineStep> {
    use CoverDeferReason as D;
    let stop = |l: CoverLimit| Ok(LineStep::Stop(Some(l)));
    if books.need()? == 0 {
        return Ok(LineStep::Stop(None));
    }
    // A paused or disabled draw path stops the line whatever the consent
    // says, so it defers rather than asks for a sale.
    if let Err(e) = line.config.require_borrow_open() {
        return stop(books.refused(e));
    }
    // A liquidation draw needs vega-liquidity's liquidation switch: off, the
    // loss is deferred (never a sale), and nothing is reserved that could
    // not then be drawn.
    if books.reason == DrawReason::LiquidationLoss {
        if let Err(e) = line.config.require_liquidation_use() {
            return stop(books.refused(e));
        }
    }
    let Some(consent) = consent.filter(|c| !c.expired(now)) else {
        // No usable consent: the line cannot grow, unless a reassessment
        // could not have run anyway.
        return stop(reassessment_closed(v, line, books).unwrap_or(CoverLimit::LineCannotGrow));
    };
    let seq = consent.seq;
    // A consent always writes its record; a missing record or another
    // version means the two disagree, which defers.
    let Some(record) = line.record.as_ref().filter(|r| r.consent_seq == seq) else {
        return stop(CoverLimit::Skipped(D::LineUnavailable));
    };

    // Step 4: draw from the reservation.
    let d1 = books.need()?.min(record.reserved);
    if d1 > 0 {
        if let Some(vaults) = v.vaults.as_ref() {
            if let Some(closed) = vaults_closed(v, vaults, line, books)? {
                return stop(closed);
            }
            let pool_vault = vega_liquidity::token::read_token_account(
                vaults.pool_vault,
                &vaults.token_program,
                &v.settlement_mint,
            )
            .map_err(|_| error!(SettlementError::LiquidityBinding))?;
            if let Err(e) = draw_quote(
                &line.config,
                &v.debt_pool,
                &line.pool,
                &v.trader,
                record,
                INTERFACE_VERSION,
                d1,
                seq,
                books.reason,
                &pool_vault,
                now,
            ) {
                return stop(books.refused(e));
            }
        }
        return Ok(LineStep::Draw { atoms: d1, seq });
    }

    // Step 5: reassess the line.
    if let Some(closed) = reassessment_closed(v, line, books) {
        return stop(closed);
    }
    let need = books.need()?;
    let params = line.config.line_params;
    let room = reassessment_room(
        need,
        record.authorized_limit,
        record.used(params.re_reserve_released)?,
        record
            .consumed
            .checked_add(record.reserved)
            .ok_or_else(|| error!(VegaError::MathOverflow))?,
        params.max_line_per_record,
        line.pool.free_cash()?,
    );
    let delta = room.delta;
    books.sale = room.sale;
    if delta == 0 || delta < line.config.debt_params.min_borrow {
        return Ok(LineStep::Stop(unreserved_limit(&room)));
    }
    let cash_after = FundingCashState {
        cash_numerator: books
            .cash
            .cash_numerator
            .checked_add(
                i128::try_from(atoms_to_cash(delta)?)
                    .map_err(|_| error!(VegaError::MathOverflow))?,
            )
            .ok_or_else(|| error!(VegaError::MathOverflow))?,
        remainder: books.cash.remainder,
    };
    let line_after = line_margin(v, line, delta, now)?;
    let Some(m) = cover_margin(
        v,
        remaining,
        carry,
        reassess_test_cash(cash_after)?,
        &line_after,
        now,
    )?
    else {
        return stop(CoverLimit::PriceUnavailable);
    };
    let threshold = reassess_threshold(m.maintenance, m.required, v.config.reassess_health_bps)?;
    if m.equity < threshold {
        return stop(CoverLimit::LineCannotGrow);
    }
    // Nothing is reserved that could not then be drawn: the pool vault and
    // Vega's vault must accept the transfer.
    if let Some(vaults) = v.vaults.as_ref() {
        if let Some(closed) = vaults_closed(v, vaults, line, books)? {
            return stop(closed);
        }
    }
    if let Err(e) = reserve_quote(
        &line.config,
        &v.debt_pool,
        &line.pool,
        &v.trader,
        record,
        INTERFACE_VERSION,
        delta,
        seq,
        now,
    ) {
        return stop(books.refused(e));
    }
    Ok(LineStep::Reassess {
        delta,
        seq,
        left: room.rest,
    })
}

/// Steps 4 and 5 of the cover for a remaining loss: the draw from R, then
/// the reassessment, each as `plan_line` decides. Returns why loss is left
/// (ignored when none is).
#[cfg(feature = "borrow-auction")]
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn draw_and_reassess<'info>(
    a: &mut CoverPendingLoss<'info>,
    snapshot: Option<&SnapshotData>,
    remaining: &[AccountInfo<'info>],
    carry: Option<&FundingCompartmentCarry>,
    line: &mut Box<LineAccounts>,
    consent: Option<&BorrowConsent>,
    caller_bump: u8,
    books: &mut Books,
    now: i64,
) -> Result<Option<CoverLimit>> {
    let mut drew = false;
    loop {
        let step = plan_line(
            &cover_view(a, snapshot),
            remaining,
            carry,
            line,
            consent,
            books,
            now,
        )?;
        match step {
            LineStep::Stop(left) => return Ok(left),
            LineStep::Draw { atoms, seq } => {
                // A draw from R takes all of R or covers the loss, so a
                // second one means the record did not move as drawn.
                require!(!drew, CreditLineError::CreditLineMismatch);
                draw(a, caller_bump, line, books, atoms, seq)?;
                books.drawn = atoms;
                drew = true;
            }
            LineStep::Reassess { delta, seq, left } => {
                reassess(a, caller_bump, line, books, delta, seq, now)?;
                return Ok(left);
            }
        }
    }
}

/// Reserves Δ the plan accepted (`reserve_line`, reason
/// `SettlementReassessment`) and draws it whole in the same instruction.
#[cfg(feature = "borrow-auction")]
#[inline(never)]
fn reassess<'info>(
    a: &mut CoverPendingLoss<'info>,
    caller_bump: u8,
    line: &mut Box<LineAccounts>,
    books: &mut Books,
    delta: u64,
    seq: u64,
    now: i64,
) -> Result<()> {
    let mint = a.vega_state.settlement_mint;
    let pool_key = a.debt_pool.key();
    let trader = a.trader_account.key();
    let target = line
        .record
        .as_ref()
        .ok_or_else(|| error!(CreditLineError::CreditLineMismatch))?
        .reserved
        .checked_add(delta)
        .ok_or_else(|| error!(VegaError::MathOverflow))?;
    let cpi = LineCpi {
        program: &a.liquidity_program,
        config: &a.liquidity_config,
        caller: &a.liquidity_caller,
        caller_bump,
        debt_pool: &a.debt_pool,
        trader_account: AsRef::<AccountInfo>::as_ref(&*a.trader_account),
        borrow_record: &a.borrow_record,
    };
    cpi.reserve(delta, seq, ReserveReason::SettlementReassessment)?;
    cpi.require_reserved(target)?;
    reload_line(a, line)?;
    // The reservation just made is drawn whole, so vega-liquidity's
    // checks pass as they did for the reservation; a refusal here is a
    // broken invariant and reverts the reservation with it.
    let pool_vault =
        vega_liquidity::token::read_token_account(&a.pool_vault, &a.token_program.key(), &mint)
            .map_err(|_| error!(SettlementError::LiquidityBinding))?;
    draw_quote(
        &line.config,
        &pool_key,
        &line.pool,
        &trader,
        line.record
            .as_ref()
            .ok_or_else(|| error!(CreditLineError::CreditLineMismatch))?,
        INTERFACE_VERSION,
        delta,
        seq,
        books.reason,
        &pool_vault,
        now,
    )?;
    draw(a, caller_bump, line, books, delta, seq)?;
    books.reassessed = delta;
    Ok(())
}

/// Whether the line is bound to another cash pool and still owes or
/// holds something there: then the cover skips every line step
/// (`Deferred { LineOtherPool }`). An empty one moves here with its next
/// draw.
#[cfg(feature = "borrow-auction")]
pub(crate) fn line_elsewhere(
    consent: Option<&BorrowConsent>,
    pool: &Pubkey,
    line: &LineAccounts,
    now: i64,
) -> Result<bool> {
    Ok(match consent {
        Some(c) if !c.allows_pool(pool) => !debt_margin::line_empty(line, now)?,
        _ => false,
    })
}

/// The facts of what the cover left in `books` and their outcome, with the
/// maintenance read when the classifier needs it.
#[inline(never)]
#[allow(clippy::too_many_arguments)]
#[cfg(feature = "borrow-auction")]
pub(crate) fn classify_books(
    v: &CoverView,
    remaining: &[AccountInfo],
    carry: Option<&FundingCompartmentCarry>,
    line: &LineAccounts,
    books: &Books,
    limit: Option<CoverLimit>,
    now: i64,
) -> Result<(CoverFacts, CoverOutcome)> {
    let mut facts = cover_facts_for(
        books.need()?,
        (books.drawn, books.reassessed),
        limit,
        books.sale,
        line.config.debt_params.min_borrow,
        v.config.sale_for_uncovered_loss,
    );
    if needs_maintenance(&facts) {
        let current = line_margin(v, line, 0, now)?;
        facts.at_or_above_maintenance =
            cover_margin(v, remaining, carry, books.cash, &current, now)?
                .map(|m| m.equity >= m.maintenance);
    }
    Ok((facts, classify_cover(&facts)))
}

/// How the cover would classify the trader's loss now, judged without
/// moving anything: `None` when the cover would still move value first
/// (net the trader's own queued gain, draw from the reservation, or grow
/// the line), since only what is left after those steps can need a sale.
/// `own_gain` is the trader's queued pending gain (`pending_gain`).
#[allow(clippy::too_many_arguments)]
#[cfg(feature = "borrow-auction")]
pub(crate) fn judge_cover(
    v: &CoverView,
    remaining: &[AccountInfo],
    carry: Option<&FundingCompartmentCarry>,
    line: &LineAccounts,
    consent: Option<&BorrowConsent>,
    cash: FundingCashState,
    own_gain: u128,
    now: i64,
) -> Result<Option<CoverOutcome>> {
    let mut books = Books {
        cash,
        aggregate: 0,
        vault: 0,
        drawn: 0,
        reassessed: 0,
        sale: 0,
        pool_error: 0,
        soft_pause_ignored: false,
        reason: DrawReason::SettlementLoss,
    };
    let owed = exact_debt(cash.cash_numerator, cash.remainder)?;
    if NET_LOSS_AGAINST_OWN_GAIN && owed > 0 && own_gain > 0 {
        return Ok(None);
    }
    let limit = if books.need()? == 0 {
        None
    } else if line_elsewhere(consent, &v.pool, line, now)? {
        Some(CoverLimit::Skipped(CoverDeferReason::LineOtherPool))
    } else {
        match plan_line(
            v,
            remaining,
            carry,
            line,
            consent,
            &mut books,
            now,
        )? {
            LineStep::Stop(limit) => limit,
            LineStep::Draw { .. } | LineStep::Reassess { .. } => return Ok(None),
        }
    };
    Ok(Some(
        classify_books(v, remaining, carry, line, &books, limit, now)?.1,
    ))
}

/// What the trader's line owes now (0 without a line record).
#[cfg(feature = "borrow-auction")]
fn line_debt_after(line: &LineAccounts, now: i64) -> Result<u64> {
    match line.record.as_ref() {
        None => Ok(0),
        Some(r) => debt_margin::current_owed(&line.config, &line.pool, r, now),
    }
}

/// The core build has no credit line: a loss the trader's own gain did not
/// clear waits (`Deferred { BorrowDisabled }`) and is never handed to a sale.
#[cfg(not(feature = "borrow-auction"))]
pub(crate) fn no_line_outcome(need: u64) -> (u64, CoverOutcome) {
    if need == 0 {
        (0, CoverOutcome::Covered)
    } else {
        (
            need,
            CoverOutcome::Deferred {
                remaining: need,
                reason: CoverDeferReason::BorrowDisabled,
            },
        )
    }
}

/// Who runs a cover: the settler after an ordinary fill, or the liquidation
/// key inside the trader's liquidation event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CoverMode {
    // The settler's cover (`cover_pending_loss`) is left out of the core build.
    #[cfg_attr(not(feature = "borrow-auction"), allow(dead_code))]
    Settlement,
    Liquidation,
}

/// What one cover did, for its caller to record.
#[derive(Clone, Copy, Debug)]
pub(crate) struct CoverRun {
    /// The trader's own queued gain applied, exact cash units.
    pub(crate) netted: u128,
    /// Atoms drawn from the reservation and by the reassessment.
    pub(crate) drawn: u64,
    pub(crate) reassessed: u64,
    pub(crate) outcome: CoverOutcome,
    /// The cross cash change, exact units.
    pub(crate) cash_delta: i128,
}

/// Settler only; refused under the global pause (the soft pause stops only
/// the reassessment: covering a loss from an existing reservation adds no
/// risk). See the module docs for the steps and outcomes.
#[cfg(feature = "borrow-auction")]
pub fn cover_pending_loss<'info>(
    ctx: Context<'_, '_, '_, 'info, CoverPendingLoss<'info>>,
    epoch: u64,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    // The settler first, as when it was an account constraint: a stranger
    // learns nothing about the account's hold or lock.
    let config = &ctx.accounts.config;
    require!(
        config.settler != Pubkey::default() && ctx.accounts.settler.key() == config.settler,
        SettlementError::UnauthorizedSubmitter
    );
    // Refused while the account is held for liquidation or locked in an
    // event: the action would bump `health_seq` (or add risk).
    ctx.accounts.cash.require_not_held(Clock::get()?.unix_timestamp)?;
    let run = run_cover(
        ctx.accounts,
        ctx.remaining_accounts,
        ctx.bumps.liquidity_caller,
        epoch,
        CoverMode::Settlement,
        None,
    )?;
    // A cover that moved cash (a draw, which also changes the line) can
    // worsen health: any health snapshot taken before it is void. A cover
    // that lent nothing changes nothing a snapshot read.
    if run.cash_delta != 0 {
        ctx.accounts.cash.bump_health_seq()?;
    }
    Ok(())
}

/// The cover itself, shared by the settler's cover and the liquidation
/// event's: the trader's own queued gain (always inside an event; outside
/// one only under the netting policy), the draw from the reservation, the
/// reassessment and the classification. The caller checked the signer and
/// handles `health_seq`.
#[inline(never)]
pub(crate) fn run_cover<'info>(
    a: &mut CoverPendingLoss<'info>,
    remaining: &[AccountInfo<'info>],
    // Signs the line CPIs; the core build has none.
    #[cfg_attr(not(feature = "borrow-auction"), allow(unused_variables))] caller_bump: u8,
    epoch: u64,
    mode: CoverMode,
    snapshot: Option<&SnapshotData>,
) -> Result<CoverRun> {
    require!(!a.vega_state.global_pause, VegaError::Paused);
    // Inside an event the health reads come from the event's snapshot,
    // never from the position and collateral accounts (none are passed).
    require!(
        (mode == CoverMode::Liquidation) == snapshot.is_some(),
        ClearingError::Dependencies
    );
    require!(a.pool.epoch == epoch, ClearingError::Binding);
    bind(a, remaining)?;
    let pool = a.pool.key();
    let trader = a.trader_account.key();
    let companion = bind_trader_state(pool, epoch, trader, &a.cash, &a.portfolio, &a.compartment)?;
    let carry = companion.as_deref();
    #[cfg(feature = "borrow-auction")]
    let mut line = load_line(a)?;
    #[cfg(feature = "borrow-auction")]
    let consent = load_consent(a)?;
    #[cfg(feature = "borrow-auction")]
    let now = Clock::get()?.unix_timestamp;
    // A line bound to another cash pool that still owes or holds
    // something there is not this pool's to draw: the line steps are
    // skipped (`Deferred { LineOtherPool }`). An empty one moves here with
    // its next draw.
    #[cfg(feature = "borrow-auction")]
    let elsewhere = line_elsewhere(consent.as_ref(), &pool, &line, now)?;
    let vault = vega_vault_balance(a)?;
    // The mirror never exceeds the tokens actually held.
    require!(
        vault >= a.vault_ledger.total_deposited,
        SettlementError::CustodyMismatch
    );
    // Shares beside a USD loss (a deposit while the rate was Broken) are
    // never netted at par here: below par they are worth less than the loss
    // they would clear, and the par write-back would free them for claims.
    // The cover takes no rate, so it leaves the shares as they are.
    let bucket = a.cash.bucket().check()?;
    if bucket.shares > 0 && bucket.usd < 0 {
        #[cfg(feature = "borrow-auction")]
        let debt_after = line_debt_after(&line, now)?;
        #[cfg(not(feature = "borrow-auction"))]
        let debt_after = 0;
        return cover_split_bucket(a, carry, debt_after, pool, trader, mode);
    }

    let mut settlement = (**a.settlement).clone();
    let mut ledger = (**a.settlement_ledger).clone();
    let mut books = Books {
        cash: FundingCashState {
            cash_numerator: a.cash.par_balance()?,
            remainder: a.cash.carry,
        },
        aggregate: a.pool.par_aggregate()?,
        vault,
        drawn: 0,
        reassessed: 0,
        sale: 0,
        pool_error: 0,
        soft_pause_ignored: mode == CoverMode::Liquidation,
        reason: match mode {
            CoverMode::Settlement => DrawReason::SettlementLoss,
            CoverMode::Liquidation => DrawReason::LiquidationLoss,
        },
    };
    let cash_before = crate::instructions::settlement::clearing_funding_isolated::exact(books.cash)?;

    // Phase 2, after USDaf: the trader's own queued gain. Liquidation
    // always applies it first (it cancels the trader's claim against its own
    // debt and moves no pool cash); an ordinary cover only under the netting
    // policy, otherwise it stays queued for FIFO payment.
    let owed = exact_debt(books.cash.cash_numerator, books.cash.remainder)?;
    // Only the whole cash units owed are netted, as insurance and loss ADL
    // net them: netting the sub-unit carry as one more unit would leave a
    // positive unit beside the negative carry, which the par write-back
    // turns into a share unit (an over-credit above par, a unit left pending
    // below it). The carry left beside a cleared balance is dust, cleared
    // below.
    let whole_units_owed = books.cash.cash_numerator.min(0).unsigned_abs();
    let netted = net_own_gain(
        NET_LOSS_AGAINST_OWN_GAIN || mode == CoverMode::Liquidation,
        &mut settlement,
        &mut ledger,
        &mut books.cash,
        &mut books.aggregate,
        whole_units_owed,
    )?;
    // A loss of only a sub-unit carry (no whole unit owed) is dust. It is
    // cleared after a netting, and inside a liquidation event always, as
    // insurance clears it: otherwise its one-atom need would reach the line
    // draw and the classifier (a sale for dust in the full build). Cleared
    // here, before any draw or classification.
    let dust_only = books.cash.cash_numerator == 0
        && books.cash.remainder < 0
        && books.cash.remainder > -BASE_SCALE;
    let dust = if dust_only && (netted > 0 || mode == CoverMode::Liquidation) {
        core::mem::take(&mut books.cash.remainder)
    } else {
        0
    };

    #[cfg(feature = "borrow-auction")]
    let (remaining_atoms, outcome) = {
        let limit = if books.need()? == 0 {
            None
        } else if elsewhere {
            Some(CoverLimit::Skipped(CoverDeferReason::LineOtherPool))
        } else {
            draw_and_reassess(
                a,
                snapshot,
                remaining,
                carry,
                &mut line,
                consent.as_ref(),
                caller_bump,
                &mut books,
                now,
            )?
        };
        let (facts, outcome) =
            classify_books(&cover_view(a, snapshot), remaining, carry, &line, &books, limit, now)?;
        debug_assert_eq!(facts.remaining, books.need()?);
        (facts.remaining, outcome)
    };
    #[cfg(not(feature = "borrow-auction"))]
    let (remaining_atoms, outcome) = no_line_outcome(books.need()?);

    settlement.reconcile_loss(
        &mut ledger,
        trader_loss(
            books.cash.cash_numerator,
            books.cash.remainder,
            &a.portfolio,
            carry.map(|c| &c.isolated_carry),
            None,
        )?,
    )?;
    let borrowed = books
        .drawn
        .checked_add(books.reassessed)
        .ok_or_else(|| error!(VegaError::MathOverflow))?;
    #[cfg(feature = "borrow-auction")]
    if borrowed > 0 {
        // A draw needs a live consent; without one nothing may have drawn.
        let c = consent
            .as_ref()
            .ok_or_else(|| error!(CreditLineError::CreditLineMismatch))?;
        debt_margin::bind_line_pool(&a.borrow_consent, c, &pool)?;
    }
    #[cfg(feature = "borrow-auction")]
    let debt_after = line_debt_after(&line, now)?;
    #[cfg(not(feature = "borrow-auction"))]
    let debt_after = 0;
    emit!(PendingLossCover {
        pool,
        trader_account: trader,
        outcome: outcome.event(),
        owed,
        netted,
        borrowed,
        debt_after,
        remaining: exact_debt(books.cash.cash_numerator, books.cash.remainder)?,
        pool_error: books.pool_error,
        reassessed: books.reassessed,
        remaining_atoms,
        sale: outcome.sale(),
    });
    let cash_after = crate::instructions::settlement::clearing_funding_isolated::exact(books.cash)?;
    a.cash
        .set_par_balance(&mut a.pool, books.cash.cash_numerator)?;
    a.cash.carry = books.cash.remainder;
    a.pool.set_par_aggregate(books.aggregate)?;
    // The pool's carry total follows the cleared dust (`clear_settled_carry`).
    a.pool.aggregate_carry = a
        .pool
        .aggregate_carry
        .checked_sub(dust)
        .ok_or_else(|| error!(VegaError::MathOverflow))?;
    a.settlement.set_inner(settlement);
    a.settlement_ledger.set_inner(ledger);
    Ok(CoverRun {
        netted,
        drawn: books.drawn,
        reassessed: books.reassessed,
        outcome,
        cash_delta: cash_after
            .checked_sub(cash_before)
            .ok_or_else(|| error!(VegaError::MathOverflow))?,
    })
}

/// The cover of a bucket holding shares beside a USD loss. Nothing is
/// drawn or sold and the shares are not touched: valuing them needs the
/// rate, which the cover does not take. The trader's own queued gain is
/// applied first when the ordinary cover would apply it (always inside a
/// liquidation event), against the USD part only: gain and loss are both
/// USD, so no rate is needed. It is capped at the USD part, so the bucket
/// keeps a stored shape (no positive USD beside shares), and it moves into
/// the pool's USD aggregate exactly as `net_own_gain` moves it into the par
/// aggregate. The USD loss left is recorded as the deposit reads it
/// without a rate, and the outcome is `Deferred { UnconvertedShares }`
/// (never a sale); a gain that clears the whole USD part leaves a normalised
/// bucket and the outcome `Covered`. The shares stay claimed until the
/// bucket is converted: `reconcile_funding_settlement` at a Valid reading
/// (outside a pause, hold or event), or the trader's next converting
/// instruction.
#[inline(never)]
fn cover_split_bucket<'info>(
    a: &mut CoverPendingLoss<'info>,
    carry: Option<&FundingCompartmentCarry>,
    debt_after: u64,
    pool: Pubkey,
    trader: Pubkey,
    mode: CoverMode,
) -> Result<CoverRun> {
    use crate::math::share_ledger::{loss_view, Bucket};
    let overflow = || error!(VegaError::MathOverflow);
    let bucket = a.cash.bucket().check()?;
    let mut settlement = (**a.settlement).clone();
    let mut ledger = (**a.settlement_ledger).clone();
    let before = FundingCashState {
        cash_numerator: bucket.usd,
        remainder: a.cash.carry,
    };
    let owed = exact_debt(before.cash_numerator, before.remainder)?;
    let mut usd = before;
    // `net_own_gain` writes the netted amount into the aggregate it is
    // given; the pool's USD aggregate is written by `set_bucket` below, so
    // this copy only checks that both moved the same amount.
    let mut aggregate_cash = a.pool.aggregate_cash;
    let netted = net_own_gain(
        NET_LOSS_AGAINST_OWN_GAIN || mode == CoverMode::Liquidation,
        &mut settlement,
        &mut ledger,
        &mut usd,
        &mut aggregate_cash,
        bucket.usd.unsigned_abs(),
    )?;
    let next = Bucket {
        shares: bucket.shares,
        usd: usd.cash_numerator,
    }
    .check()?;
    let loss = loss_view(&next, None)?;
    settlement.reconcile_loss(
        &mut ledger,
        trader_loss(
            loss,
            a.cash.carry,
            &a.portfolio,
            carry.map(|c| &c.isolated_carry),
            None,
        )?,
    )?;
    let left = exact_debt(loss, a.cash.carry)?;
    let remaining_atoms = atoms_needed(left)?;
    let outcome = if left == 0 {
        CoverOutcome::Covered
    } else {
        CoverOutcome::Deferred {
            remaining: remaining_atoms,
            reason: CoverDeferReason::UnconvertedShares,
        }
    };
    emit!(PendingLossCover {
        pool,
        trader_account: trader,
        outcome: outcome.event(),
        owed,
        netted,
        borrowed: 0,
        debt_after,
        remaining: left,
        pool_error: 0,
        reassessed: 0,
        remaining_atoms,
        sale: 0,
    });
    let cash_delta = crate::instructions::settlement::clearing_funding_isolated::exact(usd)?
        .checked_sub(crate::instructions::settlement::clearing_funding_isolated::exact(before)?)
        .ok_or_else(overflow)?;
    a.cash.set_bucket(&mut a.pool, next)?;
    debug_assert_eq!(a.pool.aggregate_cash, aggregate_cash);
    a.settlement.set_inner(settlement);
    a.settlement_ledger.set_inner(ledger);
    Ok(CoverRun {
        netted,
        drawn: 0,
        reassessed: 0,
        outcome,
        cash_delta,
    })
}

#[cfg(test)]
mod tests;
