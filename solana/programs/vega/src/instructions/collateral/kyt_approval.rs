//! The compliance (KYT) approval a wallet's funding deposit or withdrawal
//! needs: a message the compliance attester signed off chain for exactly
//! this action, verified by the Ed25519 precompile instruction placed right
//! before the Vega instruction and read here through the instructions
//! sysvar.
//!
//! Message (`KYT_APPROVAL_LEN` = 195 bytes, signed raw, no hashing):
//!
//! | Offset | Size | Field | Encoding |
//! |---|---|---|---|
//! | 0 | 18 | domain | `vega-kyt-approval\0` |
//! | 18 | 32 | program | Vega's program id |
//! | 50 | 1 | action | `KytAction` |
//! | 51 | 32 | owner | the wallet signing the instruction |
//! | 83 | 32 | mint | the settlement mint, or the collateral mint |
//! | 115 | 8 | amount | u64 LE, the instruction's own `amount` |
//! | 123 | 32 | token account | the deposit's source, the withdrawal's destination |
//! | 155 | 32 | action id | opaque, not checked, carried to the event |
//! | 187 | 8 | expires_at | i64 LE unix seconds |
//!
//! An approval may be used again for the identical action until it expires (nothing is consumed; each
//! use emits `KytApprovalUsed` with the same action id). The domain and program id stop its use by another
//! program, not on another cluster (the program id and mint may be the same, and the message has no cluster
//! field). Cross-cluster replay is stopped by an operational rule: each cluster has its own attester key.
use crate::errors::{ComplianceError, VegaError};
use crate::state::ProtocolConfig;
use crate::utils::ed25519::{single_inline_signature, SingleSignatureRefusal};
use anchor_lang::prelude::*;
use anchor_lang::solana_program::{
    instruction::{get_stack_height, TRANSACTION_LEVEL_STACK_HEIGHT},
    sysvar::instructions,
};

/// The approval's domain tag: no other signed Vega message starts with it.
pub const KYT_APPROVAL_DOMAIN: &[u8; 18] = b"vega-kyt-approval\0";
/// Length of an approval message.
pub const KYT_APPROVAL_LEN: usize = 195;
/// Longest an approval may still have to run when it is used: the
/// compliance service signs for 5 minutes, and the rest allows for clock
/// drift. Bounds what an attester signing over-long expiries could do.
pub const MAX_APPROVAL_SECS: i64 = 600;

const PROGRAM_AT: usize = 18;
const ACTION_AT: usize = 50;
const OWNER_AT: usize = 51;
const MINT_AT: usize = 83;
const AMOUNT_AT: usize = 115;
const TOKEN_ACCOUNT_AT: usize = 123;
/// Every byte before the action id is compared with this instruction.
const BOUND_LEN: usize = 155;
const ACTION_ID_AT: usize = 155;
const EXPIRES_AT: usize = 187;

/// The funding action an approval is for. Append-only: the byte is part of
/// the signed message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum KytAction {
    DepositQuote = 0,
    WithdrawQuote = 1,
    DepositCollateral = 2,
    WithdrawCollateral = 3,
}

/// What the instruction being run does, from its own accounts and
/// arguments: the approval must name exactly this.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ApprovalRequest {
    pub action: KytAction,
    pub owner: Pubkey,
    pub mint: Pubkey,
    pub amount: u64,
    pub token_account: Pubkey,
}

impl ApprovalRequest {
    /// The message's first `BOUND_LEN` bytes for this request.
    pub fn bound_bytes(&self) -> [u8; BOUND_LEN] {
        let mut out = [0u8; BOUND_LEN];
        out[..PROGRAM_AT].copy_from_slice(KYT_APPROVAL_DOMAIN);
        out[PROGRAM_AT..ACTION_AT].copy_from_slice(crate::ID.as_ref());
        out[ACTION_AT] = self.action as u8;
        out[OWNER_AT..MINT_AT].copy_from_slice(self.owner.as_ref());
        out[MINT_AT..AMOUNT_AT].copy_from_slice(self.mint.as_ref());
        out[AMOUNT_AT..TOKEN_ACCOUNT_AT].copy_from_slice(&self.amount.to_le_bytes());
        out[TOKEN_ACCOUNT_AT..BOUND_LEN].copy_from_slice(self.token_account.as_ref());
        out
    }
}

/// A verified approval: what the event carries beyond the request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Approval {
    pub request: ApprovalRequest,
    pub action_id: [u8; 32],
    pub expires_at: i64,
    pub attester: Pubkey,
}

impl Approval {
    /// Emits `KytApprovalUsed`; call once, after the instruction's own work.
    pub fn emit_used(&self, trader_account: Pubkey) -> Result<()> {
        emit!(crate::events::KytApprovalUsed {
            action: self.request.action as u8,
            owner: self.request.owner,
            trader_account,
            mint: self.request.mint,
            amount: self.request.amount,
            token_account: self.request.token_account,
            action_id: self.action_id,
            expires_at: self.expires_at,
            attester: self.attester,
            slot: Clock::get()?.slot,
        });
        Ok(())
    }
}

/// Requires the instruction right before this one to be the attester's
/// Ed25519 verification of an approval for exactly `request`, unexpired and
/// not running longer than `MAX_APPROVAL_SECS`, and this instruction to be
/// at the transaction's top level. Reads nothing but the instructions sysvar
/// (through the checked loaders, which refuse any other account) and the
/// config; writes nothing, so it runs before any other state change.
pub fn require_approval(
    instructions_sysvar: &AccountInfo,
    config: &ProtocolConfig,
    request: &ApprovalRequest,
    now: i64,
) -> Result<Approval> {
    let current = instructions::load_current_index_checked(instructions_sysvar)?;
    let top = instructions::load_instruction_at_checked(usize::from(current), instructions_sysvar)?;
    // Under a CPI `current` is the outer top-level instruction, so the one
    // before it would belong to another flow; the program check alone cannot
    // see a self-CPI, the stack height does.
    require!(
        top.program_id == crate::ID && get_stack_height() == TRANSACTION_LEVEL_STACK_HEIGHT,
        ComplianceError::ApprovalNotTopLevel
    );
    // Exactly the previous instruction: never a client-supplied index or a
    // search, so no other Ed25519 instruction in the transaction counts and
    // one approval instruction never serves two Vega instructions.
    let previous = current
        .checked_sub(1)
        .ok_or_else(|| error!(ComplianceError::ApprovalMissing))?;
    let ix = instructions::load_instruction_at_checked(usize::from(previous), instructions_sysvar)?;
    verify_approval_instruction(&ix, &config.compliance_attester, request, now)
}

/// The compliance accounts every KYT-gated instruction (the USDaf deposit
/// and withdrawal, the collateral deposit and withdrawal) names: the
/// protocol config (its attester), the instructions sysvar and the owner
/// wallet's restriction record, each already bound by its context.
pub(crate) struct KytAccounts<'a, 'info> {
    pub(crate) config: &'a ProtocolConfig,
    pub(crate) instructions_sysvar: &'a AccountInfo<'info>,
    pub(crate) restriction: &'a AccountInfo<'info>,
}

impl KytAccounts<'_, '_> {
    /// Both compliance checks, run first in the handler, before every other
    /// check and any write: the wallet's registry entry
    /// (`restriction::require_unrestricted`, for `request.owner`), then the
    /// approval for exactly `request` (`require_approval`). A restricted
    /// wallet is refused (`WalletRestricted`) even with a valid approval.
    pub(crate) fn require(&self, request: &ApprovalRequest, now: i64) -> Result<Approval> {
        crate::state::restriction::require_unrestricted(self.restriction, &request.owner)?;
        require_approval(self.instructions_sysvar, self.config, request, now)
    }
}

/// The checks on the Ed25519 instruction itself, in order: the program
/// (`ApprovalMissing`), the single inline layout (`ApprovalLayout`), the
/// signer (`ApprovalSigner`, also while no attester is set), the bound
/// fields (`ApprovalMismatch`), the expiry (`ApprovalExpired`) and its
/// distance (`ApprovalTooLong`).
pub(crate) fn verify_approval_instruction(
    ix: &anchor_lang::solana_program::instruction::Instruction,
    attester: &Pubkey,
    request: &ApprovalRequest,
    now: i64,
) -> Result<Approval> {
    let (signer, message) =
        single_inline_signature(ix, KYT_APPROVAL_LEN).map_err(|refusal| match refusal {
            SingleSignatureRefusal::NotEd25519 => error!(ComplianceError::ApprovalMissing),
            SingleSignatureRefusal::Layout => error!(ComplianceError::ApprovalLayout),
        })?;
    require!(
        *attester != Pubkey::default() && signer == *attester,
        ComplianceError::ApprovalSigner
    );
    require!(
        message[..BOUND_LEN] == request.bound_bytes(),
        ComplianceError::ApprovalMismatch
    );
    let mut action_id = [0u8; 32];
    action_id.copy_from_slice(&message[ACTION_ID_AT..EXPIRES_AT]);
    let mut expires = [0u8; 8];
    expires.copy_from_slice(&message[EXPIRES_AT..KYT_APPROVAL_LEN]);
    let expires_at = i64::from_le_bytes(expires);
    require!(now <= expires_at, ComplianceError::ApprovalExpired);
    let latest = now
        .checked_add(MAX_APPROVAL_SECS)
        .ok_or_else(|| error!(VegaError::MathOverflow))?;
    require!(expires_at <= latest, ComplianceError::ApprovalTooLong);
    Ok(Approval {
        request: *request,
        action_id,
        expires_at,
        attester: signer,
    })
}

#[cfg(test)]
mod tests;
