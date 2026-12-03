use super::*;
use proptest::prelude::*;

fn fund() -> InsuranceFund {
    InsuranceFund {
        version: INSURANCE_FUND_VERSION,
        bump: 1,
        authority_bump: 2,
        pool: Pubkey::new_unique(),
        mint: Pubkey::new_unique(),
        vault: Pubkey::new_unique(),
        balance_tracked: 0,
        fees_received_total: 0,
        sale_fees_received_total: 0,
        contributions_total: 0,
        paid_total: 0,
        withdrawn_total: 0,
        max_event_share_bps: 0,
        open_budget_total: 0,
        enabled: false,
        min_enable_balance: 0,
        revision: 0,
        repaid_total: 0,
    }
}

#[test]
fn layout_is_pinned() {
    let mut data = Vec::new();
    fund().try_serialize(&mut data).unwrap();
    assert_eq!(data.len(), InsuranceFund::LEN);
    assert_eq!(InsuranceFund::LEN, 190);
}

#[test]
fn ready_needs_each_condition() {
    let mut f = fund();
    f.enabled = true;
    f.max_event_share_bps = 1;
    f.min_enable_balance = 100;
    f.balance_tracked = 100;
    assert!(f.ready());
    for broken in [
        InsuranceFund {
            enabled: false,
            ..f.clone()
        },
        InsuranceFund {
            max_event_share_bps: 0,
            ..f.clone()
        },
        InsuranceFund {
            min_enable_balance: 0,
            ..f.clone()
        },
        InsuranceFund {
            balance_tracked: 99,
            ..f.clone()
        },
    ] {
        assert!(!broken.ready());
    }
}

#[test]
fn fund_ledger_amounts_and_overflow() {
    let mut f = fund();
    assert_eq!(
        f.credit_contribution(0).unwrap_err(),
        LiquidationError::PolicyValueInvalid.into()
    );
    f.credit_contribution(1).unwrap();
    assert_eq!(
        (f.balance_tracked, f.contributions_total, f.revision),
        (1, 1, 1)
    );
    f.balance_tracked = u64::MAX;
    let before = f.clone();
    assert_eq!(
        f.credit_contribution(1).unwrap_err(),
        VegaError::MathOverflow.into()
    );
    assert_eq!(f.balance_tracked, before.balance_tracked);
}

#[test]
fn a_collected_fee_raises_the_balance_and_the_fee_total() {
    let mut f = fund();
    assert_eq!(
        f.credit_fee(0).unwrap_err(),
        LiquidationError::PolicyValueInvalid.into()
    );
    let before = f.clone();
    f.credit_fee(7).unwrap();
    assert_eq!(
        (f.balance_tracked, f.fees_received_total, f.contributions_total, f.revision),
        (before.balance_tracked + 7, before.fees_received_total + 7, before.contributions_total, before.revision + 1)
    );
    f.fees_received_total = u64::MAX;
    let kept = f.clone();
    assert_eq!(f.credit_fee(1).unwrap_err(), VegaError::MathOverflow.into());
    assert_eq!((f.balance_tracked, f.revision), (kept.balance_tracked, kept.revision));
}

#[test]
fn a_repayment_raises_the_balance_and_the_repaid_total_only() {
    let mut f = fund();
    assert_eq!(
        f.credit_repayment(0).unwrap_err(),
        LiquidationError::PolicyValueInvalid.into()
    );
    f.open_budget_total = 3;
    let before = f.clone();
    f.credit_repayment(9).unwrap();
    assert_eq!(
        (
            f.balance_tracked,
            f.repaid_total,
            f.open_budget_total,
            f.fees_received_total,
            f.revision
        ),
        (before.balance_tracked + 9, 9, 3, 0, before.revision + 1)
    );
    f.repaid_total = u64::MAX;
    let kept = f.clone();
    assert_eq!(
        f.credit_repayment(1).unwrap_err(),
        VegaError::MathOverflow.into()
    );
    assert_eq!(
        (f.balance_tracked, f.revision),
        (kept.balance_tracked, kept.revision)
    );
}

#[test]
fn withdraw_ledger_math() {
    let mut f = fund();
    f.balance_tracked = 1_000;
    f.open_budget_total = 400;
    assert_eq!(
        f.debit_withdrawal(601, 0).unwrap_err(),
        LiquidationError::InsuranceSurplusLocked.into()
    );
    assert_eq!(
        f.debit_withdrawal(0, 0).unwrap_err(),
        LiquidationError::PolicyValueInvalid.into()
    );
    f.debit_withdrawal(600, 0).unwrap();
    assert_eq!((f.balance_tracked, f.withdrawn_total), (400, 600));
    assert_eq!(f.surplus(0), 0);
    // The minimum is kept while liquidation is enabled.
    f.balance_tracked = 1_000;
    f.open_budget_total = 0;
    assert_eq!(
        f.debit_withdrawal(901, 100).unwrap_err(),
        LiquidationError::InsuranceSurplusLocked.into()
    );
    f.debit_withdrawal(900, 100).unwrap();
    assert_eq!(f.balance_tracked, 100);
    f.open_budget_total = 0;
    // Budgets above the balance (cannot happen, but never underflow).
    f.open_budget_total = 10_000;
    assert_eq!(f.surplus(0), 0);
}

proptest! {
    /// Any sequence of contributions and withdrawals keeps the balance at
    /// contributions − withdrawals and never below the open budgets.
    #[test]
    fn ledger_balances(ops in proptest::collection::vec((any::<bool>(), 0u64..1_000_000), 0..64), budget in 0u64..500_000) {
        let mut f = fund();
        f.open_budget_total = budget;
        for (fund_it, amount) in ops {
            let before = f.clone();
            let r = if fund_it { f.credit_contribution(amount) } else { f.debit_withdrawal(amount, 0) };
            if r.is_err() {
                prop_assert_eq!(f.balance_tracked, before.balance_tracked);
            }
            prop_assert_eq!(f.balance_tracked, f.contributions_total - f.withdrawn_total);
            if !fund_it && r.is_ok() {
                prop_assert!(f.balance_tracked >= f.open_budget_total);
            }
        }
    }
}

#[test]
fn a_payment_leaves_balance_and_open_budget_and_is_counted() {
    let mut f = fund();
    f.credit_contribution(100).unwrap();
    f.open_budget_total = 50;
    f.debit_payment(30).unwrap();
    assert_eq!((f.balance_tracked, f.open_budget_total, f.paid_total, f.revision), (70, 20, 30, 2));
    // Never above the open budgets or the balance; never 0.
    assert!(f.clone().debit_payment(21).is_err());
    assert!(f.clone().debit_payment(0).is_err());
    f.open_budget_total = 1_000;
    assert!(f.clone().debit_payment(71).is_err());
}

proptest! {
    /// Over random contributions, fees, payments and withdrawals the ledger
    /// identity holds: balance = contributions + fees + sale fees +
    /// repayments − paid − withdrawn, and the open budgets never exceed the balance.
    #[test]
    fn prop_insurance_ledger(steps in proptest::collection::vec((0u8..5, 1u64..1_000_000), 1..60)) {
        let mut f = fund();
        for (kind, amount) in steps {
            let _ = match kind {
                0 if amount % 2 == 0 => f.credit_contribution(amount),
                0 => f.credit_repayment(amount),
                1 => f.credit_fee(amount),
                2 => f.credit_sale_fee(amount),
                3 => {
                    // An event opens a budget of at most the balance's half.
                    let b = (f.balance_tracked - f.open_budget_total).min(amount) / 2;
                    f.open_budget_total += b;
                    if b > 0 { f.debit_payment(b.min(amount)) } else { Ok(()) }
                }
                _ => f.debit_withdrawal(amount, 0),
            };
            let came_in = f.contributions_total + f.fees_received_total + f.sale_fees_received_total + f.repaid_total;
            prop_assert_eq!(f.balance_tracked, came_in - f.paid_total - f.withdrawn_total);
            prop_assert!(f.open_budget_total <= f.balance_tracked);
        }
    }
}
