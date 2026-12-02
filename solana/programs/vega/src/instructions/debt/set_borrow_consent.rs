//! `set_borrow_consent`: the trader account's owner, and only the owner,
//! creates or replaces the standing consent to the trader's credit line, so
//! settlement can draw on it without a signature. It moves no money, so it is
//! not paused. The owner may give it an expiry (0: none).
//!
//! The consent cannot be revoked: the owner can only replace it with another
//! `authorized_limit` above zero and an expiry still in the future, so a
//! consent that has already ended cannot be written. Every write raises
//! `seq` and, in the same instruction, mirrors the limit and `seq` into the
//! trader's vega-liquidity line record (`set_line_authorization`, created on
//! the first write with the owner paying its rent). vega-liquidity refuses a
//! limit below what the line has consumed and holds reserved; that refusal
//! fails this instruction, so the consent never differs from the record and a
//! lower limit can never strand a reservation backing open positions.
use crate::constants::{TRADER_SEED, VEGA_STATE_SEED};
use crate::{
    clearing_core::ClearingError,
    errors::{CreditLineError, SettlementError, VegaError},
    events::BorrowConsentSet,
    instructions::debt::debt_margin,
    state::{BorrowConsent, TraderAccount, VegaState, BORROW_CONSENT_SEED, BORROW_CONSENT_VERSION},
};
use anchor_lang::prelude::*;
use vega_liquidity::constants::{INTERFACE_VERSION, VEGA_LIQUIDITY_CALLER_SEED};
use vega_liquidity::instructions::SetLineAuthorizationArgs;

#[derive(Accounts)]
pub struct SetBorrowConsent<'info> {
    /// The protocol root the consent belongs to.
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump = vega_state.bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    /// The trader the consent is for; its seeds use the signer, so only the
    /// owner's own trader account fits.
    #[account(
        seeds = [TRADER_SEED, owner.key().as_ref(), &trader_account.account_index.to_le_bytes()],
        bump = trader_account.bump,
        constraint = trader_account.owner == owner.key() @ ClearingError::Binding,
        constraint = trader_account.vega_state == vega_state.key() @ ClearingError::Binding,
    )]
    pub trader_account: Box<Account<'info, TraderAccount>>,
    /// The consent at `["borrow_consent", vega_state, trader_account]`,
    /// created on first use.
    #[account(
        init_if_needed,
        payer = owner,
        space = BorrowConsent::LEN,
        seeds = [BORROW_CONSENT_SEED, vega_state.key().as_ref(), trader_account.key().as_ref()],
        bump,
    )]
    pub borrow_consent: Box<Account<'info, BorrowConsent>>,
    /// The trader account's owner; signs and pays the rent of a new consent
    /// and of a new line record.
    #[account(mut)]
    pub owner: Signer<'info>,
    /// CHECK: Vega's data-less PDA that signs the CPI; vega-liquidity accepts
    /// only the caller its config names (checked here before the CPI too).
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
    /// CHECK: vega-liquidity's config; owner, address and mint checked by
    /// `debt_margin::load_config`.
    pub liquidity_config: UncheckedAccount<'info>,
    /// CHECK: the debt pool of the root's USDaf mint; checked by
    /// `debt_margin::load_pool`.
    pub debt_pool: UncheckedAccount<'info>,
    /// CHECK: the trader's line record at its canonical address (an empty
    /// system account before the first consent); checked by
    /// `debt_margin::load_record`.
    #[account(mut)]
    pub borrow_record: UncheckedAccount<'info>,
    /// Creates the consent and the line record.
    pub system_program: Program<'info, System>,
    /// The trader's cross cash: its hold refuses a consent change (the
    /// consent sets the room a liquidation's restoring draw uses), and a
    /// change advances its `health_seq`. Bound to the trader by its seeds and
    /// to the consent's cash pool in the handler.
    #[account(
        mut,
        seeds = [crate::constants::FUNDING_CASH_SEED, cash.pool.as_ref(), trader_account.key().as_ref()],
        bump = cash.bump,
    )]
    pub cash: Box<Account<'info, crate::state::funding::FundingCash>>,
    /// CHECK: the owner wallet's Vega compliance record address,
    /// derived and read by `require_unrestricted`.
    pub restriction: UncheckedAccount<'info>,
}

/// Every vega-liquidity account is the canonical one for this root's USDaf
/// mint and this trader, and the config names this program's caller PDA, so
/// the CPI can only write this trader's line.
#[inline(never)]
fn require_liquidity_accounts(a: &SetBorrowConsent) -> Result<()> {
    debt_margin::load_line_accounts(
        &a.vega_state.settlement_mint,
        &a.trader_account.key(),
        &a.liquidity_caller.key(),
        &a.liquidity_config,
        &a.debt_pool,
        &a.borrow_record,
    )
    .map(|_| ())
}

/// The authorization: Vega's caller PDA signs; the owner pays a new record's
/// rent. vega-liquidity declares its caller as an unchecked account and
/// checks the signature itself, so its generated client would pass the
/// caller unsigned: the caller's meta is marked signer here.
#[inline(never)]
fn authorize_cpi<'info>(
    a: &SetBorrowConsent<'info>,
    caller_bump: u8,
    authorized_limit: u64,
    seq: u64,
) -> Result<()> {
    use anchor_lang::{InstructionData, ToAccountInfos, ToAccountMetas};
    let accounts = vega_liquidity::cpi::accounts::SetLineAuthorization {
        config: a.liquidity_config.to_account_info(),
        vega_caller: a.liquidity_caller.to_account_info(),
        payer: a.owner.to_account_info(),
        debt_pool: a.debt_pool.to_account_info(),
        trader_account: a.trader_account.to_account_info(),
        borrow_record: a.borrow_record.to_account_info(),
        system_program: a.system_program.to_account_info(),
    };
    let mut metas = accounts.to_account_metas(None);
    let caller = a.liquidity_caller.key();
    for m in metas.iter_mut().filter(|m| m.pubkey == caller) {
        m.is_signer = true;
    }
    let ix = anchor_lang::solana_program::instruction::Instruction {
        program_id: vega_liquidity::ID,
        accounts: metas,
        data: vega_liquidity::instruction::SetLineAuthorization {
            args: SetLineAuthorizationArgs {
                interface_version: INTERFACE_VERSION,
                authorized_limit,
                consent_seq: seq,
            },
        }
        .data(),
    };
    let mut infos = accounts.to_account_infos();
    infos.push(a.liquidity_program.to_account_info());
    let seeds: &[&[u8]] = &[VEGA_LIQUIDITY_CALLER_SEED, &[caller_bump]];
    anchor_lang::solana_program::program::invoke_signed(&ix, &infos, &[seeds]).map_err(Into::into)
}

/// Creates or replaces the consent: the line may draw at most
/// `authorized_limit` USDaf atoms in total (cumulative principal), until
/// `expires_ts` (unix seconds, exclusive; 0 never expires).
///
/// Checks, in order: funding domain; `authorized_limit > 0` and an expiry of
/// 0 or in the future (`InvalidBorrowConsent`); an existing consent is this
/// layout and this trader's (`Binding`); the vega-liquidity config, pool and
/// record are canonical and the config names Vega's caller
/// (`LiquidityBinding`). Then the consent is written with `seq + 1`, the CPI
/// runs (any vega-liquidity refusal keeps its own code and undoes the
/// write), and the record is read back: it must hold this limit and `seq`
/// (`CreditLineMismatch`).
pub fn set_borrow_consent(
    ctx: Context<SetBorrowConsent>,
    authorized_limit: u64,
    expires_ts: i64,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    // Refused while the account is held for liquidation or locked in an
    // event: the action would bump `health_seq`.
    ctx.accounts.cash.require_not_held(Clock::get()?.unix_timestamp)?;
    // The cash of the pool the consent's line is bound to; while unbound,
    // the trader's cash in any of this root's pools.
    let bound_pool = ctx.accounts.borrow_consent.cash_pool;
    require!(
        ctx.accounts.cash.trader_account == ctx.accounts.trader_account.key()
            && (bound_pool == Pubkey::default() || ctx.accounts.cash.pool == bound_pool),
        ClearingError::Binding
    );
    let now = Clock::get()?.unix_timestamp;
    require!(
        authorized_limit > 0 && (expires_ts == 0 || expires_ts > now),
        SettlementError::InvalidBorrowConsent
    );
    let caller_bump = ctx.bumps.liquidity_caller;
    let consent_bump = ctx.bumps.borrow_consent;
    let a = ctx.accounts;
    let c = &a.borrow_consent;
    // A written consent always names this root and trader (its seeds bind
    // them); a zeroed one is new.
    require!(
        c.version == 0
            || (c.version == BORROW_CONSENT_VERSION && c.trader_account == a.trader_account.key()),
        ClearingError::Binding
    );
    require_liquidity_accounts(a)?;
    // A consent opens new credit; a restricted wallet takes none.
    crate::state::restriction::require_unrestricted(&a.restriction, &a.owner.key())?;
    let seq = c
        .seq
        .checked_add(1)
        .ok_or_else(|| error!(VegaError::MathOverflow))?;
    let (root, trader, owner) = (a.vega_state.key(), a.trader_account.key(), a.owner.key());
    // The line's cash pool survives a new consent: it is never rebound.
    let cash_pool = c.cash_pool;
    a.borrow_consent.set_inner(BorrowConsent {
        version: BORROW_CONSENT_VERSION,
        bump: consent_bump,
        vega_state: root,
        trader_account: trader,
        owner,
        authorized_limit,
        updated_ts: now,
        expires_ts,
        seq,
        cash_pool,
    });
    authorize_cpi(a, caller_bump, authorized_limit, seq)?;
    let record = debt_margin::load_record(&a.borrow_record, &a.debt_pool.key(), &trader)?
        .ok_or_else(|| error!(CreditLineError::CreditLineMismatch))?;
    require!(
        record.authorized_limit == authorized_limit && record.consent_seq == seq,
        CreditLineError::CreditLineMismatch
    );
    emit!(BorrowConsentSet {
        vega_state: root,
        trader_account: trader,
        owner,
        authorized_limit,
        expires_ts,
        seq,
    });
    // Changes the line the health snapshot read: any taken before is void.
    a.cash.bump_health_seq()?;
    Ok(())
}
