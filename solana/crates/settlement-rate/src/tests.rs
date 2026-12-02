//! Golden tests against the staking program's own conversion functions
//! (`golden/staking-quotes.json`, generated from abrafi-staking-liquid at the
//! pinned commit by `golden/generate.rs`).
use super::*;
use crate::convert::{stake_shares, unstake_assets};
use crate::guard::read_rate;

fn golden() -> serde_json::Value {
    serde_json::from_str(include_str!("../golden/staking-quotes.json")).unwrap()
}

fn num(v: &serde_json::Value) -> Option<u64> {
    v.as_str().map(|s| s.parse().unwrap())
}

#[test]
fn the_offset_is_ten_to_the_decimals() {
    assert_eq!(virtual_offset(6), Some(1_000_000));
    assert_eq!(virtual_offset(0), Some(1));
    assert_eq!(virtual_offset(19), Some(10_000_000_000_000_000_000));
    assert_eq!(virtual_offset(20), None);
    let g = golden();
    assert_eq!(num(&g["offset"]), virtual_offset(SETTLEMENT_DECIMALS));
}

#[test]
fn stake_and_unstake_quotes_equal_the_staking_program() {
    let g = golden();
    let offset = virtual_offset(SETTLEMENT_DECIMALS).unwrap();
    let mut checked = 0;
    for case in g["cases"].as_array().unwrap() {
        let vault = num(&case["vault"]).unwrap();
        let supply = num(&case["supply"]).unwrap();
        for q in case["quotes"].as_array().unwrap() {
            let amount = num(&q["amount"]).unwrap();
            assert_eq!(
                stake_shares(amount, vault, supply, offset),
                num(&q["toShares"]),
                "stake {amount} at {vault}/{supply}"
            );
            assert_eq!(
                unstake_assets(amount, vault, supply, offset),
                num(&q["toAssets"]),
                "unstake {amount} at {vault}/{supply}"
            );
            checked += 1;
        }
    }
    assert!(checked >= 250, "{checked}");
}

/// The rate is what the staking program redeems 10^9 shares for: every case
/// whose supply holds 10^9 shares pins `read_rate` to `convert_to_assets`.
#[test]
fn the_rate_equals_the_redemption_of_one_rate_unit_of_shares() {
    let g = golden();
    let offset = virtual_offset(SETTLEMENT_DECIMALS).unwrap();
    let mut checked = 0;
    for case in g["cases"].as_array().unwrap() {
        let vault = num(&case["vault"]).unwrap();
        let supply = num(&case["supply"]).unwrap();
        let q = case["quotes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|q| num(&q["amount"]) == Some(RATE_SCALE))
            .unwrap();
        let Some(assets) = num(&q["toAssets"]) else {
            continue;
        };
        assert_eq!(
            read_rate(vault, supply, offset),
            Ok(assets),
            "{vault}/{supply}"
        );
        checked += 1;
    }
    assert!(checked >= 40, "{checked}");
}

/// The live values of the design note.
#[test]
fn live_mainnet_and_devnet_rates() {
    let o = 1_000_000;
    assert_eq!(
        read_rate(12_166_067_822_855, 11_615_345_146_030, o),
        Ok(1_047_413_367)
    );
    // Without the offset the rate would read 1.047413371.
    assert_eq!(
        read_rate(12_166_067_822_855, 11_615_345_146_030, 0),
        Ok(1_047_413_371)
    );
    assert_eq!(
        read_rate(1_077_674_970, 1_072_717_233, o),
        Ok(1_004_617_358)
    );
}
