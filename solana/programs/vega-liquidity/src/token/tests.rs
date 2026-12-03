use super::*;

fn code(r: Result<impl std::fmt::Debug>) -> u32 {
    match r.unwrap_err() {
        Error::AnchorError(e) => e.error_code_number,
        e => panic!("{e:?}"),
    }
}

fn mint(decimals: u8) -> Vec<u8> {
    let mut d = vec![0u8; MINT_LEN];
    d[44] = decimals;
    d[45] = 1;
    d
}

fn mint_2022(decimals: u8, extensions: &[(u16, &[u8])]) -> Vec<u8> {
    let mut d = mint(decimals);
    d.resize(TOKEN_ACCOUNT_LEN, 0);
    d.push(ACCOUNT_TYPE_MINT);
    for (ty, value) in extensions {
        d.extend_from_slice(&ty.to_le_bytes());
        d.extend_from_slice(&(value.len() as u16).to_le_bytes());
        d.extend_from_slice(value);
    }
    d
}

fn account(mint: Pubkey, owner: Pubkey, amount: u64, state: u8) -> Vec<u8> {
    let mut d = vec![0u8; TOKEN_ACCOUNT_LEN];
    d[..32].copy_from_slice(mint.as_ref());
    d[32..64].copy_from_slice(owner.as_ref());
    d[64..72].copy_from_slice(&amount.to_le_bytes());
    d[108] = state;
    d
}

#[test]
fn accepted_token_programs() {
    assert!(is_spl_token_program(&SPL_TOKEN_PROGRAM_ID));
    assert!(is_spl_token_program(&SPL_TOKEN_2022_PROGRAM_ID));
    assert!(!is_spl_token_program(&Pubkey::new_unique()));
    assert_eq!(
        code(parse_mint(&mint(6), &Pubkey::new_unique())),
        u32::from(LiquidityError::InvalidTokenProgram)
    );
}

#[test]
fn classic_and_plain_2022_mints_parse() {
    assert_eq!(
        parse_mint(&mint(6), &SPL_TOKEN_PROGRAM_ID)
            .unwrap()
            .decimals,
        6
    );
    assert_eq!(
        parse_mint(&mint(9), &SPL_TOKEN_2022_PROGRAM_ID)
            .unwrap()
            .decimals,
        9
    );
    // Token-2022 account-type header with no extensions.
    assert_eq!(
        parse_mint(&mint_2022(6, &[]), &SPL_TOKEN_2022_PROGRAM_ID)
            .unwrap()
            .decimals,
        6
    );
}

#[test]
fn malformed_mints_are_refused() {
    let invalid = u32::from(LiquidityError::InvalidMint);
    assert_eq!(
        code(parse_mint(&mint(6)[..81], &SPL_TOKEN_PROGRAM_ID)),
        invalid
    );
    let mut uninit = mint(6);
    uninit[45] = 0;
    assert_eq!(code(parse_mint(&uninit, &SPL_TOKEN_PROGRAM_ID)), invalid);
    // A long mint under classic SPL Token is not a mint.
    assert_eq!(
        code(parse_mint(&mint_2022(6, &[]), &SPL_TOKEN_PROGRAM_ID)),
        invalid
    );
    // Wrong account type (a token account), non-zero padding, truncated TLV.
    let mut wrong_type = mint_2022(6, &[]);
    wrong_type[ACCOUNT_TYPE_OFFSET] = ACCOUNT_TYPE_ACCOUNT;
    assert_eq!(
        code(parse_mint(&wrong_type, &SPL_TOKEN_2022_PROGRAM_ID)),
        invalid
    );
    let mut padding = mint_2022(6, &[]);
    padding[100] = 1;
    assert_eq!(
        code(parse_mint(&padding, &SPL_TOKEN_2022_PROGRAM_ID)),
        invalid
    );
    let mut truncated = mint_2022(6, &[(EXT_TRANSFER_FEE_CONFIG, &[0u8; 8])]);
    truncated.truncate(truncated.len() - 1);
    assert_eq!(
        code(parse_mint(&truncated, &SPL_TOKEN_2022_PROGRAM_ID)),
        invalid
    );
    // Between the base layout and the account-type byte: not a valid mint.
    assert_eq!(
        code(parse_mint(&vec![0u8; 100], &SPL_TOKEN_2022_PROGRAM_ID)),
        invalid
    );
}

#[test]
fn every_mint_extension_is_refused_while_the_allowlist_is_empty() {
    assert!(ALLOWED_MINT_EXTENSIONS.is_empty());
    let unsupported = u32::from(LiquidityError::UnsupportedMintExtension);
    for ty in [
        EXT_TRANSFER_FEE_CONFIG,
        EXT_PERMANENT_DELEGATE,
        EXT_TRANSFER_HOOK,
        3,
        6,
        9,
        10,
        18,
        26,
    ] {
        let d = mint_2022(6, &[(ty, &[0u8; 4])]);
        assert_eq!(
            code(parse_mint(&d, &SPL_TOKEN_2022_PROGRAM_ID)),
            unsupported,
            "extension {ty}"
        );
    }
    // An unsupported extension after a padding-free empty one is still found.
    let d = mint_2022(
        6,
        &[(EXT_IMMUTABLE_OWNER, &[]), (EXT_TRANSFER_HOOK, &[0u8; 64])],
    );
    assert_eq!(
        code(parse_mint(&d, &SPL_TOKEN_2022_PROGRAM_ID)),
        unsupported
    );
}

#[test]
fn tlv_walk() {
    let malformed = LiquidityError::InvalidMint;
    assert_eq!(extension_types(&[], malformed).unwrap(), Vec::<u16>::new());
    assert_eq!(
        extension_types(&[0, 0, 5, 0], malformed).unwrap(),
        Vec::<u16>::new()
    );
    assert_eq!(
        extension_types(&[1, 0, 0, 0, 7, 0, 1, 0, 9], malformed).unwrap(),
        vec![1, 7]
    );
    // Short trailing fragment is padding.
    assert_eq!(
        extension_types(&[7, 0, 0, 0, 1, 0], malformed).unwrap(),
        vec![7]
    );
    // Length past the end.
    assert!(extension_types(&[1, 0, 9, 0, 1], malformed).is_err());
}

#[test]
fn token_accounts_parse_and_apply_the_extension_policy() {
    let (m, o) = (Pubkey::new_unique(), Pubkey::new_unique());
    let d = account(m, o, 42, ACCOUNT_STATE_INITIALIZED);
    let info = parse_token_account(&d, &SPL_TOKEN_PROGRAM_ID).unwrap();
    assert_eq!(
        info,
        TokenAccountInfo {
            mint: m,
            owner: o,
            amount: 42,
            state: 1,
            delegate: None,
            delegated_amount: 0
        }
    );

    let invalid = u32::from(LiquidityError::InvalidTokenAccount);
    assert_eq!(
        code(parse_token_account(&d[..164], &SPL_TOKEN_PROGRAM_ID)),
        invalid
    );

    let with_ext = |ty: u16| {
        let mut d = account(m, o, 1, ACCOUNT_STATE_INITIALIZED);
        d.push(ACCOUNT_TYPE_ACCOUNT);
        d.extend_from_slice(&ty.to_le_bytes());
        d.extend_from_slice(&0u16.to_le_bytes());
        d
    };
    parse_token_account(&with_ext(EXT_IMMUTABLE_OWNER), &SPL_TOKEN_2022_PROGRAM_ID).unwrap();
    // MemoTransfer (8), CpiGuard (11), TransferHookAccount (15): refused.
    for ty in [8u16, 11, 15] {
        assert_eq!(
            code(parse_token_account(
                &with_ext(ty),
                &SPL_TOKEN_2022_PROGRAM_ID
            )),
            invalid
        );
    }
    assert_eq!(
        code(parse_token_account(
            &with_ext(EXT_IMMUTABLE_OWNER),
            &SPL_TOKEN_PROGRAM_ID
        )),
        invalid
    );
    let mut mint_typed = with_ext(EXT_IMMUTABLE_OWNER);
    mint_typed[ACCOUNT_TYPE_OFFSET] = ACCOUNT_TYPE_MINT;
    assert_eq!(
        code(parse_token_account(&mint_typed, &SPL_TOKEN_2022_PROGRAM_ID)),
        invalid
    );
}

fn with_delegate(mut d: Vec<u8>, tag: u32, delegate: Pubkey, delegated: u64) -> Vec<u8> {
    d[72..76].copy_from_slice(&tag.to_le_bytes());
    d[76..108].copy_from_slice(delegate.as_ref());
    d[121..129].copy_from_slice(&delegated.to_le_bytes());
    d
}

#[test]
fn delegate_fields_parse_and_gate() {
    let (m, o, del) = (
        Pubkey::new_unique(),
        Pubkey::new_unique(),
        Pubkey::new_unique(),
    );
    let d = with_delegate(account(m, o, 100, ACCOUNT_STATE_INITIALIZED), 1, del, 40);
    let info = parse_token_account(&d, &SPL_TOKEN_PROGRAM_ID).unwrap();
    assert_eq!((info.delegate, info.delegated_amount), (Some(del), 40));
    info.require_delegate(&del, 40).unwrap();
    info.require_delegate(&del, 1).unwrap();
    let missing = u32::from(LiquidityError::DelegateMissing);
    assert_eq!(code(info.require_delegate(&del, 41)), missing);
    assert_eq!(
        code(info.require_delegate(&Pubkey::new_unique(), 1)),
        missing
    );

    // No delegate (tag 0), whatever the key bytes hold.
    let none = with_delegate(account(m, o, 100, ACCOUNT_STATE_INITIALIZED), 0, del, 40);
    let info = parse_token_account(&none, &SPL_TOKEN_PROGRAM_ID).unwrap();
    assert_eq!(info.delegate, None);
    assert_eq!(code(info.require_delegate(&del, 0)), missing);
}

#[test]
fn delegate_coption_tag_2_is_refused() {
    // A COption tag other than 0 or 1 is not a token account.
    let (m, o, del) = (
        Pubkey::new_unique(),
        Pubkey::new_unique(),
        Pubkey::new_unique(),
    );
    let bad = with_delegate(account(m, o, 100, ACCOUNT_STATE_INITIALIZED), 2, del, 40);
    assert_eq!(
        code(parse_token_account(&bad, &SPL_TOKEN_PROGRAM_ID)),
        u32::from(LiquidityError::InvalidTokenAccount)
    );
}

#[test]
fn transfer_checked_encoding() {
    let d = transfer_checked_data(0x0102_0304_0506_0708, 6);
    assert_eq!(d, vec![12, 8, 7, 6, 5, 4, 3, 2, 1, 6]);
}
