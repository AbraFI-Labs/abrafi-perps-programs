//! Build script for every program: writes `declare_id!` from the build
//! environment, so program IDs live with each deployment, not the source.
//!
//! `<PACKAGE>_PROGRAM_ID` (`VEGA_PROGRAM_ID`, `USDAF_VAULT_PROGRAM_ID`,
//! `VEGA_LIQUIDITY_PROGRAM_ID`, `VEGA_ORACLE_PROGRAM_ID`,
//! `VEGA_COMPLIANCE_PROGRAM_ID`) sets the ID; deploy
//! builds take it from the program keypair (`scripts/deploy-program.sh`).
//! Otherwise the build uses the program's test ID from `Anchor.toml`
//! `[programs.localnet]`, which the test fixtures were captured with.
//!
//! Vega and vega-liquidity call each other through CPI, so each also gets the
//! other's ID, from the same variables and test IDs, as a `<PEER>_PROGRAM_ID`
//! constant in `peer_program_ids.rs`. Both programs of one deployment are then
//! built against the same pair of IDs. Vega also reads vega-oracle's price
//! feeds by that program's ID, so vega-oracle is a peer of Vega too. Vega
//! values its settlement asset from the sUSDaf staking program's accounts
//! (`SUSDAF_PROGRAM_ID`, abrafi-staking-liquid's sUSDaf instance, deployed
//! from abrafi-contracts), and accepts them only when that program owns them.
//! Vega reads a wallet's restriction record only at the Vega compliance
//! program's PDA and only when that program owns it, so the registry is a
//! peer of Vega too.
use std::{env, fs, path::Path};

/// Programs whose ID another program needs at build time.
fn peers(program: &str) -> &'static [&'static str] {
    match program {
        "vega" => &[
            "vega_liquidity",
            "vega_oracle",
            "susdaf",
            "vega_compliance",
        ],
        "vega_liquidity" => &["vega"],
        _ => &[],
    }
}

/// A program that trusts its peer's ID. A deploy build of it (its own ID set)
/// must name the peer's deployed ID too, never fall back to a test ID:
/// vega-liquidity authorises Vega's caller PDA by Vega's ID, Vega reads
/// debt-pool accounts and borrows through CPI by vega-liquidity's ID, Vega
/// accepts a price feed only when vega-oracle's ID owns it, Vega reads the
/// settlement rate only from accounts the sUSDaf staking program owns, and
/// Vega reads a wallet's restriction only from the registry's PDA.
fn requires_explicit_peers(program: &str) -> bool {
    program == "vega_liquidity" || program == "vega"
}

fn main() {
    let program = env::var("CARGO_PKG_NAME").unwrap().replace('-', "_");
    let anchor_toml = Path::new(&env::var("CARGO_MANIFEST_DIR").unwrap()).join("../../Anchor.toml");
    println!("cargo:rerun-if-changed={}", anchor_toml.display());
    let anchor = fs::read_to_string(&anchor_toml).unwrap();
    let (id, own_from_env) = program_id(&anchor, &program);
    let out = Path::new(&env::var("OUT_DIR").unwrap()).to_path_buf();
    fs::write(
        out.join("declare_id.rs"),
        format!("declare_id!(\"{id}\");\n"),
    )
    .unwrap();

    let mut peer_ids = String::new();
    for peer in peers(&program) {
        let (peer_id, peer_from_env) = program_id(&anchor, peer);
        assert!(
            !(own_from_env && !peer_from_env && requires_explicit_peers(&program)),
            "{} is set but {} is not: a deploy build of {program} needs both program IDs",
            id_var(&program),
            id_var(peer)
        );
        peer_ids.push_str(&format!(
            "/// `{peer}` program ID for this build (programs/program-id-build.rs).\n\
             pub const {}: anchor_lang::prelude::Pubkey = anchor_lang::pubkey!(\"{peer_id}\");\n",
            id_var(peer)
        ));
    }
    fs::write(out.join("peer_program_ids.rs"), peer_ids).unwrap();
}

fn id_var(program: &str) -> String {
    format!("{}_PROGRAM_ID", program.to_uppercase())
}

/// The program's ID, and whether it came from the environment.
fn program_id(anchor_toml: &str, program: &str) -> (String, bool) {
    let var = id_var(program);
    println!("cargo:rerun-if-env-changed={var}");
    let (id, from_env) = match env::var(&var) {
        Ok(id) => (id, true),
        Err(_) => (test_id(anchor_toml, program), false),
    };
    let base58 = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
    assert!(
        (32..=44).contains(&id.len()) && id.chars().all(|c| base58.contains(c)),
        "{var} is not a base58 program ID: {id:?}"
    );
    (id, from_env)
}

/// The `<program> = "<id>"` entry of `[programs.localnet]`.
fn test_id(anchor_toml: &str, program: &str) -> String {
    anchor_toml
        .lines()
        .map(str::trim)
        .skip_while(|line| *line != "[programs.localnet]")
        .skip(1)
        .take_while(|line| !line.starts_with('['))
        .find_map(|line| {
            let (key, value) = line.split_once('=')?;
            (key.trim() == program).then(|| value.trim().trim_matches('"').to_owned())
        })
        .unwrap_or_else(|| panic!("Anchor.toml [programs.localnet] has no {program}"))
}
