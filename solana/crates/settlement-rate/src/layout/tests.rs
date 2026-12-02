use super::*;

const PROGRAM: Key = [9; 32];
const STATE: Key = [1; 32];
const USDAF: Key = [2; 32];
const VAULT: Key = [3; 32];
const SUSDAF: Key = [4; 32];
const OTHER: Key = [0xee; 32];

fn binding() -> Binding {
    Binding {
        staking_state: STATE,
        usdaf_mint: USDAF,
        staking_vault: VAULT,
        susdaf_mint: SUSDAF,
        offset: 1_000_000,
    }
}

/// A `ProgramState` with the given mints at their offsets.
pub(crate) fn state_data(underlying: Key, share: Key) -> Vec<u8> {
    let mut d = vec![0u8; STAKING_STATE_LEN];
    d[..8].copy_from_slice(&STAKING_STATE_DISCRIMINATOR);
    d[8] = 1; // version
    d[145..177].copy_from_slice(&underlying);
    d[177..209].copy_from_slice(&share);
    d
}

/// A classic mint: authority, supply, decimals, initialised.
pub(crate) fn mint_data(authority: Option<Key>, supply: u64, decimals: u8) -> Vec<u8> {
    let mut d = vec![0u8; MINT_LEN];
    if let Some(a) = authority {
        d[..4].copy_from_slice(&1u32.to_le_bytes());
        d[4..36].copy_from_slice(&a);
    }
    d[36..44].copy_from_slice(&supply.to_le_bytes());
    d[44] = decimals;
    d[45] = 1;
    d
}

/// A classic token account: mint, owner, amount, state 1.
pub(crate) fn vault_data(mint: Key, owner: Key, amount: u64) -> Vec<u8> {
    let mut d = vec![0u8; TOKEN_ACCOUNT_LEN];
    d[..32].copy_from_slice(&mint);
    d[32..64].copy_from_slice(&owner);
    d[64..72].copy_from_slice(&amount.to_le_bytes());
    d[108] = 1;
    d
}

fn view<'a>(key: &'a Key, owner: &'a Key, data: &'a [u8]) -> AccountView<'a> {
    AccountView { key, owner, data }
}

#[test]
fn a_good_state_binds_its_mints() {
    let d = state_data(USDAF, SUSDAF);
    assert_eq!(
        check_staking_state(view(&STATE, &PROGRAM, &d), &PROGRAM, &STATE, &SUSDAF),
        Ok((USDAF, SUSDAF))
    );
}

/// Another program's state, a state at another seed, a wrong
/// length or discriminator, a state of another share mint.
#[test]
fn a_bad_state_is_refused() {
    let d = state_data(USDAF, SUSDAF);
    let chk = |key: &Key, owner: &Key, data: &[u8], mint: &Key| {
        check_staking_state(view(key, owner, data), &PROGRAM, &STATE, mint)
    };
    assert_eq!(
        chk(&STATE, &OTHER, &d, &SUSDAF),
        Err(SourceError::StateOwner)
    );
    // The PDA at another seed (`abrafi_liquid_staking_state`) has another key.
    assert_eq!(
        chk(&OTHER, &PROGRAM, &d, &SUSDAF),
        Err(SourceError::StateKey)
    );
    assert_eq!(
        chk(&STATE, &PROGRAM, &d[..326], &SUSDAF),
        Err(SourceError::StateLength)
    );
    let mut longer = d.clone();
    longer.push(0);
    assert_eq!(
        chk(&STATE, &PROGRAM, &longer, &SUSDAF),
        Err(SourceError::StateLength)
    );
    let mut bad = d.clone();
    bad[0] ^= 1;
    assert_eq!(
        chk(&STATE, &PROGRAM, &bad, &SUSDAF),
        Err(SourceError::StateDiscriminator)
    );
    assert_eq!(
        chk(&STATE, &PROGRAM, &d, &OTHER),
        Err(SourceError::StateShareMint)
    );
}

#[test]
fn the_usdaf_mint_gives_the_offset() {
    let m = mint_data(Some(OTHER), 5, 6);
    assert_eq!(
        check_usdaf_mint(view(&USDAF, &SPL_TOKEN_PROGRAM_ID, &m), &USDAF),
        Ok(1_000_000)
    );
    assert_eq!(
        check_usdaf_mint(view(&OTHER, &SPL_TOKEN_PROGRAM_ID, &m), &USDAF),
        Err(SourceError::UsdafMintKey)
    );
    assert_eq!(
        check_usdaf_mint(view(&USDAF, &OTHER, &m), &USDAF),
        Err(SourceError::MintOwner)
    );
    let m9 = mint_data(None, 5, 9);
    assert_eq!(
        check_usdaf_mint(view(&USDAF, &SPL_TOKEN_PROGRAM_ID, &m9), &USDAF),
        Err(SourceError::MintDecimals)
    );
    let mut un = m.clone();
    un[45] = 0;
    assert_eq!(
        check_usdaf_mint(view(&USDAF, &SPL_TOKEN_PROGRAM_ID, &un), &USDAF),
        Err(SourceError::MintUninitialized)
    );
}

#[test]
fn a_good_source_reads_balance_and_supply() {
    let v = vault_data(USDAF, STATE, 1_077_674_970);
    let m = mint_data(Some(STATE), 1_072_717_233, 6);
    let r = read_source(
        &binding(),
        view(&VAULT, &SPL_TOKEN_PROGRAM_ID, &v),
        view(&SUSDAF, &SPL_TOKEN_PROGRAM_ID, &m),
    );
    assert_eq!(r, Ok((1_077_674_970, 1_072_717_233)));
    assert_eq!(
        check_vault_for_binding(view(&VAULT, &SPL_TOKEN_PROGRAM_ID, &v), &binding(), &VAULT),
        Ok(())
    );
}

/// The vault's key, owner (Token-2022 or another program), length,
/// state, mint and token owner.
#[test]
fn a_bad_vault_is_refused() {
    let token_2022: Key = [7; 32];
    let v = vault_data(USDAF, STATE, 10);
    let b = binding();
    let read = |key: &Key, owner: &Key, data: &[u8]| vault_balance(view(key, owner, data), &b);
    assert_eq!(
        read(&OTHER, &SPL_TOKEN_PROGRAM_ID, &v),
        Err(SourceError::VaultKey)
    );
    assert_eq!(read(&VAULT, &token_2022, &v), Err(SourceError::VaultOwner));
    assert_eq!(
        read(&VAULT, &SPL_TOKEN_PROGRAM_ID, &v[..164]),
        Err(SourceError::VaultLength)
    );
    // A Token-2022 account with extensions is longer than 165 bytes.
    let mut ext = v.clone();
    ext.extend_from_slice(&[0; 10]);
    assert_eq!(
        read(&VAULT, &SPL_TOKEN_PROGRAM_ID, &ext),
        Err(SourceError::VaultLength)
    );
    let mut un = v.clone();
    un[108] = 0;
    assert_eq!(
        read(&VAULT, &SPL_TOKEN_PROGRAM_ID, &un),
        Err(SourceError::VaultUninitialized)
    );
    un[108] = 3;
    assert_eq!(
        read(&VAULT, &SPL_TOKEN_PROGRAM_ID, &un),
        Err(SourceError::VaultUninitialized)
    );
    let wrong_mint = vault_data(SUSDAF, STATE, 10);
    assert_eq!(
        read(&VAULT, &SPL_TOKEN_PROGRAM_ID, &wrong_mint),
        Err(SourceError::VaultMint)
    );
    let wrong_owner = vault_data(USDAF, OTHER, 10);
    assert_eq!(
        read(&VAULT, &SPL_TOKEN_PROGRAM_ID, &wrong_owner),
        Err(SourceError::VaultTokenOwner)
    );
}

/// A frozen vault is still read but cannot be bound, nor can one with a
/// delegate or a close authority, nor any account but the canonical one.
#[test]
fn binding_is_stricter_than_reading() {
    let b = binding();
    let mut frozen = vault_data(USDAF, STATE, 10);
    frozen[108] = 2;
    assert_eq!(
        vault_balance(view(&VAULT, &SPL_TOKEN_PROGRAM_ID, &frozen), &b),
        Ok(10)
    );
    assert_eq!(
        check_vault_for_binding(view(&VAULT, &SPL_TOKEN_PROGRAM_ID, &frozen), &b, &VAULT),
        Err(SourceError::VaultFrozen)
    );
    let mut delegated = vault_data(USDAF, STATE, 10);
    delegated[72..76].copy_from_slice(&1u32.to_le_bytes());
    assert_eq!(
        check_vault_for_binding(view(&VAULT, &SPL_TOKEN_PROGRAM_ID, &delegated), &b, &VAULT),
        Err(SourceError::VaultDelegate)
    );
    let good = vault_data(USDAF, STATE, 10);
    assert_eq!(
        check_vault_for_binding(view(&OTHER, &SPL_TOKEN_PROGRAM_ID, &good), &b, &VAULT),
        Err(SourceError::VaultNotCanonical)
    );
    let mut closable = vault_data(USDAF, STATE, 10);
    closable[129..133].copy_from_slice(&1u32.to_le_bytes());
    assert_eq!(
        check_vault_for_binding(view(&VAULT, &SPL_TOKEN_PROGRAM_ID, &closable), &b, &VAULT),
        Err(SourceError::VaultCloseAuthority)
    );
}

/// The mint's key, owner, length, decimals and authority. A
/// mint-authority migration makes every read fail.
#[test]
fn a_bad_mint_is_refused() {
    let b = binding();
    let m = mint_data(Some(STATE), 7, 6);
    let read = |key: &Key, owner: &Key, data: &[u8]| share_supply(view(key, owner, data), &b);
    assert_eq!(read(&SUSDAF, &SPL_TOKEN_PROGRAM_ID, &m), Ok(7));
    assert_eq!(
        read(&USDAF, &SPL_TOKEN_PROGRAM_ID, &m),
        Err(SourceError::MintKey)
    );
    assert_eq!(read(&SUSDAF, &OTHER, &m), Err(SourceError::MintOwner));
    assert_eq!(
        read(&SUSDAF, &SPL_TOKEN_PROGRAM_ID, &m[..81]),
        Err(SourceError::MintLength)
    );
    assert_eq!(
        read(
            &SUSDAF,
            &SPL_TOKEN_PROGRAM_ID,
            &mint_data(Some(STATE), 7, 9)
        ),
        Err(SourceError::MintDecimals)
    );
    assert_eq!(
        read(
            &SUSDAF,
            &SPL_TOKEN_PROGRAM_ID,
            &mint_data(Some(OTHER), 7, 6)
        ),
        Err(SourceError::MintAuthority)
    );
    assert_eq!(
        read(&SUSDAF, &SPL_TOKEN_PROGRAM_ID, &mint_data(None, 7, 6)),
        Err(SourceError::MintAuthority)
    );
    let mut un = m.clone();
    un[45] = 0;
    assert_eq!(
        read(&SUSDAF, &SPL_TOKEN_PROGRAM_ID, &un),
        Err(SourceError::MintUninitialized)
    );
    // A malformed authority tag.
    let mut tag = m.clone();
    tag[0] = 2;
    assert_eq!(
        read(&SUSDAF, &SPL_TOKEN_PROGRAM_ID, &tag),
        Err(SourceError::MintAuthority)
    );
}

#[test]
fn the_token_program_id_is_classic_spl() {
    // Base58 `TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA`; Vega pins it to
    // its own `spl::SPL_TOKEN_PROGRAM_ID` too.
    assert_eq!(SPL_TOKEN_PROGRAM_ID[0], 6);
    assert_eq!(SPL_TOKEN_PROGRAM_ID[31], 169);
}
