//! SPL token movement for the Vega-owned vaults.
//!
//! Until now the Vega vault ran on ledger accounting only (`VaultLedger`'s
//! `total_deposited`/`total_locked`). This module adds the actual on-chain SPL
//! token transfers into / out of the Vega-owned vault token account (owned by
//! the `[b"vault_authority"]` PDA), keeping the ledger in sync with the real
//! token balance.
//!
//! To avoid pulling the heavy `anchor-spl`/`spl-token` crates into the SBF
//! build (binary-size budget), the SPL Token `Transfer` instruction is
//! hand-encoded and dispatched via `invoke`/`invoke_signed` — the same
//! hand-rolled CPI pattern already used in `cpi.rs`. The classic SPL Token
//! account layout is parsed by pinned field offsets (unit-tested below).

use crate::constants::VAULT_AUTHORITY_SEED;
use crate::errors::VegaError;
use anchor_lang::prelude::*;
use anchor_lang::solana_program::{
    instruction::{AccountMeta, Instruction},
    program::{invoke, invoke_signed},
};

/// SPL Token program id (`TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA`).
pub const SPL_TOKEN_PROGRAM_ID: Pubkey =
    anchor_lang::pubkey!("TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA");

/// SPL Token-2022 program id (accepted by `is_spl_token_program`; the
/// transfer helpers below take classic SPL Token only).
pub const SPL_TOKEN_2022_PROGRAM_ID: Pubkey =
    anchor_lang::pubkey!("TokenzQdBNbLqP5VEhdkAS6EPFLC1PHnBqCXEpPxuEb");

/// `Transfer` instruction tag in the classic SPL Token instruction enum.
const SPL_TRANSFER_TAG: u8 = 3;

/// Classic SPL Token account field offsets (SPL `Account`, packed len 165).
const TA_MINT_OFF: usize = 0; // Pubkey
const TA_OWNER_OFF: usize = 32; // Pubkey
const TA_AMOUNT_OFF: usize = 64; // u64 LE
/// Minimum length of a classic SPL token account (Token-2022 may be longer).
pub const SPL_TOKEN_ACCOUNT_MIN_LEN: usize = 165;

/// True if `program_id` is one of the accepted SPL token programs.
pub fn is_spl_token_program(program_id: &Pubkey) -> bool {
    *program_id == SPL_TOKEN_PROGRAM_ID || *program_id == SPL_TOKEN_2022_PROGRAM_ID
}

/// Prove an account really IS an SPL
/// token account before trusting bytes parsed out of it by fixed offset.
///
/// The `token_account_*` decoders below take only `&[u8]`, so by construction
/// they cannot check ownership — any 165+ byte account will decode into a
/// plausible-looking mint/owner/amount. Callers were validating
/// mint/owner/amount BEFORE establishing that the account belongs to a token
/// program at all.
///
/// Impact is defense-in-depth (the subsequent token-program CPI would reject a
/// forged account and roll back atomically) with ONE exception that is not
/// defense-in-depth: `withdraw_from_vault_spl` uses the parsed `amount` as a
/// solvency check (`token_account_amount(&data)? >= amount`). A read that is
/// only validated by a later CPI is not a valid basis for a balance assertion,
/// so bind ownership explicitly here.
///
/// Checks: the passed token program is one we accept, AND the account is owned
/// by that program. Returns the account data borrow guard's contents length
/// check to the existing decoders.
pub fn require_token_account_owned_by(account: &AccountInfo, token_program: &Pubkey) -> Result<()> {
    require!(
        is_spl_token_program(token_program),
        VegaError::InvalidTokenAccount
    );
    require!(
        account.owner == token_program,
        VegaError::InvalidTokenAccount
    );
    Ok(())
}

fn rd_pubkey(data: &[u8], off: usize) -> Result<Pubkey> {
    let s = data
        .get(off..off + 32)
        .ok_or_else(|| error!(VegaError::InvalidTokenAccount))?; // Lazy: same error.
    let mut b = [0u8; 32];
    b.copy_from_slice(s);
    Ok(Pubkey::new_from_array(b))
}

/// Decode the `mint` of a classic SPL token account from its raw data.
pub fn token_account_mint(data: &[u8]) -> Result<Pubkey> {
    require!(
        data.len() >= SPL_TOKEN_ACCOUNT_MIN_LEN,
        VegaError::InvalidTokenAccount
    );
    rd_pubkey(data, TA_MINT_OFF)
}

/// Decode the `owner` of a classic SPL token account from its raw data.
pub fn token_account_owner(data: &[u8]) -> Result<Pubkey> {
    require!(
        data.len() >= SPL_TOKEN_ACCOUNT_MIN_LEN,
        VegaError::InvalidTokenAccount
    );
    rd_pubkey(data, TA_OWNER_OFF)
}

/// Decode the `amount` (raw token units) of a classic SPL token account.
pub fn token_account_amount(data: &[u8]) -> Result<u64> {
    require!(
        data.len() >= SPL_TOKEN_ACCOUNT_MIN_LEN,
        VegaError::InvalidTokenAccount
    );
    let s = &data[TA_AMOUNT_OFF..TA_AMOUNT_OFF + 8];
    let mut b = [0u8; 8];
    b.copy_from_slice(s);
    Ok(u64::from_le_bytes(b))
}

/// Encode the data buffer for an SPL Token `Transfer(amount)` instruction.
pub fn encode_transfer_data(amount: u64) -> Vec<u8> {
    let mut data = Vec::with_capacity(9);
    data.push(SPL_TRANSFER_TAG);
    data.extend_from_slice(&amount.to_le_bytes());
    data
}

/// CPI an SPL Token `Transfer` where the authority is a plain signer (e.g. the
/// trader depositing from their own ATA into the vault token account).
pub fn spl_transfer<'info>(
    token_program: &AccountInfo<'info>,
    source: &AccountInfo<'info>,
    destination: &AccountInfo<'info>,
    authority: &AccountInfo<'info>,
    amount: u64,
) -> Result<()> {
    // Classic SPL Token only: a Token-2022 mint could take a transfer fee or
    // run a hook, so the amount received might not equal `amount`.
    require!(
        token_program.key() == SPL_TOKEN_PROGRAM_ID,
        VegaError::InvalidTokenProgram
    );
    let ix = Instruction {
        program_id: token_program.key(),
        accounts: vec![
            AccountMeta::new(source.key(), false),
            AccountMeta::new(destination.key(), false),
            AccountMeta::new_readonly(authority.key(), true),
        ],
        data: encode_transfer_data(amount),
    };
    invoke(
        &ix,
        &[source.clone(), destination.clone(), authority.clone()],
    )?;
    Ok(())
}

/// CPI an SPL Token `Transfer` where the authority is the vault_authority PDA,
/// signed via `[b"vault_authority", bump]` seeds (vault -> trader withdrawal).
pub fn spl_transfer_signed<'info>(
    token_program: &AccountInfo<'info>,
    source: &AccountInfo<'info>,
    destination: &AccountInfo<'info>,
    authority: &AccountInfo<'info>,
    amount: u64,
    vault_authority_bump: u8,
) -> Result<()> {
    // Classic SPL Token only: a Token-2022 mint could take a transfer fee or
    // run a hook, so the amount received might not equal `amount`.
    require!(
        token_program.key() == SPL_TOKEN_PROGRAM_ID,
        VegaError::InvalidTokenProgram
    );
    let ix = Instruction {
        program_id: token_program.key(),
        accounts: vec![
            AccountMeta::new(source.key(), false),
            AccountMeta::new(destination.key(), false),
            AccountMeta::new_readonly(authority.key(), true),
        ],
        data: encode_transfer_data(amount),
    };
    let seeds: &[&[u8]] = &[VAULT_AUTHORITY_SEED, &[vault_authority_bump]];
    invoke_signed(
        &ix,
        &[source.clone(), destination.clone(), authority.clone()],
        &[seeds],
    )?;
    Ok(())
}

/// `Approve` tag in the SPL Token instruction enum.
const SPL_APPROVE_TAG: u8 = 4;

/// CPI an SPL Token `Approve` of `amount` to `delegate` on a vault owned by
/// the vault_authority PDA (signed via `[b"vault_authority", bump]`). Used
/// only to let vega-liquidity pull exactly one debt repayment; the transfer
/// that spends the whole allowance clears the delegate.
pub fn spl_approve_signed<'info>(
    token_program: &AccountInfo<'info>,
    source: &AccountInfo<'info>,
    delegate: &AccountInfo<'info>,
    authority: &AccountInfo<'info>,
    amount: u64,
    vault_authority_bump: u8,
) -> Result<()> {
    require!(
        token_program.key() == SPL_TOKEN_PROGRAM_ID,
        VegaError::InvalidTokenProgram
    );
    let mut data = Vec::with_capacity(9);
    data.push(SPL_APPROVE_TAG);
    data.extend_from_slice(&amount.to_le_bytes());
    let ix = Instruction {
        program_id: token_program.key(),
        accounts: vec![
            AccountMeta::new(source.key(), false),
            AccountMeta::new_readonly(delegate.key(), false),
            AccountMeta::new_readonly(authority.key(), true),
        ],
        data,
    };
    let seeds: &[&[u8]] = &[VAULT_AUTHORITY_SEED, &[vault_authority_bump]];
    invoke_signed(
        &ix,
        &[source.clone(), delegate.clone(), authority.clone()],
        &[seeds],
    )?;
    Ok(())
}

/// The delegate of an SPL token account (`None` when unset).
pub fn token_account_delegate(data: &[u8]) -> Result<Option<Pubkey>> {
    require!(data.len() >= 108, VegaError::InvalidTokenAccount);
    // Fixed offsets inside the length checked above.
    let mut tag = [0u8; 4];
    tag.copy_from_slice(&data[72..76]);
    let mut key = [0u8; 32];
    key.copy_from_slice(&data[76..108]);
    Ok((u32::from_le_bytes(tag) != 0).then(|| Pubkey::new_from_array(key)))
}

/// `TransferChecked` tag in the SPL Token instruction enum.
const SPL_TRANSFER_CHECKED_TAG: u8 = 12;
/// `CloseAccount` tag in the SPL Token instruction enum.
const SPL_CLOSE_ACCOUNT_TAG: u8 = 9;
/// `InitializeAccount3` tag; the owner is passed as data, not as an account.
const SPL_INITIALIZE_ACCOUNT3_TAG: u8 = 18;

/// Encode the data buffer for `TransferChecked(amount, decimals)`. The token
/// program refuses the transfer unless `decimals` equals the mint's.
pub fn encode_transfer_checked_data(amount: u64, decimals: u8) -> Vec<u8> {
    let mut data = Vec::with_capacity(10);
    data.push(SPL_TRANSFER_CHECKED_TAG);
    data.extend_from_slice(&amount.to_le_bytes());
    data.push(decimals);
    data
}

/// Encode the data buffer for `InitializeAccount3(owner)`.
pub fn encode_initialize_account3_data(owner: &Pubkey) -> Vec<u8> {
    let mut data = Vec::with_capacity(33);
    data.push(SPL_INITIALIZE_ACCOUNT3_TAG);
    data.extend_from_slice(owner.as_ref());
    data
}

// Takes the program id from the caller's account unchecked; both public wrappers
// pin it to classic SPL Token before building the CPI.
fn transfer_checked_ix(
    token_program: &AccountInfo,
    source: &AccountInfo,
    mint: &AccountInfo,
    destination: &AccountInfo,
    authority: &AccountInfo,
    amount: u64,
    decimals: u8,
) -> Instruction {
    Instruction {
        program_id: token_program.key(),
        accounts: vec![
            AccountMeta::new(source.key(), false),
            AccountMeta::new_readonly(mint.key(), false),
            AccountMeta::new(destination.key(), false),
            AccountMeta::new_readonly(authority.key(), true),
        ],
        data: encode_transfer_checked_data(amount, decimals),
    }
}

/// CPI `TransferChecked` signed by a plain signer (a trader depositing from
/// their own token account). Classic SPL Token only.
pub fn transfer_checked<'info>(
    token_program: &AccountInfo<'info>,
    source: &AccountInfo<'info>,
    mint: &AccountInfo<'info>,
    destination: &AccountInfo<'info>,
    authority: &AccountInfo<'info>,
    amount: u64,
    decimals: u8,
) -> Result<()> {
    require_keys_eq!(
        token_program.key(),
        SPL_TOKEN_PROGRAM_ID,
        VegaError::InvalidTokenProgram
    );
    let ix = transfer_checked_ix(
        token_program,
        source,
        mint,
        destination,
        authority,
        amount,
        decimals,
    );
    invoke(
        &ix,
        &[
            source.clone(),
            mint.clone(),
            destination.clone(),
            authority.clone(),
        ],
    )?;
    Ok(())
}

/// CPI `TransferChecked` out of a vault owned by the `[b"vault_authority"]`
/// PDA, signed with its seeds. Classic SPL Token only.
pub fn transfer_checked_signed<'info>(
    token_program: &AccountInfo<'info>,
    source: &AccountInfo<'info>,
    mint: &AccountInfo<'info>,
    destination: &AccountInfo<'info>,
    authority: &AccountInfo<'info>,
    amount: u64,
    decimals: u8,
    vault_authority_bump: u8,
) -> Result<()> {
    require_keys_eq!(
        token_program.key(),
        SPL_TOKEN_PROGRAM_ID,
        VegaError::InvalidTokenProgram
    );
    let ix = transfer_checked_ix(
        token_program,
        source,
        mint,
        destination,
        authority,
        amount,
        decimals,
    );
    let seeds: &[&[u8]] = &[VAULT_AUTHORITY_SEED, &[vault_authority_bump]];
    invoke_signed(
        &ix,
        &[
            source.clone(),
            mint.clone(),
            destination.clone(),
            authority.clone(),
        ],
        &[seeds],
    )?;
    Ok(())
}

/// CPI `CloseAccount` on an empty vault owned by the `[b"vault_authority"]`
/// PDA; its lamports go to `destination`. Classic SPL Token only.
/// `transfer_checked` out of an account owned by a program PDA other than
/// the vault authority, signed with that PDA's `seeds` (bump included).
/// Classic SPL Token only.
#[allow(clippy::too_many_arguments)]
pub fn transfer_checked_signed_by<'info>(
    token_program: &AccountInfo<'info>,
    source: &AccountInfo<'info>,
    mint: &AccountInfo<'info>,
    destination: &AccountInfo<'info>,
    authority: &AccountInfo<'info>,
    amount: u64,
    decimals: u8,
    seeds: &[&[u8]],
) -> Result<()> {
    require_keys_eq!(
        token_program.key(),
        SPL_TOKEN_PROGRAM_ID,
        VegaError::InvalidTokenProgram
    );
    let ix = transfer_checked_ix(
        token_program,
        source,
        mint,
        destination,
        authority,
        amount,
        decimals,
    );
    invoke_signed(
        &ix,
        &[
            source.clone(),
            mint.clone(),
            destination.clone(),
            authority.clone(),
        ],
        &[seeds],
    )?;
    Ok(())
}

pub fn close_account_signed<'info>(
    token_program: &AccountInfo<'info>,
    account: &AccountInfo<'info>,
    destination: &AccountInfo<'info>,
    authority: &AccountInfo<'info>,
    vault_authority_bump: u8,
) -> Result<()> {
    require_keys_eq!(
        token_program.key(),
        SPL_TOKEN_PROGRAM_ID,
        VegaError::InvalidTokenProgram
    );
    let ix = Instruction {
        program_id: token_program.key(),
        accounts: vec![
            AccountMeta::new(account.key(), false),
            AccountMeta::new(destination.key(), false),
            AccountMeta::new_readonly(authority.key(), true),
        ],
        data: vec![SPL_CLOSE_ACCOUNT_TAG],
    };
    let seeds: &[&[u8]] = &[VAULT_AUTHORITY_SEED, &[vault_authority_bump]];
    invoke_signed(
        &ix,
        &[account.clone(), destination.clone(), authority.clone()],
        &[seeds],
    )?;
    Ok(())
}

/// A transfer of `amount` out of `source` into `destination` moved exactly
/// that amount on both sides, read before and after the CPI
/// (`SettlementError::FeeTransferMismatch`). A backstop: the paths that use
/// it accept only classic SPL Token, whose transfers always move the exact
/// amount; it refuses a mint or program whose transfer moves another amount
/// (a transfer fee or hook).
pub(crate) fn require_exact_transfer(
    source: (u64, u64),
    destination: (u64, u64),
    amount: u64,
) -> Result<()> {
    let (source_before, source_after) = source;
    let (destination_before, destination_after) = destination;
    require!(
        source_before.checked_sub(source_after) == Some(amount)
            && destination_after.checked_sub(destination_before) == Some(amount),
        crate::errors::SettlementError::FeeTransferMismatch
    );
    Ok(())
}

#[cfg(test)]
mod checked_tests {
    use super::*;

    /// The exact-transfer backstop: both sides moved `amount`, or
    /// `FeeTransferMismatch` (a fee taken on the way, a short debit, a
    /// destination that received more, a balance that went the wrong way).
    #[test]
    fn exact_transfer_or_fee_transfer_mismatch() {
        let mismatch: anchor_lang::error::Error =
            crate::errors::SettlementError::FeeTransferMismatch.into();
        require_exact_transfer((100, 60), (5, 45), 40).unwrap();
        require_exact_transfer((0, 0), (0, 0), 0).unwrap();
        for (source, destination) in [
            ((100, 60), (5, 44)),  // a transfer fee: one atom short
            ((100, 61), (5, 45)),  // the source debited one atom less
            ((100, 60), (5, 46)),  // the destination got one more
            ((60, 100), (5, 45)),  // the source grew
            ((100, 60), (45, 5)),  // the destination shrank
        ] {
            assert_eq!(
                require_exact_transfer(source, destination, 40).unwrap_err(),
                mismatch
            );
        }
    }

    #[test]
    fn transfer_checked_data_is_tag_amount_decimals() {
        let d = encode_transfer_checked_data(0x0102_0304_0506_0708, 9);
        assert_eq!(d, vec![12, 8, 7, 6, 5, 4, 3, 2, 1, 9]);
    }

    #[test]
    fn initialize_account3_data_is_tag_then_owner() {
        let owner = Pubkey::new_from_array([7; 32]);
        let d = encode_initialize_account3_data(&owner);
        assert_eq!(d.len(), 33);
        assert_eq!(d[0], 18);
        assert_eq!(&d[1..], owner.as_ref());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_token_account(mint: &Pubkey, owner: &Pubkey, amount: u64) -> Vec<u8> {
        let mut d = vec![0u8; SPL_TOKEN_ACCOUNT_MIN_LEN];
        d[TA_MINT_OFF..TA_MINT_OFF + 32].copy_from_slice(mint.as_ref());
        d[TA_OWNER_OFF..TA_OWNER_OFF + 32].copy_from_slice(owner.as_ref());
        d[TA_AMOUNT_OFF..TA_AMOUNT_OFF + 8].copy_from_slice(&amount.to_le_bytes());
        d
    }

    #[test]
    fn test_decode_token_account_fields() {
        let mint = Pubkey::new_from_array([0x11; 32]);
        let owner = Pubkey::new_from_array([0x22; 32]);
        let d = build_token_account(&mint, &owner, 123_456_789);
        assert_eq!(token_account_mint(&d).unwrap(), mint);
        assert_eq!(token_account_owner(&d).unwrap(), owner);
        assert_eq!(token_account_amount(&d).unwrap(), 123_456_789);
    }

    #[test]
    fn test_decode_rejects_short_buffer() {
        let d = vec![0u8; 64];
        assert!(token_account_mint(&d).is_err());
        assert!(token_account_owner(&d).is_err());
        assert!(token_account_amount(&d).is_err());
    }

    #[test]
    fn test_encode_transfer_data_layout() {
        let d = encode_transfer_data(1_000_000);
        assert_eq!(d[0], SPL_TRANSFER_TAG);
        assert_eq!(d.len(), 9);
        let mut b = [0u8; 8];
        b.copy_from_slice(&d[1..9]);
        assert_eq!(u64::from_le_bytes(b), 1_000_000);
    }

    #[test]
    fn test_is_spl_token_program() {
        assert!(is_spl_token_program(&SPL_TOKEN_PROGRAM_ID));
        assert!(is_spl_token_program(&SPL_TOKEN_2022_PROGRAM_ID));
        assert!(!is_spl_token_program(&Pubkey::new_from_array([0x99; 32])));
    }

    /// Both plain `Transfer` helpers refuse Token-2022 (and any other
    /// program) before building a CPI.
    #[test]
    fn transfer_helpers_accept_only_classic_spl_token() {
        let code = |r: Result<()>| match r {
            Err(anchor_lang::error::Error::AnchorError(e)) => e.error_code_number,
            other => panic!("expected an Anchor error, got {other:?}"),
        };
        let expected = u32::from(VegaError::InvalidTokenProgram);
        for program in [
            SPL_TOKEN_2022_PROGRAM_ID,
            Pubkey::new_from_array([0x99; 32]),
        ] {
            let keys = [
                program,
                Pubkey::new_unique(),
                Pubkey::new_unique(),
                Pubkey::new_unique(),
            ];
            let owner = Pubkey::default();
            let mut lamports = [0u64; 4];
            let mut data: [Vec<u8>; 4] = Default::default();
            let mut infos = Vec::new();
            for ((key, l), d) in keys.iter().zip(lamports.iter_mut()).zip(data.iter_mut()) {
                infos.push(AccountInfo::new(key, false, true, l, d, &owner, false, 0));
            }
            assert_eq!(
                code(spl_transfer(&infos[0], &infos[1], &infos[2], &infos[3], 1)),
                expected
            );
            assert_eq!(
                code(spl_transfer_signed(
                    &infos[0], &infos[1], &infos[2], &infos[3], 1, 255
                )),
                expected
            );
        }
    }

    #[test]
    fn test_token_amount_zero_default() {
        let d = vec![0u8; SPL_TOKEN_ACCOUNT_MIN_LEN];
        assert_eq!(token_account_amount(&d).unwrap(), 0);
    }
}
