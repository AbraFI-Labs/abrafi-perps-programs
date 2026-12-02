use super::*;

fn mint_a() -> Pubkey {
    Pubkey::new_from_array([1u8; 32])
}

fn empty_trader() -> TraderAccount {
    TraderAccount {
        owner: Pubkey::default(),
        vega_state: Pubkey::default(),
        bump: 0,
        account_index: 0,
        copy_mandate: Pubkey::default(),
    }
}

// ══════════════════════════════════════════════════════════════════════
//  Critical: the deposit solvency bound must be
//  program-owned, not reconstructed from caller-supplied accounts.
// ══════════════════════════════════════════════════════════════════════

fn vault_with(total_deposited: u64, total_claimed: u64) -> VaultLedger {
    VaultLedger {
        vega_state: Pubkey::default(),
        mint: mint_a(),
        vault_authority: Pubkey::default(),
        total_deposited,
        total_locked: 0,
        bump: 0,
        total_claimed,
    }
}

/// The exploit, encoded. PRE-FIX `deposit_collateral` summed claims from
/// `ctx.remaining_accounts`; an EMPTY list made the loop a no-op so the
/// bound collapsed to the caller's own post-credit balance. A trader with a
/// zero balance could therefore credit themselves the vault's ENTIRE
/// `total_deposited` with no tokens moving.
///
/// This test asserts the two arithmetics side by side: the old
/// caller-controlled bound ACCEPTS the theft, the new program-owned bound
/// REJECTS it.
#[test]
fn empty_remaining_accounts_no_longer_defeats_the_bound() {
    // Vault custodies $600. Other traders already claim ALL of it.
    let custody: u64 = 600_000_000;
    let others_claim: u64 = 600_000_000;
    let attacker_balance_before: u64 = 0;
    let steal: u64 = 600_000_000;

    // ── PRE-FIX: attacker passes NO remaining accounts. `claimed` is just
    //    their own post-credit balance, so the check passes.
    let claimed_prefix = attacker_balance_before + steal;
    assert!(
        claimed_prefix <= custody,
        "pre-fix: an empty remaining_accounts list wrongly authorized the theft"
    );

    // ── POST-FIX: the bound is the program-owned aggregate, which already
    //    counts the other holders. No caller input participates.
    let vault = vault_with(custody, others_claim);
    let post_credit = vault.total_claimed.checked_add(steal).unwrap();
    assert!(
        post_credit > vault.total_deposited,
        "post-fix: total_claimed + amount must exceed custody and be rejected"
    );
}

/// The aggregate must round-trip: a credit followed by an equal debit
/// returns the counter to its starting value. If `total_claimed` ratcheted
/// up on withdrawals it would eventually brick every deposit on the mint.
#[test]
fn claimed_aggregate_round_trips() {
    let mut vault = vault_with(600_000_000, 0);

    vault.total_claimed = vault.total_claimed.checked_add(250_000_000).unwrap();
    assert_eq!(vault.total_claimed, 250_000_000);
    assert!(vault.total_claimed <= vault.total_deposited);

    // Debit side saturates deliberately: a debit must never abort on a
    // counter seeded low before `reconcile_vault_claimed` has run.
    vault.total_claimed = vault.total_claimed.saturating_sub(250_000_000);
    assert_eq!(vault.total_claimed, 0, "credit+debit must be a no-op");

    // Underflow floors at zero rather than wrapping to u64::MAX, which
    // would authorize an unbounded credit on the next deposit.
    vault.total_claimed = vault.total_claimed.saturating_sub(1);
    assert_eq!(vault.total_claimed, 0, "must floor, never wrap");
}

/// A ledger created before `total_claimed` existed deserializes it as 0 from
/// zeroed padding. That is INDISTINGUISHABLE from a genuinely empty vault,
/// so the new check would authorize credits up to full custody all over
/// again — which is exactly the hole the counter closed. This test pins why
/// `reconcile_vault_claimed` is mandatory before the guard can be trusted,
/// and that it records insolvency rather than clamping it.
#[test]
fn zeroed_legacy_counter_needs_backfill() {
    // Legacy ledger: real custody $600, real claims $600, counter reads 0.
    let legacy = vault_with(600_000_000, 0);
    assert!(
        legacy.total_claimed.checked_add(600_000_000).unwrap() <= legacy.total_deposited,
        "un-backfilled counter re-opens the hole — backfill is mandatory"
    );

    // Post-backfill with the July devnet shape: claims vastly exceed
    // custody, so the counter records the truth and every further deposit
    // is refused until custody catches up.
    let backfilled = vault_with(600_000_000, 23_337_460_063_524);
    assert!(
        backfilled.total_claimed > backfilled.total_deposited,
        "backfill must record insolvency, not clamp it"
    );
    assert!(
        backfilled.total_claimed.checked_add(1).unwrap() > backfilled.total_deposited,
        "deposits stay blocked on an insolvent mint"
    );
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
