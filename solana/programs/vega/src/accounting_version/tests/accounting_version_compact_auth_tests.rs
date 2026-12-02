#[test]
fn lk3_debt_draw_auth_default_dispatch_is_absent() {
    let digest =
        solana_sha256_hasher::hashv(&[b"global:begin_original_debt_draw_session_v2"]).to_bytes();
    let mut wire = digest[..8].to_vec();
    wire.extend([0; 495]);
    assert_eq!(
        crate::entry(&crate::ID, &[], &wire),
        Err(anchor_lang::solana_program::program_error::ProgramError::Custom(101))
    );
}
