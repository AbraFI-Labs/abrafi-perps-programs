//! Debt-pool use: the owner's standing borrow consent, the settler's
//! reservation and release of the trader's credit line, covering a pending
//! loss by a draw on the line (and the settlement reassessment), classifying
//! what is left, repaying from a USDaf deposit, and reading a trader's debt
//! for margin.
pub mod cover_outcome;
pub mod cover_pending_loss;
#[cfg(feature = "borrow-auction")]
pub mod credit_line;
pub mod debt_margin;
pub mod deposit_repay;
#[cfg(feature = "borrow-auction")]
pub mod release_credit_line;
#[cfg(feature = "borrow-auction")]
pub mod reserve_credit_line;
#[cfg(feature = "borrow-auction")]
pub mod set_borrow_consent;
