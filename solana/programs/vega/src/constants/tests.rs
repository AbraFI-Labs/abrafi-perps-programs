//! Two account types must never derive the same address.
//!
//! Solana hashes the seed bytes joined with no length prefixes, so two seed
//! lists give the same address only when their joined bytes are equal. Two
//! prefixes where neither starts the other can never be equal: they differ
//! inside both prefixes. Where one prefix starts the other, `PREFIX_PAIRS`
//! records the bytes each full seed list adds after its prefix (fixed-width
//! keys and integers; the one-byte bump is the same on both sides and is left
//! out), and the totals must differ.
//!
//! The seed set read here is every constant in `constants.rs`, every seed
//! constant and raw seed literal under `instructions/liquidation/`, and the
//! vega-liquidity constant Vega derives its caller PDA with.
use super::*;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// (shorter prefix, bytes after it, longer prefix, bytes after it).
const PREFIX_PAIRS: &[(&str, usize, &str, usize)] = &[
    // [AGENT_AUTH_SEED, trader, agent] and [AGENT_NONCE_SEED, trader, agent]
    ("agent", 32 + 32, "agent_nonce", 32 + 32),
    // [FUNDING_SETTLEMENT_SEED, pool, trader_account] and [FUNDING_SETTLEMENT_LEDGER_SEED, pool]
    ("funding_settlement", 32 + 32, "funding_settlement_ledger", 32),
    // [STRATEGY_SEED, leader_trader_account] and [STRATEGY_FILL_SEED, leader_trader_account, digest]
    ("strategy", 32, "strategy_fill", 32 + 32),
    // [VAULT_LEDGER_SEED, mint] and [VAULT_AUTHORITY_SEED]
    ("vault", 32, "vault_authority", 0),
];

fn src_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src")
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

fn relative(path: &Path) -> String {
    path.strip_prefix(src_dir()).unwrap().to_string_lossy().replace('\\', "/")
}

fn is_test(rel: &str) -> bool {
    rel.contains("/tests/")
        || rel.starts_with("tests/")
        || rel.ends_with("tests.rs")
        || rel.starts_with("test_support/")
        || rel == "parity_fixture.rs"
}

fn is_liquidation(rel: &str) -> bool {
    rel.starts_with("instructions/liquidation/")
}

/// `NAME: &[u8] = b"value"` definitions on one line, any spacing.
fn seed_consts(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in text.lines() {
        let Some(at) = line.find("const ") else { continue };
        let rest = &line[at + "const ".len()..];
        let Some(colon) = rest.find(':') else { continue };
        let name = rest[..colon].trim();
        let compact: String = rest[colon..].chars().filter(|c| !c.is_whitespace()).collect();
        if !name.contains("SEED") || !compact.starts_with(":&[u8]=b\"") {
            continue;
        }
        let value = &compact[":&[u8]=b\"".len()..];
        let end = value.find('"').unwrap();
        out.push((name.to_string(), value[..end].to_string()));
    }
    out
}

/// Byte-string literals that open a seed list (`seeds = [b"..."`,
/// `find_program_address(&[b"..."`, signer seeds `&[&[b"..."`).
fn raw_seeds(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (at, _) in text.match_indices("b\"") {
        let before: String = text[..at]
            .chars()
            .rev()
            .filter(|c| !c.is_whitespace())
            .take(24)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        if !(before.ends_with("seeds=[")
            || before.ends_with("program_address(&[")
            || before.ends_with("&[&["))
        {
            continue;
        }
        let value: String = text[at + 2..]
            .chars()
            .take_while(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '_')
            .collect();
        out.push(value);
    }
    out
}

struct Seeds {
    constants: BTreeMap<String, String>,
    liquidation_consts: Vec<(String, String, String)>,
    liquidation_raw: BTreeSet<String>,
    other_consts: Vec<String>,
    other_raw: Vec<String>,
}

fn read_seeds() -> Seeds {
    let mut files = Vec::new();
    rust_files(&src_dir(), &mut files);
    let mut seeds = Seeds {
        constants: BTreeMap::new(),
        liquidation_consts: Vec::new(),
        liquidation_raw: BTreeSet::new(),
        other_consts: Vec::new(),
        other_raw: Vec::new(),
    };
    for path in files {
        let rel = relative(&path);
        if is_test(&rel) {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        for (name, value) in seed_consts(&text) {
            if rel == "constants.rs" {
                assert!(
                    seeds.constants.insert(name.clone(), value).is_none(),
                    "{name} defined twice"
                );
            } else if is_liquidation(&rel) {
                seeds.liquidation_consts.push((rel.clone(), name, value));
            } else {
                seeds.other_consts.push(format!("{rel}: {name}"));
            }
        }
        for value in raw_seeds(&text) {
            if is_liquidation(&rel) {
                seeds.liquidation_raw.insert(value);
            } else {
                seeds.other_raw.push(format!("{rel}: b\"{value}\""));
            }
        }
    }
    seeds
}

#[test]
fn seed_constants_match_the_scan() {
    let seeds = read_seeds();
    let scanned: BTreeMap<&str, &str> = seeds
        .constants
        .iter()
        .map(|(n, v)| (n.as_str(), v.as_str()))
        .collect();
    for (name, value) in [
        ("VEGA_STATE_SEED", VEGA_STATE_SEED),
        ("AGENT_AUTH_SEED", AGENT_AUTH_SEED),
        ("AGENT_NONCE_SEED", AGENT_NONCE_SEED),
        ("CASH_POOL_SEED", CASH_POOL_SEED),
        ("FUNDING_PORTFOLIO_SEED", FUNDING_PORTFOLIO_SEED),
        ("VAULT_AUTHORITY_SEED", VAULT_AUTHORITY_SEED),
    ] {
        assert_eq!(scanned.get(name).map(|v| v.as_bytes()), Some(value), "{name}");
    }
    assert!(seeds.constants.len() >= 30, "constants.rs scan found too few seeds");
}

#[test]
fn every_seed_prefix_is_unique() {
    let seeds = read_seeds();
    let mut owner: BTreeMap<String, String> = BTreeMap::new();
    for (name, value) in &seeds.constants {
        if let Some(other) = owner.insert(value.clone(), name.clone()) {
            panic!("{name} and {other} share the seed {value:?}");
        }
    }
    let mut liquidation: BTreeMap<String, String> = BTreeMap::new();
    for (rel, name, value) in &seeds.liquidation_consts {
        assert!(
            !owner.contains_key(value),
            "{rel}: {name} reuses the constants.rs seed {value:?}"
        );
        if let Some(other) = liquidation.insert(value.clone(), format!("{rel}: {name}")) {
            panic!("{rel}: {name} and {other} share the seed {value:?}");
        }
    }
}

#[test]
fn seeds_live_in_constants_outside_the_on_hold_liquidation_code() {
    let seeds = read_seeds();
    assert!(seeds.other_consts.is_empty(), "seed constants outside constants.rs: {:?}", seeds.other_consts);
    assert!(seeds.other_raw.is_empty(), "raw seed literals: {:?}", seeds.other_raw);
}

#[test]
fn prefix_pairs_have_different_seed_lengths() {
    let seeds = read_seeds();
    let mut all: BTreeSet<String> = seeds.constants.values().cloned().collect();
    all.extend(seeds.liquidation_consts.iter().map(|(_, _, v)| v.clone()));
    all.extend(seeds.liquidation_raw.iter().cloned());
    all.insert(
        String::from_utf8(vega_liquidity::constants::VEGA_LIQUIDITY_CALLER_SEED.to_vec()).unwrap(),
    );
    assert!(all.iter().all(|s| !s.is_empty()), "empty seed literal");
    let mut found = BTreeSet::new();
    for short in &all {
        for long in &all {
            if long != short && long.starts_with(short.as_str()) {
                found.insert((short.clone(), long.clone()));
            }
        }
    }
    let expected: BTreeSet<(String, String)> = PREFIX_PAIRS
        .iter()
        .map(|(s, _, l, _)| (s.to_string(), l.to_string()))
        .collect();
    assert_eq!(found, expected, "a new seed starts or extends another: add it with its seed lengths");
    for (short, short_tail, long, long_tail) in PREFIX_PAIRS {
        assert_ne!(short.len() + short_tail, long.len() + long_tail, "{short} / {long}");
    }
}

#[test]
fn vega_and_vega_liquidity_agree_on_vega_pdas() {
    assert_eq!(vega_liquidity::constants::VEGA_VAULT_AUTHORITY_SEED, VAULT_AUTHORITY_SEED);
    assert!(!read_seeds()
        .constants
        .values()
        .any(|v| v.as_bytes() == vega_liquidity::constants::VEGA_LIQUIDITY_CALLER_SEED));
}
