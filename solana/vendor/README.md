# Vendored crates

## anchor-syn 0.32.1

`anchor-syn/` is anchor-syn 0.32.1 from crates.io with one change, applied
through `[patch.crates-io]` in the workspace `Cargo.toml`.

With the `idl-build` feature, anchor-syn 0.32.1 parses the whole program crate
(every module file, tests included) once for every field whose type is a path,
to look up type aliases. Vega's IDL build spent about 50 minutes doing this.
`src/idl/crate_summary.rs` keeps what that parse reads (type aliases as source
text, struct and enum names) once per `lib.rs` for the life of the proc-macro
process. Upstream Anchor made the same change in
[#4325](https://github.com/solana-foundation/anchor/pull/4325), with fixes in
[#4500](https://github.com/solana-foundation/anchor/pull/4500) (first alias wins)
and [#4520](https://github.com/solana-foundation/anchor/pull/4520) (a failed parse
falls through silently); it ships in anchor-syn 1.0.3 and later.

The change is only compiled with `idl-build`, so the SBF program builds run the
same macro code. A path source still changes Cargo's crate metadata hashes, so
`target/deploy/*.so` bytes differ from builds against the crates.io source.

Review the change against the published crate:

```bash
diff -ru ~/.cargo/registry/src/index.crates.io-*/anchor-syn-0.32.1 vendor/anchor-syn -x Cargo.lock -x .cargo-ok -x .cargo_vcs_info.json
```

Delete `anchor-syn/` and the `[patch.crates-io]` entry when the workspace moves
to Anchor 1.0.3 or later.
