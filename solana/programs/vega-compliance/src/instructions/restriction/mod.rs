pub mod clear_restriction;
pub mod set_restriction;

pub use clear_restriction::*;
pub use set_restriction::*;

use anchor_lang::prelude::*;
use vega_compliance_reader::{read_restriction, AccountView, ReadError, Status};

use crate::errors::RegistryError;

/// Reads `account` as `wallet`'s record with the shared reader, the same
/// check Vega runs. The caller has already bound `account` to the PDA by its
/// seeds; the address is compared again here because the reader requires it.
pub(crate) fn read_record(account: &AccountInfo, wallet: &Pubkey) -> Result<Status> {
    let data = account.try_borrow_data()?;
    read_restriction(
        AccountView {
            key: &account.key.to_bytes(),
            owner: &account.owner.to_bytes(),
            data: &data,
        },
        &account.key.to_bytes(),
        &wallet.to_bytes(),
        &crate::ID.to_bytes(),
    )
    .map_err(|e: ReadError| {
        msg!("restriction record refused: {:?}", e);
        match e {
            ReadError::Version => error!(RegistryError::UnsupportedAccountVersion),
            _ => error!(RegistryError::RestrictionMismatch),
        }
    })
}
