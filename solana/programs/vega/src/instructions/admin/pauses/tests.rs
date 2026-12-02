use super::unpaused_ts;

#[test]
fn only_lifting_the_global_pause_records_the_time() {
    // Lifted: now.
    assert_eq!(unpaused_ts(true, false, 7, 100), 100);
    // Set, kept off, kept on: unchanged.
    assert_eq!(unpaused_ts(false, true, 7, 100), 7);
    assert_eq!(unpaused_ts(false, false, 7, 100), 7);
    assert_eq!(unpaused_ts(true, true, 7, 100), 7);
    // Never lifted: stays 0.
    assert_eq!(unpaused_ts(false, false, 0, 100), 0);
}

/// The SDK reads `global_unpaused_ts` at a fixed offset of the root: the
/// root's last field, right before the domain byte.
#[test]
fn global_unpaused_ts_sits_at_its_pinned_offset() {
    use crate::state::VegaState;
    use anchor_lang::{AccountDeserialize, AccountSerialize, AnchorDeserialize};
    let mut root: VegaState =
        AnchorDeserialize::deserialize(&mut &vec![0u8; VegaState::LEN - 8][..]).unwrap();
    root.global_unpaused_ts = 0x0102_0304_0506_0708;
    let mut data = Vec::new();
    root.try_serialize(&mut data).unwrap();
    assert_eq!((VegaState::LEN, data.len()), (155, 155));
    let at = VegaState::GLOBAL_UNPAUSED_TS_OFFSET;
    assert_eq!(at, 147, "the SDK's VEGA_STATE_GLOBAL_UNPAUSED_TS_OFFSET");
    assert_eq!(&data[at..at + 8], &0x0102_0304_0506_0708i64.to_le_bytes());
    assert_eq!(at + 8, crate::accounting_version::DOMAIN_TAIL_OFFSET);
    let back = VegaState::try_deserialize(&mut data.as_slice()).unwrap();
    assert_eq!(back.global_unpaused_ts, 0x0102_0304_0506_0708);
}
