//! Pairs both builds keep, judged the same way in each.
use super::*;

#[test]
fn pool_short_at_target_closes_with_the_loss_pending_and_never_sells() {
    let f = facts();
    assert!(ok(S::Reduce, S::Closed, f));
    // Flat, equity ≥ MM = 0 with the loss counted: no sale for a pool shortage.
    let flat = StageFacts { flat: true, mm: 0, target: 0, ..f };
    assert!(!ok(S::Reduce, S::Sale, flat));
    assert!(ok(S::Reduce, S::Closed, flat));
}

#[test]
fn every_exit_needs_a_cover_since_the_last_fill() {
    let none = StageFacts { cover_outcome: COVER_NONE, ..facts() };
    assert!(!ok(S::Reduce, S::Closed, none));
    let flat_below = StageFacts { flat: true, equity: -1, ..none };
    assert!(!ok(S::Reduce, S::Sale, flat_below));
}

#[test]
fn closing_needs_a_pending_loss_and_the_target() {
    assert!(!ok(S::Reduce, S::Closed, StageFacts { pending_loss: 0, ..facts() }));
    assert!(!ok(S::Reduce, S::Closed, StageFacts { equity: 999, ..facts() }));
}

#[test]
fn reduction_resumes_only_below_the_target_with_demand_missing() {
    let f = StageFacts { demand_missing: true, equity: 999, ..facts() };
    assert!(ok(S::Reduce, S::Reduce, f));
    assert!(!ok(S::Reduce, S::Reduce, StageFacts { equity: 1_000, ..f }));
    assert!(!ok(S::Reduce, S::Reduce, StageFacts { demand_missing: false, ..f }));
}

#[test]
fn pairs_not_built_are_refused() {
    // Collateral left: the Sale exits wait for the sale.
    let f = StageFacts { collateral_left: true, ..facts() };
    for (from, to) in [
        (S::Reduce, S::Repay),
        (S::Reduce, S::Insurance),
        (S::Sale, S::Insurance),
        (S::Sale, S::LenderLoss),
        (S::Repay, S::Closed),
        (S::Closed, S::Reduce),
        (S::Insurance, S::LossAdl),
    ] {
        assert!(!ok(from, to, f), "{from:?} -> {to:?}");
    }
}

#[test]
fn insurance_moves_to_loss_adl_only_once_it_can_pay_no_more() {
    let f = StageFacts { pending_loss: 30, insurance_exhausted: true, ..at_sale() };
    assert!(ok(S::Insurance, S::LossAdl, f));
    assert!(!ok(S::Insurance, S::LossAdl, StageFacts { insurance_exhausted: false, ..f }), "budget left and a fund");
    assert!(!ok(S::Insurance, S::LossAdl, StageFacts { pending_loss: 0, ..f }), "nothing left for loss ADL");
    // No other exit from LossAdl but the write-off.
    assert!(!ok(S::LossAdl, S::Closed, f));
    assert!(!ok(S::Insurance, S::Closed, f), "the finish ends a settled event");
}

/// A deferred cover at the target closes the event with the loss left
/// pending, flat or not (the full build's sale below maintenance is in
/// `full`).
#[test]
fn a_deferred_cover_at_the_target_closes_with_the_loss_pending() {
    let deferred = StageFacts { cover_outcome: COVER_DEFERRED, ..facts() };
    assert!(ok(S::Reduce, S::Closed, deferred));
    let flat = StageFacts { flat: true, mm: 0, target: 0, ..deferred };
    assert!(ok(S::Reduce, S::Closed, flat));
    assert!(!ok(S::Reduce, S::Closed, StageFacts { equity: -1, ..flat }), "below target: not closed");
}

/// An open leg in a market the escape released keeps loss ADL from paying.
#[test]
fn a_released_open_leg_keeps_loss_adl_from_paying() {
    let released = StageFacts {
        released_open: true,
        pending_loss: 300,
        insurance_exhausted: true,
        ..at_sale()
    };
    let e = check_transition(S::Insurance, S::LossAdl, &released).unwrap_err();
    assert_eq!(e, LiquidationRecoveryError::ReleasedPositionOpen.into());
    assert!(ok(S::Insurance, S::LossAdl, StageFacts { released_open: false, ..released }));
}

/// Source check: every place that writes the Sale stage is built only with
/// the auction, so the core build can never enter it. A write is a
/// `stage = …::Sale` assignment, a `stage: …::Sale` struct field, or a
/// `LiquidationStage::Sale` value (a bare line, or followed by `,` or `)`)
/// that is not one side of a `==`/`!=` comparison; each must sit in a module
/// its parent declares under `#[cfg(feature = "borrow-auction")]`, or in a
/// function (at any indentation) carrying that attribute. (`advance_liquidation_stage` writes the stage it checked:
/// `check_transition` refuses every move into Sale there, tested in `core_build`.)
#[test]
fn every_sale_stage_write_is_built_only_with_the_auction() {
    use std::path::{Path, PathBuf};
    const GATE: &str = "#[cfg(feature = \"borrow-auction\")]";
    fn files(dir: &Path, out: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                if p.file_name().unwrap() != "tests" {
                    files(&p, out);
                }
            } else if p.extension().is_some_and(|x| x == "rs")
                && !p.file_name().unwrap().to_string_lossy().contains("tests")
            {
                out.push(p);
            }
        }
    }
    /// The `#[cfg]` lines just above line `i` (docs and other attributes skipped).
    fn gated_above(lines: &[&str], i: usize) -> bool {
        lines[..i]
            .iter()
            .rev()
            .map(|l| l.trim())
            .take_while(|l| l.starts_with("///") || l.starts_with("#[") || l.starts_with("//"))
            .any(|l| l == GATE)
    }
    fn module_gated(file: &Path) -> bool {
        let stem = file.file_stem().unwrap().to_string_lossy().to_string();
        let parent = file.parent().unwrap().join("mod.rs");
        let Ok(text) = std::fs::read_to_string(&parent) else { return false };
        let lines: Vec<&str> = text.lines().collect();
        lines.iter().enumerate().any(|(i, l)| {
            let l = l.trim();
            (l == format!("pub mod {stem};") || l == format!("mod {stem};") || l == format!("pub(crate) mod {stem};"))
                && gated_above(&lines, i)
        })
    }
    /// `LiquidationStage::Sale` followed by `,` or `)` and not compared.
    fn is_sale_value(t: &str) -> bool {
        const V: &str = "LiquidationStage::Sale";
        t.match_indices(V).any(|(at, _)| {
            let next = t[at + V.len()..].chars().next();
            let before = t[..at].trim_end().trim_end_matches("crate::state::").trim_end();
            matches!(next, Some(',') | Some(')')) && !before.ends_with("==") && !before.ends_with("!=")
        })
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut all = Vec::new();
    files(&root, &mut all);
    let mut writers = Vec::new();
    for f in &all {
        let text = std::fs::read_to_string(f).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        for (i, l) in lines.iter().enumerate() {
            let t = l.trim();
            if t.starts_with("//") {
                continue;
            }
            let assigns = ["stage = ", "stage: "].iter().any(|lead| {
                ["LiquidationStage::Sale", "S::Sale", "crate::state::LiquidationStage::Sale"]
                    .iter()
                    .any(|v| t.contains(&format!("{lead}{v}")))
            });
            if !(assigns || t == "LiquidationStage::Sale" || is_sale_value(t)) {
                continue;
            }
            writers.push(format!("{}:{}", f.display(), i + 1));
            let in_gated_fn = lines[..i]
                .iter()
                .map(|l| l.trim_start())
                .rposition(|l| {
                    ["fn ", "pub fn ", "pub(crate) fn ", "async fn ", "pub async fn ", "pub(crate) async fn "]
                        .iter()
                        .any(|p| l.starts_with(p))
                })
                .is_some_and(|j| gated_above(&lines, j));
            assert!(
                module_gated(f) || in_gated_fn,
                "a Sale stage write outside the auction build: {}:{}",
                f.display(),
                i + 1
            );
        }
    }
    // The known writers: begin's flat stage and the restore of recovered collateral.
    assert!(writers.iter().any(|w| w.contains("begin_liquidation.rs")), "{writers:?}");
    assert!(writers.iter().any(|w| w.contains("restore_recovered_collateral.rs")), "{writers:?}");
}
