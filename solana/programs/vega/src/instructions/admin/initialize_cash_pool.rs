//! Creates a domain-2 root's USDaf custody and the `CashPool` that binds it.
//!
//! The vault ledger, the token vault and the pool are created in one instruction
//! because the pool stores the exact ledger and token-vault keys, and the funding
//! fill, deposit and withdrawal accept no other custody for the pool. The ledger
//! seed is keyed by mint only, so creating it here also limits a root to one pool
//! per quote mint: two pools must never share one ledger and token vault. The
//! pool's settlement ledger (pending gains and losses) is created with it,
//! because every fill on the pool writes it.
use crate::constants::{VAULT_AUTHORITY_SEED, VAULT_LEDGER_SEED, VEGA_STATE_SEED};
use crate::{
    clearing_state::ClearingDepositError,
    errors::VegaError,
    events::CashPoolInitialized,
    instructions::admin::clearing_funding_state::{
        supported_root, FundingAdmissionError, CASH_POOL_SEED,
    },
    spl,
    state::{
        funding::CashPool, FundingSettlementLedger, VaultLedger, VegaState,
        FUNDING_SETTLEMENT_LEDGER_SEED, FUNDING_SETTLEMENT_VERSION,
    },
};
use anchor_lang::prelude::*;
use anchor_lang::solana_program::{
    instruction::{AccountMeta, Instruction},
    program::invoke,
};

pub use crate::constants::CASH_VAULT_SEED;
/// SPL Token `InitializeAccount3` tag; the owner is passed as data, not as an account.
const INITIALIZE_ACCOUNT3_TAG: u8 = 18;

#[derive(Accounts)]
#[instruction(epoch: u64)]
pub struct InitializeCashPool<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    /// CHECK: must be the root's USDaf mint; classic SPL layout checked in the handler.
    #[account(address = vega_state.settlement_mint @ ClearingDepositError::CanonicalQuote)]
    pub quote_mint: UncheckedAccount<'info>,
    /// CHECK: canonical PDA that owns the token vault; holds no data.
    #[account(
        seeds = [VAULT_AUTHORITY_SEED],
        bump,
    )]
    pub vault_authority: UncheckedAccount<'info>,
    /// CHECK: classic SPL Token only. The funding deposit and withdrawal accept
    /// only classic SPL custody, so a Token-2022 vault could never be used.
    #[account(
        address = spl::SPL_TOKEN_PROGRAM_ID @ VegaError::InvalidTokenProgram,
        executable,
    )]
    pub token_program: UncheckedAccount<'info>,
    #[account(
        init,
        payer = payer,
        space = VaultLedger::LEN,
        seeds = [VAULT_LEDGER_SEED, quote_mint.key().as_ref()],
        bump,
    )]
    pub vault_ledger: Box<Account<'info, VaultLedger>>,
    #[account(
        init,
        payer = payer,
        space = CashPool::LEN,
        seeds = [CASH_POOL_SEED, vega_state.key().as_ref(), quote_mint.key().as_ref(), &epoch.to_le_bytes()],
        bump,
    )]
    pub pool: Box<Account<'info, CashPool>>,
    /// CHECK: allocated here, owned by the token program; initialised in the handler.
    #[account(
        init,
        payer = payer,
        space = spl::SPL_TOKEN_ACCOUNT_MIN_LEN,
        owner = token_program.key(),
        seeds = [CASH_VAULT_SEED, pool.key().as_ref()],
        bump,
    )]
    pub vault_token_account: UncheckedAccount<'info>,
    #[account(
        init,
        payer = payer,
        space = FundingSettlementLedger::LEN,
        seeds = [FUNDING_SETTLEMENT_LEDGER_SEED, pool.key().as_ref()],
        bump,
    )]
    pub settlement_ledger: Box<Account<'info, FundingSettlementLedger>>,
    pub authority: Signer<'info>,
    #[account(mut)]
    pub payer: Signer<'info>,
    pub system_program: Program<'info, System>,
}

pub fn initialize_cash_pool(ctx: Context<InitializeCashPool>, epoch: u64) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let a = ctx.accounts;
    supported_root(&a.vega_state)?;
    require!(
        a.vega_state.bump == ctx.bumps.vega_state,
        FundingAdmissionError::Binding
    );
    require_keys_eq!(
        a.authority.key(),
        a.vega_state.authority,
        VegaError::Unauthorized
    );
    // The same mint predicate the funding deposit and withdrawal enforce, so a
    // pool is only created for a quote they will accept.
    spl::require_token_account_owned_by(&a.quote_mint, a.token_program.key)?;
    {
        let mint = a.quote_mint.try_borrow_data()?;
        require!(
            mint.len() == 82 && mint[44] == 6 && mint[45] == 1,
            ClearingDepositError::CanonicalQuote
        );
    }
    let mut data = Vec::with_capacity(33);
    data.push(INITIALIZE_ACCOUNT3_TAG);
    data.extend_from_slice(a.vault_authority.key.as_ref());
    invoke(
        &Instruction {
            program_id: a.token_program.key(),
            accounts: vec![
                AccountMeta::new(a.vault_token_account.key(), false),
                AccountMeta::new_readonly(a.quote_mint.key(), false),
            ],
            data,
        },
        &[
            a.vault_token_account.to_account_info(),
            a.quote_mint.to_account_info(),
        ],
    )?;

    let ledger = &mut a.vault_ledger;
    ledger.vega_state = a.vega_state.key();
    ledger.mint = a.quote_mint.key();
    ledger.vault_authority = a.vault_authority.key();
    ledger.total_deposited = 0;
    ledger.total_locked = 0;
    ledger.bump = ctx.bumps.vault_ledger;
    ledger.total_claimed = 0;

    let pool = &mut a.pool;
    pool.version = crate::state::funding::CASH_POOL_VERSION;
    pool.units = 1;
    pool.epoch = epoch;
    pool.vega_state = a.vega_state.key();
    pool.quote_mint = a.quote_mint.key();
    pool.vault_ledger = a.vault_ledger.key();
    pool.vault_token_account = a.vault_token_account.key();
    pool.aggregate_cash = 0;
    pool.aggregate_shares = 0;
    pool.aggregate_carry = 0;
    pool.bump = ctx.bumps.pool;
    pool.isolated_opens_enabled = false;

    let pool_key = a.pool.key();
    a.settlement_ledger.set_inner(FundingSettlementLedger {
        version: FUNDING_SETTLEMENT_VERSION,
        units: 1,
        epoch,
        pool: pool_key,
        pending_gain_total: 0,
        pending_loss_total: 0,
        next_ticket: FundingSettlementLedger::FIRST_TICKET,
        head_ticket: FundingSettlementLedger::FIRST_TICKET,
        bump: ctx.bumps.settlement_ledger,
        open_residual: 0,
        closed_residual: 0,
        closed_residual_shares: 0,
    });

    emit!(CashPoolInitialized {
        vega_state: a.vega_state.key(),
        pool: a.pool.key(),
        epoch,
        quote_mint: a.quote_mint.key(),
        vault_ledger: a.vault_ledger.key(),
        vault_token_account: a.vault_token_account.key(),
        settlement_ledger: a.settlement_ledger.key(),
        authority: a.authority.key(),
    });
    Ok(())
}
