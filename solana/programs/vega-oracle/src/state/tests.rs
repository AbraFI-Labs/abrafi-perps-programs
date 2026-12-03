use super::*;
use crate::constants::{FEED_SEED, ORACLE_CONFIG_SEED};
use anchor_lang::{AccountDeserialize, AccountSerialize, Discriminator};

#[test]
fn account_sizes_are_pinned() {
    // Spec sizes are OracleConfig 74 and PriceFeed 1,082; this layout adds
    // `admin_epoch` (8), `nomination_epoch` (8) and `mark_publish_ts` (8).
    assert_eq!(OracleConfig::LEN, 82);
    assert_eq!(HourPremium::LEN, 19);
    assert_eq!(PriceFeed::LEN, 1_098);
    assert_eq!(OracleConfig::LEN, 8 + OracleConfig::INIT_SPACE);
    assert_eq!(HourPremium::LEN, HourPremium::INIT_SPACE);
    assert_eq!(PriceFeed::LEN, 8 + PriceFeed::INIT_SPACE);
}

fn config() -> OracleConfig {
    OracleConfig {
        version: 1,
        admin: Pubkey::new_unique(),
        pending_admin: Pubkey::new_unique(),
        admin_epoch: 0x0102_0304_0506_0708,
        bump: 254,
    }
}

/// Every field a distinct value, so a shifted offset cannot pass.
fn feed() -> PriceFeed {
    PriceFeed {
        version: 1,
        feed_id: [7; 32],
        publisher: Pubkey::new_unique(),
        pending_publisher: Pubkey::new_unique(),
        nomination_epoch: 11,
        price: 12,
        conf: 13,
        expo: -8,
        publish_ts: 14,
        publish_slot: 15,
        mark: 16,
        twap: 17,
        mark_publish_ts: 18,
        twap_window_s: 19,
        source_count: 20,
        premiums: PremiumRing(
            [HourPremium {
                hour_ts: i64::MAX,
                premium_avg: i64::MIN,
                samples: u16::MAX,
                skipped: true,
            }; PREMIUM_RING_HOURS],
        ),
        max_step_bps: 21,
        step_window_s: 22,
        stale_reset_s: 23,
        bump: 255,
    }
}

#[test]
fn serialized_size_equals_len() {
    let mut buf = Vec::new();
    config().try_serialize(&mut buf).unwrap();
    assert_eq!(buf.len(), OracleConfig::LEN);

    let mut buf = Vec::new();
    feed().try_serialize(&mut buf).unwrap();
    assert_eq!(buf.len(), PriceFeed::LEN);
}

#[test]
fn oracle_config_offsets_are_pinned() {
    let c = config();
    let mut buf = Vec::new();
    c.try_serialize(&mut buf).unwrap();
    assert_eq!(&buf[..8], OracleConfig::DISCRIMINATOR);
    assert_eq!(buf[8], 1);
    assert_eq!(&buf[9..41], c.admin.as_ref());
    assert_eq!(&buf[41..73], c.pending_admin.as_ref());
    assert_eq!(&buf[73..81], &c.admin_epoch.to_le_bytes());
    assert_eq!(buf[81], 254);
}

/// The byte offsets Vega will read; a change here is a layout change.
#[test]
fn price_feed_offsets_are_pinned() {
    let f = feed();
    let mut buf = Vec::new();
    f.try_serialize(&mut buf).unwrap();
    let u64_at = |o: usize| u64::from_le_bytes(buf[o..o + 8].try_into().unwrap());
    let i64_at = |o: usize| i64::from_le_bytes(buf[o..o + 8].try_into().unwrap());
    assert_eq!(&buf[..8], PriceFeed::DISCRIMINATOR);
    assert_eq!(buf[8], 1); // version
    assert_eq!(&buf[9..41], &f.feed_id);
    assert_eq!(&buf[41..73], f.publisher.as_ref());
    assert_eq!(&buf[73..105], f.pending_publisher.as_ref());
    assert_eq!(u64_at(105), 11); // nomination_epoch
    assert_eq!(u64_at(113), 12); // price
    assert_eq!(u64_at(121), 13); // conf
    assert_eq!(buf[129] as i8, -8); // expo
    assert_eq!(i64_at(130), 14); // publish_ts (index)
    assert_eq!(u64_at(138), 15); // publish_slot (index)
    assert_eq!(u64_at(146), 16); // mark
    assert_eq!(u64_at(154), 17); // twap
    assert_eq!(i64_at(162), 18); // mark_publish_ts
    assert_eq!(&buf[170..174], &19u32.to_le_bytes()); // twap_window_s
    assert_eq!(buf[174], 20); // source_count
                              // premiums: 48 x 19 bytes from 175.
    assert_eq!(i64_at(175), i64::MAX);
    assert_eq!(i64_at(183), i64::MIN);
    assert_eq!(&buf[191..193], &u16::MAX.to_le_bytes());
    assert_eq!(buf[193], 1);
    let after_ring = 175 + 48 * 19;
    assert_eq!(after_ring, 1_087);
    assert_eq!(&buf[1_087..1_089], &21u16.to_le_bytes()); // max_step_bps
    assert_eq!(&buf[1_089..1_093], &22u32.to_le_bytes()); // step_window_s
    assert_eq!(&buf[1_093..1_097], &23u32.to_le_bytes()); // stale_reset_s
    assert_eq!(buf[1_097], 255); // bump
}

#[test]
fn discriminators_are_pinned() {
    // sha256("account:<Name>")[..8].
    let d = |name: &str| {
        solana_sdk::hash::hash(format!("account:{name}").as_bytes()).to_bytes()[..8].to_vec()
    };
    assert_eq!(OracleConfig::DISCRIMINATOR, d("OracleConfig").as_slice());
    assert_eq!(PriceFeed::DISCRIMINATOR, d("PriceFeed").as_slice());
}

#[test]
fn seed_schemas_cannot_collide() {
    // ["oracle_config"] is 13 bytes; ["feed", id] is 36. A PDA hashes the
    // concatenated seeds, so different lengths can never collide.
    assert_eq!(ORACLE_CONFIG_SEED.len(), 13);
    assert_eq!(FEED_SEED.len() + 32, 36);
    assert!(!ORACLE_CONFIG_SEED.starts_with(FEED_SEED));
}

#[test]
fn last_premium_hour_is_the_ring_maximum() {
    let mut f = feed();
    f.premiums = PremiumRing::default();
    assert_eq!(f.last_premium_hour_ts(), 0);
    f.premiums.0[5].hour_ts = 7_200;
    f.premiums.0[1].hour_ts = 3_600;
    assert_eq!(f.last_premium_hour_ts(), 7_200);
}

#[test]
fn admin_or_pending_admin() {
    let mut c = config();
    let other = Pubkey::new_unique();
    assert!(c.is_admin_or_pending(&c.admin.clone()));
    assert!(c.is_admin_or_pending(&c.pending_admin.clone()));
    assert!(!c.is_admin_or_pending(&other));
    // With nothing pending, the default key is not "pending admin".
    c.pending_admin = Pubkey::default();
    assert!(!c.is_admin_or_pending(&Pubkey::default()));
}

#[test]
fn premium_ring_round_trips_like_a_plain_array() {
    let mut ring = PremiumRing::default();
    for (i, p) in ring.0.iter_mut().enumerate() {
        *p = HourPremium {
            hour_ts: i as i64 * 3_600,
            premium_avg: -(i as i64),
            samples: i as u16,
            skipped: i % 2 == 0,
        };
    }
    let bytes = ring.try_to_vec().unwrap();
    assert_eq!(bytes, ring.0.try_to_vec().unwrap());
    assert_eq!(bytes.len(), PREMIUM_RING_HOURS * HourPremium::LEN);
    assert_eq!(PremiumRing::try_from_slice(&bytes).unwrap(), ring);
    // A short buffer fails instead of reading past the end.
    assert!(PremiumRing::try_from_slice(&bytes[..bytes.len() - 1]).is_err());
}

/// The ring's bytes are exactly 48 packed `HourPremium`s in slot order:
/// hour_ts LE, premium_avg LE, samples LE, skipped as one byte. No prefix.
#[test]
fn premium_ring_bytes_are_the_plain_array_layout() {
    let mut ring = PremiumRing::default();
    let mut want = Vec::new();
    for (i, p) in ring.0.iter_mut().enumerate() {
        *p = HourPremium {
            hour_ts: 1_793_923_200 + i as i64 * 3_600,
            premium_avg: (i as i64 - 24) * 1_000,
            samples: 3_600 - i as u16,
            skipped: i % 3 == 0,
        };
        want.extend_from_slice(&p.hour_ts.to_le_bytes());
        want.extend_from_slice(&p.premium_avg.to_le_bytes());
        want.extend_from_slice(&p.samples.to_le_bytes());
        want.push(p.skipped as u8);
    }
    let bytes = ring.try_to_vec().unwrap();
    assert_eq!(bytes, want);
    // Full 48-entry round trip, through the hand-written reader and through
    // the whole account.
    assert_eq!(PremiumRing::try_from_slice(&bytes).unwrap(), ring);
    let mut f = feed();
    f.premiums = ring;
    let mut buf = Vec::new();
    f.try_serialize(&mut buf).unwrap();
    assert_eq!(&buf[175..1_087], want.as_slice());
    let back = PriceFeed::try_deserialize(&mut buf.as_slice()).unwrap();
    assert_eq!(back, f);
}
