use super::*;
use anchor_lang::solana_program::instruction::AccountMeta;

fn canonical(message: &[u8]) -> Instruction {
    let mut data = vec![1u8, 0];
    for v in [
        48u16,
        u16::MAX,
        16,
        u16::MAX,
        112,
        message.len() as u16,
        u16::MAX,
    ] {
        data.extend_from_slice(&v.to_le_bytes());
    }
    data.extend_from_slice(&[0xAB; 32]);
    data.extend_from_slice(&[0xCD; 64]);
    data.extend_from_slice(message);
    Instruction {
        program_id: ED25519_PROGRAM_ID,
        accounts: vec![],
        data,
    }
}

#[test]
fn reads_the_canonical_single_signature() {
    let message = [7u8; 10];
    let ix = canonical(&message);
    let (key, read) = single_inline_signature(&ix, 10).unwrap();
    assert_eq!(key, Pubkey::new_from_array([0xAB; 32]));
    assert_eq!(read, &message);
}

#[test]
fn refuses_another_program() {
    let mut ix = canonical(&[1; 10]);
    ix.program_id = Pubkey::new_unique();
    assert_eq!(
        single_inline_signature(&ix, 10),
        Err(SingleSignatureRefusal::NotEd25519)
    );
}

#[test]
fn refuses_every_other_layout() {
    let base = canonical(&[1; 10]);
    let layout = Err(SingleSignatureRefusal::Layout);
    // An attached account.
    let mut ix = base.clone();
    ix.accounts
        .push(AccountMeta::new_readonly(Pubkey::new_unique(), false));
    assert_eq!(single_inline_signature(&ix, 10), layout);
    // A trailing byte, a missing byte, an empty instruction.
    let mut ix = base.clone();
    ix.data.push(0);
    assert_eq!(single_inline_signature(&ix, 10), layout);
    let mut ix = base.clone();
    ix.data.pop();
    assert_eq!(single_inline_signature(&ix, 10), layout);
    let mut ix = base.clone();
    ix.data.clear();
    assert_eq!(single_inline_signature(&ix, 10), layout);
    // Another expected message length.
    assert_eq!(single_inline_signature(&base, 9), layout);
    assert_eq!(single_inline_signature(&base, 11), layout);
    // Another signature count, a non-zero padding byte.
    for (at, value) in [(0usize, 0u8), (0, 2), (1, 1)] {
        let mut ix = base.clone();
        ix.data[at] = value;
        assert_eq!(
            single_inline_signature(&ix, 10),
            layout,
            "byte {at} = {value}"
        );
    }
    // Each of the seven offsets moved by one either way: another instruction
    // index, a shifted key, signature or message, another size.
    for field in 0..7 {
        for delta in [1u16, u16::MAX] {
            let mut ix = base.clone();
            let at = 2 + 2 * field;
            let v = u16::from_le_bytes([ix.data[at], ix.data[at + 1]]).wrapping_add(delta);
            ix.data[at..at + 2].copy_from_slice(&v.to_le_bytes());
            assert_eq!(
                single_inline_signature(&ix, 10),
                layout,
                "field {field} {delta}"
            );
        }
    }
    // A message length that no u16 size can hold.
    assert_eq!(
        single_inline_signature(&base, usize::from(u16::MAX) + 1),
        layout
    );
}
