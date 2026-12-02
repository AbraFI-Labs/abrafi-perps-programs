use anchor_lang::prelude::*;

use crate::caller::{require_vega_caller, require_vega_trader_account};
use crate::constants::*;
use crate::errors::LiquidityError;
use crate::events::LineAuthorizationSet;
use crate::state::{BorrowRecord, DebtPool, LiquidityConfig};

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug)]
pub struct SetLineAuthorizationArgs {
    pub interface_version: u16,
    /// The most the line may consume plus hold reserved, USDaf raw units:
    /// Vega's mirror of the owner's consent.
    pub authorized_limit: u64,
    /// The consent's version; must be newer than the record's.
    pub consent_seq: u64,
}

#[derive(Accounts)]
pub struct SetLineAuthorization<'info> {
    #[account(
        seeds = [CONFIG_SEED],
        bump = config.bump,
    )]
    pub config: Box<Account<'info, LiquidityConfig>>,

    /// CHECK: must sign and be Vega's caller PDA; checked by
    /// `caller::require_vega_caller`.
    pub vega_caller: UncheckedAccount<'info>,

    /// Pays the rent of a new line record (Vega passes the consent owner).
    #[account(mut)]
    pub payer: Signer<'info>,

    #[account(
        seeds = [DEBT_POOL_SEED, config.settlement_mint.as_ref()],
        bump = debt_pool.bump,
        has_one = config @ LiquidityError::InvalidDebtPool,
    )]
    pub debt_pool: Box<Account<'info, DebtPool>>,

    /// CHECK: a Vega `TraderAccount` (owner, discriminator and size checked
    /// by `caller::require_vega_trader_account`).
    pub trader_account: UncheckedAccount<'info>,

    /// Created by the first authorization; never closed after that.
    #[account(
        init_if_needed,
        payer = payer,
        space = BorrowRecord::LEN,
        seeds = [BORROW_RECORD_SEED, debt_pool.key().as_ref(), trader_account.key().as_ref()],
        bump,
    )]
    pub borrow_record: Box<Account<'info, BorrowRecord>>,

    pub system_program: Program<'info, System>,
}

/// Writes the authorized limit and consent version Vega holds for
/// `trader_account`'s line, creating the line record on the first call.
/// Vega only. Moves no money, so no pause or flag blocks it.
///
/// Checks, in order: interface version (10005); Vega's caller (10004);
/// trader account (10016); an existing record's version and binding to this
/// pool and trader (10015); then `DebtPool::record_authorize`: a record lent
/// outside a line, principal above consumed (10044); `consent_seq` newer
/// than the record's (10050); the limit covers consumed + reserved (+
/// released never drawn while re-reservation is off) (10046).
pub fn set_line_authorization_handler(
    ctx: Context<SetLineAuthorization>,
    args: SetLineAuthorizationArgs,
) -> Result<()> {
    let a = ctx.accounts;
    // Version first: a caller built for another interface may lay out its
    // accounts differently, so nothing else it passed is read.
    require!(
        args.interface_version == a.config.interface_version,
        LiquidityError::InterfaceVersionMismatch
    );
    require_vega_caller(&a.config, &a.vega_caller.to_account_info())?;
    require_vega_trader_account(&a.trader_account.to_account_info())?;

    let pool_key = a.debt_pool.key();
    let trader = a.trader_account.key();
    let now = Clock::get()?.unix_timestamp;
    // `init_if_needed` leaves a new record zeroed; a written one has a version.
    if a.borrow_record.version == 0 {
        a.borrow_record.set_inner(BorrowRecord {
            version: ACCOUNT_VERSION,
            pool: pool_key,
            trader_account: trader,
            principal_outstanding: 0,
            accrued_interest: 0,
            interest_remainder: 0,
            // Nothing is reserved or drawn yet, so the pool need not be
            // accrued: the next reserve accrues it and moves both
            // checkpoints before the record holds any amount.
            accumulator_checkpoint: a.debt_pool.rate_accumulator,
            last_accrual_ts: a.debt_pool.last_accrual_ts,
            total_borrowed: 0,
            total_principal_repaid: 0,
            total_interest_paid: 0,
            opened_ts: now,
            rent_payer: a.payer.key(),
            bump: ctx.bumps.borrow_record,
            authorized_limit: 0,
            consent_seq: 0,
            reserved: 0,
            consumed: 0,
            released_never_drawn: 0,
            fee_owed: 0,
            fee_remainder: 0,
            fee_checkpoint: a.debt_pool.fee_accumulator,
            total_fee_paid: 0,
            lender_loss_recorded: 0,
            reserved_tail: [0; 32],
        });
    } else {
        let r = &a.borrow_record;
        require!(
            r.version == ACCOUNT_VERSION && r.pool == pool_key && r.trader_account == trader,
            LiquidityError::RecordMismatch
        );
    }

    DebtPool::record_authorize(
        &mut a.borrow_record,
        args.authorized_limit,
        args.consent_seq,
        a.config.line_params.re_reserve_released,
    )?;

    emit!(LineAuthorizationSet {
        record: a.borrow_record.key(),
        trader_account: trader,
        authorized_limit: a.borrow_record.authorized_limit,
        consent_seq: a.borrow_record.consent_seq,
        consumed: a.borrow_record.consumed,
        reserved: a.borrow_record.reserved,
        ts: now,
    });
    Ok(())
}
