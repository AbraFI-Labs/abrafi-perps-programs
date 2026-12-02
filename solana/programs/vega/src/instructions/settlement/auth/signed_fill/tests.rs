use super::*;
fn fields() -> SignedOrderFields {
    SignedOrderFields {
        side: 0,
        otype: 1,
        limit_price: 100_000_000,
        trigger_price: 0,
        trigger_source: 0,
        trigger_direction: 0,
        trigger_max_age_secs: 0,
        size: 1_000_000,
        tif: 0,
        reduce_only: false,
        post_only: false,
        margin_mode: 0,
        leverage_bps: 200_000,
        initial_margin_bps: 0,
        client_order_id: 1,
        parent_order_id: 0,
        oco_group_id: 0,
        nonce: 1,
        expiry: 2_000_000_000,
    }
}

#[test]
fn compact_wire_and_domain_are_exact() {
    let f = fields();
    assert_eq!(f.try_to_vec().unwrap().len(), 82);
    let fill = FillArgs {
        fill_price: 1,
        fill_size: 1,
        maker: f.clone(),
        taker: f.clone(),
        verify_ix: 2,
        maker_prior_filled: 0,
        taker_prior_filled: 0,
        extra_makers: vec![],
    };
    // A pair fill: the fixed fields, then an empty group (a 4-byte length).
    assert_eq!(fill.try_to_vec().unwrap().len() + 8, 210);
    // Each further maker adds its price, size, order and prior.
    let leg = MakerLeg {
        fill_price: 1,
        fill_size: 1,
        maker: f.clone(),
        maker_prior_filled: 0,
    };
    assert_eq!(leg.try_to_vec().unwrap().len(), 106);
    let group = FillArgs {
        extra_makers: vec![leg.clone()],
        ..fill.clone()
    };
    assert_eq!(group.try_to_vec().unwrap().len() + 8, 316);
    assert_eq!(
        FillArgs::try_from_slice(&group.try_to_vec().unwrap()).unwrap(),
        group
    );
    let o = expand_order(
        &f,
        "BTC-PERP".into(),
        Pubkey::new_from_array([6; 32]),
        0,
        Pubkey::new_from_array([7; 32]),
    );
    assert_eq!(
        (o.market.as_str(), o.trader, o.agent, o.nonce, o.expiry),
        (
            "BTC-PERP",
            Pubkey::new_from_array([6; 32]),
            Pubkey::new_from_array([7; 32]),
            f.nonce,
            f.expiry,
        )
    );
}

#[test]
fn strict_batch_rejects_external_offsets_and_suffix_bytes() {
    let pairs = [
        (Pubkey::new_from_array([1; 32]), [2; 32]),
        (Pubkey::new_from_array([3; 32]), [4; 32]),
    ];
    let mut data = vec![2, 0];
    for base in [30u16, 158] {
        for v in [base + 32, u16::MAX, base, u16::MAX, base + 96, 32, u16::MAX] {
            data.extend_from_slice(&v.to_le_bytes());
        }
    }
    for (k, d) in pairs {
        data.extend_from_slice(k.as_ref());
        data.extend_from_slice(&[0; 64]);
        data.extend_from_slice(&d);
    }
    let ix = Instruction {
        program_id: crate::utils::ed25519::ED25519_PROGRAM_ID,
        accounts: vec![],
        data,
    };
    verify_entries(&ix, &pairs).unwrap(); // Parser only, not a cryptographic test.
    for offset in [4, 8, 14, 18, 22, 28] {
        let mut bad = ix.clone();
        bad.data[offset..offset + 2].copy_from_slice(&0u16.to_le_bytes());
        assert_eq!(refusal(verify_entries(&bad, &pairs)), BINDING);
    }
    let mut bad = ix.clone();
    bad.data.push(0);
    assert_eq!(refusal(verify_entries(&bad, &pairs)), BINDING);
    let mut bad = ix.clone();
    bad.data[30] ^= 1;
    assert_eq!(refusal(verify_entries(&bad, &pairs)), BINDING);
}

/// The ed25519 binding properties the deleted cross-path tests pinned, on the
/// pooled parser: a precompile entry is accepted only at its exact layout.
/// - malformed offset table: every one of the 14 offset fields, set to any
///   other value, is refused (not skipped);
/// - repointed message offset: pointing an entry's message at other bytes of
///   the same instruction (its public key, the other entry's digest) is refused;
/// - reordered precompile / pairs: a non-Ed25519 instruction at `verify_ix`, an
///   Ed25519 instruction carrying accounts, or the maker/taker pairs swapped
///   are refused.
#[test]
fn strict_batch_binds_every_offset_the_program_and_the_pair_order() {
    let pairs = [
        (Pubkey::new_from_array([1; 32]), [2; 32]),
        (Pubkey::new_from_array([3; 32]), [4; 32]),
    ];
    let mut data = vec![2, 0];
    for base in [30u16, 158] {
        for v in [base + 32, u16::MAX, base, u16::MAX, base + 96, 32, u16::MAX] {
            data.extend_from_slice(&v.to_le_bytes());
        }
    }
    for (k, d) in pairs {
        data.extend_from_slice(k.as_ref());
        data.extend_from_slice(&[0; 64]);
        data.extend_from_slice(&d);
    }
    let ix = Instruction {
        program_id: crate::utils::ed25519::ED25519_PROGRAM_ID,
        accounts: vec![],
        data,
    };
    verify_entries(&ix, &pairs).unwrap();
    for field in 0..14 {
        let at = 2 + field * 2;
        let original = u16::from_le_bytes([ix.data[at], ix.data[at + 1]]);
        for value in [
            0u16,
            1,
            original.wrapping_add(1),
            original.wrapping_sub(1),
            u16::MAX - 1,
        ] {
            if value == original {
                continue;
            }
            let mut bad = ix.clone();
            bad.data[at..at + 2].copy_from_slice(&value.to_le_bytes());
            assert_eq!(
                refusal(verify_entries(&bad, &pairs)),
                BINDING,
                "field {field} = {value}"
            );
        }
    }
    // Message offsets are fields 4 and 11: repoint each at its own public key
    // and at the other entry's digest.
    for (field, target) in [(4usize, 30u16), (4, 158 + 96), (11, 158), (11, 30 + 96)] {
        let at = 2 + field * 2;
        let mut bad = ix.clone();
        bad.data[at..at + 2].copy_from_slice(&target.to_le_bytes());
        assert_eq!(
            refusal(verify_entries(&bad, &pairs)),
            BINDING,
            "message field {field} -> {target}"
        );
    }
    let mut other = ix.clone();
    other.program_id = Pubkey::new_unique();
    assert_eq!(
        refusal(verify_entries(&other, &pairs)),
        BINDING,
        "non-Ed25519 instruction"
    );
    let mut with_account = ix.clone();
    with_account.accounts.push(
        anchor_lang::solana_program::instruction::AccountMeta::new_readonly(
            Pubkey::new_unique(),
            false,
        ),
    );
    assert_eq!(
        refusal(verify_entries(&with_account, &pairs)),
        BINDING,
        "Ed25519 instruction with an account"
    );
    assert_eq!(
        refusal(verify_entries(&ix, &[pairs[1], pairs[0]])),
        BINDING,
        "maker and taker swapped"
    );
    let mut short = ix.clone();
    short.data[0] = 1;
    assert_eq!(
        refusal(verify_entries(&short, &pairs)),
        BINDING,
        "one entry count"
    );
}

const BINDING: u32 = 7200 + ClearingError::Binding as u32;

/// The code of a parser refusal; every layout refusal is `ClearingError::Binding`.
fn refusal(r: Result<()>) -> u32 {
    match r.expect_err("must refuse") {
        anchor_lang::error::Error::AnchorError(e) => e.error_code_number,
        other => panic!("unexpected error: {other:?}"),
    }
}

fn entry(i: u8) -> (Pubkey, [u8; 32]) {
    (Pubkey::new_from_array([2 * i + 1; 32]), [2 * i + 2; 32])
}

fn entries(k: usize) -> Vec<(Pubkey, [u8; 32])> {
    (0..k as u8).map(entry).collect()
}

/// The canonical inline layout for `pairs`, built independently of the
/// parser: count, padding, one offset record per entry, then each entry's
/// public key, signature and message.
fn canonical(pairs: &[(Pubkey, [u8; 32])]) -> Instruction {
    let k = pairs.len();
    let mut data = vec![k as u8, 0];
    for i in 0..k {
        let base = (2 + 14 * k + 128 * i) as u16;
        for v in [base + 32, u16::MAX, base, u16::MAX, base + 96, 32, u16::MAX] {
            data.extend_from_slice(&v.to_le_bytes());
        }
    }
    for (key, digest) in pairs {
        data.extend_from_slice(key.as_ref());
        data.extend_from_slice(&[0; 64]);
        data.extend_from_slice(digest);
    }
    Instruction {
        program_id: crate::utils::ed25519::ED25519_PROGRAM_ID,
        accounts: vec![],
        data,
    }
}

#[test]
fn verify_entries_accepts_1_to_8_canonical_entries() {
    assert_eq!(MAX_VERIFIED_ORDERS, 8);
    for k in 1..=MAX_VERIFIED_ORDERS {
        let pairs = entries(k);
        let ix = canonical(&pairs);
        assert_eq!(ix.data.len(), 2 + 14 * k + 128 * k, "{k}");
        verify_entries(&ix, &pairs).unwrap_or_else(|e| panic!("{k}: {e:?}"));
    }
}

#[test]
fn verify_entries_refuses_wrong_count_byte() {
    for k in 1..=MAX_VERIFIED_ORDERS {
        let pairs = entries(k);
        for count in [0u8, k as u8 - 1, k as u8 + 1, u8::MAX] {
            if count == k as u8 {
                continue;
            }
            let mut bad = canonical(&pairs);
            bad.data[0] = count;
            assert_eq!(
                refusal(verify_entries(&bad, &pairs)),
                BINDING,
                "{k} as {count}"
            );
        }
        let mut bad = canonical(&pairs);
        bad.data[1] = 1;
        assert_eq!(
            refusal(verify_entries(&bad, &pairs)),
            BINDING,
            "{k} padding"
        );
    }
}

#[test]
fn verify_entries_refuses_wrong_length() {
    for k in 1..=MAX_VERIFIED_ORDERS {
        let pairs = entries(k);
        let mut long = canonical(&pairs);
        long.data.push(0);
        assert_eq!(refusal(verify_entries(&long, &pairs)), BINDING, "{k} long");
        let mut short = canonical(&pairs);
        short.data.pop();
        assert_eq!(
            refusal(verify_entries(&short, &pairs)),
            BINDING,
            "{k} short"
        );
        // The layout of k entries is refused for k − 1 or k + 1 pairs.
        assert_eq!(
            refusal(verify_entries(&canonical(&pairs), &entries(k + 1))),
            BINDING
        );
        assert_eq!(
            refusal(verify_entries(&canonical(&pairs), &pairs[..k - 1])),
            BINDING
        );
    }
}

#[test]
fn verify_entries_refuses_shifted_offsets() {
    for k in [1, 3, MAX_VERIFIED_ORDERS] {
        let pairs = entries(k);
        let ix = canonical(&pairs);
        for field in 0..7 * k {
            let at = 2 + field * 2;
            let original = u16::from_le_bytes([ix.data[at], ix.data[at + 1]]);
            for value in [
                0u16,
                original.wrapping_add(1),
                original.wrapping_sub(1),
                128,
            ] {
                if value == original {
                    continue;
                }
                let mut bad = ix.clone();
                bad.data[at..at + 2].copy_from_slice(&value.to_le_bytes());
                assert_eq!(
                    refusal(verify_entries(&bad, &pairs)),
                    BINDING,
                    "{k} field {field} = {value}"
                );
            }
        }
    }
}

#[test]
fn verify_entries_refuses_wrong_key() {
    for k in [1, 2, MAX_VERIFIED_ORDERS] {
        let pairs = entries(k);
        let ix = canonical(&pairs);
        for i in 0..k {
            let mut other = pairs.clone();
            other[i].0 = Pubkey::new_unique();
            assert_eq!(refusal(verify_entries(&ix, &other)), BINDING, "{k} key {i}");
        }
    }
}

#[test]
fn verify_entries_refuses_wrong_digest() {
    for k in [1, 2, MAX_VERIFIED_ORDERS] {
        let pairs = entries(k);
        let ix = canonical(&pairs);
        for i in 0..k {
            let mut other = pairs.clone();
            other[i].1[31] ^= 1;
            assert_eq!(
                refusal(verify_entries(&ix, &other)),
                BINDING,
                "{k} digest {i}"
            );
        }
    }
}

#[test]
fn verify_entries_refuses_entries_out_of_order() {
    for k in 2..=MAX_VERIFIED_ORDERS {
        let pairs = entries(k);
        let ix = canonical(&pairs);
        let mut swapped = pairs.clone();
        swapped.swap(0, k - 1);
        assert_eq!(refusal(verify_entries(&ix, &swapped)), BINDING, "{k}");
        let reversed: Vec<_> = pairs.iter().rev().copied().collect();
        assert_eq!(
            refusal(verify_entries(&ix, &reversed)),
            BINDING,
            "{k} reversed"
        );
    }
}

#[test]
fn verify_entries_refuses_nine_entries() {
    let pairs = entries(MAX_VERIFIED_ORDERS + 1);
    assert_eq!(refusal(verify_entries(&canonical(&pairs), &pairs)), BINDING);
}

#[test]
fn verify_entries_refuses_zero_entries() {
    let ix = canonical(&[]);
    assert_eq!(ix.data, vec![0, 0]);
    assert_eq!(refusal(verify_entries(&ix, &[])), BINDING);
}

/// The two-entry form the fill path verifies is the k = 2 case of the
/// general layout, byte for byte: 286 bytes as before.
#[test]
fn pair_form_is_byte_identical_to_the_two_entry_form() {
    let pairs = [
        (Pubkey::new_from_array([1; 32]), [2; 32]),
        (Pubkey::new_from_array([3; 32]), [4; 32]),
    ];
    let mut data = vec![2, 0];
    for base in [30u16, 158] {
        for v in [base + 32, u16::MAX, base, u16::MAX, base + 96, 32, u16::MAX] {
            data.extend_from_slice(&v.to_le_bytes());
        }
    }
    for (k, d) in pairs {
        data.extend_from_slice(k.as_ref());
        data.extend_from_slice(&[0; 64]);
        data.extend_from_slice(&d);
    }
    let ix = canonical(&pairs);
    assert_eq!(ix.data, data);
    assert_eq!(ix.data.len(), 286);
    verify_entries(&ix, &pairs).unwrap();
}

struct StackHeight(u64);
impl solana_sdk::program_stubs::SyscallStubs for StackHeight {
    fn sol_get_stack_height(&self) -> u64 {
        self.0
    }
}
struct RestoreStubs(Option<Box<dyn solana_sdk::program_stubs::SyscallStubs>>);
impl Drop for RestoreStubs {
    fn drop(&mut self) {
        if let Some(stubs) = self.0.take() {
            solana_sdk::program_stubs::set_syscall_stubs(stubs);
        }
    }
}

/// `verify_orders_prior` in a transaction of `prior` then a top-level
/// instruction of `top`, the current index `current`, at stack height
/// `height`.
fn verify_in(
    prior: &Instruction,
    top: Pubkey,
    current: u16,
    height: u64,
    pairs: &[(Pubkey, [u8; 32])],
) -> Result<()> {
    use anchor_lang::solana_program::sysvar::instructions::{
        construct_instructions_data, BorrowedInstruction,
    };
    let _lock = crate::test_support::syscall_lock();
    let _restore = RestoreStubs(Some(solana_sdk::program_stubs::set_syscall_stubs(
        Box::new(StackHeight(height)),
    )));
    let mut data = construct_instructions_data(&[
        BorrowedInstruction {
            program_id: &prior.program_id,
            accounts: vec![],
            data: &prior.data,
        },
        BorrowedInstruction {
            program_id: &top,
            accounts: vec![],
            data: &[],
        },
    ]);
    solana_sdk::sysvar::instructions::store_current_index(&mut data, current);
    let key = instructions::ID;
    let owner = anchor_lang::solana_program::sysvar::ID;
    let mut lamports = 1;
    let info = AccountInfo::new(
        &key,
        false,
        false,
        &mut lamports,
        &mut data,
        &owner,
        false,
        0,
    );
    verify_orders_prior(&info, 0, pairs)
}

/// The two-entry form `liquidation_fill` passes (the maker's order, then
/// the liquidation order) is admitted only at the transaction's top level:
/// a CPI into Vega, whether from another program or from Vega itself (the
/// top-level instruction is then Vega's own), is `Unsupported`.
#[test]
fn verify_orders_prior_refuses_cpi_and_self_cpi() {
    let pairs = entries(2);
    let ix = canonical(&pairs);
    let unsupported = 7200 + ClearingError::Unsupported as u32;
    verify_in(&ix, crate::ID, 1, 1, &pairs).expect("top level");
    // Another program at the top level calls Vega by CPI.
    assert_eq!(
        refusal(verify_in(&ix, Pubkey::new_unique(), 1, 2, &pairs)),
        unsupported
    );
    // Vega at the top level calls itself by CPI: only the stack height shows it.
    assert_eq!(
        refusal(verify_in(&ix, crate::ID, 1, 2, &pairs)),
        unsupported
    );
    // Deeper nesting.
    assert_eq!(
        refusal(verify_in(&ix, crate::ID, 1, 3, &pairs)),
        unsupported
    );
    // A verify index not before the current instruction.
    assert_eq!(refusal(verify_in(&ix, crate::ID, 0, 1, &pairs)), BINDING);
}
