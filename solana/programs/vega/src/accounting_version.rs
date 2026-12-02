//! The root's accounting-domain byte: one raw byte after `VegaState`'s Borsh
//! prefix. Only `initialize_vega` writes it, always 2 (the pooled funding
//! domain); no instruction changes it.
use crate::constants::VEGA_STATE_SEED;
use crate::state::VegaState;
use anchor_lang::{prelude::*, Discriminator};

/// `VegaState`'s Borsh prefix, discriminator included (`VegaState::LEN`; a
/// test pins the two equal). A literal, so the domain byte never moves with
/// an unnoticed schema change.
pub const LEGACY_PREFIX_LEN: usize = 155;
/// Raw accounting-domain byte immediately after the canonical Borsh prefix.
pub const DOMAIN_TAIL_OFFSET: usize = LEGACY_PREFIX_LEN;
/// Canonical prefix plus exactly one raw accounting-domain byte.
pub const EXTENDED_ROOT_LEN: usize = LEGACY_PREFIX_LEN + 1;

#[error_code(offset = 7100)]
pub enum AccountingVersionError {
    #[msg("Unsupported accounting domain for this instruction")]
    Version,
    #[msg("Invalid canonical accounting state")]
    InvalidState,
}

/// The canonical root's identity only (owner, address, discriminator), not
/// its length or domain.
pub fn validate_prefix_identity(state: &AccountInfo<'_>) -> Result<()> {
    require_keys_eq!(
        *state.owner,
        crate::ID,
        AccountingVersionError::InvalidState
    );
    let canonical = Pubkey::find_program_address(&[VEGA_STATE_SEED], &crate::ID).0;
    require_keys_eq!(*state.key, canonical, AccountingVersionError::InvalidState);
    let data = state.try_borrow_data()?;
    require!(
        data.starts_with(VegaState::DISCRIMINATOR),
        AccountingVersionError::InvalidState
    );
    Ok(())
}

/// The pooled funding domain (2), the only one `initialize_vega` creates:
/// the canonical prefix plus a domain byte of 2.
pub fn require_funding(state: &AccountInfo<'_>) -> Result<()> {
    validate_prefix_identity(state)?;
    let data = state.try_borrow_data()?;
    require!(
        data.len() == EXTENDED_ROOT_LEN,
        AccountingVersionError::InvalidState
    );
    require!(
        data[DOMAIN_TAIL_OFFSET] == 2,
        AccountingVersionError::Version
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use anchor_lang::{AccountDeserialize, AccountSerialize};
    // Builds a throwaway account so the admission checks run without a runtime.
    fn with_account<T>(
        key: Pubkey,
        owner: Pubkey,
        mut data: Vec<u8>,
        f: impl FnOnce(&AccountInfo<'_>) -> T,
    ) -> T {
        let mut lamports = 1;
        let info = AccountInfo::new(
            &key,
            false,
            false,
            &mut lamports,
            &mut data,
            &owner,
            false,
            0,
        );
        f(&info)
    }

    fn prefix() -> Vec<u8> {
        let mut bytes = vec![0; LEGACY_PREFIX_LEN];
        bytes[..8].copy_from_slice(VegaState::DISCRIMINATOR);
        bytes
    }

    fn code<T>(result: Result<T>) -> u32 {
        match result.err().expect("must reject") {
            anchor_lang::error::Error::AnchorError(e) => e.error_code_number,
            other => panic!("unexpected error: {other:?}"),
        }
    }
    // Static independence: derived layout constants must not become a second
    // literal schema authority. Inspect production only, not these test strings.
    #[test]
    fn root_layout_constants_derive_from_canonical_prefix() {
        let production = include_str!("accounting_version.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap();
        let compact = compact_source(production);
        assert!(
            compact.contains("pubconstDOMAIN_TAIL_OFFSET:usize=LEGACY_PREFIX_LEN;"),
            "domain tail offset must derive from LEGACY_PREFIX_LEN"
        );
        assert!(
            compact.contains("pubconstEXTENDED_ROOT_LEN:usize=LEGACY_PREFIX_LEN+1;"),
            "extended root length must derive from LEGACY_PREFIX_LEN plus one"
        );
    }

    include!("accounting_version/tests/accounting_version_layout_tests.rs");
    include!("accounting_version/tests/accounting_version_admission_tests.rs");
    include!("accounting_version/tests/accounting_version_copy_mandate_tests.rs");
    include!("accounting_version/tests/pooled_init.rs");
    include!("accounting_version/tests/settler_role.rs");

    // Only tail 2 is admitted; every other tail fails as Version (7100), and
    // a root with no tail as InvalidState (7101).
    #[test]
    fn exact_versions_and_errors() {
        let root = Pubkey::find_program_address(&[VEGA_STATE_SEED], &crate::ID).0;
        for tail in [None, Some(0), Some(1), Some(2), Some(3), Some(255)] {
            let mut bytes = prefix();
            if let Some(v) = tail {
                bytes.push(v);
            }
            with_account(root, crate::ID, bytes, |info| match tail {
                None => assert_eq!(code(require_funding(info)), 7101),
                Some(2) => require_funding(info).unwrap(),
                Some(_) => assert_eq!(code(require_funding(info)), 7100),
            });
        }
    }

    // A wrong length, key, owner or discriminator fails as InvalidState (7101),
    // never as a domain mismatch.
    #[test]
    fn malformed_identity_length_discriminator() {
        let root = Pubkey::find_program_address(&[VEGA_STATE_SEED], &crate::ID).0;
        for len in [0, 7, 8, 40, 154, 155, 157, 467, 468, 512] {
            let mut bytes = prefix();
            bytes.resize(len, 2);
            with_account(root, crate::ID, bytes, |a| {
                assert_eq!(code(require_funding(a)), 7101)
            });
        }
        let mut domain2 = prefix();
        domain2.push(2);
        for (key, owner) in [
            (Pubkey::new_unique(), crate::ID),
            (root, Pubkey::new_unique()),
        ] {
            with_account(key, owner, domain2.clone(), |a| {
                assert_eq!(code(require_funding(a)), 7101)
            });
        }
        let mut bytes = domain2;
        bytes[0] ^= 1;
        with_account(root, crate::ID, bytes, |a| {
            assert_eq!(code(require_funding(a)), 7101)
        });
    }

    // The Borsh layout must stay exactly the frozen root prefix length, and re-serialising
    // an extended root must leave the raw domain byte after it untouched.
    #[test]
    fn serialization_prefix_is_frozen_and_preserves_raw_tail() {
        assert_eq!(VegaState::LEN, LEGACY_PREFIX_LEN);
        let bytes = prefix();
        let state = VegaState::try_deserialize(&mut bytes.as_slice()).unwrap();
        let mut serialized = Vec::new();
        state.try_serialize(&mut serialized).unwrap();
        assert_eq!(serialized, bytes);
        for tail in [0, 1] {
            let mut extended = bytes.clone();
            extended.push(tail);
            let mut state = VegaState::try_deserialize(&mut extended.as_slice()).unwrap();
            state.paused = true;
            state.try_serialize(&mut extended.as_mut_slice()).unwrap();
            assert_eq!(extended.len(), EXTENDED_ROOT_LEN);
            assert_eq!(extended[DOMAIN_TAIL_OFFSET], tail);
        }
    }

    // A forwarding allowance must prove the entire body, not a later guard.
    fn unique_source_body<'a>(source: &'a str, declaration: &str) -> Option<&'a str> {
        let mut matches = source.match_indices(declaration).filter(|(i, _)| {
            matches!(
                source.as_bytes().get(i + declaration.len()),
                Some(b'(' | b'<')
            )
        });
        let (start, _) = matches.next()?;
        if matches.next().is_some() {
            return None;
        }
        let body = source[start..].split_once('{')?.1;
        let mut depth = 1;
        for (i, ch) in body.char_indices() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(body[..i].trim());
                    }
                }
                _ => {}
            }
        }
        None
    }

    fn compact_source(source: &str) -> String {
        source.chars().filter(|c| !c.is_whitespace()).collect()
    }

    // Handler bodies moved out of lib.rs live under instructions/; lib.rs keeps the entrypoints.
    // Keyed by module path below `instructions::`.
    const HANDLER_SOURCES: [(&str, &str); 4] = [
        (
            "admin::protocol",
            include_str!("instructions/admin/protocol.rs"),
        ),
        ("admin::agent", include_str!("instructions/admin/agent.rs")),
        (
            "collateral::trader_account",
            include_str!("instructions/collateral/trader_account.rs"),
        ),
        (
            "settlement::order_cancel",
            include_str!("instructions/settlement/order_cancel.rs"),
        ),
    ];

    /// The code an entrypoint runs first, and the `HANDLER_SOURCES` module it delegates to.
    /// `function` is lib.rs text starting at the entrypoint name. An inline entrypoint yields its
    /// own body and `None`. A delegating one must be exactly
    /// `instructions::<module>::handler_<name>(<its parameter names, in order>)`, `<module>` must be
    /// a `HANDLER_SOURCES` key, and that source must hold exactly one `pub fn handler_<name>`
    /// whose signature equals the entrypoint's; that handler's body is returned. Anything else is `None`.
    fn delegate_first_body<'a>(
        name: &str,
        function: &'a str,
        sources: &[(&'a str, &'a str)],
    ) -> Option<(&'a str, Option<&'a str>)> {
        let (signature, rest) = function.strip_prefix(name)?.split_once('{')?;
        let mut depth = 1;
        let (close, _) = rest.char_indices().find(|&(_, c)| {
            match c {
                '{' => depth += 1,
                '}' => depth -= 1,
                _ => {}
            }
            depth == 0
        })?;
        let Some(path) = compact_source(&rest[..close])
            .strip_prefix("instructions::")
            .map(str::to_owned)
        else {
            return Some((rest.trim_start(), None));
        };
        let uncommented = |s: &str| {
            compact_source(
                &s.lines()
                    .map(|l| l.split("//").next().unwrap())
                    .collect::<Vec<_>>()
                    .join("\n"),
            )
        };
        let signature = uncommented(signature);
        let params = signature.split_once('(')?.1.rsplit_once(")->")?.0;
        let (mut names, mut depth, mut start) = (Vec::new(), 0, 0);
        for (i, c) in params.char_indices().chain([(params.len(), ',')]) {
            match c {
                '<' | '(' | '[' => depth += 1,
                '>' | ')' | ']' => depth -= 1,
                ',' if depth == 0 => {
                    if i > start {
                        names.push(params[start..i].split_once(':')?.0);
                    }
                    start = i + 1;
                }
                _ => {}
            }
        }
        let (module, call) = path.rsplit_once("::")?;
        if call != format!("handler_{name}({})", names.join(",")) {
            return None;
        }
        let &(key, source) = sources.iter().find(|s| s.0 == module)?;
        let declaration = format!("pub fn handler_{name}");
        let at: Vec<_> = source
            .match_indices(&declaration)
            .filter(|(i, _)| {
                matches!(
                    source.as_bytes().get(i + declaration.len()),
                    Some(b'(' | b'<')
                )
            })
            .collect();
        let [(at, _)] = at[..] else {
            return None;
        };
        if uncommented(source[at + declaration.len()..].split_once('{')?.0) != signature {
            return None;
        }
        Some((unique_source_body(source, &declaration)?, Some(key)))
    }

    /// Where each delegating entrypoint's handler must live: the exceptions bucket, each in its own module.
    fn handler_module_ok(name: &str, module: &str) -> bool {
        match name {
            "initialize_vega" => module == "admin::protocol",
            "authorize_agent" | "revoke_agent" => module == "admin::agent",
            "create_trader_account" => module == "collateral::trader_account",
            "cancel_agent_orders_through" => module == "settlement::order_cancel",
            _ => false,
        }
    }

    /// `pub`/`pub(crate)` `fn handler_*` declarations per `instructions/` directory, read from disk so a
    /// file missing from `HANDLER_SOURCES` is still counted.
    fn handler_declarations_on_disk() -> std::collections::BTreeMap<String, usize> {
        fn walk(dir: &std::path::Path, out: &mut usize) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(&path, out);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    *out += std::fs::read_to_string(&path)
                        .unwrap()
                        .lines()
                        .filter(|l| {
                            let l = l.trim_start();
                            l.starts_with("pub") && l.contains(" fn handler_")
                        })
                        .count();
                }
            }
        }
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/instructions");
        let mut counts = std::collections::BTreeMap::new();
        for entry in std::fs::read_dir(&root).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                let mut n = 0;
                walk(&path, &mut n);
                counts.insert(path.file_name().unwrap().to_str().unwrap().to_owned(), n);
            }
        }
        counts
    }

    #[test]
    fn delegate_resolution_is_sensitive() {
        // The first statement of a handler body, after its leading comment lines.
        fn first_code(body: &str) -> &str {
            let mut rest = body.trim_start();
            while rest.starts_with("//") {
                rest = rest.split_once('\n').map_or("", |(_, r)| r).trim_start();
            }
            rest
        }
        // `initialize_vega` refuses an unset settler first.
        let guard =
            "require!(settler != Pubkey::default(), crate::errors::VegaError::InvalidAuthority);";
        let lib = include_str!("lib.rs");
        let function = lib
            .split("    pub fn ")
            .find(|f| f.starts_with("initialize_vega("))
            .unwrap();
        let (body, module) =
            delegate_first_body("initialize_vega", function, &HANDLER_SOURCES).unwrap();
        assert!(module == Some("admin::protocol") && first_code(body).starts_with(guard));
        // The other delegating entrypoints resolve the same way.
        for (name, prefix, expected) in [
            ("authorize_agent", "authorize_agent(", "admin::agent"),
            ("revoke_agent", "revoke_agent(", "admin::agent"),
            (
                "create_trader_account",
                "create_trader_account(",
                "collateral::trader_account",
            ),
        ] {
            let moved = lib
                .split("    pub fn ")
                .find(|f| f.starts_with(prefix))
                .unwrap();
            let (_, module) = delegate_first_body(name, moved, &HANDLER_SOURCES).unwrap();
            assert!(
                module == Some(expected) && handler_module_ok(name, expected),
                "{name}"
            );
        }
        let agent = lib
            .split("    pub fn ")
            .find(|f| f.starts_with("authorize_agent("))
            .unwrap();
        let agent_call = "instructions::admin::agent::handler_authorize_agent(ctx, agent, permissions, expiry_ts, nonce_floor)";
        assert_eq!(agent.matches(agent_call).count(), 1);
        for altered in [
            agent_call.replace("admin::agent", "admin::missing"),
            agent_call.replace("admin::agent", "agent"),
            agent_call.replace("handler_authorize_agent", "handler_revoke_agent"),
        ] {
            assert!(
                delegate_first_body(
                    "authorize_agent",
                    &agent.replacen(agent_call, &altered, 1),
                    &HANDLER_SOURCES
                )
                .is_none(),
                "{altered}"
            );
        }
        // A handler in the wrong directory is refused even when it resolves.
        for (name, module) in [
            ("initialize_vega", "admin::agent"),
            ("authorize_agent", "admin::protocol"),
            ("create_trader_account", "admin::agent"),
            ("cancel_agent_orders_through", "admin::protocol"),
            ("removed_route", "admin::protocol"),
            ("set_oracle_price", "admin::protocol"),
        ] {
            assert!(!handler_module_ok(name, module), "{name} -> {module}");
        }
        let call = "instructions::admin::protocol::handler_initialize_vega(ctx, settlement_mint, max_total_oi, settler)";
        assert_eq!(function.matches(call).count(), 1);
        // An inline body is still read in place.
        let inline = function.replacen(call, guard, 1);
        let (body, module) =
            delegate_first_body("initialize_vega", &inline, &HANDLER_SOURCES).unwrap();
        assert!(module.is_none() && body.starts_with(guard));
        for altered in [
            call.replace(
                "settlement_mint, max_total_oi,",
                "max_total_oi, settlement_mint,",
            ),
            call.replace("settler)", "other)"),
            call.replace("admin::protocol::", "admin::agent::"),
            call.replace("admin::protocol::", "admin::missing::"),
            call.replace("handler_initialize_vega", "handler_authorize_agent"),
            format!("{call};\n        Ok(())"),
        ] {
            assert!(
                delegate_first_body(
                    "initialize_vega",
                    &function.replacen(call, &altered, 1),
                    &HANDLER_SOURCES
                )
                .is_none(),
                "{altered}"
            );
        }
        let effect_first = function.replacen(call, &format!("effect();\n        {call}"), 1);
        assert!(
            !delegate_first_body("initialize_vega", &effect_first, &HANDLER_SOURCES)
                .unwrap()
                .0
                .starts_with(guard)
        );
        let handler = HANDLER_SOURCES
            .iter()
            .find(|s| s.0 == "admin::protocol")
            .unwrap()
            .1;
        let header =
            "handler_initialize_vega(\n    ctx: Context<InitializeVega>,\n    settlement_mint: Pubkey,";
        assert_eq!(
            handler.matches("pub fn handler_initialize_vega(").count(),
            1
        );
        assert_eq!(handler.matches(header).count(), 1);
        for altered in [
            handler.replacen(guard, "effect();", 1),
            handler.replacen(header, &header.replace("settlement_mint: Pubkey", "settlement_mint: u64"), 1),
            format!("{handler}\npub fn handler_initialize_vega(ctx: Context<InitializeVega>, settlement_mint: Pubkey, max_total_oi: u64) -> Result<()> {{ Ok(()) }}"),
        ] {
            assert_ne!(altered, handler);
            let sources: Vec<(&str, &str)> = HANDLER_SOURCES.iter().map(|&(f, s)| (f, if f == "admin::protocol" { altered.as_str() } else { s })).collect();
            assert!(!delegate_first_body("initialize_vega", function, &sources).is_some_and(|(b, _)| first_code(b).starts_with(guard)), "accepted altered handler");
        }
    }

    // Shared by BOTH inventory assertions.
    include!("accounting_version/tests/accounting_version_compact_auth_tests.rs");

    fn funding_implementation_has_first_guard(
        implementation_name: &str,
        source: &str,
        root: &str,
    ) -> bool {
        let Some(first) = unique_source_body(source, &format!("pub fn {implementation_name}"))
        else {
            return false;
        };
        let expected =
            format!("crate::accounting_version::require_funding(&{root}.to_account_info())?;");
        first.starts_with(&expected)
    }

    // A missing guard, a statement before it, another check in its place or
    // another root account must all fail the first-guard check.
    #[test]
    fn ordinary_funding_first_guard_strictness_is_preserved() {
        let root = "ctx.accounts.vega_state";
        let guard =
            format!("crate::accounting_version::require_funding(&{root}.to_account_info())?;");
        let check = |body: &str| {
            funding_implementation_has_first_guard(
                "ordinary",
                &format!("pub fn ordinary() {{{body}}}"),
                root,
            )
        };
        assert!(check(&guard));
        for body in [
            String::new(),
            format!("effect();{guard}"),
            guard.replace("require_funding", "validate_prefix_identity"),
            guard.replace(root, "ctx.accounts.other_state"),
        ] {
            assert!(!check(&body));
        }
    }

    // The publishers and root controls open with the funding guard; dropping,
    // delaying, replacing or retargeting it fails the check.
    #[test]
    fn g_publisher_first_guard_inventory_is_the_funding_guard() {
        let root = "ctx.accounts.vega_state";
        for (name, source) in [
            (
                "publish_funding_interval",
                include_str!("instructions/admin/clearing_funding_state.rs"),
            ),
            (
                "set_funding_rate_cap",
                include_str!("instructions/admin/clearing_funding_rate_cap.rs"),
            ),
            (
                "set_funding_pauses",
                include_str!("instructions/admin/pauses.rs"),
            ),
            (
                "set_funding_root_paused",
                include_str!("instructions/admin/clearing_funding_debt_domain_controls.rs"),
            ),
            (
                "set_config_authority",
                include_str!("instructions/admin/clearing_funding_debt_domain_controls.rs"),
            ),
        ] {
            assert!(
                funding_implementation_has_first_guard(name, source, root),
                "{name}"
            );
            let body = unique_source_body(source, &format!("pub fn {name}")).unwrap();
            let guard="crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;";
            for changed in [
                body.replace(guard, ""),
                body.replace(guard, &format!("effect();{guard}")),
                body.replace("require_funding(", "validate_prefix_identity("),
                body.replace("ctx.accounts.vega_state", "ctx.accounts.other_state"),
            ] {
                assert_ne!(body, changed);
                let mutant = format!("pub fn {name}() {{{changed}}}");
                assert!(!funding_implementation_has_first_guard(name, &mutant, root));
            }
            assert!(!funding_implementation_has_first_guard(
                "ordinary", source, root
            ));
            assert!(!funding_implementation_has_first_guard(
                name,
                source,
                "ctx.accounts.other_state"
            ));
        }
    }

    // True only when the export forwards verbatim to the expected module with its
    // arguments in order and the implementation opens with its domain guard.
    fn g_export_has_exact_delegate(name: &str, library: &str, source: &str) -> bool {
        let (module, args) = match name {
            "publish_funding_interval" => (
                "instructions::admin::clearing_funding_state",
                "epoch,expected_sequence,interval_end,rate_millionths",
            ),
            "set_funding_rate_cap" => (
                "instructions::admin::clearing_funding_rate_cap",
                "expected_revision,cap_bps",
            ),
            "set_funding_pauses" => ("instructions::admin::pauses", "paused,global_pause"),
            "set_funding_root_paused" => ("clearing_funding_debt_domain_controls", "paused"),
            "set_config_authority" => (
                "clearing_funding_debt_domain_controls",
                "new_authority,expected_old_authority",
            ),
            _ => return false,
        };
        let Some(body) = unique_source_body(library, &format!("pub fn {name}")) else {
            return false;
        };
        if compact_source(body) != format!("{module}::{name}(ctx,{args})") {
            return false;
        }
        funding_implementation_has_first_guard(name, source, "ctx.accounts.vega_state")
    }

    // Mutation test for the delegate check: extra statements, renamed arguments or
    // paths, and duplicate declarations in either file must fail.
    #[test]
    fn g_export_delegation_inventory_is_sensitive() {
        let lib = include_str!("lib.rs");
        for (name, source) in [
            (
                "publish_funding_interval",
                include_str!("instructions/admin/clearing_funding_state.rs"),
            ),
            (
                "set_funding_rate_cap",
                include_str!("instructions/admin/clearing_funding_rate_cap.rs"),
            ),
            (
                "set_funding_pauses",
                include_str!("instructions/admin/pauses.rs"),
            ),
            (
                "set_funding_root_paused",
                include_str!("instructions/admin/clearing_funding_debt_domain_controls.rs"),
            ),
            (
                "set_config_authority",
                include_str!("instructions/admin/clearing_funding_debt_domain_controls.rs"),
            ),
        ] {
            assert!(g_export_has_exact_delegate(name, lib, source), "{name}");
            let body = unique_source_body(lib, &format!("pub fn {name}")).unwrap();
            for altered in [
                format!("effect();{body}"),
                format!("{body};Ok(())"),
                body.replace("(ctx,", "(other,"),
                body.replace("::", "::other_"),
            ] {
                assert_ne!(altered, body);
                assert!(!g_export_has_exact_delegate(
                    name,
                    &lib.replacen(body, &altered, 1),
                    source
                ));
            }
            assert!(!g_export_has_exact_delegate(
                name,
                &format!("{lib}\npub fn {name}(){{}}"),
                source
            ));
            assert!(!g_export_has_exact_delegate(
                name,
                lib,
                &format!("{source}\npub fn {name}(){{}}")
            ));
        }
        assert!(!g_export_has_exact_delegate(
            "deposit_funding_quote",
            lib,
            include_str!("instructions/admin/clearing_funding_state.rs")
        ));
    }

    #[test]
    fn exported_handler_inventory_has_exact_classification_and_first_guards() {
        // Every exported entrypoint is in exactly one bucket, each with its exact delegate and first guard.
        let clearing = [
            (
                "set_funding_pauses",
                "instructions::admin::pauses",
                include_str!("instructions/admin/pauses.rs"),
                "ctx.accounts.vega_state",
            ),
            (
                "settle_funding_compartment_fill",
                "instructions::settlement::clearing_funding_fill",
                include_str!("instructions/settlement/clearing_funding_fill.rs"),
                "ctx.accounts.fill.vega_state",
            ),
            (
                "withdraw_funding_quote",
                "instructions::collateral::clearing_funding_withdrawal",
                include_str!("instructions/collateral/clearing_funding_withdrawal.rs"),
                "ctx.accounts.withdrawal.vega_state",
            ),
            (
                "settle_funding_fill",
                "instructions::settlement::clearing_funding_fill",
                include_str!("instructions/settlement/clearing_funding_fill.rs"),
                "ctx.accounts.fill.vega_state",
            ),
            (
                "cancel_funding_orders_through",
                "instructions::settlement::clearing_funding_fill",
                include_str!("instructions/settlement/clearing_funding_fill.rs"),
                "ctx.accounts.vega_state",
            ),
            (
                "deposit_funding_quote",
                "instructions::admin::clearing_funding_state",
                include_str!("instructions/admin/clearing_funding_state.rs"),
                "ctx.accounts.deposit.vega_state",
            ),
            (
                "publish_funding_interval",
                "instructions::admin::clearing_funding_state",
                include_str!("instructions/admin/clearing_funding_state.rs"),
                "ctx.accounts.vega_state",
            ),
            (
                "set_funding_rate_cap",
                "instructions::admin::clearing_funding_rate_cap",
                include_str!("instructions/admin/clearing_funding_rate_cap.rs"),
                "ctx.accounts.vega_state",
            ),
        ];
        let g_new = ["set_funding_root_paused", "set_config_authority"];
        let exceptions = [
            "initialize_vega",
            "create_trader_account",
            "authorize_agent",
            "revoke_agent",
            "cancel_agent_orders_through",
        ];
        assert_eq!(exceptions.len(), 5);
        assert_eq!(clearing.len(), 8);
        let complete: std::collections::BTreeSet<_> = exceptions
            .iter()
            .copied()
            .chain(clearing.iter().map(|x| x.0))
            .chain(g_new.iter().copied())
            .collect();
        // 5 exceptions + 8 clearing + 2 g_new = 15.
        assert_eq!(complete.len(), 15, "classification must be unique");
        let mut discovered = std::collections::BTreeSet::new();
        let mut exception_delegates = 0;
        let mut delegated_handlers = std::collections::BTreeSet::new();
        for function in include_str!("lib.rs")
            .split("    pub fn ")
            .skip(1)
            .filter(|f| {
                !copy_mandate_classified(f)
                    && !settler_role_classified(f)
                    && !pooled_init_classified(f)
                    && !config_authority_accept_classified(f)
            })
        {
            let name = function
                .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .next()
                .unwrap();
            assert!(discovered.insert(name), "duplicate {name}");
            assert!(
                exceptions.contains(&name)
                    || clearing.iter().any(|x| x.0 == name)
                    || g_new.contains(&name),
                "unclassified {name}"
            );
            if exceptions.contains(&name) {
                // Each exception delegates to its handler module.
                let (_, module) = delegate_first_body(name, function, &HANDLER_SOURCES)
                    .unwrap_or_else(|| {
                        panic!("exception entrypoint is not an exact handler delegate: {name}")
                    });
                let module =
                    module.unwrap_or_else(|| panic!("exception entrypoint must delegate: {name}"));
                assert!(
                    handler_module_ok(name, module),
                    "exception handler in the wrong module: {name} -> {module}"
                );
                assert!(
                    delegated_handlers.insert((module, name)),
                    "duplicate delegate: {name}"
                );
                exception_delegates += 1;
            }
            if g_new.contains(&name) {
                assert!(g_export_has_exact_delegate(
                    name,
                    include_str!("lib.rs"),
                    include_str!("instructions/admin/clearing_funding_debt_domain_controls.rs")
                ));
            }
            if let Some((_, module, source, root)) = clearing.iter().find(|x| x.0 == name) {
                let body = function.split_once('{').unwrap().1.trim_start();
                assert!(
                    body.starts_with(&format!("{module}::{name}(ctx,")),
                    "missing direct clearing delegate: {name}"
                );
                // The bound fill, deposit and withdrawal routes take wrapper contexts, so they carry an
                // explicit account lifetime; their first guard reads the wrapped root.
                let first = if matches!(
                    name,
                    "settle_funding_fill"
                        | "settle_funding_compartment_fill"
                        | "withdraw_funding_quote"
                        | "deposit_funding_quote"
                ) {
                    unique_source_body(source, &format!("pub fn {name}"))
                        .unwrap()
                        .trim_start()
                } else {
                    let implementation = source.split_once(&format!("pub fn {name}(")).unwrap().1;
                    implementation.split_once('{').unwrap().1.trim_start()
                };
                if matches!(
                    name,
                    "set_funding_rate_cap" | "publish_funding_interval" | "set_funding_pauses"
                ) {
                    assert!(g_export_has_exact_delegate(
                        name,
                        include_str!("lib.rs"),
                        source
                    ));
                } else {
                    assert!(
                        first.starts_with(&format!(
                            "crate::accounting_version::require_funding(&{root}.to_account_info())?;"
                        )),
                        "missing clearing first guard: {name}"
                    );
                }
            }
        }
        assert_eq!(
            exception_delegates, 5,
            "exception entrypoints delegating to a moved handler"
        );
        // Every declared handler is reached by exactly one entrypoint, and no directory holds an
        // orphan: the on-disk count per instructions/ directory is pinned.
        let declared: std::collections::BTreeSet<_> = HANDLER_SOURCES
            .iter()
            .flat_map(|&(module, source)| {
                source.match_indices("pub fn handler_").map(move |(i, d)| {
                    let rest = &source[i + d.len()..];
                    (
                        module,
                        &rest[..rest
                            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                            .unwrap()],
                    )
                })
            })
            .collect();
        assert_eq!(
            declared, delegated_handlers,
            "declared handlers == delegated handlers"
        );
        let on_disk = handler_declarations_on_disk();
        let pinned: std::collections::BTreeMap<String, usize> = [
            ("admin", 3),
            ("auction", 0),
            ("collateral", 1),
            ("copy", 0),
            ("debt", 0),
            ("liquidation", 0),
            ("settlement", 1),
        ]
        .into_iter()
        .map(|(d, n)| (d.to_owned(), n))
        .collect();
        assert_eq!(
            on_disk, pinned,
            "pub fn handler_* declarations per instructions/ directory"
        );
        assert_eq!(on_disk.values().sum::<usize>(), declared.len());
        assert_eq!(discovered, complete, "the inventory is exhaustive");
    }
}
