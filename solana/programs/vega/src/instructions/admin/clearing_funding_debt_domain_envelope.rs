//! Runtime requirements on account flags, not per-instruction ceilings on transaction flags.
//! No financial role normalization or domain gate.
use crate::constants::VEGA_STATE_SEED;
use anchor_lang::prelude::*;
use std::rc::Rc;

use crate::{instructions::admin::clearing_funding_state::FundingAdmissionError, state::VegaState};

pub(crate) fn roles(a: &[AccountInfo], target: Option<usize>) -> Result<()> {
    require!(a.len() >= 2, FundingAdmissionError::Binding);
    for (i, v) in a.iter().enumerate() {
        require!(!v.executable, FundingAdmissionError::Binding);
        if i == a.len() - 1 {
            // The genuine authority may also be the transaction fee payer.
            require!(v.is_signer, FundingAdmissionError::Binding);
        } else {
            // Solana unions writable privileges over the whole transaction.
            // A reader may be another instruction's target; require our own
            // target writable without treating surplus writability as authority.
            // The debt-domain controls have only the final authority signer, so
            // their signer union remains exact. No AccountInfo flag is rewritten.
            require!(
                !v.is_signer && (target != Some(i) || v.is_writable),
                FundingAdmissionError::Binding
            );
        }
        for old in &a[..i] {
            require!(
                old.key != v.key
                    && !Rc::ptr_eq(&old.data, &v.data)
                    && !Rc::ptr_eq(&old.lamports, &v.lamports),
                FundingAdmissionError::Binding
            );
        }
        if target == Some(i) {
            let _data = v.try_borrow_mut_data()?;
            let _lamports = v.try_borrow_mut_lamports()?;
        } else {
            let _data = v.try_borrow_data()?;
            let _lamports = v.try_borrow_lamports()?;
        }
    }
    // The exact-domain first guard remains in each handler. Require canonical
    // full Borsh prefix as well, so generated AccountsExit preserves every byte
    // except the handler's selected fields (including all authority roles).
    let raw = a[0].try_borrow_data()?;
    let n = crate::accounting_version::LEGACY_PREFIX_LEN;
    require!(raw.len() == n + 1, FundingAdmissionError::Binding);
    let root = VegaState::try_deserialize(&mut &raw[..n])?;
    let mut encoded = Vec::new();
    root.try_serialize(&mut encoded)?;
    let (key, bump) = Pubkey::find_program_address(&[VEGA_STATE_SEED], &crate::ID);
    require!(
        a[0].key() == key
            && *a[0].owner == crate::ID
            && root.bump == bump
            && root.authority != Pubkey::default()
            && raw[..n] == encoded,
        FundingAdmissionError::Binding
    );
    Ok(())
}
