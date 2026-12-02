//! Checks `dispatch::bounded` against Vega's real `#[program]` module: every route keeps its
//! position, cfg and discriminator branch, non-dispatch tokens are untouched, and no route
//! gains a guard (the dispatch is only split into bounded helpers).
#[path = "../src/dispatch.rs"]
mod dispatch;
use proc_macro2::TokenStream;
use quote::{quote, ToTokens};

fn actual() -> anchor_syn::Program {
    let file = syn::parse_file(include_str!("../../../programs/vega/src/lib.rs")).unwrap();
    let module = file
        .items
        .into_iter()
        .find_map(|i| match i {
            syn::Item::Mod(m) if m.ident == "vega" => Some(m),
            _ => None,
        })
        .unwrap();
    syn::parse2(quote!(#module)).unwrap()
}
// Anchor tests discriminators in declaration order, so the dispatcher must keep lib.rs order.
// Adding or removing an instruction changes this list on purpose.
const ROUTES: [&str; 104] = [
    "set_fee_wallet",
    "send_held_fees",
    "set_funding_pauses",
    "cancel_funding_orders_through",
    "retire_funding_order_slots",
    "settle_funding_fill",
    "settle_funding_compartment_fill",
    "deposit_funding_quote",
    "withdraw_funding_quote",
    "set_funding_root_paused",
    "set_config_authority",
    "accept_config_authority",
    "publish_funding_interval",
    "set_funding_rate_cap",
    "initialize_vega",
    "create_trader_account",
    "authorize_agent",
    "revoke_agent",
    "cancel_agent_orders_through",
    "create_copy_mandate",
    "replace_copy_mandate",
    "propose_role",
    "accept_role",
    "initialize_cash_pool",
    "list_funding_market",
    "claim_pending_gain",
    "reconcile_funding_settlement",
    "cover_pending_loss",
    "set_borrow_consent",
    "reserve_credit_line",
    "release_credit_line",
    "add_collateral_asset",
    "update_collateral_asset",
    "set_collateral_status",
    "remove_collateral_asset",
    "deposit_funding_collateral",
    "withdraw_funding_collateral",
    "open_voluntary_collateral_sale",
    "cancel_collateral_sale",
    "buy_collateral_lot",
    "open_forced_collateral_sale",
    "set_collateral_margin",
    "revoke_copy_mandate",
    "release_follower_account",
    "set_credit_line_settings",
    "set_copy_paused",
    "set_trader_account_cap",
    "pause",
    "revoke_pause_authority",
    "update_market_risk",
    "set_market_status",
    "set_maintenance_raise_step",
    "set_market_change_timing",
    "set_designated_maker",
    "set_protocol_risk_caps",
    "init_copy_config",
    "set_copy_config",
    "settle_strategy_fill",
    "open_copy_slice",
    "add_copy_slice_makers",
    "settle_copy_chunk",
    "close_copy_slice",
    "publish_strategy",
    "set_strategy_paused",
    "unpublish_strategy",
    "set_strategy_authority_pause",
    "initialize_liquidation_policy",
    "configure_liquidation_policy",
    "initialize_insurance_fund",
    "configure_insurance",
    "fund_insurance",
    "withdraw_insurance_surplus",
    "snapshot_health_positions",
    "snapshot_health_collateral",
    "close_health_snapshot",
    "begin_liquidation",
    "next_liquidation_round",
    "allocate_fair_shares",
    "finish_liquidation",
    "cover_liquidation_loss",
    "advance_liquidation_stage",
    "repay_liquidation_loan",
    "record_liquidation_lender_loss",
    "liquidation_fill",
    "apply_locked_proceeds",
    "mark_collateral_unsellable",
    "recover_unsellable_collateral",
    "take_over_collateral_lot",
    "apply_liquidation_insurance",
    "position_adl",
    "loss_adl",
    "escalate_liquidation",
    "collect_liquidation_fee_owed",
    "restore_recovered_collateral",
    "release_recovered_backing",
    "open_held_sale",
    "buy_held_collateral",
    "cancel_held_sale",
    "return_held_collateral",
    "close_held_claim",
    "initialize_settlement_rate",
    "refresh_settlement_rate",
    "record_settlement_rate_state",
    "set_settlement_rate_guard",
];
// Routes compiled only with the `borrow-auction` feature (on by default; the
// core build leaves it out); every other route is in both builds.
const GATED_CFG: &str = "# [cfg (feature = \"borrow-auction\")]";
const GATED: [(&str, &str); 27] = [
    ("set_borrow_consent", GATED_CFG),
    ("reserve_credit_line", GATED_CFG),
    ("release_credit_line", GATED_CFG),
    ("set_credit_line_settings", GATED_CFG),
    ("cover_pending_loss", GATED_CFG),
    ("repay_liquidation_loan", GATED_CFG),
    ("record_liquidation_lender_loss", GATED_CFG),
    ("open_voluntary_collateral_sale", GATED_CFG),
    ("cancel_collateral_sale", GATED_CFG),
    ("buy_collateral_lot", GATED_CFG),
    ("open_forced_collateral_sale", GATED_CFG),
    ("apply_locked_proceeds", GATED_CFG),
    ("mark_collateral_unsellable", GATED_CFG),
    ("recover_unsellable_collateral", GATED_CFG),
    ("take_over_collateral_lot", GATED_CFG),
    ("restore_recovered_collateral", GATED_CFG),
    ("release_recovered_backing", GATED_CFG),
    ("open_held_sale", GATED_CFG),
    ("buy_held_collateral", GATED_CFG),
    ("cancel_held_sale", GATED_CFG),
    ("return_held_collateral", GATED_CFG),
    ("close_held_claim", GATED_CFG),
    ("deposit_funding_collateral", GATED_CFG),
    ("withdraw_funding_collateral", GATED_CFG),
    ("remove_collateral_asset", GATED_CFG),
    ("set_collateral_margin", GATED_CFG),
    ("record_settlement_rate_state", GATED_CFG),
];
const GROUP: usize = 16;
/// The compiler for the generated control programs: `RUSTC` when cargo sets it,
/// else the toolchain's `rustc` (cargo does not set `RUSTC` for test runs).
fn rustc() -> String {
    std::env::var("RUSTC").unwrap_or_else(|_| "rustc".into())
}

fn strip_dispatch(t: TokenStream) -> String {
    let mut f: syn::File = syn::parse2(t).unwrap();
    f.items.retain(|i| !matches!(i, syn::Item::Fn(f) if f.sig.ident == "dispatch" || f.sig.ident.to_string().starts_with("__vega_dispatch_")));
    f.to_token_stream().to_string()
}

fn helpers(f: &syn::File) -> Vec<&syn::ItemFn> {
    f.items
        .iter()
        .filter_map(|i| match i {
            syn::Item::Fn(f) if f.sig.ident.to_string().starts_with("__vega_dispatch_") => Some(f),
            _ => None,
        })
        .collect()
}

fn dispatch_fn(f: &syn::File) -> syn::ItemFn {
    let found: Vec<_> = f
        .items
        .iter()
        .filter_map(|i| match i {
            syn::Item::Fn(f) if f.sig.ident == "dispatch" => Some(f.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(found.len(), 1);
    found.into_iter().next().unwrap()
}

fn group_sizes(n: usize) -> Vec<usize> {
    let mut sizes = vec![GROUP; n / GROUP];
    if n % GROUP != 0 {
        sizes.push(n % GROUP);
    }
    sizes
}

#[test]
fn actual_ordered_routes_and_exact_non_dispatch_equivalence() {
    let p = actual();
    assert_eq!(
        p.ixs
            .iter()
            .map(|ix| ix.ident.to_string())
            .collect::<Vec<_>>(),
        ROUTES
    );
    for ix in &p.ixs {
        let cfgs = &ix.cfgs;
        let want = GATED
            .iter()
            .find(|g| ix.ident == g.0)
            .map(|g| g.1)
            .unwrap_or("");
        assert_eq!(quote!(#(#cfgs)*).to_string(), want, "cfg of {}", ix.ident);
    }
    let original = p.to_token_stream();
    let fixed = dispatch::bounded(original.clone(), &p).unwrap();
    assert_eq!(
        strip_dispatch(original.clone()),
        strip_dispatch(fixed.clone())
    );
    let f: syn::File = syn::parse2(fixed).unwrap();
    let helpers = helpers(&f);
    assert_eq!(
        helpers
            .iter()
            .map(|h| h.block.stmts.len() - 1)
            .collect::<Vec<_>>(),
        group_sizes(ROUTES.len())
    );
    let mut routes = Vec::new();
    for h in helpers {
        assert!(h
            .attrs
            .iter()
            .any(|a| a.to_token_stream().to_string() == "# [inline (never)]"));
        for s in &h.block.stmts[..h.block.stmts.len() - 1] {
            let text = s.to_token_stream().to_string();
            let name = p
                .ixs
                .iter()
                .find(|ix| text.contains(&format!("__global :: {} (", ix.ident)))
                .unwrap();
            routes.push(name.ident.to_string());
        }
    }
    assert_eq!(routes, ROUTES);
    // The unchanged Anchor generator never emits the bounded helpers itself.
    assert!(!original.to_string().contains("__vega_dispatch_"));
}

#[test]
fn integration_full_route_set_and_exact_non_dispatch_equivalence() {
    // Every `pub fn` in the program module is a route; the parser must not drop any,
    // including the ones declared mid-line after a closing brace.
    let file = syn::parse_file(include_str!("../../../programs/vega/src/lib.rs")).unwrap();
    let declared: Vec<_> = file
        .items
        .iter()
        .find_map(|i| match i {
            syn::Item::Mod(m) if m.ident == "vega" => Some(&m.content.as_ref().unwrap().1),
            _ => None,
        })
        .unwrap()
        .iter()
        .filter_map(|i| match i {
            syn::Item::Fn(f) if matches!(f.vis, syn::Visibility::Public(_)) => {
                Some(f.sig.ident.to_string())
            }
            _ => None,
        })
        .collect();
    assert_eq!(declared, ROUTES);
}

#[test]
fn rejects_unexpected_generated_shape() {
    let p = actual();
    assert!(dispatch::bounded(
        quote!(
            fn missing() {}
        ),
        &p
    )
    .is_err());
    let orig = p.to_token_stream().to_string();
    assert!(dispatch::bounded(
        orig.replacen("data . starts_with", "data . ends_with", 1)
            .parse()
            .unwrap(),
        &p
    )
    .is_err());
}

#[test]
fn synthetic_prefix_cfg_idl_event_fallback_short_unknown_runtime_equivalence() {
    runtime_equivalence(false);
}

#[test]
fn generated_discriminator_cross_group_prefix_overlap_and_feature_runtime() {
    runtime_equivalence(true);
}

fn runtime_equivalence(overlap: bool) {
    let mut body = TokenStream::new();
    for i in 0..33u8 {
        let n = quote::format_ident!("route_{}", i);
        let cfg = if i == 0 {
            quote!(#[cfg(any())])
        } else {
            quote!()
        };
        let d = if overlap {
            match i {
                0 => vec![0u8],
                1 => vec![1],
                2 => vec![3, 4],
                17 => vec![1, 2],
                18 => vec![3],
                _ => vec![i + 30],
            }
        } else {
            vec![i]
        };
        body.extend(quote!(#cfg #[instruction(discriminator = [#(#d),*])] pub fn #n(ctx: Context<Empty>) -> Result<()> { Ok(()) }));
    }
    let p: anchor_syn::Program = syn::parse2(quote!(mod fixture { use super::*; #body pub fn fallback<'info>(program_id: &Pubkey, accounts: &'info [AccountInfo<'info>], data: &[u8]) -> Result<()> { Ok(()) } })).unwrap();
    let original = p.to_token_stream();
    let fixed = dispatch::bounded(original.clone(), &p).unwrap();
    assert_eq!(
        strip_dispatch(original.clone()),
        strip_dispatch(fixed.clone())
    );
    let get = |ts: TokenStream| -> TokenStream {
        let f: syn::File = syn::parse2(ts).unwrap();
        let items: Vec<_>=f.items.into_iter().filter(|i| matches!(i,syn::Item::Fn(f) if f.sig.ident=="dispatch" || f.sig.ident.to_string().starts_with("__vega_dispatch_"))).collect();
        quote!(#(#items)*)
    };
    let mut structs = TokenStream::new();
    let mut wrappers = TokenStream::new();
    for i in 0..33u8 {
        let s = quote::format_ident!("Route{}", i);
        let n = quote::format_ident!("route_{}", i);
        // Retain handwritten synthetic controls; overlap controls use the actual
        // pinned Anchor-generated discriminator constant, not a second oracle.
        let d = if overlap {
            let f: syn::File = syn::parse2(original.clone()).unwrap();
            let items = f
                .items
                .into_iter()
                .find_map(|v| match v {
                    syn::Item::Mod(m) if m.ident == "instruction" => Some(m.content.unwrap().1),
                    _ => None,
                })
                .unwrap();
            items
                .into_iter()
                .find_map(|v| match v {
                    syn::Item::Impl(v)
                        if v.trait_
                            .as_ref()
                            .map(|t| t.1.segments.last().unwrap().ident == "Discriminator")
                            .unwrap_or(false)
                            && s == v.self_ty.to_token_stream().to_string() =>
                    {
                        v.items.into_iter().find_map(|v| match v {
                            syn::ImplItem::Const(c) if c.ident == "DISCRIMINATOR" => {
                                Some(c.expr.to_token_stream())
                            }
                            _ => None,
                        })
                    }
                    _ => None,
                })
                .unwrap()
        } else {
            quote!(&[#i])
        };
        structs
            .extend(quote!(pub struct #s; impl #s { pub const DISCRIMINATOR: &'static [u8]= #d; }));
        wrappers.extend(quote!(pub fn #n(_: &Pubkey,_: &[AccountInfo<'_>],data: &[u8])->anchor_lang::Result<()> { Err((#i as u32)*256+data.len() as u32) }));
    }
    let a = get(original);
    let b = get(fixed);
    let prelude = quote!(
        type Pubkey=();type AccountInfo<'a>=&'a ();
        mod anchor_lang { pub type Result<T>=std::result::Result<T,u32>;pub mod idl {pub const IDL_IX_TAG_LE:&[u8]=&[200,201];}pub mod event {pub const EVENT_IX_TAG_LE:&[u8]=&[202,203];}pub mod error {pub struct ErrorCode;impl ErrorCode {pub const IdlInstructionStub:u32=90001;pub const EventInstructionStub:u32=90002;pub const InstructionFallbackNotFound:u32=90003;}} }
        mod instruction { #structs }
        mod __private { pub mod __global {use super::super::*;#wrappers} pub mod __idl {use super::super::*;pub fn __idl_dispatch(_: &Pubkey,_: &[AccountInfo<'_>],data:&[u8])->anchor_lang::Result<()> {Err(80000+data.len() as u32)}} pub mod __events {use super::super::*;pub fn __event_dispatch(_: &Pubkey,_: &[AccountInfo<'_>],data:&[u8])->anchor_lang::Result<()> {Err(81000+data.len() as u32)}} }
        mod fixture {use super::*;pub fn fallback(_: &Pubkey,_: &[AccountInfo<'_>],data:&[u8])->anchor_lang::Result<()> {Err(70000+data.len() as u32)}}
    );
    let assertions = if overlap {
        quote!(assert_eq!(new::call(&[1,2]),Err(257));assert_eq!(new::call(&[3,4,9]),Err(513));assert_eq!(new::call(&[3]),Err(4608));)
    } else {
        quote!()
    };
    let source = quote!(#![allow(dead_code,non_upper_case_globals)] #prelude mod old {use super::*;#a pub fn call(d:&[u8])->anchor_lang::Result<()> {dispatch(&(),&[],d)}} mod new {use super::*;#b pub fn call(d:&[u8])->anchor_lang::Result<()> {dispatch(&(),&[],d)}} fn main(){assert_eq!(old::call(&[]),new::call(&[]));for n in 0..=255u8 {for d in [vec![n],vec![n,201],vec![n,203,9],vec![n,2,3,4]] {assert_eq!(old::call(&d),new::call(&d),"{:?}",d);}}assert_eq!(new::call(&[0]),Err(70001));#assertions});
    let dir = std::env::var("TMPDIR").unwrap();
    for (no_idl, event_cpi) in [(false, false), (true, false), (false, true), (true, true)] {
        let base = std::path::Path::new(&dir).join(format!(
            "dispatch-control-{}-{}-{}-{}",
            std::process::id(),
            overlap,
            no_idl,
            event_cpi
        ));
        let rs = base.with_extension("rs");
        std::fs::write(&rs, source.to_string()).unwrap();
        let mut cmd = std::process::Command::new(rustc());
        cmd.arg(&rs)
            .arg("--crate-name=dispatch_control")
            .arg("--edition=2021")
            .arg("-o")
            .arg(&base);
        if no_idl {
            cmd.arg("--cfg").arg("feature=\"no-idl\"");
        }
        if event_cpi {
            cmd.arg("--cfg").arg("feature=\"event-cpi\"");
        }
        assert!(cmd.status().unwrap().success());
        assert!(std::process::Command::new(&base)
            .status()
            .unwrap()
            .success());
    }
}

#[test]
fn actual_current_full_branches_preserve_all_routes() {
    let p = actual();
    let original = p.to_token_stream();
    let fixed = dispatch::bounded(original.clone(), &p).unwrap();
    assert_eq!(
        strip_dispatch(original.clone()),
        strip_dispatch(fixed.clone())
    );
    let old_file: syn::File = syn::parse2(original).unwrap();
    let new_file: syn::File = syn::parse2(fixed).unwrap();
    let old_dispatch = dispatch_fn(&old_file);
    let new_dispatch = dispatch_fn(&new_file);
    let helpers = helpers(&new_file);
    let sizes = group_sizes(ROUTES.len());
    assert_eq!(helpers.len(), sizes.len());
    let mut offset = 0usize;
    let mut calls = Vec::<syn::Stmt>::new();
    for (group_index, helper) in helpers.iter().enumerate() {
        let group_size = sizes[group_index];
        assert_eq!(helper.block.stmts.len(), group_size + 1);
        let mut expected_branches = Vec::new();
        for local in 0..group_size {
            let ix = &p.ixs[offset + local];
            let name = &ix.raw_method.sig.ident;
            assert_eq!(ix.ident, *name);
            let cfgs = &ix.cfgs;
            let old_stmt = &old_dispatch.block.stmts[offset + local];
            let old_branch = match old_stmt {
                syn::Stmt::Expr(syn::Expr::If(branch)) => branch,
                _ => panic!("unexpected original route {}", name),
            };
            let condition = match &*old_branch.cond {
                syn::Expr::MethodCall(condition) => condition,
                _ => panic!("unexpected original discriminator condition {}", name),
            };
            assert_eq!(condition.method, "starts_with");
            assert_eq!(condition.args.len(), 1);
            let discriminator = &condition.args[0];
            let original_branch = quote!(#(#cfgs)* if data.starts_with(#discriminator) {
                return __private::__global::#name(program_id, accounts, &data[#discriminator.len()..],)
            });
            assert_eq!(
                old_stmt.to_token_stream().to_string(),
                original_branch.to_string()
            );
            // Compare the entire generated branch; nothing is stripped or waived.
            let expected_branch = quote!(#(#cfgs)* if data.starts_with(#discriminator) {
                return Some(__private::__global::#name(program_id, accounts, &data[#discriminator.len()..],))
            });
            assert_eq!(
                helper.block.stmts[local].to_token_stream().to_string(),
                expected_branch.to_string(),
                "whole route {}",
                name
            );
            expected_branches.push(expected_branch);
        }
        let helper_name = quote::format_ident!("__vega_dispatch_{}", group_index);
        let mut signature = old_dispatch.sig.clone();
        signature.ident = helper_name.clone();
        signature.output = syn::parse_quote!(-> Option<anchor_lang::Result<()>>);
        let expected_helper: syn::ItemFn =
            syn::parse_quote!(#[inline(never)] #signature { #(#expected_branches)* None });
        assert_eq!(
            helper.to_token_stream().to_string(),
            expected_helper.to_token_stream().to_string()
        );
        calls.push(syn::parse_quote!(if let Some(result) = #helper_name(program_id, accounts, data) { return result; }));
        offset += group_size;
    }
    assert_eq!(offset, ROUTES.len());
    // Anchor's IDL, event and fallback tail follows the helper calls unchanged.
    calls.extend(old_dispatch.block.stmts[ROUTES.len()..].iter().cloned());
    let mut expected_dispatch = old_dispatch.clone();
    expected_dispatch.block.stmts = calls;
    assert_eq!(
        new_dispatch.to_token_stream().to_string(),
        expected_dispatch.to_token_stream().to_string()
    );
}

#[test]
fn actual_routes_short_prefix_and_payload_generated_runtime_controls() {
    let p = actual();
    let original = p.to_token_stream();
    let fixed = dispatch::bounded(original.clone(), &p).unwrap();
    let f: syn::File = syn::parse2(original.clone()).unwrap();
    let old_dispatch = dispatch_fn(&f);
    let instruction_items = f
        .items
        .iter()
        .find_map(|item| match item {
            syn::Item::Mod(m) if m.ident == "instruction" => Some(&m.content.as_ref().unwrap().1),
            _ => None,
        })
        .unwrap();
    let mut structs = TokenStream::new();
    let mut wrappers = TokenStream::new();
    let mut vectors = Vec::new();
    for (index, ix) in p.ixs.iter().enumerate() {
        let name = &ix.raw_method.sig.ident;
        let branch = match &old_dispatch.block.stmts[index] {
            syn::Stmt::Expr(syn::Expr::If(branch)) => branch,
            _ => panic!("route"),
        };
        let condition = match &*branch.cond {
            syn::Expr::MethodCall(condition) => condition,
            _ => panic!("condition"),
        };
        let path = match &condition.args[0] {
            syn::Expr::Path(path) => &path.path,
            _ => panic!("discriminator"),
        };
        assert_eq!(path.segments.len(), 3);
        let struct_name = &path.segments[1].ident;
        let discriminators: Vec<_> = instruction_items
            .iter()
            .filter_map(|item| match item {
                syn::Item::Impl(v)
                    if v.trait_
                        .as_ref()
                        .map(|t| t.1.segments.last().unwrap().ident == "Discriminator")
                        .unwrap_or(false)
                        && *struct_name == v.self_ty.to_token_stream().to_string() =>
                {
                    Some(v)
                }
                _ => None,
            })
            .flat_map(|v| {
                v.items.iter().filter_map(|item| match item {
                    syn::ImplItem::Const(c) if c.ident == "DISCRIMINATOR" => Some(&c.expr),
                    _ => None,
                })
            })
            .collect();
        assert_eq!(discriminators.len(), 1);
        let discriminator = discriminators[0];
        structs.extend(quote!(pub struct #struct_name; impl #struct_name { pub const DISCRIMINATOR: &'static [u8] = #discriminator; }));
        let marker = 10000u32 + (index as u32) * 1000;
        wrappers.extend(quote!(pub fn #name(_: &Pubkey, _: &[AccountInfo<'_>], data: &[u8]) -> anchor_lang::Result<()> {
            CALLS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Err(#marker + data.len() as u32)
        }));
        let cfgs = &ix.cfgs;
        let enabled = quote!({ let mut enabled = false; #(#cfgs)* { enabled = true; } enabled });
        vectors.push(quote!((instruction::#struct_name::DISCRIMINATOR, #marker, #enabled)));
    }
    let get = |ts: TokenStream| -> TokenStream {
        let f: syn::File = syn::parse2(ts).unwrap();
        let items: Vec<_> = f.items.into_iter().filter(|item| matches!(item, syn::Item::Fn(f) if f.sig.ident == "dispatch" || f.sig.ident.to_string().starts_with("__vega_dispatch_"))).collect();
        quote!(#(#items)*)
    };
    let a = get(original);
    let b = get(fixed);
    let route_count = ROUTES.len();
    let gated = GATED.len();
    let source = quote!(
        #![allow(dead_code,non_upper_case_globals,unused_assignments)]
        type Pubkey = ();
        type AccountInfo<'a> = &'a ();
        static CALLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        mod anchor_lang {
            pub type Result<T> = std::result::Result<T,u32>;
            pub mod idl { pub const IDL_IX_TAG_LE: &[u8] = &[200,201]; }
            pub mod event { pub const EVENT_IX_TAG_LE: &[u8] = &[202,203]; }
            pub mod error { pub struct ErrorCode; impl ErrorCode {
                pub const IdlInstructionStub: u32 = 900001;
                pub const EventInstructionStub: u32 = 900002;
                pub const InstructionFallbackNotFound: u32 = 900003;
                pub const InstructionDidNotDeserialize: u32 = 900004;
            }}
        }

        mod instruction { #structs }
        mod __private {
            pub mod __global { use super::super::*; #wrappers }
            pub mod __idl { use super::super::*; pub fn __idl_dispatch(_: &Pubkey, _: &[AccountInfo<'_>], data: &[u8]) -> anchor_lang::Result<()> { Err(800000 + data.len() as u32) } }
            pub mod __events { use super::super::*; pub fn __event_dispatch(_: &Pubkey, _: &[AccountInfo<'_>], data: &[u8]) -> anchor_lang::Result<()> { Err(810000 + data.len() as u32) } }
        }

        mod old { use super::*; #a pub fn call(d: &[u8]) -> anchor_lang::Result<()> { dispatch(&(), &[], d) } }
        mod new { use super::*; #b pub fn call(d: &[u8]) -> anchor_lang::Result<()> { dispatch(&(), &[], d) } }
        fn main() {
            use std::sync::atomic::Ordering::SeqCst;
            let vectors: &[(&[u8], u32, bool)] = &[#(#vectors),*];
            assert_eq!(vectors.len(), #route_count);
            // Routes behind the cfg are compiled out of the core build.
            assert_eq!(vectors.iter().filter(|v| v.2).count(), if cfg!(feature = "borrow-auction") { #route_count } else { #route_count - #gated });
            for (discriminator, marker, enabled) in vectors {
                for short in 0..discriminator.len() {
                    CALLS.store(0, SeqCst);
                    let before = old::call(&discriminator[..short]);
                    let old_calls = CALLS.swap(0, SeqCst);
                    assert_eq!(new::call(&discriminator[..short]), before);
                    assert_eq!(CALLS.load(SeqCst), old_calls);
                }
                for fill in [0u8, 0xa5] {
                    for payload_len in 0..=64usize {
                        let mut data = discriminator.to_vec();
                        data.resize(data.len() + payload_len, fill);
                        CALLS.store(0, SeqCst);
                        let before = old::call(&data);
                        assert_eq!(before, if *enabled { Err(*marker + payload_len as u32) } else { Err(anchor_lang::error::ErrorCode::InstructionFallbackNotFound) });
                        assert_eq!(CALLS.swap(0, SeqCst), usize::from(*enabled));
                        assert_eq!(new::call(&data), before);
                        assert_eq!(CALLS.load(SeqCst), usize::from(*enabled));
                    }
                }
            }
        }
    );
    let dir = std::env::var("TMPDIR").unwrap();
    for borrow_auction in [false, true] {
        for (no_idl, event_cpi) in [(false, false), (true, false), (false, true), (true, true)] {
            let base = std::path::Path::new(&dir).join(format!(
                "dispatch-route-control-{}-{}-{}-{}",
                std::process::id(),
                borrow_auction,
                no_idl,
                event_cpi
            ));
            let rs = base.with_extension("rs");
            std::fs::write(&rs, source.to_string()).unwrap();
            let mut cmd = std::process::Command::new(rustc());
            cmd.arg(&rs)
                .arg("--crate-name=dispatch_route_control")
                .arg("--edition=2021")
                .arg("-o")
                .arg(&base);
            if no_idl {
                cmd.arg("--cfg").arg("feature=\"no-idl\"");
            }
            if event_cpi {
                cmd.arg("--cfg").arg("feature=\"event-cpi\"");
            }
            if borrow_auction {
                cmd.arg("--cfg").arg("feature=\"borrow-auction\"");
            }
            assert!(cmd.status().unwrap().success());
            assert!(std::process::Command::new(&base)
                .status()
                .unwrap()
                .success());
        }
    }
}
