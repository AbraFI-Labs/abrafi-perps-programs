use super::*;

fn empty_trader() -> TraderAccount {
    TraderAccount {
        owner: Pubkey::default(),
        vega_state: Pubkey::default(),
        bump: 0,
        account_index: 0,
        copy_mandate: Pubkey::default(),
    }
}

#[test]
fn trader_account_len_is_pinned() {
    // vega-liquidity copies this value (VEGA_TRADER_ACCOUNT_LEN) to recognise trader accounts.
    assert_eq!(TraderAccount::LEN, 107);
}

/// The trader account holds the owner (8), the root (40), the bump (72),
/// `account_index` (73) and `copy_mandate` (75), and nothing else: indexers
/// filter on the index and the binding at these fixed offsets.
#[test]
fn trader_account_offsets_are_pinned() {
    use anchor_lang::{AccountSerialize, Discriminator};
    let mut t = empty_trader();
    t.owner = Pubkey::new_from_array([0x11; 32]);
    t.vega_state = Pubkey::new_from_array([0x22; 32]);
    t.bump = 0xFE;
    t.account_index = 0xBEEF;
    t.copy_mandate = Pubkey::new_from_array([0xAB; 32]);
    let mut data = Vec::new();
    t.try_serialize(&mut data).unwrap();
    assert_eq!(&data[..8], TraderAccount::DISCRIMINATOR);
    assert_eq!(&data[8..40], &[0x11; 32]);
    assert_eq!(&data[40..72], &[0x22; 32]);
    assert_eq!(data[72], 0xFE);
    assert_eq!(TraderAccount::ACCOUNT_INDEX_OFFSET, 73);
    assert_eq!(&data[73..75], &[0xEF, 0xBE]);
    assert_eq!(TraderAccount::COPY_MANDATE_OFFSET, 75);
    assert_eq!(&data[75..107], &[0xAB; 32]);
    // No padding: the serialized account is exactly LEN, so a new field
    // must grow LEN (and vega-liquidity's copy of it).
    assert_eq!(data.len(), TraderAccount::LEN);
}
