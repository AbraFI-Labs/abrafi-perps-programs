//! The direct order message must equal the canonical encoder's bytes and
//! digest, and fail with the canonical encoder's first error.
use crate::instructions::settlement::auth::order::{
    canonical_order_digest, canonical_order_message, SignedOrder,
};
use anchor_lang::prelude::Pubkey;

/// Deterministic xorshift so every field gets distinct, non-trivial bytes.
struct Rng(u64);
impl Rng {
    fn u64(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn u8(&mut self) -> u8 {
        self.u64() as u8
    }

    fn u16(&mut self) -> u16 {
        self.u64() as u16
    }

    fn key(&mut self) -> Pubkey {
        let mut b = [0u8; 32];
        for x in b.iter_mut() {
            *x = self.u8();
        }
        Pubkey::new_from_array(b)
    }
}

fn order(r: &mut Rng) -> SignedOrder {
    SignedOrder {
        market: "SOL-PERP".to_string(),
        side: 0,
        otype: 1,
        limit_price: r.u64(),
        trigger_price: r.u64(),
        trigger_source: 0,
        trigger_direction: 0,
        trigger_max_age_secs: r.u16(),
        size: r.u64(),
        tif: 0,
        reduce_only: r.u8() & 1 == 1,
        post_only: r.u8() & 1 == 1,
        margin_mode: 0,
        leverage_bps: r.u64() as u32,
        initial_margin_bps: r.u64() as u32,
        client_order_id: r.u64(),
        parent_order_id: r.u64(),
        oco_group_id: r.u64(),
        trader: r.key(),
        account_index: r.u16(),
        agent: r.key(),
        nonce: r.u64(),
        expiry: r.u64() as i64,
    }
}

#[test]
fn cum_order_message_equals_canonical_message_on_edges() {
    let r = &mut Rng(0xfeed_f00d);
    let mut cases = Vec::new();
    for _ in 0..24 {
        cases.push(order(r));
    }
    // Decimal edges: zero, one digit, powers of ten, maxima, negative expiry.
    for (v, e) in [
        (0u64, 0i64),
        (9, -1),
        (10, 1),
        (99, i64::MIN),
        (100, i64::MAX),
        (u64::MAX, -1_000_000_000),
        (1_000_000_000_000_000_000, 10),
    ] {
        let mut o = order(r);
        o.limit_price = v;
        o.trigger_price = v;
        o.size = v;
        o.client_order_id = v;
        o.parent_order_id = v;
        o.oco_group_id = v;
        o.nonce = v;
        o.trigger_max_age_secs = v as u16;
        o.leverage_bps = v as u32;
        o.initial_margin_bps = v as u32;
        o.expiry = e;
        cases.push(o);
    }
    // Every enum token and both flags.
    for (side, otype, tif, mode, src, dir) in [
        (1, 0, 1, 1, 1, 1),
        (0, 2, 2, 0, 2, 2),
        (1, 3, 0, 1, 3, 0),
        (0, 4, 1, 0, 0, 1),
        (1, 5, 2, 1, 1, 2),
    ] {
        let mut o = order(r);
        (
            o.side,
            o.otype,
            o.tif,
            o.margin_mode,
            o.trigger_source,
            o.trigger_direction,
        ) = (side, otype, tif, mode, src, dir);
        o.market = "X".repeat(32);
        cases.push(o);
    }
    for o in &cases {
        assert_eq!(
            super::order_message(o).unwrap(),
            canonical_order_message(o).unwrap()
        );
        assert_eq!(
            super::order_digest(o).unwrap(),
            canonical_order_digest(o).unwrap()
        );
    }
}

#[test]
fn cum_order_message_refuses_with_the_original_first_error() {
    let r = &mut Rng(42);
    let breakers: [fn(&mut SignedOrder); 9] = [
        |o| o.market = String::new(),
        |o| o.market = "A|B".into(),
        |o| o.market = "Y".repeat(33),
        |o| o.side = 2,
        |o| o.otype = 6,
        |o| o.trigger_source = 4,
        |o| o.trigger_direction = 3,
        |o| o.tif = 3,
        |o| o.margin_mode = 2,
    ];
    // Single faults, then every ordered pair: the first error must match.
    for (i, a) in breakers.iter().enumerate() {
        for b in breakers.iter().skip(i) {
            let mut o = order(r);
            a(&mut o);
            b(&mut o);
            let ours = super::order_digest(&o).unwrap_err();
            let original = canonical_order_digest(&o).unwrap_err();
            assert_eq!(ours, original);
        }
    }
}
