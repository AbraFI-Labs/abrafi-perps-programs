//! The Vega compliance program's per-wallet record, read from raw bytes.
//!
//! The Vega compliance program keeps one account per restricted wallet at the PDA
//! `["restriction", wallet]`. A wallet with no account there is not
//! restricted; clearing a restriction closes the account. This crate holds
//! the seed, the record layout and [`read_restriction`], the one check every
//! reader runs, so the Vega compliance program (whose layout tests pin its Anchor
//! struct to these constants) and a reading program (Vega, without a CPI)
//! agree byte for byte.
//!
//! It has no dependencies: keys are `[u8; 32]` and accounts are byte slices.
//! Deriving the PDA needs a curve check, so the caller derives the address
//! with its own Solana SDK (`find_program_address(&[RESTRICTION_SEED,
//! wallet], compliance_program)`) and passes it in; the reader only compares.
//! Each program maps [`ReadError`] to its own error code.
#![forbid(unsafe_code)]

/// A 32-byte account key.
pub type Key = [u8; 32];

/// An opaque case reference the admin generates (a UUID's 16 bytes). The
/// record is public, so it never carries personal data.
pub type CaseId = [u8; CASE_ID_LEN];
pub const CASE_ID_LEN: usize = 16;

/// Seed prefix of a wallet's record: `["restriction", wallet]`.
pub const RESTRICTION_SEED: &[u8] = b"restriction";

/// The system program (`11111111111111111111111111111111`): the owner of an
/// address that holds no account.
pub const SYSTEM_PROGRAM_ID: Key = [0; 32];

/// Layout version every record is written with.
pub const RESTRICTION_VERSION: u8 = 1;

/// The only level the registry stores today: every customer action is
/// refused. `0` is never stored; later levels get new non-zero bytes with no
/// layout change.
pub const LEVEL_FREEZE: u8 = 1;

/// Anchor's discriminator of the `Restriction` account:
/// `sha256("account:Restriction")[..8]`.
pub const RESTRICTION_DISCRIMINATOR: [u8; 8] = [179, 147, 243, 22, 98, 27, 118, 34];

/// Byte offsets of the record's fields (Borsh, little-endian). The account is
/// exactly [`RESTRICTION_LEN`] bytes.
pub mod offsets {
    pub const DISCRIMINATOR: usize = 0;
    pub const VERSION: usize = 8;
    pub const WALLET: usize = 9;
    pub const LEVEL: usize = 41;
    pub const CASE_ID: usize = 42;
    pub const SET_BY: usize = 58;
    pub const SET_SLOT: usize = 90;
    pub const SET_TS: usize = 98;
    pub const BUMP: usize = 106;
    pub const RESERVED: usize = 107;
}

/// Reserved tail bytes, zero when written.
pub const RESERVED_LEN: usize = 32;

/// discriminator 8 + version 1 + wallet 32 + level 1 + case_id 16 + set_by 32
/// + set_slot 8 + set_ts 8 + bump 1 + reserved 32.
pub const RESTRICTION_LEN: usize = offsets::RESERVED + RESERVED_LEN;

/// A restriction level read from a record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    /// [`LEVEL_FREEZE`].
    Freeze,
    /// A non-zero byte this reader does not know (a level added later). It is
    /// still a restriction: a reader that does not know a level refuses.
    Unknown(u8),
}

impl Level {
    /// The level of a stored byte; `None` for `0`, which is never stored.
    pub fn from_byte(b: u8) -> Option<Level> {
        match b {
            0 => None,
            LEVEL_FREEZE => Some(Level::Freeze),
            other => Some(Level::Unknown(other)),
        }
    }

    pub fn byte(self) -> u8 {
        match self {
            Level::Freeze => LEVEL_FREEZE,
            Level::Unknown(b) => b,
        }
    }
}

/// Whether the registry's setter accepts `level`: FREEZE only for now.
pub fn is_settable_level(level: u8) -> bool {
    level == LEVEL_FREEZE
}

/// Whether `case_id` is a usable reference. An all-zero ID reads as "no
/// case", so it is never stored.
pub fn is_valid_case_id(case_id: &CaseId) -> bool {
    case_id.iter().any(|b| *b != 0)
}

/// What the registry says about a wallet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// No record: the address holds no account.
    NotRestricted,
    Restricted {
        level: Level,
        case_id: CaseId,
    },
}

impl Status {
    pub fn is_restricted(&self) -> bool {
        matches!(self, Status::Restricted { .. })
    }
}

/// A read-only view of the account passed as the wallet's record.
#[derive(Clone, Copy, Debug)]
pub struct AccountView<'a> {
    pub key: &'a Key,
    pub owner: &'a Key,
    pub data: &'a [u8],
}

/// Why an account is not a readable record. A reader refuses on any of these
/// (fail closed): a wrong account or a broken or changed layout never lets a
/// restricted wallet through.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadError {
    /// The account is not the wallet's PDA under the Vega compliance program.
    Address,
    /// System-owned but holding data. A registry PDA can only be allocated
    /// by the Vega compliance program, so this cannot be a record.
    SystemOwnedWithData,
    /// Owned by neither the system program nor the Vega compliance program.
    Owner,
    Length,
    Discriminator,
    Version,
    /// The record names another wallet.
    Wallet,
    /// The stored level is `0`, which is never written.
    Level,
    /// The stored case ID is all zeros, which is never written.
    CaseId,
}

/// Reads the wallet's record.
///
/// `expected_address` is the caller's derivation of
/// `["restriction", wallet]` under `compliance_program`. In order:
/// 1. the account key must equal it;
/// 2. a system-owned account with no data is no record: not restricted.
///    Lamports do not matter, since anyone can fund an address;
/// 3. otherwise the account must be a record: owned by the registry, exactly
///    [`RESTRICTION_LEN`] bytes, the discriminator, the version, this wallet,
///    a non-zero level and a non-zero case ID.
pub fn read_restriction(
    account: AccountView<'_>,
    expected_address: &Key,
    wallet: &Key,
    compliance_program: &Key,
) -> Result<Status, ReadError> {
    if account.key != expected_address {
        return Err(ReadError::Address);
    }
    if *account.owner == SYSTEM_PROGRAM_ID {
        return if account.data.is_empty() {
            Ok(Status::NotRestricted)
        } else {
            Err(ReadError::SystemOwnedWithData)
        };
    }
    if account.owner != compliance_program {
        return Err(ReadError::Owner);
    }
    let d = account.data;
    if d.len() != RESTRICTION_LEN {
        return Err(ReadError::Length);
    }
    if d[offsets::DISCRIMINATOR..offsets::VERSION] != RESTRICTION_DISCRIMINATOR {
        return Err(ReadError::Discriminator);
    }
    if d[offsets::VERSION] != RESTRICTION_VERSION {
        return Err(ReadError::Version);
    }
    if d[offsets::WALLET..offsets::LEVEL] != wallet[..] {
        return Err(ReadError::Wallet);
    }
    let level = Level::from_byte(d[offsets::LEVEL]).ok_or(ReadError::Level)?;
    let mut case_id = [0u8; CASE_ID_LEN];
    case_id.copy_from_slice(&d[offsets::CASE_ID..offsets::SET_BY]);
    if !is_valid_case_id(&case_id) {
        return Err(ReadError::CaseId);
    }
    Ok(Status::Restricted { level, case_id })
}

#[cfg(test)]
mod tests;
