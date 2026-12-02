// Included only inside accounting_version::tests.
/// The settler-role exports, each an exact delegate to the handler named after
/// it in `instructions/admin/<name>.rs`. Role governance moves no money and is
/// not domain-guarded beyond the config PDA, which only a funding root can own.
const SETTLER_ROLE_EXPORTS: [(&str, &str); 2] = [
    (
        "propose_role",
        include_str!("../../instructions/admin/propose_role.rs"),
    ),
    (
        "accept_role",
        include_str!("../../instructions/admin/accept_role.rs"),
    ),
];
fn settler_role_classified(function: &str) -> bool {
    let name = function
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .next()
        .unwrap_or_default();
    let Some((_, source)) = SETTLER_ROLE_EXPORTS.iter().find(|x| x.0 == name) else {
        return false;
    };
    settler_role_export_guard(name, function, source)
}

/// True only for an exact delegate to the unique handler named after the
/// export; anything else stays in the inventory and fails as unclassified.
fn settler_role_export_guard(name: &str, function: &str, source: &str) -> bool {
    let Some((_, body)) = function.split_once('{') else {
        return false;
    };
    body.trim_start()
        .starts_with(&format!("instructions::admin::{name}::{name}(ctx,"))
        && source.matches(&format!("pub fn {name}(")).count() == 1
}

#[test]
fn settler_role_exports_have_exact_delegate_and_unique_handler() {
    let lib = include_str!("../../lib.rs");
    assert!(!settler_role_classified("propose_role_v2(ctx: Context<X>) -> Result<()> { instructions::admin::propose_role::propose_role(ctx, role, new_key) }"));
    assert!(!settler_role_classified("authorize_agent("));
    for (name, source) in SETTLER_ROLE_EXPORTS {
        let export = lib
            .split("    pub fn ")
            .find(|f| f.starts_with(&format!("{name}(")))
            .expect("export present");
        assert!(settler_role_classified(export), "positive {name}");
        let body = export.split_once('{').unwrap().1;
        for changed in [
            export.replacen(body, &format!(" effect();{body}"), 1),
            export.replacen("(ctx,", "(other,", 1),
            export.replacen("instructions::admin::", "crate::instructions::admin::", 1),
            export.replacen(
                &format!("::{name}::{name}("),
                &format!("::{name}::other("),
                1,
            ),
        ] {
            assert_ne!(changed, export);
            assert!(
                !settler_role_classified(&changed),
                "accepted altered delegate: {changed}"
            );
        }
        // A second handler of the same name makes the delegate ambiguous.
        assert!(!settler_role_export_guard(
            name,
            export,
            &format!("{source}\npub fn {name}(){{}}")
        ));
        // No body at all.
        assert!(!settler_role_export_guard(name, name, source));
    }
}

/// `accept_config_authority`, the second step of the config-authority
/// rotation: an exact delegate to its unique handler beside
/// `set_config_authority`, whose first statement is the funding-domain guard.
fn config_authority_accept_classified(function: &str) -> bool {
    config_authority_accept_guard(
        function,
        include_str!("../../instructions/admin/clearing_funding_debt_domain_controls.rs"),
    )
}

fn config_authority_accept_guard(function: &str, source: &str) -> bool {
    let name = "accept_config_authority";
    let Some((head, body)) = function.split_once('{') else {
        return false;
    };
    if !head.starts_with(&format!("{name}("))
        || !compact_source(body).starts_with(&format!(
            "clearing_funding_debt_domain_controls::{name}(ctx)}}"
        ))
    {
        return false;
    }
    let Some(handler) = unique_source_body(source, &format!("pub fn {name}")) else {
        return false;
    };
    handler.starts_with(
        "crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;",
    )
}

#[test]
fn config_authority_accept_export_has_exact_delegate_and_first_guard() {
    let lib = include_str!("../../lib.rs");
    let source = include_str!("../../instructions/admin/clearing_funding_debt_domain_controls.rs");
    let export = lib
        .split("    pub fn ")
        .find(|f| f.starts_with("accept_config_authority("))
        .expect("export present");
    assert!(config_authority_accept_classified(export));
    let body = export.split_once('{').unwrap().1;
    for changed in [
        export.replacen(body, &format!(" effect();{body}"), 1),
        export.replacen("(ctx)", "(other)", 1),
        export.replacen("::accept_config_authority(", "::set_config_authority(", 1),
    ] {
        assert_ne!(changed, export);
        assert!(
            !config_authority_accept_classified(&changed),
            "accepted altered delegate: {changed}"
        );
    }
    let guard =
        "crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;";
    // The same guard opens the other root controls in this file, so each
    // mutation edits the accept handler's own body.
    let handler = unique_source_body(source, "pub fn accept_config_authority").unwrap();
    assert!(handler.starts_with(guard));
    for changed in [
        source.replacen(handler, &handler.replacen(guard, "", 1), 1),
        source.replacen(
            handler,
            &handler.replacen(guard, &format!("effect();{guard}"), 1),
            1,
        ),
        format!("{source}\npub fn accept_config_authority(){{}}"),
    ] {
        assert!(!config_authority_accept_guard(export, &changed));
    }
}
