// Included only inside accounting_version::tests. Static source grammar is not
// bank execution.

fn admission_code(source: &str) -> String {
    // Only discard whole-line comments. Inline/block comments and unsupported
    // spellings remain visible and fail closed rather than hiding executable work.
    compact_source(
        &source
            .lines()
            .filter(|line| !line.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

#[test]
fn funding_domain_admission_is_exact_before_effects() {
    let root = Pubkey::find_program_address(&[b"vega"], &crate::ID).0;
    for tail in [None, Some(0), Some(1), Some(2), Some(3), Some(4), Some(255)] {
        let mut bytes = prefix();
        if let Some(v) = tail {
            bytes.push(v);
        }
        let before = bytes.clone();
        with_account(root, crate::ID, bytes, |info| {
            assert_eq!(require_funding(info).is_ok(), tail == Some(2));
            assert_eq!(info.try_borrow_data().unwrap().as_ref(), before.as_slice());
        });
    }
    for (key, owner, discriminator, len) in [
        (Pubkey::new_unique(), crate::ID, true, EXTENDED_ROOT_LEN),
        (root, Pubkey::new_unique(), true, EXTENDED_ROOT_LEN),
        (root, crate::ID, false, EXTENDED_ROOT_LEN),
        (root, crate::ID, true, LEGACY_PREFIX_LEN - 1),
        (root, crate::ID, true, EXTENDED_ROOT_LEN + 1),
    ] {
        let mut bytes = prefix();
        bytes.push(3);
        bytes.resize(len, 0);
        if !discriminator {
            bytes[0] ^= 1;
        }
        let before = bytes.clone();
        with_account(key, owner, bytes, |info| {
            assert!(require_funding(info).is_err());
            assert_eq!(info.try_borrow_data().unwrap().as_ref(), before.as_slice());
        });
    }
}
