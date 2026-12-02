//! The insurance fund's custody: creation, settings, contributions and the
//! config authority's surplus withdrawal to the fee wallet.
//!
//! The vault is a classic SPL Token account of the pool's sUSDaf mint, owned
//! by the data-less PDA `[INSURANCE_FUND_AUTHORITY_SEED, pool]`, which only
//! this program can sign for. Every transfer is checked on both sides
//! against the token balances before the ledger counts it, in the same
//! instruction.
use crate::constants::{
    CASH_POOL_SEED, INSURANCE_FUND_AUTHORITY_SEED, INSURANCE_FUND_SEED,
    INSURANCE_FUND_VAULT_SEED, LIQUIDATION_POLICY_SEED, PROTOCOL_CONFIG_SEED,
    VAULT_AUTHORITY_SEED, VEGA_STATE_SEED,
};
use crate::{
    clearing_core::ClearingError,
    errors::{LiquidationError, SettlementError, VegaError},
    events::{InsuranceConfigured, InsuranceFunded, InsuranceSurplusWithdrawn},
    instructions::collateral::collateral_custody::{require_classic_mint, token_amount},
    instructions::settlement::fee_wallet::{wallet_balance, FeeKeys},
    spl,
    state::{
        config::ProtocolConfig, funding::CashPool, liquidation_policy, parse_mint, InsuranceFund,
        VegaState, INSURANCE_FUND_VERSION, MAX_BPS,
    },
};
use anchor_lang::prelude::*;
use anchor_lang::solana_program::{
    instruction::{AccountMeta, Instruction},
    program::{invoke, invoke_signed},
    system_instruction,
};

// ── initialize_insurance_fund ──

#[derive(Accounts)]
#[instruction(epoch: u64)]
pub struct InitializeInsuranceFund<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump = vega_state.bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    #[account(
        seeds = [CASH_POOL_SEED, vega_state.key().as_ref(), vega_state.settlement_mint.as_ref(), &epoch.to_le_bytes()],
        bump = pool.bump,
    )]
    pub pool: Box<Account<'info, CashPool>>,
    #[account(
        init,
        payer = payer,
        space = InsuranceFund::LEN,
        seeds = [INSURANCE_FUND_SEED, pool.key().as_ref()],
        bump,
    )]
    pub fund: Box<Account<'info, InsuranceFund>>,
    /// CHECK: the fund's token vault, created here at its PDA.
    #[account(
        mut,
        seeds = [INSURANCE_FUND_VAULT_SEED, pool.key().as_ref()],
        bump,
    )]
    pub vault: UncheckedAccount<'info>,
    /// CHECK: data-less PDA that owns the vault; bound by its seeds.
    #[account(
        seeds = [INSURANCE_FUND_AUTHORITY_SEED, pool.key().as_ref()],
        bump,
    )]
    pub vault_authority: UncheckedAccount<'info>,
    /// CHECK: the pool's USDaf mint; classic SPL Token, checked in the handler.
    #[account(
        address = pool.quote_mint @ VegaError::TokenMintMismatch,
    )]
    pub mint: UncheckedAccount<'info>,
    /// CHECK: classic SPL Token only.
    #[account(
        address = spl::SPL_TOKEN_PROGRAM_ID @ VegaError::InvalidTokenProgram,
        executable,
    )]
    pub token_program: UncheckedAccount<'info>,
    #[account(
        constraint = authority.key() == vega_state.authority @ LiquidationError::WrongAuthority,
    )]
    pub authority: Signer<'info>,
    #[account(mut)]
    pub payer: Signer<'info>,
    pub system_program: Program<'info, System>,
}

/// Creates the fund, disabled, with every total 0, and its empty vault.
pub fn initialize_insurance_fund(ctx: Context<InitializeInsuranceFund>, epoch: u64) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let a = ctx.accounts;
    a.pool.require_binding(epoch, &a.vega_state.key())?;
    require_classic_mint(&a.mint, &a.token_program)?;
    let pool = a.pool.key();
    create_vault(a, ctx.bumps.vault, &pool)?;
    a.fund.set_inner(InsuranceFund {
        version: INSURANCE_FUND_VERSION,
        bump: ctx.bumps.fund,
        authority_bump: ctx.bumps.vault_authority,
        pool,
        mint: a.mint.key(),
        vault: a.vault.key(),
        balance_tracked: 0,
        fees_received_total: 0,
        sale_fees_received_total: 0,
        contributions_total: 0,
        paid_total: 0,
        withdrawn_total: 0,
        max_event_share_bps: 0,
        open_budget_total: 0,
        enabled: false,
        min_enable_balance: 0,
        revision: 0,
        repaid_total: 0,
    });
    emit!(InsuranceConfigured {
        fund: a.fund.key(),
        enabled: false,
        max_event_share_bps: 0,
        min_enable_balance: 0,
        revision: 0,
    });
    Ok(())
}

fn create_vault(a: &InitializeInsuranceFund, bump: u8, pool: &Pubkey) -> Result<()> {
    let vault = a.vault.to_account_info();
    let system = a.system_program.to_account_info();
    let payer = a.payer.to_account_info();
    require!(
        *vault.owner == anchor_lang::system_program::ID && vault.data_is_empty(),
        ClearingError::Binding
    );
    let seeds: &[&[u8]] = &[INSURANCE_FUND_VAULT_SEED, pool.as_ref(), &[bump]];
    let len = spl::SPL_TOKEN_ACCOUNT_MIN_LEN;
    let rent = Rent::get()?.minimum_balance(len);
    let have = vault.lamports();
    if have < rent {
        invoke(
            &system_instruction::transfer(a.payer.key, vault.key, rent - have),
            &[payer, vault.clone(), system.clone()],
        )?;
    }
    invoke_signed(
        &system_instruction::allocate(vault.key, len as u64),
        &[vault.clone(), system.clone()],
        &[seeds],
    )?;
    invoke_signed(
        &system_instruction::assign(vault.key, a.token_program.key),
        &[vault.clone(), system],
        &[seeds],
    )?;
    invoke(
        &Instruction {
            program_id: a.token_program.key(),
            accounts: vec![
                AccountMeta::new(vault.key(), false),
                AccountMeta::new_readonly(a.mint.key(), false),
            ],
            data: spl::encode_initialize_account3_data(a.vault_authority.key),
        },
        &[vault, a.mint.to_account_info()],
    )?;
    Ok(())
}

// ── configure_insurance ──

#[derive(Accounts)]
#[instruction(epoch: u64)]
pub struct ConfigureInsurance<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump = vega_state.bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    #[account(
        seeds = [CASH_POOL_SEED, vega_state.key().as_ref(), vega_state.settlement_mint.as_ref(), &epoch.to_le_bytes()],
        bump = pool.bump,
    )]
    pub pool: Box<Account<'info, CashPool>>,
    #[account(
        mut,
        seeds = [INSURANCE_FUND_SEED, pool.key().as_ref()],
        bump = fund.bump,
    )]
    pub fund: Box<Account<'info, InsuranceFund>>,
    /// CHECK: the pool's policy address; it may not exist yet (then not
    /// enabled). Read in the handler.
    #[account(
        seeds = [LIQUIDATION_POLICY_SEED, vega_state.key().as_ref(), pool.key().as_ref()],
        bump,
    )]
    pub policy: UncheckedAccount<'info>,
    #[account(
        constraint = authority.key() == vega_state.authority @ LiquidationError::WrongAuthority,
    )]
    pub authority: Signer<'info>,
}

/// Whether the policy at its canonical address exists and is enabled. An
/// address holding anything but this program's policy refuses.
fn policy_enabled(ai: &AccountInfo) -> Result<bool> {
    Ok(liquidation_policy::read_optional(ai)?.is_some_and(|p| p.enabled))
}

pub fn configure_insurance(
    ctx: Context<ConfigureInsurance>,
    epoch: u64,
    enabled: bool,
    max_event_share_bps: u16,
    min_enable_balance: u64,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let a = ctx.accounts;
    a.pool.require_binding(epoch, &a.vega_state.key())?;
    require!(
        max_event_share_bps <= MAX_BPS,
        LiquidationError::PolicyValueInvalid
    );
    // The fund cannot be switched off under an enabled policy: liquidation
    // must never run without insurance.
    if policy_enabled(&a.policy)? {
        require!(
            enabled && max_event_share_bps > 0,
            LiquidationError::InsuranceRequired
        );
    }
    let f = &mut a.fund;
    f.enabled = enabled;
    f.max_event_share_bps = max_event_share_bps;
    f.min_enable_balance = min_enable_balance;
    f.revision = f
        .revision
        .checked_add(1)
        .ok_or_else(|| error!(VegaError::MathOverflow))?;
    emit!(InsuranceConfigured {
        fund: f.key(),
        enabled,
        max_event_share_bps,
        min_enable_balance,
        revision: f.revision,
    });
    Ok(())
}

// ── fund_insurance ──

#[derive(Accounts)]
#[instruction(epoch: u64)]
pub struct FundInsurance<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump = vega_state.bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    #[account(
        seeds = [CASH_POOL_SEED, vega_state.key().as_ref(), vega_state.settlement_mint.as_ref(), &epoch.to_le_bytes()],
        bump = pool.bump,
    )]
    pub pool: Box<Account<'info, CashPool>>,
    #[account(
        mut,
        seeds = [INSURANCE_FUND_SEED, pool.key().as_ref()],
        bump = fund.bump,
    )]
    pub fund: Box<Account<'info, InsuranceFund>>,
    /// CHECK: the fund's vault; balance and binding checked in the handler.
    #[account(
        mut,
        address = fund.vault @ ClearingError::Binding,
    )]
    pub vault: UncheckedAccount<'info>,
    /// CHECK: the fund's mint.
    #[account(
        address = fund.mint @ VegaError::TokenMintMismatch,
    )]
    pub mint: UncheckedAccount<'info>,
    /// CHECK: the contributor's token account of the mint; checked in the handler.
    #[account(mut)]
    pub source: UncheckedAccount<'info>,
    pub contributor: Signer<'info>,
    /// CHECK: classic SPL Token only.
    #[account(
        address = spl::SPL_TOKEN_PROGRAM_ID @ VegaError::InvalidTokenProgram,
        executable,
    )]
    pub token_program: UncheckedAccount<'info>,
    /// CHECK: the contributor wallet's Vega compliance record address,
    /// derived and read by `require_unrestricted`.
    pub restriction: UncheckedAccount<'info>,
}

/// Anyone the Vega compliance program does not restrict may contribute. The ledger counts exactly what the vault received,
/// and only when the source lost the same amount.
pub fn fund_insurance(ctx: Context<FundInsurance>, epoch: u64, amount: u64) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let a = ctx.accounts;
    crate::state::restriction::require_unrestricted(&a.restriction, &a.contributor.key())?;
    a.pool.require_binding(epoch, &a.vega_state.key())?;
    require!(!a.vega_state.global_pause, VegaError::Paused);
    require!(amount > 0, LiquidationError::PolicyValueInvalid);
    require!(a.fund.pool == a.pool.key(), ClearingError::Binding);
    require!(a.source.key() != a.vault.key(), ClearingError::Binding);
    let program = a.token_program.key();
    let mint = a.mint.key();
    let authority = authority_key(&a.fund)?;
    let (decimals, _) = parse_mint(&a.mint.try_borrow_data()?)?;
    let vault_before = token_amount(&a.vault, &program, mint, authority)?;
    let source_before = token_amount(&a.source, &program, mint, a.contributor.key())?;
    spl::transfer_checked(
        &a.token_program.to_account_info(),
        &a.source.to_account_info(),
        &a.mint.to_account_info(),
        &a.vault.to_account_info(),
        &a.contributor.to_account_info(),
        amount,
        decimals,
    )?;
    let vault_after = token_amount(&a.vault, &program, mint, authority)?;
    let source_after = token_amount(&a.source, &program, mint, a.contributor.key())?;
    let received = vault_after
        .checked_sub(vault_before)
        .ok_or_else(|| error!(VegaError::MathOverflow))?;
    let sent = source_before
        .checked_sub(source_after)
        .ok_or_else(|| error!(VegaError::MathOverflow))?;
    require!(
        received == amount && sent == amount,
        VegaError::InvalidTokenAccount
    );
    a.fund.credit_contribution(received)?;
    emit!(InsuranceFunded {
        fund: a.fund.key(),
        contributor: a.contributor.key(),
        amount: received,
        balance: a.fund.balance_tracked,
    });
    Ok(())
}

/// A bound insurance fund and its vault's token authority.
pub(crate) struct FundBinding {
    pub(crate) fund: Box<InsuranceFund>,
    /// Signs the sale-fee transfers into the fund's vault (none in the core build).
    #[cfg_attr(not(feature = "borrow-auction"), allow(dead_code))]
    pub(crate) authority: Pubkey,
}

/// The pool's insurance fund, passed unchecked, read only: Vega's account at
/// the fund's canonical address of `pool`, an `InsuranceFund` of `pool`
/// (`Binding` for each).
pub(crate) fn read_pool_insurance_fund(
    fund_ai: &AccountInfo,
    pool: &Pubkey,
) -> Result<Box<InsuranceFund>> {
    let (fund_key, _) =
        Pubkey::find_program_address(&[INSURANCE_FUND_SEED, pool.as_ref()], &crate::ID);
    require!(
        fund_ai.key() == fund_key && *fund_ai.owner == crate::ID,
        ClearingError::Binding
    );
    let fund = Box::new(
        InsuranceFund::try_deserialize(&mut fund_ai.try_borrow_data()?.as_ref())
            .map_err(|_| error!(ClearingError::Binding))?,
    );
    require!(fund.pool == *pool, ClearingError::Binding);
    Ok(fund)
}

/// The pool's insurance fund, passed unchecked, and its vault, bound for a
/// payment into it: `read_pool_insurance_fund`, both accounts writable, the
/// fund's vault `fund_vault` and its mint USDaf (`Binding` for each).
/// Returns the fund and its vault's token authority.
pub(crate) fn bind_pool_insurance_fund(
    fund_ai: &AccountInfo,
    fund_vault: &AccountInfo,
    pool: &Pubkey,
    settlement_mint: &Pubkey,
) -> Result<FundBinding> {
    require!(
        fund_ai.is_writable && fund_vault.is_writable,
        ClearingError::Binding
    );
    let fund = read_pool_insurance_fund(fund_ai, pool)?;
    require!(
        fund.vault == fund_vault.key() && fund.mint == *settlement_mint,
        ClearingError::Binding
    );
    let authority = authority_key(&fund)?;
    Ok(FundBinding { fund, authority })
}

/// One sUSDaf share transfer from Vega's vault into an insurance vault.
pub(crate) struct ToInsuranceVault<'a, 'info> {
    pub(crate) token_program: &'a AccountInfo<'info>,
    pub(crate) vault: &'a AccountInfo<'info>,
    pub(crate) vault_authority: &'a AccountInfo<'info>,
    pub(crate) settlement_mint: &'a AccountInfo<'info>,
    pub(crate) fund_vault: &'a AccountInfo<'info>,
    /// The fund vault's token authority (`authority_key`).
    pub(crate) fund_authority: Pubkey,
}

/// Moves `amount` sUSDaf share atoms (the settlement mint) from Vega's
/// vault to the insurance vault, signed by Vega's token authority; both
/// balances must move by exactly `amount` (`InvalidTokenAccount`: a
/// transfer fee or any other difference refuses the move). Classic SPL
/// Token only (`InvalidTokenProgram`), by design: the cash pool's vault and
/// the insurance vault are both created under that program
/// (`initialize_cash_pool`, the insurance fund's setup), so the shares
/// never move here under Token-2022. The one path of every sale fee,
/// repayment and collected liquidation fee into the fund; callers convert
/// USD dues to share atoms at their instruction's rate first.
#[inline(never)]
pub(crate) fn move_shares_to_insurance(
    t: &ToInsuranceVault,
    amount: u64,
    vault_authority_bump: u8,
) -> Result<()> {
    let program = t.token_program.key();
    require!(
        program == spl::SPL_TOKEN_PROGRAM_ID,
        VegaError::InvalidTokenProgram
    );
    let mint = t.settlement_mint.key();
    let authority = t.vault_authority.key();
    let (decimals, _) = crate::state::parse_mint(&t.settlement_mint.try_borrow_data()?)?;
    let vault_before = token_amount(t.vault, &program, mint, authority)?;
    let fund_before = token_amount(t.fund_vault, &program, mint, t.fund_authority)?;
    spl::transfer_checked_signed(
        t.token_program,
        t.vault,
        t.settlement_mint,
        t.fund_vault,
        t.vault_authority,
        amount,
        decimals,
        vault_authority_bump,
    )?;
    let vault_after = token_amount(t.vault, &program, mint, authority)?;
    let fund_after = token_amount(t.fund_vault, &program, mint, t.fund_authority)?;
    require!(
        vault_before.checked_sub(vault_after) == Some(amount)
            && fund_after.checked_sub(fund_before) == Some(amount),
        VegaError::InvalidTokenAccount
    );
    Ok(())
}

/// The insurance vault's token authority PDA, from the fund's stored bump
/// (`Binding` when it does not derive).
pub(crate) fn authority_key(fund: &InsuranceFund) -> Result<Pubkey> {
    Pubkey::create_program_address(
        &[
            INSURANCE_FUND_AUTHORITY_SEED,
            fund.pool.as_ref(),
            &[fund.authority_bump],
        ],
        &crate::ID,
    )
    .map_err(|_| error!(ClearingError::Binding))
}

// ── withdraw_insurance_surplus ──

#[derive(Accounts)]
#[instruction(epoch: u64)]
pub struct WithdrawInsuranceSurplus<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump = vega_state.bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    #[account(
        seeds = [CASH_POOL_SEED, vega_state.key().as_ref(), vega_state.settlement_mint.as_ref(), &epoch.to_le_bytes()],
        bump = pool.bump,
    )]
    pub pool: Box<Account<'info, CashPool>>,
    #[account(
        mut,
        seeds = [INSURANCE_FUND_SEED, pool.key().as_ref()],
        bump = fund.bump,
    )]
    pub fund: Box<Account<'info, InsuranceFund>>,
    /// CHECK: the fund's vault.
    #[account(
        mut,
        address = fund.vault @ ClearingError::Binding,
    )]
    pub vault: UncheckedAccount<'info>,
    /// CHECK: data-less PDA that owns the vault and signs the transfer.
    #[account(
        seeds = [INSURANCE_FUND_AUTHORITY_SEED, pool.key().as_ref()],
        bump = fund.authority_bump,
    )]
    pub vault_authority: UncheckedAccount<'info>,
    /// CHECK: the fund's mint.
    #[account(
        address = fund.mint @ VegaError::TokenMintMismatch,
    )]
    pub mint: UncheckedAccount<'info>,
    #[account(
        seeds = [PROTOCOL_CONFIG_SEED, vega_state.key().as_ref()],
        bump = config.bump,
    )]
    pub config: Box<Account<'info, ProtocolConfig>>,
    /// CHECK: the fee wallet, the only destination; whether it can receive is
    /// checked in the handler (`FeeWalletInvalid`).
    #[account(
        mut,
        address = config.fee_wallet @ SettlementError::FeeWalletMismatch,
    )]
    pub destination: UncheckedAccount<'info>,
    /// The config authority.
    #[account(
        constraint = authority.key() == vega_state.authority @ LiquidationError::WrongAuthority,
    )]
    pub authority: Signer<'info>,
    /// CHECK: classic SPL Token only.
    #[account(
        address = spl::SPL_TOKEN_PROGRAM_ID @ VegaError::InvalidTokenProgram,
        executable,
    )]
    pub token_program: UncheckedAccount<'info>,
}

/// Pays out at most the balance less every open event's unspent budget and
/// less the fund's enable minimum.
pub fn withdraw_insurance_surplus(
    ctx: Context<WithdrawInsuranceSurplus>,
    epoch: u64,
    amount: u64,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let a = ctx.accounts;
    a.pool.require_binding(epoch, &a.vega_state.key())?;
    require!(!a.vega_state.global_pause, VegaError::Paused);
    require!(a.fund.pool == a.pool.key(), ClearingError::Binding);
    require!(a.destination.key() != a.vault.key(), ClearingError::Binding);
    // The fund never drops below the minimum liquidation needs to be enabled,
    // whether or not it is enabled now, so a withdrawal can never be what
    // stops liquidation from being switched on.
    let keep = a.fund.min_enable_balance;
    // Ledger first: refuses above the surplus before anything moves.
    a.fund.debit_withdrawal(amount, keep)?;
    let program = a.token_program.key();
    let mint = a.mint.key();
    let authority = a.vault_authority.key();
    let (decimals, _) = parse_mint(&a.mint.try_borrow_data()?)?;
    // Only to the fee wallet, and only while it can receive: the signer
    // cannot pick a destination, and a frozen or re-owned wallet refuses the
    // withdrawal rather than losing it.
    let (vega_authority, _) = Pubkey::find_program_address(&[VAULT_AUTHORITY_SEED], &crate::ID);
    let dest_info = a.destination.to_account_info();
    require!(
        mint == a.vega_state.settlement_mint,
        VegaError::TokenMintMismatch
    );
    let keys = FeeKeys {
        fee_wallet: a.config.fee_wallet,
        root: a.vega_state.key(),
        config: a.config.key(),
        pool: a.pool.key(),
    };
    let dest_before = wallet_balance(
        &dest_info,
        &mint,
        &a.vault.key(),
        &vega_authority,
        &keys,
    )
    .ok_or_else(|| error!(SettlementError::FeeWalletInvalid))?;
    let dest_owner = spl::token_account_owner(&dest_info.try_borrow_data()?)?;
    let vault_before = token_amount(&a.vault, &program, mint, authority)?;
    let pool = a.pool.key();
    let seeds: &[&[u8]] = &[
        INSURANCE_FUND_AUTHORITY_SEED,
        pool.as_ref(),
        &[a.fund.authority_bump],
    ];
    spl::transfer_checked_signed_by(
        &a.token_program.to_account_info(),
        &a.vault.to_account_info(),
        &a.mint.to_account_info(),
        &a.destination.to_account_info(),
        &a.vault_authority.to_account_info(),
        amount,
        decimals,
        seeds,
    )?;
    let vault_after = token_amount(&a.vault, &program, mint, authority)?;
    let dest_after = token_amount(&a.destination, &program, mint, dest_owner)?;
    crate::spl::require_exact_transfer((vault_before, vault_after), (dest_before, dest_after), amount)?;
    emit!(InsuranceSurplusWithdrawn {
        fund: a.fund.key(),
        destination: a.destination.key(),
        amount,
        balance: a.fund.balance_tracked,
    });
    Ok(())
}
