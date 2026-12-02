//! Closing a program-owned account by hand, for accounts passed as
//! remaining accounts (Anchor's `close` constraint covers named ones).
use anchor_lang::prelude::*;

/// Closes `ai`, a program-owned account, its lamports to `to`: the data is
/// emptied and the account handed back to the system program, so it cannot
/// be revived in the same transaction. The caller has checked `ai` (owner,
/// address, writable) and `to`.
pub(crate) fn close_account(ai: &AccountInfo, to: &AccountInfo) -> Result<()> {
    let lamports = ai.lamports();
    **to.try_borrow_mut_lamports()? = to
        .lamports()
        .checked_add(lamports)
        .ok_or_else(|| error!(crate::errors::VegaError::MathOverflow))?;
    **ai.try_borrow_mut_lamports()? = 0;
    ai.assign(&anchor_lang::system_program::ID);
    ai.resize(0)?;
    Ok(())
}
