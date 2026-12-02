//! `send_held_fees`: sends the whole fee reserve, the fees held while the fee
//! wallet could not receive or the fee accounts were left out, to the fee
//! wallet. Anyone may sign: the only destination is the configured wallet.
//! `epoch` is the active cash pool's epoch: the fees leave from that pool's
//! vault. Refused under the global pause.
use crate::constants::{PROTOCOL_CONFIG_SEED, VAULT_LEDGER_SEED, VEGA_STATE_SEED};
use crate::{
    clearing_core::ClearingError,
    errors::{SettlementError, VegaError},
    events::HeldFeesSent,
    instructions::admin::clearing_funding_state::CASH_POOL_SEED,
    instructions::settlement::fee_wallet::{
        send_fees, FeeKeys, FeeSend, FeeWalletAccounts, __client_accounts_fee_wallet_accounts,
        __cpi_client_accounts_fee_wallet_accounts, FeeWalletAccountsBumps,
    },
    state::{config::ProtocolConfig, funding::CashPool, VaultLedger, VegaState},
};
use anchor_lang::prelude::*;

#[derive(Accounts)]
#[instruction(epoch: u64)]
pub struct SendHeldFees<'info> {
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
        seeds = [CASH_POOL_SEED, vega_state.key().as_ref(), vega_state.settlement_mint.as_ref(), &epoch.to_le_bytes()],
        bump = pool.bump,
    )]
    pub pool: Box<Account<'info, CashPool>>,
    #[account(
        mut,
        seeds = [VAULT_LEDGER_SEED, vega_state.settlement_mint.as_ref()],
        bump = vault_ledger.bump,
    )]
    pub vault_ledger: Box<Account<'info, VaultLedger>>,
    pub fees: FeeWalletAccounts<'info>,
    pub caller: Signer<'info>,
}

/// Refuses an empty reserve (`NoHeldFees`) and a wallet that still cannot
/// receive (`FeeWalletInvalid`): the fees stay held until the wallet is
/// usable or replaced.
pub fn send_held_fees(ctx: Context<SendHeldFees>, epoch: u64) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let a = ctx.accounts;
    require!(!a.vega_state.global_pause, VegaError::Paused);
    let root = a.vega_state.key();
    require!(
        a.pool.version == crate::state::funding::CASH_POOL_VERSION
            && a.pool.units == 1
            && a.pool.epoch == epoch
            && a.pool.vega_state == root
            && a.pool.quote_mint == a.vega_state.settlement_mint
            && a.pool.vault_ledger == a.vault_ledger.key()
            && a.vault_ledger.vega_state == root
            && a.vault_ledger.mint == a.pool.quote_mint
            && a.vault_ledger.total_locked == 0
            && a.vault_ledger.total_claimed == a.vault_ledger.total_deposited,
        ClearingError::Binding
    );
    a.fees.bind(&a.config, &a.pool, &a.vault_ledger)?;
    // The fee accounts are optional elsewhere; here they are the point.
    require!(a.fees.passed().is_some(), SettlementError::FeeWalletMismatch);
    let amount = a.vega_state.total_fees_collected;
    require!(amount > 0, SettlementError::NoHeldFees);
    let keys = FeeKeys {
        fee_wallet: a.config.fee_wallet,
        root,
        config: a.config.key(),
        pool: a.pool.key(),
    };
    match send_fees(
        &a.fees,
        ctx.bumps.fees.vault_authority,
        &keys,
        &mut a.vega_state,
        &mut a.vault_ledger,
        amount,
    )? {
        FeeSend::Sent(sent) => {
            emit!(HeldFeesSent {
                fee_wallet: a.config.fee_wallet,
                amount: sent,
                caller: a.caller.key(),
            });
            Ok(())
        }
        FeeSend::Held(_) | FeeSend::Nothing => err!(SettlementError::FeeWalletInvalid),
    }
}
