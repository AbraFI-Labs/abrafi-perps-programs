//! Token program, mint and token-account checks without `anchor-spl`
//! `Interface<…>` types (an open question): accounts arrive as `AccountInfo`
//! and are checked here by owner, length and fixed field offsets, the same
//! approach as Vega's `spl.rs`.
//!
//! Token-2022 extension policy (PROPOSED): a mint with any extension not
//! on `ALLOWED_MINT_EXTENSIONS` is refused, and that list starts empty. A
//! token account may carry only `ImmutableOwner`, which only stops the
//! account owner from changing. Every transfer still measures the received
//! amount, balance before and after (`transfer_checked_exact`).

use anchor_lang::prelude::*;
use anchor_lang::solana_program::{
    instruction::{AccountMeta, Instruction},
    program::{invoke, invoke_signed},
};

use crate::errors::LiquidityError;

/// SPL Token program (`TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA`).
pub const SPL_TOKEN_PROGRAM_ID: Pubkey =
    anchor_lang::pubkey!("TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA");
/// SPL Token-2022 program (`TokenzQdBNbLqP5VEhdkAS6EPFLC1PHnBqCXEpPxuEb`).
pub const SPL_TOKEN_2022_PROGRAM_ID: Pubkey =
    anchor_lang::pubkey!("TokenzQdBNbLqP5VEhdkAS6EPFLC1PHnBqCXEpPxuEb");

/// Packed sizes of the base SPL layouts.
pub const MINT_LEN: usize = 82;
pub const TOKEN_ACCOUNT_LEN: usize = 165;
/// Token-2022 puts its account-type byte right after the 165-byte base, for
/// mints too (mints are zero-padded up to it).
const ACCOUNT_TYPE_OFFSET: usize = TOKEN_ACCOUNT_LEN;
const ACCOUNT_TYPE_MINT: u8 = 1;
const ACCOUNT_TYPE_ACCOUNT: u8 = 2;

/// Token-2022 `ExtensionType` values this program names.
pub const EXT_UNINITIALIZED: u16 = 0;
pub const EXT_TRANSFER_FEE_CONFIG: u16 = 1;
pub const EXT_IMMUTABLE_OWNER: u16 = 7;
pub const EXT_TRANSFER_HOOK: u16 = 14;
pub const EXT_PERMANENT_DELEGATE: u16 = 12;

/// Mint extensions accepted. Empty: every Token-2022 mint extension needs an
/// approved decision before it is added here.
pub const ALLOWED_MINT_EXTENSIONS: &[u16] = &[];
/// Token-account extensions accepted.
pub const ALLOWED_ACCOUNT_EXTENSIONS: &[u16] = &[EXT_IMMUTABLE_OWNER];

/// Token account `state` byte values.
pub const ACCOUNT_STATE_INITIALIZED: u8 = 1;

/// Token instruction tags (the same in SPL Token and Token-2022).
const TRANSFER_CHECKED_TAG: u8 = 12;
const INITIALIZE_ACCOUNT3_TAG: u8 = 18;

/// Base token-account field offsets.
const AMOUNT_OFFSET: usize = 64;
const DELEGATE_OFFSET: usize = 72;
const STATE_OFFSET: usize = 108;
const DELEGATED_AMOUNT_OFFSET: usize = 121;

/// True for the two token programs this program accepts.
pub fn is_spl_token_program(program_id: &Pubkey) -> bool {
    *program_id == SPL_TOKEN_PROGRAM_ID || *program_id == SPL_TOKEN_2022_PROGRAM_ID
}

pub fn require_token_program(program_id: &Pubkey) -> Result<()> {
    require!(
        is_spl_token_program(program_id),
        LiquidityError::InvalidTokenProgram
    );
    Ok(())
}

/// Base mint fields this program reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MintInfo {
    pub decimals: u8,
}

/// Base token-account fields this program reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TokenAccountInfo {
    pub mint: Pubkey,
    pub owner: Pubkey,
    pub amount: u64,
    pub state: u8,
    /// `None` when the account has no delegate.
    pub delegate: Option<Pubkey>,
    pub delegated_amount: u64,
}

impl TokenAccountInfo {
    /// Refuses unless `delegate` may move at least `min` from this account.
    pub fn require_delegate(&self, delegate: &Pubkey, min: u64) -> Result<()> {
        require!(
            self.delegate == Some(*delegate) && self.delegated_amount >= min,
            LiquidityError::DelegateMissing
        );
        Ok(())
    }
}

fn pubkey_at(data: &[u8], off: usize) -> Pubkey {
    Pubkey::new_from_array(data[off..off + 32].try_into().unwrap())
}

/// Token-2022 extension types in a TLV area, in order. Malformed TLV is an
/// error, not an empty list.
pub fn extension_types(tlv: &[u8], malformed: LiquidityError) -> Result<Vec<u16>> {
    let mut types = Vec::new();
    let mut at = 0usize;
    // A trailing fragment shorter than a TLV header is padding.
    while at + 4 <= tlv.len() {
        let ty = u16::from_le_bytes([tlv[at], tlv[at + 1]]);
        if ty == EXT_UNINITIALIZED {
            break;
        }
        let len = u16::from_le_bytes([tlv[at + 2], tlv[at + 3]]) as usize;
        let end = at
            .checked_add(4)
            .and_then(|v| v.checked_add(len))
            .ok_or(malformed)?;
        if end > tlv.len() {
            return Err(error!(malformed));
        }
        types.push(ty);
        at = end;
    }
    Ok(types)
}

/// Parses a mint's data and applies the extension policy. `token_program` is
/// the account's owner, already checked by the caller.
pub fn parse_mint(data: &[u8], token_program: &Pubkey) -> Result<MintInfo> {
    require_token_program(token_program)?;
    require!(data.len() >= MINT_LEN, LiquidityError::InvalidMint);
    // is_initialized
    require!(data[45] == 1, LiquidityError::InvalidMint);
    if data.len() > MINT_LEN {
        // Only Token-2022 mints are longer than the base layout, and only as
        // padding + account type + TLV extensions.
        require!(
            *token_program == SPL_TOKEN_2022_PROGRAM_ID,
            LiquidityError::InvalidMint
        );
        require!(
            data.len() > ACCOUNT_TYPE_OFFSET,
            LiquidityError::InvalidMint
        );
        require!(
            data[MINT_LEN..ACCOUNT_TYPE_OFFSET].iter().all(|b| *b == 0),
            LiquidityError::InvalidMint
        );
        require!(
            data[ACCOUNT_TYPE_OFFSET] == ACCOUNT_TYPE_MINT,
            LiquidityError::InvalidMint
        );
        for ty in extension_types(
            &data[ACCOUNT_TYPE_OFFSET + 1..],
            LiquidityError::InvalidMint,
        )? {
            require!(
                ALLOWED_MINT_EXTENSIONS.contains(&ty),
                LiquidityError::UnsupportedMintExtension
            );
        }
    }
    Ok(MintInfo { decimals: data[44] })
}

/// Parses a token account's data and applies the account-extension policy.
pub fn parse_token_account(data: &[u8], token_program: &Pubkey) -> Result<TokenAccountInfo> {
    require_token_program(token_program)?;
    require!(
        data.len() >= TOKEN_ACCOUNT_LEN,
        LiquidityError::InvalidTokenAccount
    );
    if data.len() > TOKEN_ACCOUNT_LEN {
        require!(
            *token_program == SPL_TOKEN_2022_PROGRAM_ID,
            LiquidityError::InvalidTokenAccount
        );
        require!(
            data[ACCOUNT_TYPE_OFFSET] == ACCOUNT_TYPE_ACCOUNT,
            LiquidityError::InvalidTokenAccount
        );
        for ty in extension_types(
            &data[ACCOUNT_TYPE_OFFSET + 1..],
            LiquidityError::InvalidTokenAccount,
        )? {
            require!(
                ALLOWED_ACCOUNT_EXTENSIONS.contains(&ty),
                LiquidityError::InvalidTokenAccount
            );
        }
    }
    // COption<Pubkey>: a 4-byte tag (0 none, 1 some), then the key.
    let delegate = match u32::from_le_bytes(
        data[DELEGATE_OFFSET..DELEGATE_OFFSET + 4]
            .try_into()
            .unwrap(),
    ) {
        0 => None,
        1 => Some(pubkey_at(data, DELEGATE_OFFSET + 4)),
        _ => return Err(error!(LiquidityError::InvalidTokenAccount)),
    };
    Ok(TokenAccountInfo {
        mint: pubkey_at(data, 0),
        owner: pubkey_at(data, 32),
        amount: u64_at(data, AMOUNT_OFFSET),
        state: data[STATE_OFFSET],
        delegate,
        delegated_amount: u64_at(data, DELEGATED_AMOUNT_OFFSET),
    })
}

fn u64_at(data: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(data[off..off + 8].try_into().unwrap())
}

/// Checks an `AccountInfo` is a mint of `token_program` and returns it.
pub fn load_mint(mint: &AccountInfo, token_program: &Pubkey) -> Result<MintInfo> {
    require_token_program(token_program)?;
    require!(mint.owner == token_program, LiquidityError::InvalidMint);
    parse_mint(&mint.try_borrow_data()?, token_program)
}

/// Checks an `AccountInfo` is a token account of `token_program` for `mint`,
/// in any state (initialised or frozen), and returns it. Callers that move
/// tokens use `load_token_account`; this one lets `preflight` report a frozen
/// account as its own refusal.
pub fn read_token_account(
    account: &AccountInfo,
    token_program: &Pubkey,
    mint: &Pubkey,
) -> Result<TokenAccountInfo> {
    require_token_program(token_program)?;
    require!(
        account.owner == token_program,
        LiquidityError::InvalidTokenAccount
    );
    let info = parse_token_account(&account.try_borrow_data()?, token_program)?;
    require!(info.mint == *mint, LiquidityError::InvalidTokenAccount);
    Ok(info)
}

/// Checks an `AccountInfo` is an initialised (not frozen) token account of
/// `token_program` for `mint`, and returns it.
pub fn load_token_account(
    account: &AccountInfo,
    token_program: &Pubkey,
    mint: &Pubkey,
) -> Result<TokenAccountInfo> {
    let info = read_token_account(account, token_program, mint)?;
    require!(
        info.state == ACCOUNT_STATE_INITIALIZED,
        LiquidityError::InvalidTokenAccount
    );
    Ok(info)
}

/// The `amount` field of a token account already checked by the caller.
pub fn token_amount(account: &AccountInfo) -> Result<u64> {
    let data = account.try_borrow_data()?;
    require!(
        data.len() >= TOKEN_ACCOUNT_LEN,
        LiquidityError::InvalidTokenAccount
    );
    Ok(u64_at(&data, AMOUNT_OFFSET))
}

/// `TransferChecked` instruction data: tag, amount, decimals.
pub fn transfer_checked_data(amount: u64, decimals: u8) -> Vec<u8> {
    let mut data = Vec::with_capacity(10);
    data.push(TRANSFER_CHECKED_TAG);
    data.extend_from_slice(&amount.to_le_bytes());
    data.push(decimals);
    data
}

/// Moves exactly `amount` from `from` to `to` with `TransferChecked`, signed
/// by `authority` (the owner or a delegate of `from`); PDA authorities pass
/// their seeds. Hand-encoded rather than through `anchor-spl` interfaces.
///
/// The destination's balance is measured before and after, and anything
/// other than exactly `amount` received is refused. Allowed mints carry no
/// fee or hook extension, so this holds today; the check keeps it true if a
/// mint ever changes.
#[allow(clippy::too_many_arguments)]
pub fn transfer_checked_exact<'info>(
    token_program: &AccountInfo<'info>,
    from: &AccountInfo<'info>,
    mint: &AccountInfo<'info>,
    to: &AccountInfo<'info>,
    authority: &AccountInfo<'info>,
    amount: u64,
    decimals: u8,
    signer_seeds: &[&[&[u8]]],
) -> Result<()> {
    require_token_program(token_program.key)?;
    require!(amount > 0, LiquidityError::ZeroAmount);
    // A self-transfer would "receive" nothing; refuse it by name.
    require_keys_neq!(from.key(), to.key(), LiquidityError::DuplicateAccount);
    let before = token_amount(to)?;
    let ix = Instruction {
        program_id: token_program.key(),
        accounts: vec![
            AccountMeta::new(from.key(), false),
            AccountMeta::new_readonly(mint.key(), false),
            AccountMeta::new(to.key(), false),
            AccountMeta::new_readonly(authority.key(), true),
        ],
        data: transfer_checked_data(amount, decimals),
    };
    let infos = [
        from.clone(),
        mint.clone(),
        to.clone(),
        authority.clone(),
        token_program.clone(),
    ];
    if signer_seeds.is_empty() {
        invoke(&ix, &infos)?;
    } else {
        invoke_signed(&ix, &infos, signer_seeds)?;
    }
    let after = token_amount(to)?;
    let received = after
        .checked_sub(before)
        .ok_or(LiquidityError::TransferAmountMismatch)?;
    require!(received == amount, LiquidityError::TransferAmountMismatch);
    Ok(())
}

/// Initialises `account` (already allocated at `TOKEN_ACCOUNT_LEN` bytes and
/// owned by `token_program`) as a token account of `mint` owned by `owner`,
/// with `InitializeAccount3` (no rent sysvar, owner passed as data).
pub fn initialize_account3<'info>(
    token_program: &AccountInfo<'info>,
    account: &AccountInfo<'info>,
    mint: &AccountInfo<'info>,
    owner: &Pubkey,
) -> Result<()> {
    require_token_program(token_program.key)?;
    let mut data = Vec::with_capacity(33);
    data.push(INITIALIZE_ACCOUNT3_TAG);
    data.extend_from_slice(owner.as_ref());
    invoke(
        &Instruction {
            program_id: token_program.key(),
            accounts: vec![
                AccountMeta::new(account.key(), false),
                AccountMeta::new_readonly(mint.key(), false),
            ],
            data,
        },
        &[account.clone(), mint.clone(), token_program.clone()],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests;
