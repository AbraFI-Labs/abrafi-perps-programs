# AbraFi Vega programs

Source of the AbraFi Vega perpetuals programs in the audit's scope, built with [Anchor](https://www.anchor-lang.com/) 0.32.1.

## Audit scope

| Path | What it is | Audit scope |
| --- | --- | --- |
| `solana/programs/vega` | Vega, the perpetuals clearing program, as its **core build** | In scope (core build) |
| `solana/programs/vega-oracle` | Price feeds (index, mark, TWAP, hourly premium) that Vega reads | In scope |
| `solana/programs/vega-compliance` | One restriction record per restricted wallet, written only by the compliance authority; Vega reads it | In scope |
| `solana/crates/vega-program-macro` | Vega's instruction dispatcher (proc macro) | In scope |
| `solana/crates/settlement-rate` | The sUSDaf settlement-rate reader and guard | In scope |
| `solana/crates/vega-compliance-reader` | The raw-byte reader of a compliance record | In scope |
| `solana/vendor/anchor-syn` | anchor-syn 0.32.1 with one IDL-generation change (`solana/vendor/README.md`); the on-chain code is upstream's | In scope (the patch) |
| `solana/programs/vega-liquidity` | Vega's debt pool and collateral buyer | **Out of scope**, see below |

**The core build.** This repository builds Vega with `--no-default-features --features custom-heap`. It leaves out every instruction that borrows, auctions or holds non-USDaf collateral. The Vega program at the pinned devnet ID runs the full build (the default features, which add `borrow-auction`), not this one. vega-oracle and vega-compliance have one build each, with default features.

**vega-liquidity.** Its source is here only because Vega's core build compiles part of it as a library (`features = ["cpi"]`, no entrypoint): its program ID, seeds, account types and interest math. Its borrowing and collateral-auction code is **out of the audit's scope** and is **not in the core Vega binary**: no vega-liquidity instruction is invoked from the core build. The devnet deployment includes the vega-liquidity program at its pinned ID; this repository does not build it.

The programs' unit tests and their fixtures are in the source. Their fixtures were captured with the localnet test IDs in `solana/Anchor.toml`, while `solana/.cargo/config.toml` pins the devnet IDs below for the verified build, so run them with that file set aside: in `solana/`, `mv .cargo/config.toml .cargo/config.toml.off && cargo test --workspace --lib; mv .cargo/config.toml.off .cargo/config.toml`. With the devnet IDs pinned, the tests that compare against those fixtures fail. The integration tests, which run the compiled programs in solana-program-test, are not published here.

## Program IDs this build pins

Program IDs are build inputs, not source: `solana/programs/program-id-build.rs` writes `declare_id!` and the IDs of the programs Vega trusts from environment variables, and `solana/.cargo/config.toml` pins them (with `force = true`, so a builder's own environment cannot change them). This build pins these IDs:

| Program | Variable | Program ID |
| --- | --- | --- |
| Vega (core build) | `VEGA_PROGRAM_ID` | `Jik6s2zayTgQhNXVkftobFmURpnkqxEJucpDuTgxrSz` |
| vega-oracle | `VEGA_ORACLE_PROGRAM_ID` | `CZygdggwsQhLbWeoVDX3kx4kpghmx3T27bQG47kzW5jC` |
| vega-compliance | `VEGA_COMPLIANCE_PROGRAM_ID` | `5AhLEsE4bhLstsJWW76yxHMHnTRKN44McrY7BuoCBgSz` |
| vega-liquidity (compiled into Vega as a peer ID) | `VEGA_LIQUIDITY_PROGRAM_ID` | `5kjRCCJ64sJshv2Vi8isPXeDiePH2AeytCHbigAGJNuv` |
| sUSDaf staking (Vega trusts its accounts; not in this repository) | `SUSDAF_PROGRAM_ID` | `4D9TpHMm4JkhrEa52XvLy7uLoh1KdnHdB2SazsknTN87` |

Because the peer IDs are compiled into Vega, the binary hash depends on all five. `verified-build.env` holds the same values and the build settings below.

## Build and verify

Builds are reproduced with [solana-verify](https://github.com/Ellipsis-Labs/solana-verify) 0.5.2 in Docker. Always pass the pinned image (by digest) and platform tools: solana-verify's own image choice is inferred from `Cargo.lock`, and the programs are built with platform tools v1.50 (`--tools-version v1.50`), not the image's default. The image is a single `linux/amd64` image; on Apple Silicon, Docker runs it under emulation (slower, same hashes).

```bash
# solana-verify needs a recent Rust; install it with stable from outside solana/
# (solana/rust-toolchain.toml pins Rust 1.89.0 for the workspace).
cargo +stable install solana-verify --version 0.5.2 --locked

# Build reproducibly. Docker must be running. Run inside solana/ with no path
# argument: solana-verify 0.5.2 takes a relative path argument as a Docker
# volume name.
cd solana
solana-verify build --library-name vega \
  --base-image solanafoundation/solana-verifiable-build@sha256:5d7b60cdda413d3a482b29f988e434606e206556590d1175cbee69a2728ddfc6 \
  --cargo-build-sbf-args="--tools-version v1.50" \
  -- --no-default-features --features custom-heap
solana-verify build --library-name vega_oracle \
  --base-image solanafoundation/solana-verifiable-build@sha256:5d7b60cdda413d3a482b29f988e434606e206556590d1175cbee69a2728ddfc6 \
  --cargo-build-sbf-args="--tools-version v1.50"
solana-verify build --library-name vega_compliance \
  --base-image solanafoundation/solana-verifiable-build@sha256:5d7b60cdda413d3a482b29f988e434606e206556590d1175cbee69a2728ddfc6 \
  --cargo-build-sbf-args="--tools-version v1.50"
sha256sum target/deploy/vega.so target/deploy/vega_oracle.so target/deploy/vega_compliance.so
cd ..

# Verify a deployed program against a commit of this repository.
solana-verify verify-from-repo \
  -u https://api.devnet.solana.com \
  --program-id Jik6s2zayTgQhNXVkftobFmURpnkqxEJucpDuTgxrSz \
  https://github.com/AbraFI-Labs/abrafi-perps-programs \
  --commit-hash <COMMIT_HASH> \
  --library-name vega \
  --mount-path solana \
  --base-image solanafoundation/solana-verifiable-build@sha256:5d7b60cdda413d3a482b29f988e434606e206556590d1175cbee69a2728ddfc6 \
  --cargo-build-sbf-args="--tools-version v1.50" \
  -- --no-default-features --features custom-heap
```

For vega-oracle and vega-compliance, use `--library-name vega_oracle` or `vega_compliance`, their program IDs from the table, and no `--` arguments. `verify-from-repo` passes only when the deployed program is byte-identical to this Docker build. It then asks before writing a verification record on chain; answer `n` to only compare, or pass `--keypair <file>` to choose the signer.

The Vega, vega-oracle and vega-compliance programs at the pinned devnet IDs were not deployed from this Docker build, so they do not verify. The devnet Vega runs the full build, so no deployed program matches this repository's Vega build at these IDs; the Vega command shows the form.

`.github/workflows/record-build-hashes.yml` runs the same three builds on every push to `main` and publishes their sha256 as `SHA256SUMS` on the [`build-hashes` release](https://github.com/AbraFI-Labs/abrafi-perps-programs/releases/tag/build-hashes), with a `# commit=` line naming the commit built.

## License

Licensed under the [Business Source License 1.1](./LICENSE). Use is limited to
non-production purposes unless you obtain a commercial license. Each release
automatically converts to the [Apache License, Version 2.0](https://www.apache.org/licenses/LICENSE-2.0)
two years after that release is published.

## Security

To report a vulnerability, please email **<security@abrafi.io>**. Do not open a public GitHub issue for security vulnerabilities.
