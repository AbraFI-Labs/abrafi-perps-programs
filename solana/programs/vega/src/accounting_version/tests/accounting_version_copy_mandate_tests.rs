// Included only inside accounting_version::tests. The copy exports (mandate
// create, replace and revoke; the follower account's release; copy settings
// init and set; the strategy fill, opening a slice, adding its makers and
// settling its chunks and closing it; the leader strategy's
// publish, pause, unpublish and authority hold) are classified by
// their exact delegate and first admission, so every predecessor bucket and
// count in the exported-handler inventory stays unchanged. Every one is
// funding-domain only.
const COPY_FUNDING_ADMISSION: &str =
    "crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;";
/// The strategy fill reaches the root through its fill leg's accounts. The trailing comma is rustfmt's, kept by the
/// whitespace-only compaction.
const COPY_SLICE_ADMISSION: &str =
    "crate::accounting_version::require_funding(&ctx.accounts.leg.fill.vega_state.to_account_info(),)?;";
/// (export, module, delegate arguments, first admission).
const COPY_EXPORTS: [(&str, &str, &str, &str); 15] = [
    (
        "create_copy_mandate",
        "instructions::copy::copy_mandate",
        "(ctx,args)",
        COPY_FUNDING_ADMISSION,
    ),
    (
        "replace_copy_mandate",
        "instructions::copy::copy_mandate",
        "(ctx,args)",
        COPY_FUNDING_ADMISSION,
    ),
    (
        "revoke_copy_mandate",
        "instructions::copy::copy_mandate",
        "(ctx,args)",
        COPY_FUNDING_ADMISSION,
    ),
    (
        "release_follower_account",
        "instructions::copy::copy_mandate",
        "(ctx,owner_index)",
        COPY_FUNDING_ADMISSION,
    ),
    (
        "init_copy_config",
        "instructions::copy::copy_config",
        "(ctx)",
        COPY_FUNDING_ADMISSION,
    ),
    (
        "set_copy_config",
        "instructions::copy::copy_config",
        "(ctx,ceilings)",
        COPY_FUNDING_ADMISSION,
    ),
    (
        "settle_strategy_fill",
        "instructions::copy::settle_strategy_fill",
        "(ctx,epoch,fill,sides)",
        COPY_SLICE_ADMISSION,
    ),
    (
        "open_copy_slice",
        "instructions::copy::copy_slice",
        "(ctx,args)",
        COPY_FUNDING_ADMISSION,
    ),
    (
        "add_copy_slice_makers",
        "instructions::copy::copy_slice",
        "(ctx,args)",
        COPY_FUNDING_ADMISSION,
    ),
    (
        "settle_copy_chunk",
        "instructions::copy::settle_copy_chunk",
        "(ctx,args)",
        COPY_FUNDING_ADMISSION,
    ),
    (
        "close_copy_slice",
        "instructions::copy::copy_slice",
        "(ctx,sequence)",
        COPY_FUNDING_ADMISSION,
    ),
    (
        "publish_strategy",
        "instructions::copy::strategy",
        "(ctx,args)",
        COPY_FUNDING_ADMISSION,
    ),
    (
        "set_strategy_paused",
        "instructions::copy::strategy",
        "(ctx,paused)",
        COPY_FUNDING_ADMISSION,
    ),
    (
        "unpublish_strategy",
        "instructions::copy::strategy",
        "(ctx)",
        COPY_FUNDING_ADMISSION,
    ),
    (
        "set_strategy_authority_pause",
        "instructions::copy::strategy",
        "(ctx,paused)",
        COPY_FUNDING_ADMISSION,
    ),
];

fn copy_source(module: &str) -> &'static str {
    match module {
        "instructions::copy::copy_mandate" => {
            include_str!("../../instructions/copy/copy_mandate.rs")
        }
        "instructions::copy::settle_strategy_fill" => {
            include_str!("../../instructions/copy/settle_strategy_fill.rs")
        }
        "instructions::copy::copy_slice" => {
            include_str!("../../instructions/copy/copy_slice.rs")
        }
        "instructions::copy::settle_copy_chunk" => {
            include_str!("../../instructions/copy/settle_copy_chunk.rs")
        }
        "instructions::copy::strategy" => include_str!("../../instructions/copy/strategy.rs"),
        _ => include_str!("../../instructions/copy/copy_config.rs"),
    }
}

fn copy_export_guard(name: &str, lib: &str, source: &str) -> bool {
    let Some(&(_, module, args, admission)) = COPY_EXPORTS.iter().find(|x| x.0 == name) else {
        return false;
    };
    let declaration = format!("pub fn {name}");
    let Some(export) = unique_source_body(lib, &declaration) else {
        return false;
    };
    let Some(body) = unique_source_body(source, &declaration) else {
        return false;
    };
    compact_source(export) == format!("{module}::{name}{args}")
        && admission_code(body).starts_with(admission)
}

/// True only for a copy export whose delegate and first admission are exact;
/// anything else stays in the inventory and fails as unclassified.
fn copy_mandate_classified(function: &str) -> bool {
    let name = function
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .next()
        .unwrap_or_default();
    COPY_EXPORTS
        .iter()
        .find(|x| x.0 == name)
        .is_some_and(|&(_, module, _, _)| {
            copy_export_guard(name, include_str!("../../lib.rs"), copy_source(module))
        })
}

#[test]
fn copy_mandate_exports_have_exact_delegate_and_funding_first_admission() {
    let lib = include_str!("../../lib.rs");
    assert!(copy_mandate_classified(
        "create_copy_mandate(ctx: Context<CreateCopyMandate>"
    ));
    assert!(!copy_mandate_classified(
        "create_copy_mandate_v2(ctx: Context<CreateCopyMandate>"
    ));
    assert!(!copy_mandate_classified("revoke_copy_mandate_v2(ctx"));
    assert!(!copy_mandate_classified("authorize_agent("));
    for (name, module, _, admission) in COPY_EXPORTS {
        let source = copy_source(module);
        assert!(
            copy_mandate_classified(&format!("{name}(ctx")),
            "positive {name}"
        );
        assert!(copy_export_guard(name, lib, source), "positive {name}");
        let body = unique_source_body(lib, &format!("pub fn {name}")).unwrap();
        for changed in [
            format!("effect();{body}"),
            body.replacen("(ctx", "(other", 1),
            body.replacen("instructions::copy::", "instructions::admin::", 1),
        ] {
            assert_ne!(changed, body);
            assert!(
                !copy_export_guard(name, &lib.replacen(body, &changed, 1), source),
                "accepted altered delegate: {changed}"
            );
        }
        let inner = unique_source_body(source, &format!("pub fn {name}")).unwrap();
        let own = "require_funding(";
        assert!(admission.contains(own));
        for changed in [
            format!("effect();{inner}"),
            inner.replacen(own, "validate_prefix_identity(", 1),
            inner.replacen("vega_state.to_account_info()", "other.to_account_info()", 1),
            inner.replacen(")?;", ").ok();", 1),
        ] {
            assert_ne!(changed, inner);
            assert!(
                !copy_export_guard(name, lib, &source.replacen(inner, &changed, 1)),
                "accepted altered first admission: {}",
                changed.lines().next().unwrap_or_default()
            );
        }
    }
}
