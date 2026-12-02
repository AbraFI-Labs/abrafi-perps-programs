// Cross-language SignedOrder digest parity fixture.
//
// Locks the canonical bytes + SHA-256 digest for a fixed SignedOrder so any drift
// in either the Rust canonicalization (order.rs) or the package's
// packages/contracts/src/order.ts fails loudly in CI.
//
// The signed message on-chain is the SHA-256 digest of the canonical payload
// (Ed25519 SigVerify precompile verifies the 32-byte digest). Any drift on
// either side silently breaks the pooled fill's signature verification.
//
// Ground-truth source: tests/fixtures/order-digest-parity.json.
// JS side must run pnpm check:signing and get the same digest hex.

#[cfg(test)]
mod parity {
    use crate::instructions::settlement::auth::order::*;
    use anchor_lang::prelude::Pubkey;
    use std::str::FromStr;

    /// Canonical parity fixture. If you change this, update ALL of:
    ///   - programs/vega/src/parity_fixture.rs (this file)
    ///   - tests/fixtures/order-digest-parity.json
    ///   - packages/contracts/src/order.ts
    /// and rerun both `cargo test parity_fixture` and `pnpm check:signing`.
    const EXPECTED_PAYLOAD_UTF8: &str = "vega-order|SOL-PERP|sell|limit|100000000|0|none|none|0|1000000000|GTC|01|cross|10000|0|1001|0|0|JAUiqrZ3oFeEkGxtwRxuviomdWdp45aL7HwxAL3RaLaQ|0|9MXSBK7dmxYu89ucT6Z38LHpF7TEXyJwN1kYgzbChVUb|1|1785180000";
    const EXPECTED_DIGEST_HEX: &str =
        "9c783dc363e3bb2ae4ed894171340b02c4a3dd4bc75e6735982447eb4560dc1a";

    const EXPECTED_INDEXED_PAYLOAD_UTF8: &str = "vega-order|SOL-PERP|sell|limit|100000000|0|none|none|0|1000000000|GTC|01|cross|10000|0|1001|0|0|JAUiqrZ3oFeEkGxtwRxuviomdWdp45aL7HwxAL3RaLaQ|65535|9MXSBK7dmxYu89ucT6Z38LHpF7TEXyJwN1kYgzbChVUb|1|1785180000";
    const EXPECTED_INDEXED_DIGEST_HEX: &str =
        "d6c84835ce653e841a723ab6afdacfa70713227ad4d0026e2c68d7e81721b048";

    // Must match the order in tests/fixtures/order-digest-parity.json field for
    // field; pnpm check:signing checks the TypeScript side against the same file.
    fn fixture_order() -> SignedOrder {
        SignedOrder {
            market: "SOL-PERP".to_string(),
            side: SIDE_SELL,
            otype: OTYPE_LIMIT,
            limit_price: 100_000_000,
            trigger_price: 0,
            trigger_source: TRIGGER_SOURCE_NONE,
            trigger_direction: TRIGGER_DIRECTION_NONE,
            trigger_max_age_secs: 0,
            size: 1_000_000_000,
            tif: TIF_GTC,
            reduce_only: false,
            post_only: true,
            margin_mode: MARGIN_CROSS,
            leverage_bps: 10_000,
            initial_margin_bps: 0,
            client_order_id: 1001,
            parent_order_id: 0,
            oco_group_id: 0,
            trader: Pubkey::from_str("JAUiqrZ3oFeEkGxtwRxuviomdWdp45aL7HwxAL3RaLaQ").unwrap(),
            account_index: 0,
            agent: Pubkey::from_str("9MXSBK7dmxYu89ucT6Z38LHpF7TEXyJwN1kYgzbChVUb").unwrap(),
            nonce: 1,
            expiry: 1_785_180_000,
        }
    }

    /// The same order at the largest account index, so a multi-digit index
    /// must be written identically (decimal, no padding) on both sides.
    /// Matches `account_index_vector` in the JSON fixture.
    fn indexed_order() -> SignedOrder {
        SignedOrder {
            account_index: u16::MAX,
            ..fixture_order()
        }
    }

    /// A market buy whose worst price is signed in `limit_price`: the same
    /// prefix and byte format as a limit order. Matches `market_order_vector`
    /// in the JSON fixture.
    fn market_order() -> SignedOrder {
        SignedOrder {
            side: SIDE_BUY,
            otype: OTYPE_MARKET,
            limit_price: 101_000_000,
            tif: TIF_IOC,
            post_only: false,
            ..fixture_order()
        }
    }

    const EXPECTED_MARKET_PAYLOAD_UTF8: &str = "vega-order|SOL-PERP|buy|market|101000000|0|none|none|0|1000000000|IOC|00|cross|10000|0|1001|0|0|JAUiqrZ3oFeEkGxtwRxuviomdWdp45aL7HwxAL3RaLaQ|0|9MXSBK7dmxYu89ucT6Z38LHpF7TEXyJwN1kYgzbChVUb|1|1785180000";
    const EXPECTED_MARKET_DIGEST_HEX: &str =
        "ebe950454a73dfd2700dca234b35896e285ff81370d9553679a3cd6489ff6731";

    /// Locked payload and digest of a market order with a worst price, and
    /// the same order without one refused before any digest is signed.
    #[test]
    fn parity_market_order_matches_locked() {
        let o = market_order();
        validate_order(&o, 0, 0).unwrap();
        let msg = canonical_order_message(&o).unwrap();
        assert_eq!(
            std::str::from_utf8(&msg).unwrap(),
            EXPECTED_MARKET_PAYLOAD_UTF8
        );
        assert_eq!(
            hex::encode(canonical_order_digest(&o).unwrap()),
            EXPECTED_MARKET_DIGEST_HEX
        );
        let unbounded = SignedOrder {
            limit_price: 0,
            ..market_order()
        };
        assert_eq!(
            validate_order(&unbounded, 0, 0).unwrap_err(),
            anchor_lang::error!(OrderError::MissingWorstPrice)
        );
    }

    /// Locked payload assertion. Breaks if canonical_order_message drifts.
    #[test]
    fn parity_payload_matches_locked() {
        let o = fixture_order();
        let msg = canonical_order_message(&o).unwrap();
        let utf8 = std::str::from_utf8(&msg).expect("canonical payload must be UTF-8");
        assert_eq!(
            utf8, EXPECTED_PAYLOAD_UTF8,
            "canonical_order_message drifted from locked fixture"
        );
    }

    /// Locked digest assertion. Breaks if canonical_order_digest drifts.
    /// If this fails, the on-chain pooled fill will reject every signed order.
    #[test]
    fn parity_digest_matches_locked() {
        let o = fixture_order();
        let digest = canonical_order_digest(&o).unwrap();
        assert_eq!(
            hex::encode(digest),
            EXPECTED_DIGEST_HEX,
            "canonical_order_digest drifted from locked fixture — Ed25519 sig verify will break"
        );
    }

    /// Locked payload and digest at account index 65535.
    #[test]
    fn parity_indexed_matches_locked() {
        let o = indexed_order();
        let msg = canonical_order_message(&o).unwrap();
        assert_eq!(
            std::str::from_utf8(&msg).unwrap(),
            EXPECTED_INDEXED_PAYLOAD_UTF8
        );
        assert_eq!(
            hex::encode(canonical_order_digest(&o).unwrap()),
            EXPECTED_INDEXED_DIGEST_HEX
        );
    }

    /// Optional dumper so you can regenerate the locked hex if you INTENTIONALLY
    /// change canonicalization.  Run with:
    ///   cargo test -p vega --lib dump_parity_fixture -- --ignored --nocapture
    #[test]
    #[ignore]
    fn dump_parity_fixture() {
        for (label, o) in [
            ("PARITY", fixture_order()),
            ("PARITY_INDEXED", indexed_order()),
            ("PARITY_MARKET", market_order()),
        ] {
            let msg = canonical_order_message(&o).unwrap();
            let digest = canonical_order_digest(&o).unwrap();
            eprintln!(
                "{label}_MESSAGE_UTF8: {}",
                String::from_utf8(msg.clone()).unwrap()
            );
            eprintln!("{label}_MESSAGE_HEX: {}", hex::encode(&msg));
            eprintln!("{label}_DIGEST_HEX: {}", hex::encode(&digest));
        }
    }
}

// The keeper-signed liquidation order: tests/fixtures/liquidation-order-parity.json
// is the shared vector (preimage and digest); scripts/check-signing.test.ts is
// the JavaScript half (`pnpm check:signing`).
#[cfg(test)]
mod liquidation_order_parity {
    use crate::instructions::liquidation::liquidation_order::{
        digest, preimage, LiquidationOrderDomain, LiquidationOrderFields,
    };
    use anchor_lang::prelude::Pubkey;
    use std::str::FromStr;

    const FIXTURE: &str = include_str!("../../../tests/fixtures/liquidation-order-parity.json");

    /// The string value of `"name": "value"` in the fixture (every value
    /// it holds is a string, or a bare integer for the small fields).
    fn field(name: &str) -> String {
        let at = FIXTURE
            .find(&format!("\"{name}\":"))
            .unwrap_or_else(|| panic!("{name} missing"))
            + name.len()
            + 3;
        FIXTURE[at..]
            .trim_start()
            .trim_start_matches('"')
            .chars()
            .take_while(|c| *c != '"' && *c != ',' && *c != '\n')
            .collect()
    }

    fn key(name: &str) -> Pubkey {
        Pubkey::from_str(&field(name)).unwrap()
    }

    #[test]
    fn liquidation_order_matches_the_shared_fixture() {
        let d = LiquidationOrderDomain {
            program_id: key("programId"),
            vega_state: key("vegaState"),
            pool: key("cashPool"),
            liquidation_key: key("liquidationKey"),
            victim_trader_account: key("victimTraderAccount"),
            perp_market: key("perpMarket"),
        };
        let n = |name: &str| field(name).parse::<i128>().unwrap();
        let f = LiquidationOrderFields {
            event_seq: n("eventSeq") as u64,
            market_index: n("marketIndex") as u16,
            side: n("side") as u8,
            round_seq: n("roundSeq") as u64,
            round_started_ts: n("roundStartedTs") as i64,
            max_quantity: n("maxQuantity") as u64,
            worst_price: n("worstPrice") as u64,
            expires_at: n("expiresAt") as i64,
            order_id: n("orderId") as u64,
        };
        assert_eq!(hex::encode(preimage(&d, &f)), field("preimageHex"));
        assert_eq!(hex::encode(digest(&d, &f)), field("digestHex"));
        // The fixture's keys are the unit tests' golden keys, [1; 32] to [6; 32].
        assert_eq!(d.program_id, Pubkey::new_from_array([1; 32]));
        assert_eq!(d.perp_market, Pubkey::new_from_array([6; 32]));
    }
}

// The compliance (KYT) approval: tests/fixtures/kyt-approval-parity.json is
// the shared vector set (message, signature and Ed25519 instruction data per
// action, the domain, the lengths and the lifetime cap);
// scripts/check-signing.test.ts is the JavaScript half (`pnpm check:signing`).
#[cfg(test)]
mod kyt_approval_parity {
    use crate::instructions::collateral::kyt_approval::{
        verify_approval_instruction, ApprovalRequest, KytAction, KYT_APPROVAL_DOMAIN,
        KYT_APPROVAL_LEN, MAX_APPROVAL_SECS,
    };
    use anchor_lang::prelude::Pubkey;
    use anchor_lang::solana_program::instruction::Instruction;
    use serde_json::Value;
    use std::str::FromStr;

    fn fixture() -> Value {
        serde_json::from_str(include_str!(
            "../../../tests/fixtures/kyt-approval-parity.json"
        ))
        .unwrap()
    }

    fn text<'a>(v: &'a Value, name: &str) -> &'a str {
        v[name].as_str().unwrap_or_else(|| panic!("{name}: string"))
    }

    fn key(v: &Value, name: &str) -> Pubkey {
        Pubkey::from_str(text(v, name)).unwrap()
    }

    fn bytes(v: &Value, name: &str) -> Vec<u8> {
        hex::decode(text(v, name)).unwrap()
    }

    /// `bytes` with the fixture's program id at `program_at` replaced by this
    /// build's (deployments build Vega under their own program id).
    fn for_this_build(f: &Value, mut bytes: Vec<u8>, program_at: usize) -> Vec<u8> {
        assert_eq!(
            &bytes[program_at..program_at + 32],
            key(f, "programId").as_ref()
        );
        bytes[program_at..program_at + 32].copy_from_slice(crate::ID.as_ref());
        bytes
    }

    fn action(byte: u64) -> KytAction {
        match byte {
            0 => KytAction::DepositQuote,
            1 => KytAction::WithdrawQuote,
            2 => KytAction::DepositCollateral,
            3 => KytAction::WithdrawCollateral,
            other => panic!("fixture action {other}"),
        }
    }

    #[test]
    fn kyt_approval_constants_match_the_shared_fixture() {
        let f = fixture();
        assert_eq!(text(&f, "domainTag").as_bytes(), KYT_APPROVAL_DOMAIN);
        assert_eq!(f["messageLen"].as_u64(), Some(KYT_APPROVAL_LEN as u64));
        assert_eq!(
            f["ed25519DataLen"].as_u64(),
            Some(16 + 32 + 64 + KYT_APPROVAL_LEN as u64)
        );
        assert_eq!(f["maxApprovalSecs"].as_i64(), Some(MAX_APPROVAL_SECS));
        for (name, a) in [
            ("depositQuote", KytAction::DepositQuote),
            ("withdrawQuote", KytAction::WithdrawQuote),
            ("depositCollateral", KytAction::DepositCollateral),
            ("withdrawCollateral", KytAction::WithdrawCollateral),
        ] {
            assert_eq!(f["actions"][name].as_u64(), Some(a as u64), "{name}");
        }
        let vectors = f["vectors"].as_array().unwrap();
        let mut seen: Vec<u64> = vectors
            .iter()
            .map(|v| v["action"].as_u64().unwrap())
            .collect();
        seen.sort_unstable();
        assert_eq!(seen, [0, 1, 2, 3], "one vector per action");
    }

    #[test]
    fn kyt_approval_matches_the_shared_fixture() {
        use ed25519_dalek::Verifier;
        let f = fixture();
        let attester = key(&f, "attester");
        for v in f["vectors"].as_array().unwrap() {
            let name = text(v, "name");
            let message = bytes(v, "messageHex");
            assert_eq!(message.len(), KYT_APPROVAL_LEN, "{name}");
            let request = ApprovalRequest {
                action: action(v["action"].as_u64().unwrap()),
                owner: key(v, "owner"),
                mint: key(v, "mint"),
                amount: text(v, "amount").parse().unwrap(),
                token_account: key(v, "tokenAccount"),
            };
            let here = for_this_build(&f, message.clone(), 18);
            assert_eq!(&here[..155], &request.bound_bytes(), "{name}");
            assert_eq!(
                hex::encode(&message[155..187]),
                text(v, "actionIdHex"),
                "{name}"
            );
            let expires_at: i64 = text(v, "expiresAt").parse().unwrap();
            assert_eq!(
                i64::from_le_bytes(message[187..195].try_into().unwrap()),
                expires_at,
                "{name}"
            );
            // The Ed25519 instruction data: header, attester key, signature, message.
            let data = bytes(v, "ed25519DataHex");
            assert_eq!(
                f["ed25519DataLen"].as_u64(),
                Some(data.len() as u64),
                "{name}"
            );
            assert_eq!(&data[16..48], attester.as_ref(), "{name}");
            assert_eq!(
                hex::encode(&data[48..112]),
                text(v, "signatureHex"),
                "{name}"
            );
            assert_eq!(&data[112..], &message[..], "{name}");
            // The signature is the attester's over the raw message (no hashing).
            let public = ed25519_dalek::PublicKey::from_bytes(attester.as_ref()).unwrap();
            let signature = ed25519_dalek::Signature::try_from(&data[48..112]).unwrap();
            public.verify(&message, &signature).unwrap();
            // The program accepts that instruction (signature bytes are the
            // precompile's to verify) from `expires_at - cap` to `expires_at`
            // where the clock can stand there, and refuses it a second either
            // side.
            let ix = Instruction {
                program_id: crate::utils::ed25519::ED25519_PROGRAM_ID,
                accounts: vec![],
                data: for_this_build(&f, data, 112 + 18),
            };
            let cap = f["maxApprovalSecs"].as_i64().unwrap();
            let earliest = expires_at.checked_sub(cap).unwrap();
            let approval = verify_approval_instruction(&ix, &attester, &request, earliest).unwrap();
            assert_eq!(
                hex::encode(approval.action_id),
                text(v, "actionIdHex"),
                "{name}"
            );
            assert_eq!(approval.expires_at, expires_at, "{name}");
            let code = |r: anchor_lang::Result<_>| match r {
                Err(anchor_lang::error::Error::AnchorError(e)) => e.error_code_number,
                other => panic!("{name}: {other:?}"),
            };
            assert_eq!(
                code(verify_approval_instruction(
                    &ix,
                    &attester,
                    &request,
                    earliest - 1
                )),
                9718,
                "{name}"
            );
            if let Some(after) = expires_at
                .checked_add(1)
                .filter(|t| t.checked_add(cap).is_some())
            {
                verify_approval_instruction(&ix, &attester, &request, expires_at).unwrap();
                assert_eq!(
                    code(verify_approval_instruction(&ix, &attester, &request, after)),
                    9717,
                    "{name}"
                );
            }
        }
    }
}
