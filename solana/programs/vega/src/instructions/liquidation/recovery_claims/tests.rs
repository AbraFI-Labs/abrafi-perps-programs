use super::*;
use crate::instructions::auction::restore_recovered_collateral::tests::event_at;
use crate::state::{LiquidationStage, RECOVERY_RELEASED_UNBACKED};

#[test]
fn the_held_claim_is_one_account_after_a_release_and_none_before() {
    let mut e = event_at(LiquidationStage::Insurance);
    assert_eq!(held_claim_accounts(&e), 0);
    assert_eq!(e.toward_released_claims(100), 0);
    e.recovery_released = RECOVERY_RELEASED_UNBACKED;
    assert_eq!(held_claim_accounts(&e), 1);
    assert_eq!(e.toward_released_claims(100), 100, "every payment counts");
}

fn held_claim_address(pool: &Pubkey, trader_account: &Pubkey, event_seq: u64) -> (Pubkey, u8) {
    Pubkey::find_program_address(
        &[
            HELD_CLAIM_SEED,
            pool.as_ref(),
            trader_account.as_ref(),
            &event_seq.to_le_bytes(),
        ],
        &crate::ID,
    )
}

#[test]
fn the_held_claim_address_is_per_pool_trader_and_event() {
    let p = Pubkey::new_unique();
    let t = Pubkey::new_unique();
    let (a, bump) = held_claim_address(&p, &t, 1);
    assert_eq!(
        Pubkey::create_program_address(
            &[
                HELD_CLAIM_SEED,
                p.as_ref(),
                t.as_ref(),
                &1u64.to_le_bytes(),
                &[bump]
            ],
            &crate::ID
        )
        .unwrap(),
        a
    );
    assert_ne!(a, held_claim_address(&p, &t, 2).0);
    assert_ne!(a, held_claim_address(&p, &Pubkey::new_unique(), 1).0);
    // `event_seq` counts per pool: another pool's event 1 is another claim.
    assert_ne!(a, held_claim_address(&Pubkey::new_unique(), &t, 1).0);
}
