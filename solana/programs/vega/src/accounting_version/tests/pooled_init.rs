// Included only inside accounting_version::tests (a module file once that
// inline block moves out of the production file). The domain-2 initialiser,
// listing, pending-gain claim, settlement reconciliation, fee-wallet,
// collateral-registry (and collateral-margin, copy-pause, credit-line
// settings, the trader-account cap, the pause and the
// pause-key revoke), debt-pool (loss cover, debt-marker sync, borrow consent,
// credit-line reserve and release) and
// collateral-auction (voluntary open,
// cancel, purchase, forced open) exports are classified by their exact
// delegate and their first statement, the domain-2 guard on the canonical
// root, so every predecessor bucket and count in the exported-handler
// inventory stays unchanged.
const POOLED_INIT_EXPORTS: [(&str, &str, &str); 71] = [
    (
        "initialize_cash_pool",
        "instructions::admin::initialize_cash_pool",
        "(ctx,epoch)",
    ),
    (
        "list_funding_market",
        "instructions::admin::list_funding_market",
        "(ctx,epoch,market_index,interval_end,params)",
    ),
    (
        "claim_pending_gain",
        "instructions::settlement::claim_pending_gain",
        "(ctx,epoch)",
    ),
    (
        "reconcile_funding_settlement",
        "instructions::settlement::reconcile_funding_settlement",
        "(ctx)",
    ),
    (
        "set_fee_wallet",
        "instructions::admin::set_fee_wallet",
        "(ctx)",
    ),
    (
        "send_held_fees",
        "instructions::settlement::send_held_fees",
        "(ctx,epoch)",
    ),
    (
        "add_collateral_asset",
        "instructions::admin::add_collateral_asset",
        "(ctx,params)",
    ),
    (
        "update_collateral_asset",
        "instructions::admin::update_collateral_asset",
        "(ctx,params)",
    ),
    (
        "set_collateral_status",
        "instructions::admin::set_collateral_status",
        "(ctx,status)",
    ),
    (
        "remove_collateral_asset",
        "instructions::admin::remove_collateral_asset",
        "(ctx)",
    ),
    (
        "deposit_funding_collateral",
        "instructions::collateral::deposit_funding_collateral",
        "(ctx,epoch,amount)",
    ),
    (
        "withdraw_funding_collateral",
        "instructions::collateral::withdraw_funding_collateral",
        "(ctx,epoch,amount)",
    ),
    (
        "set_collateral_margin",
        "instructions::admin::set_collateral_margin",
        "(ctx,enabled)",
    ),
    (
        "set_copy_paused",
        "instructions::admin::set_copy_paused",
        "(ctx,paused)",
    ),
    (
        "set_trader_account_cap",
        "instructions::admin::set_trader_account_cap",
        "(ctx,new_cap)",
    ),
    ("pause", "instructions::admin::pause", "(ctx,scope)"),
    (
        "revoke_pause_authority",
        "instructions::admin::revoke_pause_authority",
        "(ctx)",
    ),
    (
        "cover_pending_loss",
        "instructions::debt::cover_pending_loss",
        "(ctx,epoch)",
    ),
    (
        "set_borrow_consent",
        "instructions::debt::set_borrow_consent",
        "(ctx,authorized_limit,expires_ts)",
    ),
    (
        "reserve_credit_line",
        "instructions::debt::reserve_credit_line",
        "(ctx,epoch,target_reserved)",
    ),
    (
        "release_credit_line",
        "instructions::debt::release_credit_line",
        "(ctx,epoch,target_reserved)",
    ),
    (
        "set_credit_line_settings",
        "instructions::admin::set_credit_line_settings",
        "(ctx,collateral_recognition,reassess_health_bps,sale_for_uncovered_loss)",
    ),
    (
        "open_voluntary_collateral_sale",
        "instructions::auction::open_voluntary_collateral_sale",
        "(ctx,epoch,mint,quantity,min_price_6dec,expiry_ts)",
    ),
    (
        "cancel_collateral_sale",
        "instructions::auction::cancel_collateral_sale",
        "(ctx,epoch,mint,reason)",
    ),
    (
        "buy_collateral_lot",
        "instructions::auction::buy_collateral_lot",
        "(ctx,epoch,lot_id,quantity,max_payment)",
    ),
    (
        "open_forced_collateral_sale",
        "instructions::auction::open_forced_collateral_sale",
        "(ctx,epoch,mint,kind)",
    ),
    (
        "update_market_risk",
        "instructions::admin::market_rules_admin",
        "(ctx,expected_revision,update)",
    ),
    (
        "set_market_status",
        "instructions::admin::market_rules_admin",
        "(ctx,status)",
    ),
    (
        "set_maintenance_raise_step",
        "instructions::admin::market_rules_admin",
        "(ctx,step_bps)",
    ),
    (
        "set_market_change_timing",
        "instructions::admin::market_rules_admin",
        "(ctx,window_secs,min_restricted_secs)",
    ),
    (
        "set_designated_maker",
        "instructions::admin::market_rules_admin",
        "(ctx,trader_account,allocation_notional,designated)",
    ),
    (
        "set_protocol_risk_caps",
        "instructions::admin::market_rules_admin",
        "(ctx,global_oi_cap,max_total_oi,per_user_notional_cap)",
    ),
    (
        "retire_funding_order_slots",
        "instructions::settlement::clearing_funding_fill",
        "(ctx,epoch)",
    ),    (
        "initialize_liquidation_policy",
        "instructions::liquidation::initialize_liquidation_policy",
        "(ctx,epoch)",
    ),
    (
        "configure_liquidation_policy",
        "instructions::liquidation::configure_liquidation_policy",
        "(ctx,epoch,expected_revision,update)",
    ),
    (
        "initialize_insurance_fund",
        "instructions::liquidation::insurance_fund",
        "(ctx,epoch)",
    ),
    (
        "configure_insurance",
        "instructions::liquidation::insurance_fund",
        "(ctx,epoch,enabled,max_event_share_bps,min_enable_balance)",
    ),
    (
        "fund_insurance",
        "instructions::liquidation::insurance_fund",
        "(ctx,epoch,amount)",
    ),
    (
        "withdraw_insurance_surplus",
        "instructions::liquidation::insurance_fund",
        "(ctx,epoch,amount)",
    ),
    (
        "snapshot_health_positions",
        "instructions::liquidation::health_snapshot",
        "(ctx,epoch)",
    ),
    (
        "snapshot_health_collateral",
        "instructions::liquidation::health_snapshot",
        "(ctx,epoch,snapshot_seq)",
    ),
    (
        "close_health_snapshot",
        "instructions::liquidation::health_snapshot",
        "(ctx,epoch)",
    ),
    (
        "begin_liquidation",
        "instructions::liquidation::begin_liquidation",
        "(ctx,epoch,trigger)",
    ),
    (
        "next_liquidation_round",
        "instructions::liquidation::liquidation_round",
        "(ctx,epoch,book_depth_q)",
    ),
    (
        "allocate_fair_shares",
        "instructions::liquidation::liquidation_round",
        "(ctx,epoch,side)",
    ),
    (
        "finish_liquidation",
        "instructions::liquidation::finish_liquidation",
        "(ctx,epoch)",
    ),
    (
        "cover_liquidation_loss",
        "instructions::liquidation::cover_liquidation_loss",
        "(ctx,epoch,demand_pairs)",
    ),
    (
        "advance_liquidation_stage",
        "instructions::liquidation::advance_liquidation_stage",
        "(ctx,epoch,from,to)",
    ),
    (
        "repay_liquidation_loan",
        "instructions::liquidation::repay_liquidation_loan",
        "(ctx,epoch)",
    ),
    (
        "record_liquidation_lender_loss",
        "instructions::liquidation::record_liquidation_lender_loss",
        "(ctx,epoch)",
    ),
    (
        "liquidation_fill",
        "instructions::liquidation::liquidation_fill",
        "(ctx,epoch,args)",
    ),
    (
        "apply_locked_proceeds",
        "instructions::auction::apply_locked_proceeds",
        "(ctx,epoch,mint)",
    ),
    (
        "mark_collateral_unsellable",
        "instructions::auction::mark_collateral_unsellable",
        "(ctx,epoch,mint)",
    ),
    (
        "recover_unsellable_collateral",
        "instructions::auction::recover_unsellable_collateral",
        "(ctx,epoch,event_seq,mint)",
    ),
    (
        "take_over_collateral_lot",
        "instructions::liquidation::take_over_collateral_lot",
        "(ctx,epoch,mint)",
    ),
    (
        "apply_liquidation_insurance",
        "instructions::liquidation::apply_liquidation_insurance",
        "(ctx,epoch)",
    ),
    (
        "position_adl",
        "instructions::liquidation::position_adl",
        "(ctx,epoch,quantity)",
    ),
    (
        "loss_adl",
        "instructions::liquidation::loss_adl",
        "(ctx,epoch,amount)",
    ),
    (
        "escalate_liquidation",
        "instructions::liquidation::escalate_liquidation",
        "(ctx,epoch,action)",
    ),
    (
        "collect_liquidation_fee_owed",
        "instructions::liquidation::collect_liquidation_fee_owed",
        "(ctx,epoch)",
    ),
    (
        "restore_recovered_collateral",
        "instructions::auction::restore_recovered_collateral",
        "(ctx,epoch,event_seq,mint)",
    ),
    (
        "release_recovered_backing",
        "instructions::liquidation::release_recovered_backing",
        "(ctx,epoch,event_seq)",
    ),
    (
        "open_held_sale",
        "instructions::auction::open_held_sale",
        "(ctx,epoch,event_seq,mint)",
    ),
    (
        "buy_held_collateral",
        "instructions::auction::buy_held_collateral",
        "(ctx,epoch,event_seq,mint,quantity,max_payment)",
    ),
    (
        "cancel_held_sale",
        "instructions::auction::cancel_held_sale",
        "(ctx,epoch,event_seq,mint)",
    ),
    (
        "return_held_collateral",
        "instructions::auction::return_held_collateral",
        "(ctx,epoch,event_seq,mint)",
    ),
    (
        "close_held_claim",
        "instructions::auction::close_held_claim",
        "(ctx,epoch,event_seq)",
    ),
    (
        "initialize_settlement_rate",
        "instructions::admin::settlement_rate",
        "(ctx,args)",
    ),
    (
        "refresh_settlement_rate",
        "instructions::admin::settlement_rate",
        "(ctx)",
    ),
    (
        "record_settlement_rate_state",
        "instructions::admin::settlement_rate",
        "(ctx)",
    ),
    (
        "set_settlement_rate_guard",
        "instructions::admin::settlement_rate",
        "(ctx,anchor,args)",
    ),
];
const POOLED_INIT_ADMISSION: &str =
    "crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;";

fn pooled_init_sources() -> [&'static str; 71] {
    [
        include_str!("../../instructions/admin/initialize_cash_pool.rs"),
        include_str!("../../instructions/admin/list_funding_market.rs"),
        include_str!("../../instructions/settlement/claim_pending_gain.rs"),
        include_str!("../../instructions/settlement/reconcile_funding_settlement.rs"),
        include_str!("../../instructions/admin/set_fee_wallet.rs"),
        include_str!("../../instructions/settlement/send_held_fees.rs"),
        include_str!("../../instructions/admin/add_collateral_asset.rs"),
        include_str!("../../instructions/admin/update_collateral_asset.rs"),
        include_str!("../../instructions/admin/set_collateral_status.rs"),
        include_str!("../../instructions/admin/remove_collateral_asset.rs"),
        include_str!("../../instructions/collateral/deposit_funding_collateral.rs"),
        include_str!("../../instructions/collateral/withdraw_funding_collateral.rs"),
        include_str!("../../instructions/admin/set_collateral_margin.rs"),
        include_str!("../../instructions/admin/set_copy_paused.rs"),
        include_str!("../../instructions/admin/set_trader_account_cap.rs"),
        include_str!("../../instructions/admin/pause.rs"),
        include_str!("../../instructions/admin/revoke_pause_authority.rs"),
        include_str!("../../instructions/debt/cover_pending_loss.rs"),
        include_str!("../../instructions/debt/set_borrow_consent.rs"),
        include_str!("../../instructions/debt/reserve_credit_line.rs"),
        include_str!("../../instructions/debt/release_credit_line.rs"),
        include_str!("../../instructions/admin/set_credit_line_settings.rs"),
        include_str!("../../instructions/auction/open_voluntary_collateral_sale.rs"),
        include_str!("../../instructions/auction/cancel_collateral_sale.rs"),
        include_str!("../../instructions/auction/buy_collateral_lot.rs"),
        include_str!("../../instructions/auction/open_forced_collateral_sale.rs"),
        include_str!("../../instructions/admin/market_rules_admin.rs"),
        include_str!("../../instructions/admin/market_rules_admin.rs"),
        include_str!("../../instructions/admin/market_rules_admin.rs"),
        include_str!("../../instructions/admin/market_rules_admin.rs"),
        include_str!("../../instructions/admin/market_rules_admin.rs"),
        include_str!("../../instructions/admin/market_rules_admin.rs"),
        include_str!("../../instructions/settlement/clearing_funding_fill.rs"),
        include_str!("../../instructions/liquidation/initialize_liquidation_policy.rs"),
        include_str!("../../instructions/liquidation/configure_liquidation_policy.rs"),
        include_str!("../../instructions/liquidation/insurance_fund.rs"),
        include_str!("../../instructions/liquidation/insurance_fund.rs"),
        include_str!("../../instructions/liquidation/insurance_fund.rs"),
        include_str!("../../instructions/liquidation/insurance_fund.rs"),
        include_str!("../../instructions/liquidation/health_snapshot.rs"),
        include_str!("../../instructions/liquidation/health_snapshot.rs"),
        include_str!("../../instructions/liquidation/health_snapshot.rs"),
        include_str!("../../instructions/liquidation/begin_liquidation.rs"),
        include_str!("../../instructions/liquidation/liquidation_round.rs"),
        include_str!("../../instructions/liquidation/liquidation_round.rs"),
        include_str!("../../instructions/liquidation/finish_liquidation.rs"),
        include_str!("../../instructions/liquidation/cover_liquidation_loss.rs"),
        include_str!("../../instructions/liquidation/advance_liquidation_stage.rs"),
        include_str!("../../instructions/liquidation/repay_liquidation_loan.rs"),
        include_str!("../../instructions/liquidation/record_liquidation_lender_loss.rs"),
        include_str!("../../instructions/liquidation/liquidation_fill.rs"),
        include_str!("../../instructions/auction/apply_locked_proceeds.rs"),
        include_str!("../../instructions/auction/mark_collateral_unsellable.rs"),
        include_str!("../../instructions/auction/recover_unsellable_collateral.rs"),
        include_str!("../../instructions/liquidation/take_over_collateral_lot.rs"),
        include_str!("../../instructions/liquidation/apply_liquidation_insurance.rs"),
        include_str!("../../instructions/liquidation/position_adl.rs"),
        include_str!("../../instructions/liquidation/loss_adl.rs"),
        include_str!("../../instructions/liquidation/escalate_liquidation.rs"),
        include_str!("../../instructions/liquidation/collect_liquidation_fee_owed.rs"),
        include_str!("../../instructions/auction/restore_recovered_collateral.rs"),
        include_str!("../../instructions/liquidation/release_recovered_backing.rs"),
        include_str!("../../instructions/auction/open_held_sale.rs"),
        include_str!("../../instructions/auction/buy_held_collateral.rs"),
        include_str!("../../instructions/auction/cancel_held_sale.rs"),
        include_str!("../../instructions/auction/return_held_collateral.rs"),
        include_str!("../../instructions/auction/close_held_claim.rs"),
        include_str!("../../instructions/admin/settlement_rate.rs"),
        include_str!("../../instructions/admin/settlement_rate.rs"),
        include_str!("../../instructions/admin/settlement_rate.rs"),
        include_str!("../../instructions/admin/settlement_rate.rs"),
    ]
}

fn pooled_init_export_guard(name: &str, lib: &str, sources: [&str; 71]) -> bool {
    let Some(i) = POOLED_INIT_EXPORTS.iter().position(|x| x.0 == name) else {
        return false;
    };
    let (_, module, args) = POOLED_INIT_EXPORTS[i];
    let declaration = format!("pub fn {name}");
    let Some(export) = unique_source_body(lib, &declaration) else {
        return false;
    };
    let Some(body) = unique_source_body(sources[i], &declaration) else {
        return false;
    };
    // A nested context keeps the same canonical root under its field.
    let admission = match name {
        "cover_liquidation_loss" => POOLED_INIT_ADMISSION.replace("ctx.accounts.vega_state", "ctx.accounts.cover.vega_state"),
        _ => POOLED_INIT_ADMISSION.to_owned(),
    };
    compact_source(export) == format!("{module}::{name}{args}")
        && compact_source(body).starts_with(&admission)
}

/// True only for an initialiser export whose delegate and first admission are
/// exact; anything else stays in the inventory and fails as unclassified.
fn pooled_init_classified(function: &str) -> bool {
    let name = function
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .next()
        .unwrap_or_default();
    pooled_init_export_guard(name, include_str!("../../lib.rs"), pooled_init_sources())
}

#[test]
fn pooled_init_exports_have_exact_delegate_and_funding_first_admission() {
    let lib = include_str!("../../lib.rs");
    let sources = pooled_init_sources();
    assert!(!pooled_init_classified(
        "initialize_cash_pool_v2(ctx: Context<InitializeCashPool>"
    ));
    assert!(!pooled_init_classified("authorize_agent("));
    for (i, (name, _, _)) in POOLED_INIT_EXPORTS.iter().enumerate() {
        assert!(
            pooled_init_classified(&format!("{name}(ctx")),
            "positive {name}"
        );
        let body = unique_source_body(lib, &format!("pub fn {name}")).unwrap();
        for changed in [
            format!("effect();{body}"),
            body.replacen("(ctx", "(other", 1),
            body.replacen("instructions::", "crate::instructions::", 1),
        ] {
            assert!(
                !pooled_init_export_guard(name, &lib.replacen(body, &changed, 1), sources),
                "accepted altered delegate: {changed}"
            );
        }
        let inner = unique_source_body(sources[i], &format!("pub fn {name}")).unwrap();
        let root = match *name {
            "cover_liquidation_loss" => "ctx.accounts.cover.vega_state",
            _ => "ctx.accounts.vega_state",
        };
        for changed in [
            format!("effect();{inner}"),
            inner.replacen("require_funding(", "validate_prefix_identity(", 1),
            inner.replacen(root, "ctx.accounts.pool", 1),
            inner.replacen(")?;", ").ok();", 1),
        ] {
            assert_ne!(changed, inner);
            let mut altered = sources;
            let replaced = sources[i].replacen(inner, &changed, 1);
            altered[i] = &replaced;
            assert!(
                !pooled_init_export_guard(name, lib, altered),
                "accepted altered first admission: {}",
                changed.lines().next().unwrap_or_default()
            );
        }
    }
}
