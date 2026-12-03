use super::*;
use crate::state::{COVER_POOL_SHORT, COVER_SETTLED};

const WRONG: u32 = 9904;

fn code(r: Result<()>) -> Option<u32> {
    match r {
        Ok(()) => None,
        Err(anchor_lang::error::Error::AnchorError(e)) => Some(e.error_code_number),
        Err(e) => panic!("unexpected {e:?}"),
    }
}

#[test]
fn repay_runs_in_the_repay_stage_whatever_the_cover() {
    assert_eq!(code(require_repay_stage(LiquidationStage::Repay, COVER_NONE, false, false)), None);
}

#[test]
fn repay_in_reduce_needs_a_cover_since_the_fill_and_flat_or_the_target() {
    let s = LiquidationStage::Reduce;
    assert_eq!(code(require_repay_stage(s, COVER_SETTLED, true, false)), None, "flat");
    assert_eq!(code(require_repay_stage(s, COVER_POOL_SHORT, false, true)), None, "at target");
    assert_eq!(code(require_repay_stage(s, COVER_NONE, true, true)), Some(WRONG), "no cover since the fill");
    assert_eq!(code(require_repay_stage(s, COVER_SETTLED, false, false)), Some(WRONG), "below target with positions");
}

#[test]
fn repay_runs_flat_from_the_sale_on_whatever_the_setting() {
    for s in [
        LiquidationStage::Sale,
        LiquidationStage::Insurance,
        LiquidationStage::LossAdl,
        LiquidationStage::LenderLoss,
    ] {
        assert_eq!(code(require_repay_stage(s, COVER_NONE, true, false)), None, "{s:?} flat");
        assert_eq!(code(require_repay_stage(s, COVER_SETTLED, false, true)), Some(WRONG), "{s:?} with positions");
        assert!(!repay_setting_applies(s), "{s:?}: free cash always pays the loan first");
    }
    for s in [LiquidationStage::Reduce, LiquidationStage::Repay] {
        assert!(repay_setting_applies(s), "{s:?}");
    }
}

#[test]
fn repay_is_refused_in_every_other_stage() {
    for s in [LiquidationStage::Closed] {
        assert_eq!(code(require_repay_stage(s, COVER_SETTLED, true, true)), Some(WRONG), "{s:?}");
    }
}
