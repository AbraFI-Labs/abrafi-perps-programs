// Generator of staking-quotes.json (not compiled with the crate).
//
// It runs the staking program's own conversion functions, taken verbatim
// from abrafi-contracts at the pinned commit, with Anchor shims only:
//
//   git -C ../abrafi-contracts show 30341cf:programs/abrafi-staking-liquid/src/utils.rs > utils.rs
//   (copy `virtual_offset_for`, `convert_to_shares` and `convert_to_assets`
//    from utils.rs into extracted.rs next to this file, unchanged)
//   cargo new golden-gen && cp generate.rs golden-gen/src/main.rs && cargo run -q > staking-quotes.json
//
// Run it outside both repositories (it needs no dependency).
#![allow(dead_code)]
#[derive(Debug)]
pub enum ErrorCode { CalculationOverflow, InvalidAmount }
#[derive(Debug)]
pub struct Error(ErrorCode);
impl From<ErrorCode> for Error { fn from(e: ErrorCode) -> Self { Error(e) } }
pub type Result<T> = core::result::Result<T, Error>;
macro_rules! require { ($c:expr, $e:expr) => { if !$c { return Err(Error::from($e)); } } }
include!("extracted.rs");

fn q<T: std::fmt::Display>(r: Result<T>) -> String { match r { Ok(v) => format!("\"{v}\""), Err(_) => "null".into() } }

fn main() {
    let cases: Vec<(u64, u64)> = vec![
        (1_077_674_970, 1_072_717_233),             // devnet, 19 Nov
        (12_166_067_822_855, 11_615_345_146_030),   // mainnet, 19 Nov
        (1_000_000, 1_000_000), (1, 1), (1, 1_000_000_000), (2_000_000_000, 1_000_000_000),
        (1_050_000_000_000, 1_000_000_000_000), (999_999_999, 1_000_000_000), (5, 3),
        (u64::MAX - 1_000_000, u64::MAX - 1_000_000), (u64::MAX, 1_000_000_000_000),
        (1_000_000_000_000, u64::MAX), (123_456_789_012, 98_765_432_109), (10_000_000, 9_999_999),
    ];
    let mut s = 0x9E3779B97F4A7C15u64;
    let mut rnd = || { s ^= s << 13; s ^= s >> 7; s ^= s << 17; s };
    let mut all = cases.clone();
    for _ in 0..40 { let v = rnd() % 10u64.pow(15) + 1; let sup = rnd() % 10u64.pow(15) + 1; all.push((v, sup)); }
    let amounts = [1u64, 25_000_000, 1_000_000_000, 123_456_789, 1_000_000_000_000];
    println!("{{\n  \"source\": \"abrafi-contracts 30341cf programs/abrafi-staking-liquid/src/utils.rs (sha256 9721ca6fdd610751dcb24d68c820774e9dccd0305a967bfb302a6dcddc35f0fb), decimals 6\",\n  \"offset\": \"1000000\",\n  \"cases\": [");
    let n = all.len();
    for (i, (v, sup)) in all.iter().enumerate() {
        let mut parts = vec![];
        for a in amounts {
            parts.push(format!("{{\"amount\": \"{a}\", \"toShares\": {}, \"toAssets\": {}}}", q(convert_to_shares(a, *v, *sup, 6)), q(convert_to_assets(a, *v, *sup, 6))));
        }
        println!("    {{\"vault\": \"{v}\", \"supply\": \"{sup}\", \"quotes\": [{}]}}{}", parts.join(", "), if i + 1 < n { "," } else { "" });
    }
    println!("  ]\n}}");
}
