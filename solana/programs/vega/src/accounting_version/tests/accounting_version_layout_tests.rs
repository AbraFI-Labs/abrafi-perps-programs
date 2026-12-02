// Included within accounting_version::tests; no production behavior or fixtures.
#[test]
fn root_layout_relationship_and_domain_controls() {
    assert_eq!(DOMAIN_TAIL_OFFSET, LEGACY_PREFIX_LEN);
    assert_eq!(EXTENDED_ROOT_LEN, LEGACY_PREFIX_LEN + 1);
    assert_eq!(EXTENDED_ROOT_LEN, DOMAIN_TAIL_OFFSET + 1);
    assert_eq!(VegaState::LEN, LEGACY_PREFIX_LEN);
    // Compile the relationship in array and qualified const-generic positions.
    fn len<const N: usize>(bytes: [u8; N]) -> usize {
        bytes.len()
    }
    assert_eq!(
        len::<{ crate::accounting_version::EXTENDED_ROOT_LEN }>([0; LEGACY_PREFIX_LEN + 1]),
        EXTENDED_ROOT_LEN
    );
    let root = Pubkey::find_program_address(&[b"vega"], &crate::ID).0;
    for version in 0..=u8::MAX {
        let mut bytes = prefix();
        bytes.push(version);
        with_account(root, crate::ID, bytes, |info| {
            let before = info.try_borrow_data().unwrap().to_vec();
            assert_eq!(require_funding(info).is_ok(), version == 2);
            if version != 2 {
                assert_eq!(code(require_funding(info)), 7100);
            }
            assert_eq!(&**info.try_borrow_data().unwrap(), before.as_slice());
        });
    }
    for length in [
        LEGACY_PREFIX_LEN - 1,
        LEGACY_PREFIX_LEN,
        EXTENDED_ROOT_LEN + 1,
    ] {
        let mut bytes = prefix();
        bytes.resize(length, 3);
        with_account(root, crate::ID, bytes, |info| {
            let before = info.try_borrow_data().unwrap().to_vec();
            assert_eq!(code(require_funding(info)), 7101);
            assert_eq!(&**info.try_borrow_data().unwrap(), before.as_slice());
        });
    }
}
