//! Checks of the staking program's accounts on their raw bytes.
//!
//! The staking state is read only when the rate is bound (Vega's
//! `initialize_settlement_rate`): a later change to its layout cannot break
//! a read. Every read checks only the staking vault and the sUSDaf mint,
//! against the keys bound then.
//!
//! Classic SPL Token layouts: a mint is 82 bytes (`mint_authority`
//! `COption<Pubkey>` at 0, `supply` at 36, `decimals` at 44,
//! `is_initialized` at 45); a token account is 165 bytes (`mint` at 0,
//! `owner` at 32, `amount` at 64, `delegate` `COption<Pubkey>` at 72,
//! `state` at 108, `close_authority` `COption<Pubkey>` at 129).
use crate::{virtual_offset, Key, SETTLEMENT_DECIMALS};

/// The classic SPL Token program (`TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA`).
/// Token-2022 accounts are refused: the staking program uses classic SPL
/// Token for both mints and the vault.
pub const SPL_TOKEN_PROGRAM_ID: Key = [
    6, 221, 246, 225, 215, 101, 161, 147, 217, 203, 225, 70, 206, 235, 121, 172, 28, 180, 133, 237,
    95, 91, 55, 145, 58, 140, 245, 133, 126, 255, 0, 169,
];
/// The associated token account program
/// (`ATokenGPvbdGVxr1b2hvZbsiqW5xWH25efTNsLJA8knL`): the staking vault is the
/// state's associated USDaf account under it.
pub const ASSOCIATED_TOKEN_PROGRAM_ID: Key = [
    140, 151, 37, 143, 78, 36, 137, 241, 187, 61, 16, 41, 20, 142, 13, 131, 11, 90, 19, 153, 218,
    255, 16, 132, 4, 142, 123, 216, 219, 233, 248, 89,
];
pub const MINT_LEN: usize = 82;
pub const TOKEN_ACCOUNT_LEN: usize = 165;

/// The sUSDaf instance's state seed (`constants.rs` `STATE_SEED` with the
/// `susdaf-compat` feature). Other instances use another seed, so a state
/// at another seed is never accepted.
pub const SUSDAF_STATE_SEED: &[u8] = b"susdaf_state";
/// `ProgramState`: 8-byte discriminator and 319 bytes of fields.
pub const STAKING_STATE_LEN: usize = 327;
/// Anchor's discriminator of `ProgramState`: `sha256("account:ProgramState")[..8]`.
pub const STAKING_STATE_DISCRIMINATOR: [u8; 8] = [0x4d, 0xd1, 0x89, 0xe5, 0x95, 0x43, 0xa7, 0xe6];
/// `ProgramState.underlying_token_mint` (USDaf).
const STATE_UNDERLYING_MINT: usize = 145;
/// `ProgramState.liquid_staking_token_mint` (sUSDaf).
const STATE_SHARE_MINT: usize = 177;

/// Token account `state`: 1 initialised, 2 frozen.
const ACCOUNT_INITIALIZED: u8 = 1;
const ACCOUNT_FROZEN: u8 = 2;

/// A read-only view of one account.
#[derive(Clone, Copy, Debug)]
pub struct AccountView<'a> {
    pub key: &'a Key,
    pub owner: &'a Key,
    pub data: &'a [u8],
}

/// Why a staking account was refused. Each program reports these under one
/// code (Vega: `RateSourceInvalid`) and logs the variant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceError {
    StateOwner,
    StateKey,
    StateLength,
    StateDiscriminator,
    /// The state's sUSDaf mint is not the settlement mint.
    StateShareMint,
    UsdafMintKey,
    VaultKey,
    /// At binding: the vault is not the canonical associated token account.
    VaultNotCanonical,
    VaultOwner,
    VaultLength,
    VaultUninitialized,
    /// Only at binding: a frozen vault is still read afterwards.
    VaultFrozen,
    VaultMint,
    VaultTokenOwner,
    VaultDelegate,
    VaultCloseAuthority,
    MintKey,
    MintOwner,
    MintLength,
    MintUninitialized,
    MintDecimals,
    /// The mint authority is no longer the staking state (a mint-authority
    /// migration moved it): every read stays refused. Vega has no
    /// instruction to bind the rate again; a staking migration needs a Vega
    /// program upgrade.
    MintAuthority,
}

/// The keys and offset a rate is bound to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Binding {
    pub staking_state: Key,
    pub usdaf_mint: Key,
    pub staking_vault: Key,
    pub susdaf_mint: Key,
    /// The staking program's virtual offset, `10^usdaf_decimals`.
    pub offset: u64,
}

fn key_at(data: &[u8], at: usize) -> Key {
    let mut k = [0u8; 32];
    k.copy_from_slice(&data[at..at + 32]);
    k
}

fn u64_at(data: &[u8], at: usize) -> u64 {
    let mut b = [0u8; 8];
    b.copy_from_slice(&data[at..at + 8]);
    u64::from_le_bytes(b)
}

/// A `COption` tag: 0 none, 1 some; anything else is malformed.
fn tag_at(data: &[u8], at: usize) -> u32 {
    let mut b = [0u8; 4];
    b.copy_from_slice(&data[at..at + 4]);
    u32::from_le_bytes(b)
}

/// The staking state's fields Vega binds: `(usdaf_mint, susdaf_mint)`.
/// `state_key` must be the PDA the caller derived from
/// `[SUSDAF_STATE_SEED]` under `staking_program` (this crate cannot derive
/// a PDA).
pub fn check_staking_state(
    state: AccountView,
    staking_program: &Key,
    state_key: &Key,
    settlement_mint: &Key,
) -> Result<(Key, Key), SourceError> {
    if state.owner != staking_program {
        return Err(SourceError::StateOwner);
    }
    if state.key != state_key {
        return Err(SourceError::StateKey);
    }
    if state.data.len() != STAKING_STATE_LEN {
        return Err(SourceError::StateLength);
    }
    if state.data[..8] != STAKING_STATE_DISCRIMINATOR {
        return Err(SourceError::StateDiscriminator);
    }
    let share_mint = key_at(state.data, STATE_SHARE_MINT);
    if &share_mint != settlement_mint {
        return Err(SourceError::StateShareMint);
    }
    Ok((key_at(state.data, STATE_UNDERLYING_MINT), share_mint))
}

/// The USDaf mint at binding: the state's underlying mint, classic, 82
/// bytes, initialised, 6 decimals. Returns the virtual offset `10^6`.
pub fn check_usdaf_mint(mint: AccountView, usdaf_mint: &Key) -> Result<u64, SourceError> {
    if mint.key != usdaf_mint {
        return Err(SourceError::UsdafMintKey);
    }
    let decimals = mint_checks(mint)?;
    if decimals != SETTLEMENT_DECIMALS {
        return Err(SourceError::MintDecimals);
    }
    virtual_offset(decimals).ok_or(SourceError::MintDecimals)
}

/// Owner, length and initialised flag of a classic mint; its decimals.
fn mint_checks(mint: AccountView) -> Result<u8, SourceError> {
    if mint.owner != &SPL_TOKEN_PROGRAM_ID {
        return Err(SourceError::MintOwner);
    }
    if mint.data.len() != MINT_LEN {
        return Err(SourceError::MintLength);
    }
    if mint.data[45] != 1 {
        return Err(SourceError::MintUninitialized);
    }
    Ok(mint.data[44])
}

/// Owner, length, state, mint and token owner of the vault; its balance.
fn vault_checks(vault: AccountView, binding: &Binding) -> Result<u64, SourceError> {
    if vault.key != &binding.staking_vault {
        return Err(SourceError::VaultKey);
    }
    if vault.owner != &SPL_TOKEN_PROGRAM_ID {
        return Err(SourceError::VaultOwner);
    }
    if vault.data.len() != TOKEN_ACCOUNT_LEN {
        return Err(SourceError::VaultLength);
    }
    if !matches!(vault.data[108], ACCOUNT_INITIALIZED | ACCOUNT_FROZEN) {
        return Err(SourceError::VaultUninitialized);
    }
    if key_at(vault.data, 0) != binding.usdaf_mint {
        return Err(SourceError::VaultMint);
    }
    if key_at(vault.data, 32) != binding.staking_state {
        return Err(SourceError::VaultTokenOwner);
    }
    Ok(u64_at(vault.data, 64))
}

/// The vault at binding: the canonical associated token account of (state,
/// USDaf mint, classic SPL Token), which the caller derives
/// (`canonical_vault`; the staking program keeps its USDaf there), plus the
/// per-read checks, not frozen, no delegate and no close authority. The key
/// is then stored and every read checks it, as defence in depth, rather than
/// deriving it again.
pub fn check_vault_for_binding(
    vault: AccountView,
    binding: &Binding,
    canonical_vault: &Key,
) -> Result<(), SourceError> {
    if vault.key != canonical_vault {
        return Err(SourceError::VaultNotCanonical);
    }
    vault_checks(vault, binding)?;
    if vault.data[108] != ACCOUNT_INITIALIZED {
        return Err(SourceError::VaultFrozen);
    }
    if tag_at(vault.data, 72) != 0 {
        return Err(SourceError::VaultDelegate);
    }
    if tag_at(vault.data, 129) != 0 {
        return Err(SourceError::VaultCloseAuthority);
    }
    Ok(())
}

/// The vault's balance, on every read. A frozen vault is still read: its
/// balance is still what backs the shares.
pub fn vault_balance(vault: AccountView, binding: &Binding) -> Result<u64, SourceError> {
    vault_checks(vault, binding)
}

/// The sUSDaf supply, on every read: the bound key, classic, 82 bytes,
/// initialised, 6 decimals, mint authority still the staking state.
pub fn share_supply(mint: AccountView, binding: &Binding) -> Result<u64, SourceError> {
    if mint.key != &binding.susdaf_mint {
        return Err(SourceError::MintKey);
    }
    if mint_checks(mint)? != SETTLEMENT_DECIMALS {
        return Err(SourceError::MintDecimals);
    }
    if tag_at(mint.data, 0) != 1 || key_at(mint.data, 4) != binding.staking_state {
        return Err(SourceError::MintAuthority);
    }
    Ok(u64_at(mint.data, 36))
}

/// `(vault balance, sUSDaf supply)` after every per-read check.
pub fn read_source(
    binding: &Binding,
    vault: AccountView,
    mint: AccountView,
) -> Result<(u64, u64), SourceError> {
    Ok((vault_balance(vault, binding)?, share_supply(mint, binding)?))
}

#[cfg(test)]
mod tests;
