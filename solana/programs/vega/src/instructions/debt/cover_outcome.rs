//! What a settlement cover's remaining loss means for the keeper: covered,
//! waiting (a pause, a flag, the minimum draw, pool cash, a protocol cap, a
//! price), or needing a collateral sale. One pure function, `classify_cover`,
//! so the settlement cover and the auction's forced-open check can never
//! disagree.
//!
//! A sale is reported only for what the line itself cannot cover: all of it
//! with no consent, an expired one, or a reassessment that ran with every
//! gate open and fresh prices and failed its health test; only the part
//! beyond the authorization room when that room is short. A switched-off
//! feature, a pause, a short pool, the per-record cap, a stale price or a
//! remainder below the pool's minimum draw only defers the loss, so the
//! launch defaults (reservations off) never ask for a sale. While
//! `ProtocolConfig.sale_for_uncovered_loss` is off, an account at or above
//! maintenance margin is not sold either (`SaleDisabled`); below maintenance
//! the sale stands.

use crate::events::{CoverDeferReason, PendingLossCoverOutcome};
#[cfg(feature = "borrow-auction")]
use anchor_lang::prelude::*;
#[cfg(feature = "borrow-auction")]
use vega_liquidity::errors::LiquidityError;

/// Why a cover step stopped with part of the loss left.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg(feature = "borrow-auction")]
pub(crate) enum CoverLimit {
    /// A step was skipped by a pause, a flag, the
    /// minimum draw, the per-record cap, or a vega-liquidity refusal that is
    /// not the trader's limit; the loss waits for the next cover.
    Skipped(CoverDeferReason),
    /// The reassessment was limited by the pool's unreserved cash.
    PoolShort,
    /// A price the reassessment health test needs cannot be used now.
    PriceUnavailable,
    /// The line cannot grow at all: no consent, an expired consent, or the
    /// reassessment's health test failed with every gate open and fresh
    /// prices. The whole remainder is the line's.
    LineCannotGrow,
}

#[cfg(feature = "borrow-auction")]
impl CoverLimit {
    /// A limit on the part of the loss the authorization could still cover
    /// (the minimum draw, the per-record cap, the pool's cash): it explains
    /// that part only, so a sale for the part beyond the authorization still
    /// stands. Every other skip (a pause, a flag, a refusal) stops the line
    /// as a whole, and a stale price leaves nothing to judge a sale on.
    fn bounds_only_the_coverable_part(self) -> bool {
        matches!(
            self,
            Self::PoolShort
                | Self::Skipped(CoverDeferReason::BelowMinimumDraw)
                | Self::Skipped(CoverDeferReason::LineCap)
        )
    }
}

/// What `classify_cover` reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg(feature = "borrow-auction")]
pub(crate) struct CoverFacts {
    /// USDaf atoms of loss still uncovered, rounded up (0 when covered).
    pub(crate) remaining: u64,
    /// Atoms drawn from the existing reservation.
    pub(crate) drawn: u64,
    /// Atoms reserved and drawn by the settlement reassessment.
    pub(crate) reassessed: u64,
    /// Why the loss remains; `None` reads as an unexplained stop, which
    /// waits (never a sale) unless `sale` asks for one.
    pub(crate) limit: Option<CoverLimit>,
    /// Atoms the authorization room cannot cover (`need − room`), 0 when the
    /// room was enough or not reached. Capped at `remaining`.
    pub(crate) sale: u64,
    /// vega-liquidity's `min_borrow`, in atoms.
    pub(crate) min_borrow: u64,
    /// `ProtocolConfig.sale_for_uncovered_loss`.
    pub(crate) sale_for_uncovered_loss: bool,
    /// Whether cross equity, the remaining loss counted, is at or above cross
    /// maintenance margin; `None` when not read or no usable price. Read only
    /// when `needs_maintenance` says so.
    pub(crate) at_or_above_maintenance: Option<bool>,
}

/// What the line and the protocol left of a loss, before the maintenance
/// read: the facts `classify_cover` reads. Its one caller is
/// `cover_pending_loss::judge_cover`, which the settlement cover runs and
/// the auction runs through `SaleTrigger` (the forced open and the
/// liquidation key's cancels), so both classify the same state the same
/// way. `at_or_above_maintenance` starts unread; the caller reads it when
/// `needs_maintenance` asks for it.
#[cfg(feature = "borrow-auction")]
pub(crate) fn cover_facts_for(
    remaining: u64,
    (drawn, reassessed): (u64, u64),
    limit: Option<CoverLimit>,
    sale: u64,
    min_borrow: u64,
    sale_for_uncovered_loss: bool,
) -> CoverFacts {
    CoverFacts {
        remaining,
        drawn,
        reassessed,
        limit,
        sale,
        min_borrow,
        sale_for_uncovered_loss,
        at_or_above_maintenance: None,
    }
}

/// The classified result of one cover.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// Shared by both builds; the core build, with no line, constructs only
// `Covered` and `Deferred`.
#[cfg_attr(not(feature = "borrow-auction"), allow(dead_code))]
pub(crate) enum CoverOutcome {
    /// Nothing was owed.
    Covered,
    /// The whole loss was drawn: `drawn` from the reservation, `reassessed`
    /// by the settlement reassessment.
    Borrowed { drawn: u64, reassessed: u64 },
    /// The pool's unreserved cash was the limit; no sale.
    PoolShort { remaining: u64 },
    /// A step was skipped; no sale; retried at the next cover.
    Deferred {
        remaining: u64,
        reason: CoverDeferReason,
    },
    /// The keeper may open a forced collateral sale for `sale` atoms (at most
    /// `remaining`); the rest of `remaining` stays a pending liability that
    /// only the pool's cash or a protocol limit stopped.
    SaleRequired { remaining: u64, sale: u64 },
    /// A price the decision needs cannot be used now; no sale on stale data.
    PriceUnavailable,
}

impl CoverOutcome {
    /// The event's outcome.
    pub(crate) fn event(self) -> PendingLossCoverOutcome {
        match self {
            Self::Covered => PendingLossCoverOutcome::Covered,
            Self::Borrowed { .. } => PendingLossCoverOutcome::Borrowed,
            Self::PoolShort { .. } => PendingLossCoverOutcome::PoolShort,
            Self::Deferred { reason, .. } => PendingLossCoverOutcome::Deferred { reason },
            Self::SaleRequired { .. } => PendingLossCoverOutcome::SaleRequired,
            Self::PriceUnavailable => PendingLossCoverOutcome::PriceUnavailable,
        }
    }

    /// The atoms a forced sale may be opened for (0 unless `SaleRequired`).
    pub(crate) fn sale(self) -> u64 {
        match self {
            Self::SaleRequired { sale, .. } => sale,
            _ => 0,
        }
    }
}

/// The outcome of a cover, in this order:
/// 1. nothing left: `Covered` or `Borrowed`;
/// 2. a remainder below `min_borrow`, whatever stopped the cover:
///    `Deferred { BelowMinimumDraw }` (dust never opens a forced lot, even
///    without a consent);
/// 3. a stop of the whole line: a pause, flag or refusal `Deferred`, a stale
///    price `PriceUnavailable`;
/// 4. the line's own shortfall: everything for `LineCannotGrow`, else
///    `sale` (the part beyond the authorization room); at or above
///    `min_borrow` it is `SaleRequired`, or with `sale_for_uncovered_loss`
///    off `Deferred { SaleDisabled }` at or above maintenance
///    (`PriceUnavailable` when that could not be read);
/// 5. otherwise the limit on the coverable part: `PoolShort`, or
///    `Deferred` (`LineCap`, `BelowMinimumDraw`, or `LineUnavailable` when
///    unexplained).
#[cfg(feature = "borrow-auction")]
pub(crate) fn classify_cover(f: &CoverFacts) -> CoverOutcome {
    use CoverDeferReason as D;
    let remaining = f.remaining;
    if remaining == 0 {
        return if f.drawn == 0 && f.reassessed == 0 {
            CoverOutcome::Covered
        } else {
            CoverOutcome::Borrowed {
                drawn: f.drawn,
                reassessed: f.reassessed,
            }
        };
    }
    if remaining < f.min_borrow {
        return CoverOutcome::Deferred {
            remaining,
            reason: D::BelowMinimumDraw,
        };
    }
    let sale = match f.limit {
        Some(CoverLimit::PriceUnavailable) => return CoverOutcome::PriceUnavailable,
        Some(CoverLimit::Skipped(reason))
            if !CoverLimit::Skipped(reason).bounds_only_the_coverable_part() =>
        {
            return CoverOutcome::Deferred { remaining, reason }
        }
        Some(CoverLimit::LineCannotGrow) => remaining,
        _ => f.sale.min(remaining),
    };
    if sale > 0 && sale >= f.min_borrow {
        if f.sale_for_uncovered_loss {
            return CoverOutcome::SaleRequired { remaining, sale };
        }
        return match f.at_or_above_maintenance {
            Some(true) => CoverOutcome::Deferred {
                remaining,
                reason: D::SaleDisabled,
            },
            Some(false) => CoverOutcome::SaleRequired { remaining, sale },
            None => CoverOutcome::PriceUnavailable,
        };
    }
    match f.limit {
        Some(CoverLimit::PoolShort) => CoverOutcome::PoolShort { remaining },
        Some(CoverLimit::Skipped(reason)) => CoverOutcome::Deferred { remaining, reason },
        _ => CoverOutcome::Deferred {
            remaining,
            reason: D::LineUnavailable,
        },
    }
}

/// Whether `classify_cover` needs `at_or_above_maintenance`: only when the
/// outcome would be a sale and `sale_for_uncovered_loss` is off.
#[cfg(feature = "borrow-auction")]
pub(crate) fn needs_maintenance(f: &CoverFacts) -> bool {
    !f.sale_for_uncovered_loss
        && matches!(
            classify_cover(&CoverFacts {
                sale_for_uncovered_loss: true,
                ..*f
            }),
            CoverOutcome::SaleRequired { .. }
        )
}

/// The limit a vega-liquidity preflight refusal (`reserve_quote`,
/// `draw_quote`, or the config's own gates) stands for, by its code:
/// - 10006 `Paused` (global or debt pause): `Deferred { PoolPaused }`.
/// - 10007 `BorrowDisabled`, 10017 `InvalidRateParams` (no rate set),
///   10009 `OnHold` (a liquidation draw's hook): `Deferred { BorrowDisabled }`.
/// - 10049 `ReserveDisabled`: `Deferred { ReserveDisabled }`.
/// - 10011 `BelowMinBorrow`: `Deferred { BelowMinimumDraw }`.
/// - 10047 `PoolCapacityExceeded`: `PoolShort` (pool cash, never a sale).
/// - 10013 `DebtLimitExceeded` (the per-record cap, a protocol setting, not
///   the trader's authorization): `Deferred { LineCap }`, never a sale.
/// - 10045 `AuthorizationExceeded`: `LineCannotGrow` (a sale).
/// - Anything else (a stale consent version, a record or vault that does not
///   match, a broken pool invariant) is not the trader's limit and cannot
///   arise while the accounts Vega checked hold: `Deferred
///   { LineUnavailable }`, never a sale.
#[cfg(feature = "borrow-auction")]
pub(crate) fn limit_of_line_refusal(code: u32) -> CoverLimit {
    use CoverDeferReason as D;
    let is = |e: LiquidityError| code == u32::from(e);
    if is(LiquidityError::Paused) {
        CoverLimit::Skipped(D::PoolPaused)
    } else if is(LiquidityError::BorrowDisabled)
        || is(LiquidityError::InvalidRateParams)
        || is(LiquidityError::OnHold)
    {
        CoverLimit::Skipped(D::BorrowDisabled)
    } else if is(LiquidityError::ReserveDisabled) {
        CoverLimit::Skipped(D::ReserveDisabled)
    } else if is(LiquidityError::BelowMinBorrow) {
        CoverLimit::Skipped(D::BelowMinimumDraw)
    } else if is(LiquidityError::PoolCapacityExceeded) {
        CoverLimit::PoolShort
    } else if is(LiquidityError::DebtLimitExceeded) {
        CoverLimit::Skipped(D::LineCap)
    } else if is(LiquidityError::AuthorizationExceeded) {
        CoverLimit::LineCannotGrow
    } else {
        CoverLimit::Skipped(D::LineUnavailable)
    }
}

/// The custom code of a vega-liquidity refusal (`u32::MAX` for a program
/// error, which maps to `LineUnavailable`).
#[cfg(feature = "borrow-auction")]
pub(crate) fn refusal_code(e: &Error) -> u32 {
    match e {
        Error::AnchorError(x) => x.error_code_number,
        Error::ProgramError(_) => u32::MAX,
    }
}

// The helpers under test are built only with the auction and the line.
#[cfg(all(test, feature = "borrow-auction"))]
mod tests;
