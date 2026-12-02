//! `set_credit_line_settings`: the config authority sets how the credit line
//! enters health and settlement: collateral recognition (0 off, 1
//! `min(H, P + R)`), the health a settlement reassessment needs (0 maintenance
//! margin ..= 10,000 initial margin), and whether a loss the line leaves
//! uncovered is reported as needing a collateral sale. While that is off, a
//! loss on an account at or above maintenance margin stays a pending
//! liability; a margin breach or the trader's own choice still starts a sale.
//! It moves no money, so it is not paused.
//!
//! Collateral recognition cannot be turned on yet: any value other than 0
//! is refused (`RecognitionUnavailable`) until the margin readers check
//! the cash pool a line belongs to (`BorrowConsent::cash_pool`);
//! without that, another pool's checks would count the line's reservation
//! as collateral credit as well. The recognition formula and its readers
//! stay in place, off. The setting takes no remaining accounts.
use crate::constants::VEGA_STATE_SEED;
use crate::{
    clearing_core::ClearingError,
    errors::{CreditLineError, VegaError},
    events::CreditLineSettingsSet,
    state::{config::*, VegaState},
};
use anchor_lang::prelude::*;

#[derive(Accounts)]
pub struct SetCreditLineSettings<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump = vega_state.bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    #[account(
        mut,
        seeds = [PROTOCOL_CONFIG_SEED, vega_state.key().as_ref()],
        bump = config.bump,
    )]
    pub config: Box<Account<'info, ProtocolConfig>>,
    #[account(constraint = authority.key() == vega_state.authority @ VegaError::Unauthorized)]
    pub authority: Signer<'info>,
}

pub fn set_credit_line_settings(
    ctx: Context<SetCreditLineSettings>,
    collateral_recognition: u8,
    reassess_health_bps: u16,
    sale_for_uncovered_loss: bool,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    require!(
        ProtocolConfig::credit_line_settings_valid(collateral_recognition, reassess_health_bps),
        CreditLineError::InvalidCreditLineSettings
    );
    // Margin readers cannot yet see which cash pool a line belongs to, so
    // with recognition on another pool's fills and withdrawals would count
    // the line's reservation as collateral credit too. It stays off until
    // they do.
    require!(
        collateral_recognition == COLLATERAL_RECOGNITION_OFF,
        CreditLineError::RecognitionUnavailable
    );
    require!(
        ctx.remaining_accounts.is_empty(),
        ClearingError::Dependencies
    );
    let config = &mut ctx.accounts.config;
    let event = CreditLineSettingsSet {
        config: config.key(),
        old_collateral_recognition: config.collateral_recognition,
        new_collateral_recognition: collateral_recognition,
        old_reassess_health_bps: config.reassess_health_bps,
        new_reassess_health_bps: reassess_health_bps,
        old_sale_for_uncovered_loss: config.sale_for_uncovered_loss,
        new_sale_for_uncovered_loss: sale_for_uncovered_loss,
        authority: ctx.accounts.authority.key(),
    };
    config.collateral_recognition = collateral_recognition;
    config.reassess_health_bps = reassess_health_bps;
    config.sale_for_uncovered_loss = sale_for_uncovered_loss;
    emit!(event);
    ctx.accounts.config.bump_risk_epoch()?;
    Ok(())
}

