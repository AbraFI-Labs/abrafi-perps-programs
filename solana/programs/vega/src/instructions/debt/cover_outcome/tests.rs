use super::*;
use CoverDeferReason as D;

const MIN: u64 = 1_000_000;

fn facts(remaining: u64, limit: Option<CoverLimit>) -> CoverFacts {
    CoverFacts {
        remaining,
        drawn: 0,
        reassessed: 0,
        limit,
        sale: 0,
        min_borrow: MIN,
        sale_for_uncovered_loss: true,
        at_or_above_maintenance: None,
    }
}

// `UnconvertedShares` never reaches the classifier (the cover returns it
// before classifying), but as a skipped step it reads like every other
// whole-line deferral, so it is listed for the tag and deferral checks.
const ALL_REASONS: [CoverDeferReason; 11] = [
    D::SoftPause,
    D::PoolPaused,
    D::BorrowDisabled,
    D::ReserveDisabled,
    D::ReassessDisabled,
    D::BelowMinimumDraw,
    D::SaleDisabled,
    D::LineUnavailable,
    D::LineCap,
    D::LineOtherPool,
    D::UnconvertedShares,
];

fn all_limits() -> Vec<Option<CoverLimit>> {
    let mut v: Vec<Option<CoverLimit>> = ALL_REASONS
        .iter()
        .map(|r| Some(CoverLimit::Skipped(*r)))
        .collect();
    v.extend([
        Some(CoverLimit::PoolShort),
        Some(CoverLimit::PriceUnavailable),
        Some(CoverLimit::LineCannotGrow),
        None,
    ]);
    v
}

#[test]
fn nothing_left_is_covered_or_borrowed_whatever_the_limit() {
    for limit in all_limits() {
        for sale in [true, false] {
            let f = CoverFacts {
                sale_for_uncovered_loss: sale,
                ..facts(0, limit)
            };
            assert_eq!(classify_cover(&f), CoverOutcome::Covered);
            let f = CoverFacts {
                drawn: 300,
                reassessed: 600,
                ..f
            };
            assert_eq!(
                classify_cover(&f),
                CoverOutcome::Borrowed {
                    drawn: 300,
                    reassessed: 600
                }
            );
            assert!(!needs_maintenance(&f));
        }
    }
}

/// Dust below `min_borrow` waits in every case, with or without a consent
/// (a line that cannot grow) and whatever the switch: no forced lot opens
/// for it. At exactly `min_borrow` the limit decides.
#[test]
fn a_remainder_below_the_minimum_draw_is_deferred_in_every_case() {
    for limit in all_limits() {
        for sale in [true, false] {
            for maintenance in [None, Some(true), Some(false)] {
                let f = CoverFacts {
                    sale_for_uncovered_loss: sale,
                    at_or_above_maintenance: maintenance,
                    ..facts(MIN - 1, limit)
                };
                assert_eq!(
                    classify_cover(&f),
                    CoverOutcome::Deferred {
                        remaining: MIN - 1,
                        reason: D::BelowMinimumDraw
                    },
                    "{limit:?}"
                );
                assert!(!needs_maintenance(&f));
            }
        }
    }
    assert_eq!(
        classify_cover(&facts(MIN, Some(CoverLimit::LineCannotGrow))),
        CoverOutcome::SaleRequired {
            remaining: MIN,
            sale: MIN
        }
    );
    // `min_borrow` 0 never defers for dust.
    let f = CoverFacts {
        min_borrow: 0,
        ..facts(1, Some(CoverLimit::LineCannotGrow))
    };
    assert_eq!(
        classify_cover(&f),
        CoverOutcome::SaleRequired {
            remaining: 1,
            sale: 1
        }
    );
}

/// Every pause, flag and skip is `Deferred` with its reason, never a sale,
/// under either switch setting.
#[test]
fn every_skipped_step_is_deferred_never_a_sale() {
    for reason in ALL_REASONS {
        for sale in [true, false] {
            for maintenance in [None, Some(true), Some(false)] {
                let f = CoverFacts {
                    sale_for_uncovered_loss: sale,
                    at_or_above_maintenance: maintenance,
                    ..facts(5 * MIN, Some(CoverLimit::Skipped(reason)))
                };
                assert_eq!(
                    classify_cover(&f),
                    CoverOutcome::Deferred {
                        remaining: 5 * MIN,
                        reason
                    }
                );
                assert!(!needs_maintenance(&f));
            }
        }
    }
    // An unexplained stop waits too.
    assert_eq!(
        classify_cover(&facts(5 * MIN, None)),
        CoverOutcome::Deferred {
            remaining: 5 * MIN,
            reason: D::LineUnavailable
        }
    );
}

#[test]
fn pool_cash_and_prices_never_ask_for_a_sale() {
    for sale in [true, false] {
        for maintenance in [None, Some(true), Some(false)] {
            let f = CoverFacts {
                sale_for_uncovered_loss: sale,
                at_or_above_maintenance: maintenance,
                ..facts(5 * MIN, Some(CoverLimit::PoolShort))
            };
            assert_eq!(
                classify_cover(&f),
                CoverOutcome::PoolShort { remaining: 5 * MIN }
            );
            let f = CoverFacts {
                limit: Some(CoverLimit::PriceUnavailable),
                ..f
            };
            assert_eq!(classify_cover(&f), CoverOutcome::PriceUnavailable);
        }
    }
}

/// A line that cannot grow asks for a sale while the switch is on (the
/// maintenance reading is ignored); off, only an account below maintenance
/// is sold, one at or above it waits (`SaleDisabled`), and an unreadable
/// maintenance test is `PriceUnavailable`.
#[test]
fn the_sale_switch_only_spares_an_account_at_or_above_maintenance() {
    let f = facts(5 * MIN, Some(CoverLimit::LineCannotGrow));
    for maintenance in [None, Some(true), Some(false)] {
        let on = CoverFacts {
            at_or_above_maintenance: maintenance,
            ..f
        };
        assert_eq!(
            classify_cover(&on),
            CoverOutcome::SaleRequired {
                remaining: 5 * MIN,
                sale: 5 * MIN
            }
        );
        assert!(!needs_maintenance(&on));
    }
    let off = CoverFacts {
        sale_for_uncovered_loss: false,
        ..f
    };
    assert!(needs_maintenance(&off));
    for (maintenance, outcome) in [
        (
            Some(true),
            CoverOutcome::Deferred {
                remaining: 5 * MIN,
                reason: D::SaleDisabled,
            },
        ),
        (
            Some(false),
            CoverOutcome::SaleRequired {
                remaining: 5 * MIN,
                sale: 5 * MIN,
            },
        ),
        (None, CoverOutcome::PriceUnavailable),
    ] {
        let f = CoverFacts {
            at_or_above_maintenance: maintenance,
            ..off
        };
        assert_eq!(classify_cover(&f), outcome, "{maintenance:?}");
    }
    // A partial draw before the limit does not change the classification.
    let f = CoverFacts {
        drawn: 7,
        reassessed: 9,
        ..facts(5 * MIN, Some(CoverLimit::LineCannotGrow))
    };
    assert_eq!(
        classify_cover(&f),
        CoverOutcome::SaleRequired {
            remaining: 5 * MIN,
            sale: 5 * MIN
        }
    );
}

/// The launch defaults (reservations off) leave an uncovered loss
/// `Deferred`, never `SaleRequired`.
#[test]
fn launch_defaults_never_ask_for_a_sale() {
    let code = u32::from(LiquidityError::ReserveDisabled);
    let f = facts(5 * MIN, Some(limit_of_line_refusal(code)));
    assert_eq!(
        classify_cover(&f),
        CoverOutcome::Deferred {
            remaining: 5 * MIN,
            reason: D::ReserveDisabled
        }
    );
}

#[test]
fn vega_liquidity_refusals_map_to_their_limits() {
    let pinned = [
        (
            LiquidityError::Paused,
            10_006,
            CoverLimit::Skipped(D::PoolPaused),
        ),
        (
            LiquidityError::BorrowDisabled,
            10_007,
            CoverLimit::Skipped(D::BorrowDisabled),
        ),
        (
            LiquidityError::InvalidRateParams,
            10_017,
            CoverLimit::Skipped(D::BorrowDisabled),
        ),
        (
            LiquidityError::OnHold,
            10_009,
            CoverLimit::Skipped(D::BorrowDisabled),
        ),
        (
            LiquidityError::ReserveDisabled,
            10_049,
            CoverLimit::Skipped(D::ReserveDisabled),
        ),
        (
            LiquidityError::BelowMinBorrow,
            10_011,
            CoverLimit::Skipped(D::BelowMinimumDraw),
        ),
        (
            LiquidityError::PoolCapacityExceeded,
            10_047,
            CoverLimit::PoolShort,
        ),
        (
            LiquidityError::AuthorizationExceeded,
            10_045,
            CoverLimit::LineCannotGrow,
        ),
        (
            LiquidityError::DebtLimitExceeded,
            10_013,
            CoverLimit::Skipped(D::LineCap),
        ),
    ];
    for (e, code, limit) in pinned {
        assert_eq!(u32::from(e), code, "{e:?}");
        assert_eq!(limit_of_line_refusal(code), limit, "{e:?}");
    }
    // Not the trader's limit: waits, never a sale.
    for e in [
        LiquidityError::StaleConsent,
        LiquidityError::RecordMismatch,
        LiquidityError::PoolVaultShort,
        LiquidityError::InvalidTokenAccount,
        LiquidityError::ReservationExceeded,
        LiquidityError::InsufficientPoolCash,
        LiquidityError::InterfaceVersionMismatch,
        LiquidityError::ZeroAmount,
        LiquidityError::AccountingInvariant,
    ] {
        assert_eq!(
            limit_of_line_refusal(u32::from(e)),
            CoverLimit::Skipped(D::LineUnavailable),
            "{e:?}"
        );
    }
    assert_eq!(
        limit_of_line_refusal(u32::MAX),
        CoverLimit::Skipped(D::LineUnavailable)
    );
    let program: Error = ProgramError::InvalidAccountData.into();
    assert_eq!(refusal_code(&program), u32::MAX);
    let anchor: Error = LiquidityError::Paused.into();
    assert_eq!(refusal_code(&anchor), 10_006);
}

#[test]
fn outcomes_map_to_the_appended_event_variants() {
    use PendingLossCoverOutcome as E;
    let cases = [
        (CoverOutcome::Covered, E::Covered),
        (
            CoverOutcome::Borrowed {
                drawn: 1,
                reassessed: 2,
            },
            E::Borrowed,
        ),
        (CoverOutcome::PoolShort { remaining: 3 }, E::PoolShort),
        (
            CoverOutcome::Deferred {
                remaining: 3,
                reason: D::SoftPause,
            },
            E::Deferred {
                reason: D::SoftPause,
            },
        ),
        (
            CoverOutcome::SaleRequired {
                remaining: 3,
                sale: 2,
            },
            E::SaleRequired,
        ),
        (CoverOutcome::PriceUnavailable, E::PriceUnavailable),
    ];
    for (outcome, event) in cases {
        assert_eq!(outcome.event(), event);
    }
}

/// The event enum is append-only: the old variants keep their Borsh tags,
/// the new ones follow.
#[test]
fn the_event_outcome_enum_is_append_only() {
    use anchor_lang::AnchorSerialize;
    use PendingLossCoverOutcome as E;
    let tag = |e: E| e.try_to_vec().unwrap()[0];
    let old = [
        E::Covered,
        E::Borrowed,
        E::PoolUnavailable,
        E::MarginTooLow,
        E::NoConsent,
        E::ConsentLimit,
        E::PriceUnavailable,
        E::PoolShort,
        E::Deferred {
            reason: D::SoftPause,
        },
        E::SaleRequired,
    ];
    for (i, e) in old.into_iter().enumerate() {
        assert_eq!(usize::from(tag(e)), i, "{e:?}");
    }
    for (i, r) in ALL_REASONS.into_iter().enumerate() {
        assert_eq!(
            E::Deferred { reason: r }.try_to_vec().unwrap(),
            vec![8, u8::try_from(i).unwrap()]
        );
    } // Absolute tags, so a reorder of `ALL_REASONS` cannot hide a change.
    for (r, tag) in [
        (D::SoftPause, 0u8),
        (D::PoolPaused, 1),
        (D::BorrowDisabled, 2),
        (D::ReserveDisabled, 3),
        (D::ReassessDisabled, 4),
        (D::BelowMinimumDraw, 5),
        (D::SaleDisabled, 6),
        (D::LineUnavailable, 7),
        (D::LineCap, 8),
        (D::LineOtherPool, 9),
        (D::UnconvertedShares, 10),
    ] {
        assert_eq!(
            E::Deferred { reason: r }.try_to_vec().unwrap(),
            vec![8, tag],
            "{r:?}"
        );
    }
}

/// Every skip that stops the whole line (a pause, a flag, a refusal) wins
/// over a partial sale; a stale price too. A
/// limit on the coverable part only (the minimum draw, the cap, the pool)
/// leaves the sale for the part beyond the authorization standing.
#[test]
fn a_partial_sale_stands_only_beside_limits_on_the_coverable_part() {
    for reason in ALL_REASONS {
        let f = CoverFacts {
            sale: 2 * MIN,
            ..facts(5 * MIN, Some(CoverLimit::Skipped(reason)))
        };
        let coverable = matches!(reason, D::BelowMinimumDraw | D::LineCap);
        let want = if coverable {
            CoverOutcome::SaleRequired {
                remaining: 5 * MIN,
                sale: 2 * MIN,
            }
        } else {
            CoverOutcome::Deferred {
                remaining: 5 * MIN,
                reason,
            }
        };
        assert_eq!(classify_cover(&f), want, "{reason:?}");
    }
    let f = CoverFacts {
        sale: 2 * MIN,
        ..facts(5 * MIN, Some(CoverLimit::PriceUnavailable))
    };
    assert_eq!(classify_cover(&f), CoverOutcome::PriceUnavailable);
    // `LineCannotGrow` sells everything, whatever `sale` says.
    let f = CoverFacts {
        sale: MIN,
        ..facts(5 * MIN, Some(CoverLimit::LineCannotGrow))
    };
    assert_eq!(
        classify_cover(&f),
        CoverOutcome::SaleRequired {
            remaining: 5 * MIN,
            sale: 5 * MIN
        }
    );
    // A sale part below the minimum draw is dust: the coverable limit decides.
    let f = CoverFacts {
        sale: MIN - 1,
        ..facts(5 * MIN, Some(CoverLimit::PoolShort))
    };
    assert_eq!(
        classify_cover(&f),
        CoverOutcome::PoolShort { remaining: 5 * MIN }
    );
    assert!(!needs_maintenance(&CoverFacts {
        sale_for_uncovered_loss: false,
        ..f
    }));
}

/// Line room and pool cash both short: the sale covers only what the
/// authorization cannot (`need − room`); the part only the pool stopped stays
/// a pending liability. A = 900 of room for a need of 1,000: with no free
/// cash nothing is drawn, the sale is 100 and 900 waits on the pool; with 500
/// free, 500 is drawn, the sale is 100 and 400 waits on the pool.
#[test]
fn line_room_and_pool_cash_both_short_sell_only_the_lines_shortfall() {
    use crate::instructions::debt::cover_pending_loss::{reassessment_room, Room};
    let u = MIN;
    let need = 1_000 * u;
    let room = reassessment_room(need, 900 * u, 0, 0, 0, 0);
    assert_eq!(
        room,
        Room {
            delta: 0,
            sale: 100 * u,
            rest: Some(CoverLimit::PoolShort)
        }
    );
    let f = CoverFacts {
        sale: room.sale,
        ..facts(need, room.rest)
    };
    assert_eq!(
        classify_cover(&f),
        CoverOutcome::SaleRequired {
            remaining: need,
            sale: 100 * u
        }
    );
    let room = reassessment_room(need, 900 * u, 0, 0, 0, 500 * u);
    assert_eq!(
        room,
        Room {
            delta: 500 * u,
            sale: 100 * u,
            rest: Some(CoverLimit::PoolShort)
        }
    );
    let f = CoverFacts {
        sale: room.sale,
        reassessed: room.delta,
        ..facts(need - room.delta, room.rest)
    };
    let out = classify_cover(&f);
    assert_eq!(
        out,
        CoverOutcome::SaleRequired {
            remaining: 500 * u,
            sale: 100 * u
        }
    );
    assert_eq!(out.sale(), 100 * u);
    // Pool short alone: no sale.
    let room = reassessment_room(need, 2_000 * u, 0, 0, 0, 500 * u);
    assert_eq!(room.sale, 0);
    let f = CoverFacts {
        sale: room.sale,
        ..facts(need - room.delta, room.rest)
    };
    assert_eq!(
        classify_cover(&f),
        CoverOutcome::PoolShort { remaining: 500 * u }
    );
    // The per-record cap is a protocol limit: deferred, never sold.
    let room = reassessment_room(need, 2_000 * u, 0, 0, 300 * u, 10_000 * u);
    assert_eq!(
        room,
        Room {
            delta: 300 * u,
            sale: 0,
            rest: Some(CoverLimit::Skipped(D::LineCap))
        }
    );
    let f = CoverFacts {
        sale: room.sale,
        ..facts(need - room.delta, room.rest)
    };
    assert_eq!(
        classify_cover(&f),
        CoverOutcome::Deferred {
            remaining: 700 * u,
            reason: D::LineCap
        }
    );
}

/// The shared builder fills every field from its inputs and leaves the
/// maintenance read for the caller, so both of its users classify alike.
#[test]
fn cover_facts_for_builds_the_facts_the_classifier_reads() {
    let f = cover_facts_for(
        5 * MIN,
        (2, 3),
        Some(CoverLimit::LineCannotGrow),
        4 * MIN,
        MIN,
        false,
    );
    assert_eq!(
        f,
        CoverFacts {
            remaining: 5 * MIN,
            drawn: 2,
            reassessed: 3,
            limit: Some(CoverLimit::LineCannotGrow),
            sale: 4 * MIN,
            min_borrow: MIN,
            sale_for_uncovered_loss: false,
            at_or_above_maintenance: None,
        }
    );
    assert!(needs_maintenance(&f));
    for limit in all_limits() {
        let built = cover_facts_for(3 * MIN, (0, 0), limit, MIN, MIN, true);
        assert_eq!(
            built,
            CoverFacts {
                sale: MIN,
                ..facts(3 * MIN, limit)
            }
        );
        assert_eq!(
            classify_cover(&built),
            classify_cover(&CoverFacts {
                sale: MIN,
                ..facts(3 * MIN, limit)
            })
        );
    }
}
