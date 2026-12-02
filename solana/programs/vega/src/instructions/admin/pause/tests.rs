use super::*;

#[test]
fn only_the_config_authority_or_a_set_pause_key_may_pause() {
    let [authority, pause_key, stranger] = [1u8, 2, 3].map(|b| Pubkey::new_from_array([b; 32]));
    let none = Pubkey::default();
    assert_eq!(
        pause_signer(&authority, &authority, &pause_key),
        Some(false)
    );
    assert_eq!(pause_signer(&pause_key, &authority, &pause_key), Some(true));
    assert_eq!(pause_signer(&stranger, &authority, &pause_key), None);
    // With no pause key, only the config authority pauses; the default key is
    // never compared as a pause key.
    assert_eq!(pause_signer(&authority, &authority, &none), Some(false));
    assert_eq!(pause_signer(&none, &authority, &none), None);
    assert_eq!(pause_signer(&stranger, &authority, &none), None);
}
