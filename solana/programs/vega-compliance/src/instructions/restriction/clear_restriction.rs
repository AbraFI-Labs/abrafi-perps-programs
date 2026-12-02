use anchor_lang::prelude::*;
use anchor_lang::system_program;
use vega_compliance_reader::{CaseId, Status};

use crate::constants::{ACCOUNT_VERSION, REGISTRY_CONFIG_SEED, RESTRICTION_SEED};
use crate::errors::RegistryError;
use crate::events::RestrictionCleared;
use crate::instructions::restriction::read_record;
use crate::state::RegistryConfig;

#[derive(Accounts)]
#[instruction(wallet: Pubkey)]
pub struct ClearRestriction<'info> {
    #[account(
        constraint = registry_config.compliance_authority != Pubkey::default()
            @ RegistryError::NoComplianceAuthority,
        address = registry_config.compliance_authority
            @ RegistryError::UnauthorizedComplianceAuthority,
    )]
    pub compliance_authority: Signer<'info>,

    #[account(
        seeds = [REGISTRY_CONFIG_SEED],
        bump = registry_config.bump,
        constraint = registry_config.version == ACCOUNT_VERSION
            @ RegistryError::UnsupportedAccountVersion,
    )]
    pub registry_config: Account<'info, RegistryConfig>,

    /// CHECK: the wallet's record address, bound by its seeds. Taken
    /// unchecked so that a wallet with no record gets `NotRestricted` rather
    /// than Anchor's generic not-initialised error; the handler reads it
    /// with the shared reader before closing it.
    #[account(
        mut,
        seeds = [RESTRICTION_SEED, wallet.as_ref()],
        bump,
    )]
    pub restriction: UncheckedAccount<'info>,

    /// Receives the record's rent; named by the caller. A system account, so
    /// the rent cannot be parked in a program-owned account.
    #[account(mut)]
    pub rent_receiver: SystemAccount<'info>,
}

/// Lifts `wallet`'s restriction under `expected_case_id` by closing its
/// record: "no record" is exactly "not restricted" for every reader.
///
/// - The authority cannot clear its own record: a key restricted before it
///   took the role keeps its record until a later authority clears it.
/// - The record must hold `expected_case_id`, so releasing one case (or a
///   late retry of a release) never lifts a newer case on the same wallet.
/// - Checks in order: own record (12014), no record (12010), malformed
///   record (12011 / 12012), another case (12015).
pub fn clear_restriction_handler(
    ctx: Context<ClearRestriction>,
    wallet: Pubkey,
    expected_case_id: CaseId,
) -> Result<()> {
    require!(
        wallet != ctx.accounts.registry_config.compliance_authority,
        RegistryError::OwnRecord
    );
    let record = ctx.accounts.restriction.to_account_info();
    let (level, case_id) = match read_record(&record, &wallet)? {
        Status::NotRestricted => return err!(RegistryError::NotRestricted),
        Status::Restricted { level, case_id } => (level, case_id),
    };
    require!(case_id == expected_case_id, RegistryError::CaseMismatch);

    let receiver = ctx.accounts.rent_receiver.to_account_info();
    let rent = record.lamports();
    let credited = receiver
        .lamports()
        .checked_add(rent)
        .ok_or(RegistryError::MathOverflow)?;
    **receiver.try_borrow_mut_lamports()? = credited;
    **record.try_borrow_mut_lamports()? = 0;
    record.assign(&system_program::ID);
    record.resize(0)?;

    emit!(RestrictionCleared {
        wallet,
        level: level.byte(),
        case_id,
        authority: ctx.accounts.compliance_authority.key(),
        rent_receiver: receiver.key(),
        slot: Clock::get()?.slot,
    });
    Ok(())
}
