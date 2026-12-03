use anchor_lang::prelude::*;
use vega_compliance_reader::{is_settable_level, is_valid_case_id, CaseId};

use crate::constants::{
    ACCOUNT_VERSION, REGISTRY_CONFIG_SEED, RESTRICTION_SEED, RESTRICTION_VERSION,
};
use crate::errors::RegistryError;
use crate::events::RestrictionSet;
use crate::state::{RegistryConfig, Restriction};

#[derive(Accounts)]
#[instruction(wallet: Pubkey)]
pub struct SetRestriction<'info> {
    /// The compliance authority, checked before the record is touched.
    #[account(
        constraint = registry_config.compliance_authority != Pubkey::default()
            @ RegistryError::NoComplianceAuthority,
        address = registry_config.compliance_authority
            @ RegistryError::UnauthorizedComplianceAuthority,
    )]
    pub compliance_authority: Signer<'info>,

    /// Pays a new record's rent (may be the compliance authority).
    #[account(mut)]
    pub payer: Signer<'info>,

    #[account(
        seeds = [REGISTRY_CONFIG_SEED],
        bump = registry_config.bump,
        constraint = registry_config.version == ACCOUNT_VERSION
            @ RegistryError::UnsupportedAccountVersion,
    )]
    pub registry_config: Account<'info, RegistryConfig>,

    /// The wallet's record. Created on the first restriction; on a later one
    /// Anchor checks its owner, discriminator and size.
    #[account(
        init_if_needed,
        payer = payer,
        space = Restriction::LEN,
        seeds = [RESTRICTION_SEED, wallet.as_ref()],
        bump,
    )]
    pub restriction: Account<'info, Restriction>,

    pub system_program: Program<'info, System>,
}

/// Restricts `wallet` at `level` (FREEZE only) under `case_id`.
///
/// - The default key cannot be restricted, nor the compliance authority or
///   its nominee: the key that clears restrictions must never be able to
///   lift its own.
/// - Setting the same level and case again changes nothing and emits
///   nothing, so the admin's retries and scheduled sync are idempotent.
/// - Setting another case on a restricted wallet replaces the case and the
///   `set_*` fields; the event carries the previous case. History lives in
///   the events and the admin database.
/// - `expected_previous`: `None` creates or replaces whatever is there.
///   `Some(x)` requires an existing record holding case `x` (12015
///   otherwise), so a late retry of an older write cannot revert a newer
///   case. The identical-re-set no-op is checked first, so retrying a
///   compare-and-set that already landed succeeds.
pub fn set_restriction_handler(
    ctx: Context<SetRestriction>,
    wallet: Pubkey,
    level: u8,
    case_id: CaseId,
    expected_previous: Option<CaseId>,
) -> Result<()> {
    require!(is_settable_level(level), RegistryError::InvalidLevel);
    require!(is_valid_case_id(&case_id), RegistryError::InvalidCaseId);
    let config = &ctx.accounts.registry_config;
    require!(
        wallet != Pubkey::default()
            && wallet != config.compliance_authority
            && wallet != config.pending_compliance_authority,
        RegistryError::InvalidWallet
    );

    let record = &mut ctx.accounts.restriction;
    // A record created by this instruction reads as all zeros (version 0);
    // the program never writes version 0.
    let previous_case_id = if record.version == 0 {
        None
    } else {
        require!(
            record.version == RESTRICTION_VERSION,
            RegistryError::UnsupportedAccountVersion
        );
        require!(record.wallet == wallet, RegistryError::RestrictionMismatch);
        if record.level == level && record.case_id == case_id {
            return Ok(());
        }
        Some(record.case_id)
    };
    if let Some(expected) = expected_previous {
        require!(
            previous_case_id == Some(expected),
            RegistryError::CaseMismatch
        );
    }

    let clock = Clock::get()?;
    let authority = ctx.accounts.compliance_authority.key();
    record.set_inner(Restriction {
        version: RESTRICTION_VERSION,
        wallet,
        level,
        case_id,
        set_by: authority,
        set_slot: clock.slot,
        set_ts: clock.unix_timestamp,
        bump: ctx.bumps.restriction,
        reserved: [0; 32],
    });
    emit!(RestrictionSet {
        wallet,
        level,
        case_id,
        previous_case_id,
        authority,
        slot: clock.slot,
    });
    Ok(())
}
