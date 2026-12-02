//! The Ed25519 SigVerify program id, shared by the signed-order paths, and
//! the strict reader of a single-signature precompile instruction.
use crate::*;
use anchor_lang::solana_program::instruction::Instruction;

/// Ed25519 SigVerify native program id (`Ed25519SigVerify111111111111111111111111111`).
pub(crate) const ED25519_PROGRAM_ID: Pubkey =
    anchor_lang::pubkey!("Ed25519SigVerify111111111111111111111111111");

/// Where the single-signature inline layout puts each part: the signature
/// count and a padding byte, one 14-byte offsets record, then the public
/// key, the signature and the message.
pub(crate) const SINGLE_PUBLIC_KEY_OFFSET: usize = 16;
pub(crate) const SINGLE_SIGNATURE_OFFSET: usize = 48;
pub(crate) const SINGLE_MESSAGE_OFFSET: usize = 112;

/// Why an instruction is not an Ed25519 verification of one signature in the
/// single-signature inline layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SingleSignatureRefusal {
    /// Another program.
    NotEd25519,
    /// The Ed25519 program, but accounts attached, another signature count,
    /// another length or any offset other than the inline one.
    Layout,
}

/// The public key and message of `ix` when it is an Ed25519 precompile
/// instruction verifying exactly one signature over a `message_len`-byte
/// message, with every part inside the instruction at its fixed place:
/// count 1, padding 0, signature at 48, public key at 16, message at 112 of
/// `message_len` bytes, all three instruction indices `u16::MAX` (this
/// instruction), no trailing byte and no account. The precompile verifies
/// the bytes the offsets point at; pinning every offset makes the bytes read
/// here exactly the bytes it verified, so no offset can redirect it to a key
/// or message elsewhere in the transaction.
pub(crate) fn single_inline_signature(
    ix: &Instruction,
    message_len: usize,
) -> core::result::Result<(Pubkey, &[u8]), SingleSignatureRefusal> {
    if ix.program_id != ED25519_PROGRAM_ID {
        return Err(SingleSignatureRefusal::NotEd25519);
    }
    let size = u16::try_from(message_len).map_err(|_| SingleSignatureRefusal::Layout)?;
    let data = ix.data.as_slice();
    let expected_len = SINGLE_MESSAGE_OFFSET
        .checked_add(message_len)
        .ok_or(SingleSignatureRefusal::Layout)?;
    if !ix.accounts.is_empty() || data.len() != expected_len || data[0] != 1 || data[1] != 0 {
        return Err(SingleSignatureRefusal::Layout);
    }
    // `Ed25519SignatureOffsets`, in field order: signature offset and
    // instruction index, public key offset and index, message offset, size
    // and index.
    let expected = [
        SINGLE_SIGNATURE_OFFSET as u16,
        u16::MAX,
        SINGLE_PUBLIC_KEY_OFFSET as u16,
        u16::MAX,
        SINGLE_MESSAGE_OFFSET as u16,
        size,
        u16::MAX,
    ];
    let canonical = expected.iter().enumerate().all(|(j, value)| {
        let at = 2 + 2 * j;
        u16::from_le_bytes([data[at], data[at + 1]]) == *value
    });
    if !canonical {
        return Err(SingleSignatureRefusal::Layout);
    }
    let mut key = [0u8; 32];
    key.copy_from_slice(&data[SINGLE_PUBLIC_KEY_OFFSET..SINGLE_SIGNATURE_OFFSET]);
    Ok((Pubkey::new_from_array(key), &data[SINGLE_MESSAGE_OFFSET..]))
}

#[cfg(test)]
mod tests;
