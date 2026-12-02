use anchor_lang::prelude::*;
pub mod accounting_version;
use instructions::admin::clearing_funding_debt_domain_controls;
use instructions::admin::clearing_funding_debt_domain_controls::*;
use instructions::admin::clearing_funding_rate_cap::*;
pub mod instructions;
use instructions::admin::pauses::*;
use instructions::admin::set_fee_wallet::*;
use instructions::settlement::send_held_fees::*;
use instructions::admin::clearing_funding_state::*;
use instructions::collateral::clearing_funding_withdrawal::*;
use instructions::settlement::clearing_funding_fill::*;
use instructions::admin::protocol::*;
use instructions::admin::propose_role::*;
#[cfg(feature = "borrow-auction")]
use instructions::admin::set_collateral_margin::*;
use instructions::admin::accept_role::*;
use instructions::admin::agent::*;
use instructions::collateral::trader_account::*;
use instructions::settlement::order_cancel::*;

// ── Custom heap allocator ───────────────────────────────────────────────────
// Signed-order settlement (composite maker/taker accounts + Ed25519
// introspection + canonical-order digests) needs more than Solana's default
// 32 KiB heap, and the stock bump allocator is fixed at 32 KiB whatever
// `ComputeBudget::RequestHeapFrame` grants. This allocator bumps UP from the
// bottom of a 256 KiB frame (`crate::heap_arena`; the cursor sits in the first
// 8 bytes of the heap region, which always exists). A transaction that stays
// under 32 KiB never touches a page beyond the default grant; one that
// allocates more must attach `RequestHeapFrame(256 KiB)` or it fails cleanly
// (null on exhaustion), as it would under the stock allocator.
#[cfg(all(not(feature = "no-entrypoint"), target_os = "solana"))]
mod heap {
    use std::alloc::{GlobalAlloc, Layout};

    // ── The 0x30 access violation was NOT caused by this allocator ───────────
    //
    // An earlier comment here claimed HEAP_START truncation (0x300000000 -> 0x30
    // via a 32-bit `usize`) was the cause of:
    //
    //   Access violation ... at address 0x30 of size 8
    //   consumed 60 of 199700 compute units
    //
    // THAT WAS WRONG. It was tested and disproven on 2026-07-30: typing the
    // constants as u64, and then constructing the pointer via usize::try_from,
    // were BOTH deployed to devnet and BOTH still failed at 60 CU / 0x30.
    // The resemblance between 0x30 and a truncated 0x300000000 is a coincidence.
    //
    // ACTUAL CAUSE: sBPF stack-frame overflow introduced by platform-tools
    // v1.53 codegen. v1.53 emitted 15+ `overflows the maximum allowed frame
    // space` errors for crypto_common/hybrid_array generic instantiations
    // (reached via anchor-lang -> solana-pubkey -> curve25519-dalek -> digest).
    // The Anchor instruction deserializer — the first call out of the
    // entrypoint, before dispatch — blew the hard 4096-byte per-frame limit,
    // which is why every ix died identically at 60 CU regardless of account,
    // wallet or CU budget. Building with platform-tools v1.50 emits ZERO frame
    // errors and the program works (verified: 4193 CU + full E2E green).
    //
    // BUILD WITH: cargo-build-sbf --tools-version v1.50
    // (scripts/build-programs.sh pins it.)
    //
    // This module is compiled whenever the program has an entrypoint on SBF
    // (the cfg above). The `custom-heap` cargo feature is what turns OFF the
    // entrypoint macro's stock global allocator (`custom_heap_default!` in
    // solana-program-entrypoint), so every deployable build, the core build
    // included, must enable `custom-heap`: without it the crate would define
    // two global allocators and fail to build.
    const HEAP_START: u64 = anchor_lang::solana_program::entrypoint::HEAP_START_ADDRESS;
    /// Must match the sequencer/test `RequestHeapFrame` size.
    const MAX_HEAP_FRAME: u64 = 256 * 1024;

    pub struct BumpAllocator;

    // The arena arithmetic lives in
    // crate::heap_arena (host-tested by heap_arena.rs `tests`); this impl only binds it to the granted
    // frame. HEAP_START (0x300000000) and every pointer below are 64-bit on SBF: no narrowing cast.
    unsafe impl GlobalAlloc for BumpAllocator {
        #[inline]
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            // Bump UP from the bottom of the heap so transactions that stay
            // under the default 32 KiB grant never touch pages beyond it —
            // only allocations past the granted frame fault, exactly like the
            // stock allocator. The first 8 bytes of the heap hold the cursor.
            crate::heap_arena::alloc(HEAP_START, MAX_HEAP_FRAME, layout.size(), layout.align())
        }

        #[inline]
        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            crate::heap_arena::dealloc(HEAP_START, ptr, layout.size())
        }

        #[inline]
        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            crate::heap_arena::realloc(HEAP_START, MAX_HEAP_FRAME, ptr, layout.size(), layout.align(), new_size)
        }
    }

    #[global_allocator]
    static ALLOCATOR: BumpAllocator = BumpAllocator;
}
mod heap_arena;

pub mod clearing;
pub mod constants;
pub mod clearing_state;
pub mod clearing_core;
pub mod clearing_lifecycle;
pub mod errors;
pub mod math;
pub mod oracle;
pub mod oracle_feed;
#[cfg(test)]
mod parity_fixture;
#[cfg(test)]
mod test_support;
pub mod spl;
pub mod state;
pub mod events; use events::*;
pub mod utils;

use state::root::AgentAuth;
use instructions::copy::copy_mandate::*;
use instructions::admin::initialize_cash_pool::*;
use instructions::admin::list_funding_market::*;
use instructions::settlement::claim_pending_gain::*;
use instructions::settlement::reconcile_funding_settlement::*;
use instructions::debt::cover_pending_loss::*;
#[cfg(feature = "borrow-auction")]
use instructions::debt::set_borrow_consent::*;
#[cfg(feature = "borrow-auction")]
use instructions::debt::reserve_credit_line::*;
#[cfg(feature = "borrow-auction")]
use instructions::debt::release_credit_line::*;
use instructions::admin::add_collateral_asset::*;
use instructions::admin::update_collateral_asset::*;
use instructions::admin::set_collateral_status::*;
#[cfg(feature = "borrow-auction")]
use instructions::admin::remove_collateral_asset::*;
#[cfg(feature = "borrow-auction")]
use instructions::collateral::deposit_funding_collateral::*;
#[cfg(feature = "borrow-auction")]
use instructions::collateral::withdraw_funding_collateral::*;
#[cfg(feature = "borrow-auction")]
use instructions::auction::open_voluntary_collateral_sale::*;
#[cfg(feature = "borrow-auction")]
use instructions::auction::cancel_collateral_sale::*;
#[cfg(feature = "borrow-auction")]
use instructions::auction::buy_collateral_lot::*;
#[cfg(feature = "borrow-auction")]
use instructions::auction::open_forced_collateral_sale::*;
#[cfg(feature = "borrow-auction")]
use instructions::auction::apply_locked_proceeds::*;
#[cfg(feature = "borrow-auction")]
use instructions::auction::mark_collateral_unsellable::*;
#[cfg(feature = "borrow-auction")]
use instructions::auction::recover_unsellable_collateral::*;
use instructions::liquidation::initialize_liquidation_policy::*;
use instructions::liquidation::configure_liquidation_policy::*;
use instructions::liquidation::insurance_fund::*;
use instructions::liquidation::health_snapshot::*;
use instructions::liquidation::begin_liquidation::*;
use instructions::liquidation::finish_liquidation::*;
use instructions::liquidation::cover_liquidation_loss::*;
use instructions::liquidation::advance_liquidation_stage::*;
use instructions::liquidation::liquidation_round::*;
#[cfg(feature = "borrow-auction")]
use instructions::liquidation::repay_liquidation_loan::*;
#[cfg(feature = "borrow-auction")]
use instructions::liquidation::record_liquidation_lender_loss::*;
use instructions::liquidation::apply_liquidation_insurance::*;
#[cfg(feature = "borrow-auction")]
use instructions::liquidation::take_over_collateral_lot::*;
use instructions::liquidation::liquidation_fill::*;
use instructions::liquidation::loss_adl::*;
use instructions::liquidation::position_adl::*;
use instructions::liquidation::escalate_liquidation::*;
use instructions::liquidation::collect_liquidation_fee_owed::*;
#[cfg(feature = "borrow-auction")]
use instructions::liquidation::release_recovered_backing::*;
#[cfg(feature = "borrow-auction")]
use instructions::auction::restore_recovered_collateral::*;
#[cfg(feature = "borrow-auction")]
use instructions::auction::open_held_sale::*;
#[cfg(feature = "borrow-auction")]
use instructions::auction::buy_held_collateral::*;
#[cfg(feature = "borrow-auction")]
use instructions::auction::cancel_held_sale::*;
#[cfg(feature = "borrow-auction")]
use instructions::auction::return_held_collateral::*;
#[cfg(feature = "borrow-auction")]
use instructions::auction::close_held_claim::*;
use state::{CollateralAssetParams, CollateralStatus, UpdateCollateralAssetParams};
use instructions::copy::copy_config::*;
use instructions::copy::copy_slice::*;
use instructions::copy::settle_copy_chunk::*;
use instructions::copy::settle_strategy_fill::*;
use instructions::copy::strategy::*;
use instructions::admin::pause::*;
use instructions::admin::revoke_pause_authority::*;
use instructions::admin::market_rules_admin::*;
use instructions::admin::set_copy_paused::*;
#[cfg(feature = "borrow-auction")]
use instructions::admin::set_credit_line_settings::*;
use instructions::admin::set_trader_account_cap::*;
use instructions::admin::settlement_rate::*;
use state::copy::CopyCeilings;
use instructions::settlement::auth::signed_fill::FillArgs;

use errors::VegaError;
use state::*;

// The program ID is set at build time; see programs/program-id-build.rs.
include!(concat!(env!("OUT_DIR"), "/declare_id.rs"));

#[vega_program_macro::program]
pub mod vega {
    use super::*;

    /// Replace the external fee wallet every protocol fee is sent to. Config
    /// authority only; the new wallet must be an initialised, unfrozen classic
    /// SPL Token account of the settlement mint, not owned by a Vega or
    /// vega-liquidity authority, nor a protocol vault (`FeeWalletInvalid`),
    /// and differ from the current one (`FeeWalletUnchanged`). Not paused;
    /// emits `FeeWalletSet`.
    pub fn set_fee_wallet(ctx: Context<SetFeeWallet>) -> Result<()> {
        instructions::admin::set_fee_wallet::set_fee_wallet(ctx)
    }
    /// Send the whole fee reserve (fees held while the fee wallet could not
    /// receive) to the fee wallet. Anyone; `epoch` is the active cash pool's
    /// epoch, whose vault and ledger the fees leave from. Refused under the
    /// global pause, with nothing held (`NoHeldFees`) or while the wallet
    /// still cannot receive (`FeeWalletInvalid`). Emits `HeldFeesSent`.
    pub fn send_held_fees(ctx: Context<SendHeldFees>, epoch: u64) -> Result<()> {
        instructions::settlement::send_held_fees::send_held_fees(ctx, epoch)
    }

    /// Set the soft pause (`paused`) and the global pause (`global_pause`) on the
    /// root. Config authority only (the pause key cannot lift a pause); funding
    /// domain. Works while paused, so it can always lift a pause. Emits
    /// `ProtocolPauseSet` for the global, then the soft pause.
    pub fn set_funding_pauses(ctx: Context<SetFundingPauses>, paused: bool, global_pause: bool) -> Result<()> {
        instructions::admin::pauses::set_funding_pauses(ctx, paused, global_pause)
    }

    /// Cancel every order of the trader with a nonce up to `nonce`, permanently,
    /// removing their order slots and their history entries outside an OCO group.
    /// Signed by the trader account's owner; funding domain. `u64::MAX` disables
    /// all future fills of the trader.
    pub fn cancel_funding_orders_through(ctx: Context<FundingOwnerLifecycle>, epoch: u64, nonce: u64) -> Result<()> {
        instructions::settlement::clearing_funding_fill::cancel_funding_orders_through(ctx, epoch, nonce)
    }

    /// Free the trader's order slots and execution history entries that can
    /// never fill again (expired, or at or below the cancel-through nonce or
    /// their agent's cancel watermark; OCO entries only once expired); live
    /// ones are kept. Signed by the settler, the trader
    /// account's owner or one of its active trade agents; funding domain;
    /// not pause-gated. Emits `OrderSlotsRetired`.
    pub fn retire_funding_order_slots(ctx: Context<FundingSlotRetirement>, epoch: u64) -> Result<()> {
        instructions::settlement::clearing_funding_fill::retire_funding_order_slots(ctx, epoch)
    }

    /// Domain-2 settlement of one signed maker/taker pair. Only the settler key
    /// in `ProtocolConfig` may submit it; no trader signature is needed. While
    /// `ProtocolConfig.collateral_margin` is on, each trader's non-USDaf
    /// collateral counts toward its cross margin and the fill takes one
    /// (CollateralAsset, price account) pair per mint either trader holds,
    /// sorted, after the market triples; while off, it takes none.
    pub fn settle_funding_fill<'info>(ctx: Context<'_, '_, 'info, 'info, SettleFundingFillBound<'info>>, epoch: u64, fill: FillArgs) -> Result<()> {
        instructions::settlement::clearing_funding_fill::settle_funding_fill(ctx, epoch, fill)
    }
    /// `settle_funding_fill` for version-3 portfolios with isolated legs; same
    /// settler binding and collateral rule (collateral counts toward cross
    /// margin only, never toward an isolated compartment).
    pub fn settle_funding_compartment_fill<'info>(ctx: Context<'_, '_, 'info, 'info, SettleFundingFillBound<'info>>, epoch: u64, fill: FillArgs) -> Result<()> {
        instructions::settlement::clearing_funding_fill::settle_funding_compartment_fill(ctx, epoch, fill)
    }

    /// Domain-2 USDaf deposit: the trader owner moves quote into the pool's
    /// vault and the trader's `FundingCash` is credited.
    pub fn deposit_funding_quote<'info>(ctx: Context<'_, '_, '_, 'info, DepositFundingQuoteBound<'info>>, amount: u64) -> Result<()> {
        instructions::admin::clearing_funding_state::deposit_funding_quote(ctx, amount)
    }
    /// Domain-2 USDaf withdrawal by the trader owner, up to its cash, keeping
    /// cross initial margin and the solvency floor. While
    /// `ProtocolConfig.collateral_margin` is on and the trader has an open
    /// position, its non-USDaf collateral counts toward that margin and the
    /// withdrawal takes one (CollateralAsset, price account) pair per held
    /// mint; otherwise it takes none.
    pub fn withdraw_funding_quote<'info>(ctx: Context<'_, '_, '_, 'info, WithdrawFundingQuoteBound<'info>>, epoch: u64, amount: u64) -> Result<()> {
        instructions::collateral::clearing_funding_withdrawal::withdraw_funding_quote(ctx, epoch, amount)
    }

    /// Set the root's soft pause. Config authority (`vega_state.authority`) only;
    /// emits `ProtocolPauseSet`.
    pub fn set_funding_root_paused(ctx: Context<FundingRootControl>, paused: bool) -> Result<()> {
        clearing_funding_debt_domain_controls::set_funding_root_paused(ctx, paused)
    }

    /// Propose a new config authority when `expected_old_authority` is the
    /// current one; it takes over only when it signs `accept_config_authority`.
    /// A new proposal overwrites the pending one and the default key cancels it;
    /// proposing the current authority is refused. Config authority only.
    pub fn set_config_authority(ctx: Context<ProposeConfigAuthority>, new_authority: Pubkey, expected_old_authority: Pubkey) -> Result<()> {
        clearing_funding_debt_domain_controls::set_config_authority(ctx, new_authority, expected_old_authority)
    }

    /// Accept the proposed config authority. Signed by the proposed key. Clears
    /// every pending role proposal (settler, pause, ADL, liquidation and
    /// compliance attester), which belonged to the outgoing authority.
    pub fn accept_config_authority(ctx: Context<AcceptConfigAuthority>) -> Result<()> {
        clearing_funding_debt_domain_controls::accept_config_authority(ctx)
    }

    /// Close one funding interval of a market at `rate_millionths` and advance its
    /// funding index by the market's vega-oracle index, which must be stamped at
    /// or after `interval_end` and be fresh now, within the market's effective
    /// staleness and confidence (a stored 0 means the 60 s / 200 bps default, as
    /// for every market price read). `interval_end` must be the previous end plus
    /// one period and not in the future; a late crank is accepted, so missed
    /// intervals are caught up one call at a time, in order. ADL key
    /// (`vega_state.adl_authority`) only, refused while it is unset; the
    /// interval sequence must be `expected_sequence`.
    pub fn publish_funding_interval(ctx: Context<PublishFundingInterval>, epoch: u64, expected_sequence: u64, interval_end: i64, rate_millionths: i64) -> Result<()> {
        instructions::admin::clearing_funding_state::publish_funding_interval(ctx, epoch, expected_sequence, interval_end, rate_millionths)
    }

    /// Set the per-interval funding rate cap. Config authority
    /// (`effective_config_authority`) only; the cap revision must be `expected_revision`.
    pub fn set_funding_rate_cap(ctx: Context<SetFundingRateCap>, expected_revision: u64, cap_bps: u64) -> Result<()> {
        instructions::admin::clearing_funding_rate_cap::set_funding_rate_cap(ctx, expected_revision, cap_bps)
    }

    /// Initialize the global Vega state and its protocol config
    /// `[b"protocol_config", vega_state]`, once; `authority` pays and becomes
    /// the config authority, and Vega's upgrade authority must also sign (it
    /// may be the same key). The root is created in the pooled funding domain
    /// (2), which is never rewritten. `settler` must be neither the default
    /// key nor the config authority (`AuthorityRoleConflict`); every other
    /// role key starts unset.
    /// `fee_wallet` becomes the fee wallet; it must be an initialised,
    /// unfrozen classic SPL Token account of `settlement_mint`, not owned by a
    /// Vega or vega-liquidity authority, nor a protocol vault
    /// (`FeeWalletInvalid`).
    pub fn initialize_vega(
        ctx: Context<InitializeVega>,
        settlement_mint: Pubkey,
        max_total_oi: u64,
        settler: Pubkey,
    ) -> Result<()> {
        instructions::admin::protocol::handler_initialize_vega(ctx, settlement_mint, max_total_oi, settler)
    }

    /// Create the trader account `[b"trader", owner, account_index u16 LE]`
    /// with its empty `FundingCash`, CROSS `FundingPortfolio`,
    /// `FundingSettlement` and `FundingCollateral` in the root's USDaf cash
    /// pool at `epoch`; settlement then needs no trader signature. Domain 2
    /// only, signed and paid by the owner; refused at or above the protocol
    /// config's `trader_account_cap` (`TraderAccountIndexAboveCap`), and
    /// refused for a wallet the Vega compliance program restricts
    /// (`WalletRestricted`); the wallet's registry record address
    /// `["restriction", owner]` under the Vega compliance program is passed even
    /// when no record exists (`RestrictionBinding` for another address or a
    /// malformed record). Emits `TraderAccountCreated`.
    pub fn create_trader_account(
        ctx: Context<CreateTraderAccount>,
        account_index: u16,
        epoch: u64,
    ) -> Result<()> {
        instructions::collateral::trader_account::handler_create_trader_account(ctx, account_index, epoch)
    }

    // ═════════════════════════════════════════════════════════════════
    //  Agent delegation
    // ═════════════════════════════════════════════════════════════════

    /// Agent delegation. The trader signs ONCE to authorize a
    /// delegated agent key that may place/settle trades but may NEVER withdraw.
    /// Creates/updates the AgentAuth PDA `[b"agent", trader, agent]`.
    ///
    /// `permissions` is sanitized: the withdraw bit is rejected, the trade bit
    /// is required, and only PERM_TRADE is stored. Refused while the
    /// Vega compliance program restricts the wallet (`WalletRestricted`); the
    /// wallet's registry record address `["restriction", trader]` is passed
    /// even when no record exists.
    ///
    /// `agent` may be neither the default key nor the trader
    /// (`AgentKeyInvalid`), nor a protocol role key or a pending role
    /// proposal (`AgentIsRoleKey`: the root and its config are passed for
    /// that check); `expiry_ts` must be in the future and at most
    /// `MAX_AGENT_SESSION_SECS` (30 days) from now (`AgentExpiryInvalid`), so
    /// every session ends. Re-authorising renews the session. The agent's nonce
    /// account `["agent_nonce", trader, agent]` is created if needed (the trader
    /// pays) and its cancel watermark is raised to `nonce_floor` when that is
    /// higher; it never moves down. A revoked agent key is retired for good
    /// (`AgentRetired`): use a fresh key.
    pub fn authorize_agent(
        ctx: Context<AuthorizeAgent>,
        agent: Pubkey,
        permissions: u32,
        expiry_ts: i64,
        nonce_floor: u64,
    ) -> Result<()> {
        instructions::admin::agent::handler_authorize_agent(ctx, agent, permissions, expiry_ts, nonce_floor)
    }

    /// Revoke a delegated agent (trader signs). Retires the agent key: its
    /// nonce account's cancel watermark goes to `u64::MAX`, so every order it
    /// signed is refused at once and for good, and it can never be authorised
    /// again. Then closes the AgentAuth, refunding rent to the trader.
    pub fn revoke_agent(ctx: Context<RevokeAgent>) -> Result<()> {
        instructions::admin::agent::handler_revoke_agent(ctx)
    }

    /// Raise the agent's cancel watermark: every order of this agent with a
    /// nonce at or below it can no longer fill. Partial fills already made stay.
    pub fn cancel_agent_orders_through(
        ctx: Context<CancelAgentOrders>,
        cancel_watermark: u64,
    ) -> Result<()> {
        instructions::settlement::order_cancel::handler_cancel_agent_orders_through(ctx, cancel_watermark)
    }


    /// Create a copy mandate: the follower's owner lets copy slices copy or fade
    /// one leader within the signed limits. Signed and paid by the follower's owner;
    /// funding domain; needs the copy settings (`init_copy_config`) and the
    /// leader's strategy live, not held and allowing the mode. A trader
    /// account that leads a strategy cannot follow (`FollowerIsStrategy`).
    /// Any of the wallet's trader accounts may follow any leader account,
    /// except the wallet's own (`SelfCopy`). The account must be flat in the
    /// root's cash pool with a version-2 portfolio, and not bound to
    /// another mandate unless that one is revoked; the new mandate becomes its
    /// binding. Emits `CopyMandateSet`.
    pub fn create_copy_mandate(ctx: Context<CreateCopyMandate>, args: CopyMandateArgs) -> Result<()> {
        instructions::copy::copy_mandate::create_copy_mandate(ctx, args)
    }

    /// Replace a copy mandate's terms with the next version. Signed by the
    /// mandate's owner; funding domain. Resuming a revoked or expired mandate
    /// needs the leader's strategy as create does; while the strategy takes
    /// no entries in that mode, only a replacement that does not widen the
    /// entry terms is accepted. A resume that rebinds the trader account (it
    /// was released, or bound to another, revoked mandate) needs the
    /// account flat, as create does. Emits `CopyMandateSet`.
    pub fn replace_copy_mandate(ctx: Context<ReplaceCopyMandate>, args: CopyMandateArgs) -> Result<()> {
        instructions::copy::copy_mandate::replace_copy_mandate(ctx, args)
    }

    /// Propose a new key for `role`. Config authority only; its multisig
    /// timelock is the rotation delay. A new proposal replaces the previous
    /// one, and `Pubkey::default()` cancels it. The current key keeps the role
    /// until the proposed key accepts. Every other role key is refused
    /// (`AuthorityRoleConflict`), here and again on accept: the config
    /// authority and the role keys other than `role` (settler, pause, ADL,
    /// liquidation and compliance attester): all six keys stay distinct.
    /// `Role::Adl` sets the ADL key on `VegaState`, with no fallback to the
    /// config authority while unset.
    pub fn propose_role(ctx: Context<ProposeRole>, role: Role, new_key: Pubkey) -> Result<()> {
        instructions::admin::propose_role::propose_role(ctx, role, new_key)
    }

    /// Accept a proposed role. Must be signed by the pending key; moves it into
    /// the role (on `VegaState` for the ADL key, so the root is writable),
    /// clears the proposal and emits `RoleRotated`.
    pub fn accept_role(ctx: Context<AcceptRole>, role: Role) -> Result<()> {
        instructions::admin::accept_role::accept_role(ctx, role)
    }

    /// Domain 2 only, signed by `vega_state.authority`; `payer` funds rent.
    /// Creates the USDaf vault ledger `["vault", mint]`, the classic SPL token
    /// vault `["cash_vault", pool]` owned by `["vault_authority"]`, and the
    /// `CashPool` `["cash_pool", root, mint, epoch]` that binds both.
    /// The mint-keyed ledger allows one pool per quote mint.
    pub fn initialize_cash_pool(ctx: Context<InitializeCashPool>, epoch: u64) -> Result<()> {
        instructions::admin::initialize_cash_pool::initialize_cash_pool(ctx, epoch)
    }

    /// Domain 2 only, signed by `vega_state.authority`; `payer` funds rent.
    /// Lists a pooled market: creates its `PerpMarket` `["perp_market", index]`
    /// from `params` (vAMM, legacy funding and liquidation-fee fields zero), its
    /// `FundingMarket` (index 0, genesis `interval_end`) and its empty
    /// `FundingBook`. The oracle must be a Vega-owned price account, fresh or
    /// already holding an observation. `interval_end` must be within one
    /// funding period before now. Refused until an ADL key has accepted
    /// (`AdlKeyNotSet`), since only that key cranks funding.
    pub fn list_funding_market(ctx: Context<ListFundingMarket>, epoch: u64, market_index: u16, interval_end: i64, params: FundingMarketParams) -> Result<()> {
        instructions::admin::list_funding_market::list_funding_market(ctx, epoch, market_index, interval_end, params)
    }

    /// Domain 2 only, signed by the configured settler; refused under the
    /// global pause. Pays the head of the pool's pending-gain queue from free
    /// USDaf into the holder's cross cash, first netting any loss the holder
    /// owes. The queue cursor moves on only when the head is fully paid.
    pub fn claim_pending_gain(ctx: Context<ClaimPendingGain>, epoch: u64) -> Result<()> {
        instructions::settlement::claim_pending_gain::claim_pending_gain(ctx, epoch)
    }

    /// Domain 2 only; permissionless (no signer: the settler or anyone may
    /// send it). Recomputes a trader's recorded uncovered loss (cross cash
    /// plus every isolated compartment) from committed state and updates the
    /// pool's pending-loss total; moves no tokens; idempotent. At a Valid
    /// settlement-rate reading it also converts a bucket a Broken-time
    /// deposit left split (shares pay the USD loss), except under the global
    /// pause or while the account is held or locked in a liquidation event.
    /// Bundle it after any liquidation, ADL or insurance step that changed the
    /// trader's cash.
    pub fn reconcile_funding_settlement(ctx: Context<ReconcileFundingSettlement>) -> Result<()> {
        instructions::settlement::reconcile_funding_settlement::reconcile_funding_settlement(ctx)
    }

    /// Domain 2 only, signed by the configured settler; refused under the
    /// global pause. Covers one trader's uncovered cross loss after a fill:
    /// nets the trader's own pending gain (while the netting switch is on),
    /// draws the rest from the trader's funded credit-line reservation by
    /// CPI (a partial draw is allowed; the owner's live standing consent is
    /// required), then, if loss remains, reassesses the line: reserves and
    /// draws more within the authorization when the account stays healthy.
    /// Whatever is left stays pending and is classified in
    /// `PendingLossCover` (`Deferred`, `PoolShort`, `PriceUnavailable` or
    /// `SaleRequired`) without failing, so a bundled fill stands.
    #[cfg(feature = "borrow-auction")]
    pub fn cover_pending_loss<'info>(ctx: Context<'_, '_, '_, 'info, CoverPendingLoss<'info>>, epoch: u64) -> Result<()> {
        instructions::debt::cover_pending_loss::cover_pending_loss(ctx, epoch)
    }

    /// Domain 2 only, signed by the trader account's owner. Creates or
    /// replaces the standing consent to the trader's credit line: the line
    /// may draw at most `authorized_limit` USDaf atoms in total (cumulative
    /// principal), until `expires_ts` (unix seconds; 0 never expires). The
    /// limit must be positive and a non-zero expiry in the future. Each write
    /// raises the consent's `seq` and mirrors the limit and `seq` into the
    /// trader's vega-liquidity line record by CPI (creating it, the owner
    /// paying its rent); a limit below what the line has consumed and holds
    /// reserved is refused by vega-liquidity, and then nothing changes. From
    /// the expiry on, the consent lends nothing, as if none were set. It
    /// cannot be revoked. Not paused: it moves no money.
    #[cfg(feature = "borrow-auction")]
    pub fn set_borrow_consent(
        ctx: Context<SetBorrowConsent>,
        authorized_limit: u64,
        expires_ts: i64,
    ) -> Result<()> {
        instructions::debt::set_borrow_consent::set_borrow_consent(ctx, authorized_limit, expires_ts)
    }

    /// Domain 2 only, signed by the configured settler; refused under the
    /// global and the soft pause. Before the sequencer accepts an order that
    /// adds risk, raises the trader's funded credit-line reservation to
    /// `target_reserved` USDaf atoms (an account total) by CPI to
    /// vega-liquidity's `reserve_line`. Needs the owner's consent, present and
    /// not expired; the target above the current reservation by at least
    /// vega-liquidity's `min_reserve_step` (unless 0); and the pool of
    /// `epoch`. vega-liquidity's own refusals
    /// (authorization, pool cash, cap, pauses, flags) fail the instruction.
    /// Emits `CreditLineChanged`.
    #[cfg(feature = "borrow-auction")]
    pub fn reserve_credit_line(
        ctx: Context<ReserveCreditLine>,
        epoch: u64,
        target_reserved: u64,
    ) -> Result<()> {
        instructions::debt::reserve_credit_line::reserve_credit_line(ctx, epoch, target_reserved)
    }

    /// Domain 2 only, signed by the configured settler; refused under the
    /// global pause only. Lowers the trader's funded credit-line reservation
    /// to `target_reserved` USDaf atoms by CPI to vega-liquidity's
    /// `release_line`, when every price is usable now, the target stays at
    /// or above the funding floor (the uncovered cross loss, rounded up to
    /// atoms, while the consent is live) and cross equity with the lower
    /// reservation meets cross initial margin. Remaining accounts as
    /// `cover_pending_loss`. Emits `CreditLineChanged`.
    #[cfg(feature = "borrow-auction")]
    pub fn release_credit_line<'info>(
        ctx: Context<'_, '_, '_, 'info, ReleaseCreditLine<'info>>,
        epoch: u64,
        target_reserved: u64,
    ) -> Result<()> {
        instructions::debt::release_credit_line::release_credit_line(ctx, epoch, target_reserved)
    }

    /// Domain 2 only, signed by `vega_state.authority`; `payer` funds rent.
    /// Creates the collateral registry entry `["collateral_asset", root, mint]`,
    /// in the starting status `params.status`, for a classic SPL Token mint whose
    /// freeze authority is `params.freeze_authority`. The root's USDaf mint becomes
    /// the settlement entry, which must start Active, bound to `pool`'s vault,
    /// with no haircut and no oracle; any other
    /// mint gets a new vault `["collateral_vault", entry]` and a fresh `oracle`.
    pub fn add_collateral_asset(ctx: Context<AddCollateralAsset>, params: CollateralAssetParams) -> Result<()> {
        instructions::admin::add_collateral_asset::add_collateral_asset(ctx, params)
    }

    /// Domain 2 only, signed by `vega_state.authority`. Changes the `Some`
    /// fields of a registry entry under the same bounds as at creation.
    pub fn update_collateral_asset(ctx: Context<UpdateCollateralAsset>, params: UpdateCollateralAssetParams) -> Result<()> {
        instructions::admin::update_collateral_asset::update_collateral_asset(ctx, params)
    }

    /// Domain 2 only, signed by `vega_state.authority`. Moves a registry entry
    /// between Active, WithdrawOnly and Disabled. A move that makes the token
    /// count again (to Active, or Disabled to WithdrawOnly) re-checks the
    /// mint's precision and expected freeze authority.
    pub fn set_collateral_status(ctx: Context<SetCollateralStatus>, status: CollateralStatus) -> Result<()> {
        instructions::admin::set_collateral_status::set_collateral_status(ctx, status)
    }

    /// Domain 2 only, signed by `vega_state.authority`. Closes a Disabled,
    /// empty, non-settlement registry entry and its vault; rent goes to `receiver`.
    #[cfg(feature = "borrow-auction")]
    pub fn remove_collateral_asset(ctx: Context<RemoveCollateralAsset>) -> Result<()> {
        instructions::admin::remove_collateral_asset::remove_collateral_asset(ctx)
    }

    /// Domain 2 only, signed by the trader owner, who pays the rent of a new
    /// balance entry. Moves `amount` of an Active non-USDaf registry token into
    /// its vault and credits the trader's `FundingCollateral`.
    #[cfg(feature = "borrow-auction")]
    pub fn deposit_funding_collateral(ctx: Context<DepositFundingCollateral>, epoch: u64, amount: u64) -> Result<()> {
        instructions::collateral::deposit_funding_collateral::deposit_funding_collateral(ctx, epoch, amount)
    }

    /// Domain 2 only, signed by the trader owner. Returns `amount` of a
    /// non-USDaf registry token from its vault; refused while the trader has
    /// an uncovered loss. While `ProtocolConfig.collateral_margin` is on and
    /// the trader has an open position, also refused when cross equity with
    /// the amount taken out is below initial margin; otherwise the token
    /// counts 0 and no margin check (or margin account) applies. A balance
    /// that reaches zero returns its rent.
    #[cfg(feature = "borrow-auction")]
    pub fn withdraw_funding_collateral<'info>(ctx: Context<'_, '_, '_, 'info, WithdrawFundingCollateral<'info>>, epoch: u64, amount: u64) -> Result<()> {
        instructions::collateral::withdraw_funding_collateral::withdraw_funding_collateral(ctx, epoch, amount)
    }

    /// Domain 2 only, signed by the trader account's owner (not an agent
    /// key), who pays the lot's rent. Locks `quantity` raw units of the
    /// non-USDaf registry token `mint` (held and not already locked) and
    /// opens a voluntary auction lot of them by CPI to vega-liquidity's
    /// `open_lot`, with the token's current haircut, the limit price
    /// `min_price_6dec` and the expiry `expiry_ts` (0 = none for either).
    /// One lot per trader and mint. Refused while the trader has a pending
    /// loss, cross or isolated (`PendingLossOpen`), so the owner cannot hold
    /// the forced sale back with lots of its own. Refused under the global
    /// pause; the soft pause does not block it. Emits `CollateralSaleOpened`.
    #[cfg(feature = "borrow-auction")]
    pub fn open_voluntary_collateral_sale(ctx: Context<OpenVoluntaryCollateralSale>, epoch: u64, mint: Pubkey, quantity: u64, min_price_6dec: u64, expiry_ts: i64) -> Result<()> {
        instructions::auction::open_voluntary_collateral_sale::open_voluntary_collateral_sale(ctx, epoch, mint, quantity, min_price_6dec, expiry_ts)
    }

    /// Domain 2 only. Cancels the open lot of `mint` for `reason`, unlocks
    /// its unsold units and closes it by CPI to vega-liquidity's `close_lot`,
    /// the rent back to the payer recorded at opening. The owner cancels a
    /// voluntary lot (`CancelledByOwner`); the liquidation key cancels an
    /// uncovered-loss lot once its loss is paid or below what it still has
    /// to raise (`TriggerCleared`) or no purchase could keep the line's debt
    /// covered (`Unfillable`), never for lack of bids, and a voluntary lot
    /// while a forced sale is required or once it has expired. Not paused:
    /// it only releases collateral. Emits `CollateralSaleCancelled`.
    #[cfg(feature = "borrow-auction")]
    pub fn cancel_collateral_sale<'info>(ctx: Context<'_, '_, 'info, 'info, CancelCollateralSale<'info>>, epoch: u64, mint: Pubkey, reason: CollateralSaleCancelReason) -> Result<()> {
        instructions::auction::cancel_collateral_sale::cancel_collateral_sale(ctx, epoch, mint, reason)
    }

    /// Domain 2 only, any signer as buyer except a wallet the Vega compliance
    /// program restricts (its record address is the first remaining
    /// account). Buys `quantity` raw units of the
    /// trader's open lot `lot_id` at the oracle price less the lot's
    /// discount, paying at most `max_payment` USDaf atoms, in one atomic
    /// exchange: USDaf into Vega's vault and the units to the buyer, both
    /// measured, with vega-liquidity's `fill_lot` by CPI. The payment pays
    /// the trader's pending loss first; a voluntary lot then repays the
    /// credit line (fee, interest, principal); an uncovered-loss lot sells
    /// only what the loss still needs. Either way the collateral left must
    /// still cover the line's debt. Completes and closes the lot once it has
    /// sold out or raised its target, or, for an uncovered-loss lot, paid
    /// the loss. Refused under the global pause.
    /// Emits `CollateralSold`.
    #[cfg(feature = "borrow-auction")]
    pub fn buy_collateral_lot<'info>(ctx: Context<'_, '_, '_, 'info, BuyCollateralLot<'info>>, epoch: u64, lot_id: u64, quantity: u64, max_payment: u64) -> Result<()> {
        instructions::auction::buy_collateral_lot::buy_collateral_lot(ctx, epoch, lot_id, quantity, max_payment)
    }

    /// Domain 2 only, the liquidation key signing. Opens a forced sale of
    /// the trader's whole free balance of `mint` for a pending loss the
    /// credit line cannot cover: only when `cover_pending_loss` would
    /// classify the loss `SaleRequired` now (a pool shortage, a pause, a
    /// flag or a stale price never opens one), the lot can raise its target
    /// and keep the line's debt covered at the market's full discount, no
    /// mint of higher sale priority could do so, and no lot of the trader is
    /// open on any mint. `kind` must be `ForcedUncoveredLoss`. Refused under
    /// the global pause. Emits
    /// `CollateralSaleOpened`.
    #[cfg(feature = "borrow-auction")]
    pub fn open_forced_collateral_sale<'info>(ctx: Context<'_, '_, '_, 'info, OpenForcedCollateralSale<'info>>, epoch: u64, mint: Pubkey, kind: CollateralSaleKind) -> Result<()> {
        instructions::auction::open_forced_collateral_sale::open_forced_collateral_sale(ctx, epoch, mint, kind)
    }

    /// Switch whether non-USDaf registry collateral counts toward cross margin
    /// (off on a new root). Config authority only, funding domain only; emits
    /// `CollateralMarginSet`. While off, collateral counts 0 and the bound
    /// fills and both withdrawals take no collateral accounts.
    #[cfg(feature = "borrow-auction")]
    pub fn set_collateral_margin(ctx: Context<SetCollateralMargin>, enabled: bool) -> Result<()> {
        instructions::admin::set_collateral_margin::set_collateral_margin(ctx, enabled)
    }

    /// Revoke a copy mandate (owner signs). Stop-and-keep: no new copies;
    /// positions already copied stay with the follower. Advances `version`,
    /// so a replacement must take the version after it; a second revoke is
    /// refused. The trader account stays bound to the mandate (copy-only,
    /// cannot lead) until the owner releases it with
    /// `release_follower_account`. A wallet the Vega compliance program
    /// restricts may revoke only while its follower account is flat. Emits
    /// `CopyMandateRevoked`.
    pub fn revoke_copy_mandate(ctx: Context<RevokeCopyMandate>, args: RevokeCopyMandateArgs) -> Result<()> {
        instructions::copy::copy_mandate::revoke_copy_mandate(ctx, args)
    }

    /// Release a follower trader account (the wallet signs; agent keys
    /// cannot). Its bound mandate must have ended (revoked, or expired, which
    /// this revokes, emitting `CopyMandateRevoked`) and it must hold no
    /// position in the root's cash pool, not even dust. Clears the binding
    /// so the account trades, follows or leads like any other; the mandate
    /// stays as revoked history. Funding domain; not paused. Emits
    /// `FollowerAccountReleased`.
    pub fn release_follower_account(ctx: Context<ReleaseFollowerAccount>, owner_index: u16) -> Result<()> {
        instructions::copy::copy_mandate::release_follower_account(ctx, owner_index)
    }

    /// Credit-line settings: `collateral_recognition` must be 0 (off); 1
    /// (`min(H, P + R)`) is refused (`RecognitionUnavailable`, 9312) until
    /// the margin readers check the line's cash pool.
    /// `reassess_health_bps` 0 (maintenance margin) to
    /// 10,000 (initial margin), and whether a loss the line leaves uncovered
    /// needs a collateral sale (while off, a loss on an account at or above
    /// maintenance stays a pending liability; a margin breach or the trader's
    /// own choice still starts a sale). Config authority only, funding domain only;
    /// emits `CreditLineSettingsSet`. A new root has 0, 0 and true.
    #[cfg(feature = "borrow-auction")]
    pub fn set_credit_line_settings(
        ctx: Context<SetCreditLineSettings>,
        collateral_recognition: u8,
        reassess_health_bps: u16,
        sale_for_uncovered_loss: bool,
    ) -> Result<()> {
        instructions::admin::set_credit_line_settings::set_credit_line_settings(ctx, collateral_recognition, reassess_health_bps, sale_for_uncovered_loss)
    }

    /// Stop or resume copy execution without pausing manual trading (off on a
    /// new root). Config authority only, funding domain only; emits
    /// `CopyPausedSet`.
    pub fn set_copy_paused(ctx: Context<SetCopyPaused>, paused: bool) -> Result<()> {
        instructions::admin::set_copy_paused::set_copy_paused(ctx, paused)
    }

    /// Set how many trader accounts a wallet may open (10 on a new root),
    /// raising or lowering it: `new_cap` must differ from the current cap
    /// (`TraderAccountCapUnchanged`), be at least 1 (`TraderAccountCapZero`)
    /// and at most `MAX_TRADER_ACCOUNT_CAP` (`TraderAccountCapAboveMax`).
    /// Accounts already created at or above a lowered cap keep working, but
    /// none can be created there; the config's `trader_account_cap_peak`
    /// keeps the highest cap ever set. Config authority only, funding domain
    /// only; emits `TraderAccountCapSet`.
    pub fn set_trader_account_cap(
        ctx: Context<SetTraderAccountCap>,
        new_cap: u16,
    ) -> Result<()> {
        instructions::admin::set_trader_account_cap::set_trader_account_cap(ctx, new_cap)
    }

    /// Switch one pause on: `Global` (`global_pause`), `Soft` (`paused`) or
    /// `Copy` (`copy_paused`). Signed by the pause key or the config authority
    /// (`NotPauseAuthority` otherwise); there is no way to switch one off
    /// here, so the pause key can never unpause: lifting stays with the config
    /// authority's setters. An already-set flag is accepted. Funding domain
    /// only; not paused; emits `ProtocolPauseSet`.
    pub fn pause(ctx: Context<Pause>, scope: ProtocolPauseScope) -> Result<()> {
        instructions::admin::pause::pause(ctx, scope)
    }

    /// Remove the pause key and any pending proposal for it at once. Config
    /// authority only, funding domain only; idempotent; not paused; emits
    /// `RoleRotated` with the default key as `new`.
    pub fn revoke_pause_authority(ctx: Context<RevokePauseAuthority>) -> Result<()> {
        instructions::admin::revoke_pause_authority::revoke_pause_authority(ctx)
    }

    /// Rewrite every risk field of a market (margins, leverage, side cap,
    /// fees, lot, tick, minimum notional, customer cap, fill band, IOC
    /// lifetime, oracle tolerances). Config authority only; refused unless the
    /// rules revision is `expected_revision` (`StaleMarketRevision`); checked
    /// as a listing; refused while the config is not the current version or
    /// its live-change settings are out of bounds (`MarketChangeConfigInvalid`
    /// 9819). The live-change policy refuses the risky changes: a
    /// maintenance-margin raise above the config's live step unless the market
    /// is reduce-only or halted (`MaintenanceRaiseNeedsRestrictedMarket` 9811);
    /// live raises adding up to more than the step above the lowest margin of
    /// the raise window (`MaintenanceRaiseWindowExceeded` 9815); any tick or
    /// lot change unless it is halted (`GridChangeNeedsHaltedMarket` 9812);
    /// and a larger raise or a grid change before the market has held its
    /// restricted status for the config's minimum (`MarketRestrictedTooShort`
    /// 9816). Increments the revision, and the fee revision when a fee
    /// changes. Not paused; emits `MarketRiskUpdated`.
    pub fn update_market_risk(
        ctx: Context<UpdateMarketRisk>,
        expected_revision: u64,
        update: MarketRiskUpdate,
    ) -> Result<()> {
        instructions::admin::market_rules_admin::update_market_risk(ctx, expected_revision, update)
    }

    /// Set a market's status (0 Active, 1 ReduceOnly, 2 Halted). The config
    /// authority may set any status; the pause key only a stricter one
    /// (`NotPauseAuthority` otherwise, and for any other signer). An unchanged
    /// status is refused (`MarketStatusUnchanged`). Not paused; emits
    /// `MarketStatusChanged`.
    pub fn set_market_status(ctx: Context<SetMarketStatus>, status: u8) -> Result<()> {
        instructions::admin::market_rules_admin::set_market_status(ctx, status)
    }

    /// Set how far, in bps, `update_market_risk` may raise a market's
    /// maintenance margin while the market is active (0 on a new root: every
    /// raise needs a reduce-only or halted market). Config authority only; at
    /// most 10,000 (`MaintenanceRaiseStepAboveMax`), and a change
    /// (`MaintenanceRaiseStepUnchanged`). Not paused; emits
    /// `MaintenanceRaiseStepSet`.
    pub fn set_maintenance_raise_step(ctx: Context<SetMaintenanceRaiseStep>, step_bps: u16) -> Result<()> {
        instructions::admin::market_rules_admin::set_maintenance_raise_step(ctx, step_bps)
    }

    /// Set the window over which a market's live maintenance-margin raises
    /// add up (`window_secs`, 3,600 to 2,592,000) and how long a market must
    /// hold its restricted status before a raise above the step or a tick or
    /// lot change (`min_restricted_secs`, 60 to 604,800). Config authority
    /// only; out of bounds `MarketChangeTimingInvalid`, no change
    /// `MarketChangeTimingUnchanged`. Not paused; emits
    /// `MarketChangeTimingSet`.
    pub fn set_market_change_timing(
        ctx: Context<SetMarketChangeTiming>,
        window_secs: u32,
        min_restricted_secs: u32,
    ) -> Result<()> {
        instructions::admin::market_rules_admin::set_market_change_timing(ctx, window_secs, min_restricted_secs)
    }

    /// Add, update (`designated` true) or remove a market's designated maker,
    /// with the position notional it may hold beyond the customer cap. At most
    /// four (`TooManyDesignatedMakers`). Config authority only; increments the
    /// fee revision. Not paused; emits `DesignatedMakerSet`.
    pub fn set_designated_maker(
        ctx: Context<SetDesignatedMaker>,
        trader_account: Pubkey,
        allocation_notional: u64,
        designated: bool,
    ) -> Result<()> {
        instructions::admin::market_rules_admin::set_designated_maker(ctx, trader_account, allocation_notional, designated)
    }

    /// Set the protocol-wide caps: total open interest across markets
    /// (`global_oi_cap`, 0 = off), the hard total (`max_total_oi`) and one
    /// trader's total notional (`per_user_notional_cap`, 0 = off). Config
    /// authority only. Not paused; emits `ProtocolRiskCapsSet`.
    pub fn set_protocol_risk_caps(
        ctx: Context<SetProtocolRiskCaps>,
        global_oi_cap: u64,
        max_total_oi: u64,
        per_user_notional_cap: u64,
    ) -> Result<()> {
        instructions::admin::market_rules_admin::set_protocol_risk_caps(ctx, global_oi_cap, max_total_oi, per_user_notional_cap)
    }

    /// Create the copy settings PDA `[b"copy_config", vega_state]` with every
    /// ceiling off. Config authority only; once per root; funding domain.
    /// Copy mandates cannot be created or replaced until it exists.
    pub fn init_copy_config(ctx: Context<InitCopyConfig>) -> Result<()> {
        instructions::copy::copy_config::init_copy_config(ctx)
    }

    /// Replace every copy ceiling (`0` = off). Config authority only; emits
    /// `CopyConfigSet` with the old and new values.
    pub fn set_copy_config(ctx: Context<SetCopyConfig>, ceilings: CopyCeilings) -> Result<()> {
        instructions::copy::copy_config::set_copy_config(ctx, ceilings)
    }

    /// Settle one ordinary signed fill in which one or both orders belong to
    /// a published strategy, and record it on each strategy order's
    /// `StrategyFill`: the fill opens or grows the order's uncopied run
    /// whether the leader's order rested or took liquidity, and a later
    /// slice copies the run from the book left after the leader's own fills.
    /// The leader's equity is read before the fill. Settler
    /// only; funding domain. Emits `FundingSettlementApplied` and one
    /// `StrategyFillRecorded` per strategy side.
    pub fn settle_strategy_fill<'info>(
        ctx: Context<'_, '_, 'info, 'info, SettleStrategyFill<'info>>,
        epoch: u64,
        fill: FillArgs,
        sides: StrategySides,
    ) -> Result<()> {
        instructions::copy::settle_strategy_fill::settle_strategy_fill(ctx, epoch, fill, sides)
    }

    /// Open a copy slice of a leader order's uncopied run at the leader's
    /// next sequence: the run moves from its `StrategyFill` to a new
    /// `CopySlice`, priced from signed resting orders (the best bid and ask
    /// when copiers and faders cross, and reserved makers for the rest), and
    /// sealed on request. Settler only, who pays the rent; funding domain;
    /// moves no funds or positions. Emits `CopySliceOpened`, and
    /// `CopySliceSealed` when sealed.
    pub fn open_copy_slice<'info>(
        ctx: Context<'_, '_, 'info, 'info, OpenCopySlice<'info>>,
        args: OpenCopySliceArgs,
    ) -> Result<()> {
        instructions::copy::copy_slice::open_copy_slice(ctx, args)
    }

    /// Reserve more signed maker orders for an open, unsealed copy slice,
    /// continuing its best-price-first order, and seal it on request.
    /// Settler only; funding domain; moves no funds or positions. Emits
    /// `CopySliceMakersAdded`, and `CopySliceSealed` when sealed.
    pub fn add_copy_slice_makers<'info>(
        ctx: Context<'_, '_, 'info, 'info, AddCopySliceMakers<'info>>,
        args: AddCopySliceMakersArgs,
    ) -> Result<()> {
        instructions::copy::copy_slice::add_copy_slice_makers(ctx, args)
    }

    /// Settle one chunk of a sealed copy slice: followers on the slice's
    /// excess side against followers on the other side at the midpoint and
    /// against the slice's reserved makers at their own prices, each
    /// follower at its side's one price, authorized by its mandate (no
    /// follower signature). The quantities are checked against each
    /// follower's allowed share and the slice's commitments, and the chunk is
    /// refused whole when any part fails. Settler only; funding domain.
    /// Every leg converts at the sUSDaf settlement rate (a Valid reading).
    /// Emits `FundingSettlementApplied` per leg, `CopyFollowerSettled` or
    /// `CopyFollowerSkipped` per follower and `CopyChunkSettled`.
    pub fn settle_copy_chunk<'info>(
        ctx: Context<'_, '_, 'info, 'info, SettleCopyChunk<'info>>,
        args: CopyChunkArgs,
    ) -> Result<()> {
        instructions::copy::settle_copy_chunk::settle_copy_chunk(ctx, args)
    }

    /// Close a copy slice after its deadline: its price residual moves from
    /// the pool's open residual to the fee reserve (whole sUSDaf atoms at a
    /// Valid settlement rate, nothing otherwise; the rest stays in custody
    /// as closed residual) and its rent returns to the settler
    /// that paid it. Anyone may sign. Funding domain; refused under the
    /// global pause. Emits `CopySliceClosed`.
    pub fn close_copy_slice(ctx: Context<CloseCopySlice>, sequence: u64) -> Result<()> {
        instructions::copy::copy_slice::close_copy_slice(ctx, sequence)
    }

    /// Publish the leader's trader account as a strategy, live, with its
    /// Copy/Fade eligibility (fixed after publishing). Signed and paid by the
    /// account's owner; once per trader account, in any state, so a wound-down
    /// strategy is never published again. At least one mode (`NoMode`);
    /// protocol role keys are refused (`RoleKey`), and so is a trader account
    /// bound to a copy mandate (`FollowerCannotLead`) until it is released.
    /// Funding domain; emits `StrategyPublished`.
    pub fn publish_strategy(ctx: Context<PublishStrategy>, args: PublishStrategyArgs) -> Result<()> {
        instructions::copy::strategy::publish_strategy(ctx, args)
    }

    /// Pause (`true`) or resume (`false`) the leader's strategy. Leader only;
    /// not after a wind-down; a resume leaves a config-authority hold in
    /// place. Funding domain; emits `StrategyStateChanged`.
    pub fn set_strategy_paused(ctx: Context<SetStrategyPaused>, paused: bool) -> Result<()> {
        instructions::copy::strategy::set_strategy_paused(ctx, paused)
    }

    /// Wind the leader's strategy down for good: no new subscriptions, ever.
    /// Leader only; the leader need not be flat. Funding domain; emits
    /// `StrategyStateChanged`.
    pub fn unpublish_strategy(ctx: Context<UnpublishStrategy>) -> Result<()> {
        instructions::copy::strategy::unpublish_strategy(ctx)
    }

    /// Hold (`true`) or release a strategy for moderation, in any state.
    /// Config authority only; it cannot change the leader's state, terms or
    /// funds. Funding domain; emits `StrategyAuthorityPauseSet`.
    pub fn set_strategy_authority_pause(ctx: Context<SetStrategyAuthorityPause>, paused: bool) -> Result<()> {
        instructions::copy::strategy::set_strategy_authority_pause(ctx, paused)
    }

    /// Create the pool's liquidation policy, disabled, with no markets, at
    /// the design defaults. Config authority only; emits
    /// `LiquidationPolicyChanged`.
    pub fn initialize_liquidation_policy(ctx: Context<InitializeLiquidationPolicy>, epoch: u64) -> Result<()> {
        instructions::liquidation::initialize_liquidation_policy::initialize_liquidation_policy(ctx, epoch)
    }

    /// Change the liquidation policy by revision compare-and-swap. Config
    /// authority; the pause key may only set stage pause bits. `SetMarket`
    /// creates the market's shared round account on first use; enabling
    /// needs a liquidation key and a ready insurance fund. Emits
    /// `LiquidationPolicyChanged`.
    pub fn configure_liquidation_policy<'info>(ctx: Context<'_, '_, '_, 'info, ConfigureLiquidationPolicy<'info>>, epoch: u64, expected_revision: u64, update: LiquidationPolicyUpdate) -> Result<()> {
        instructions::liquidation::configure_liquidation_policy::configure_liquidation_policy(ctx, epoch, expected_revision, update)
    }

    /// Create the pool's insurance fund and its vault, disabled. Config
    /// authority only; emits `InsuranceConfigured`.
    pub fn initialize_insurance_fund(ctx: Context<InitializeInsuranceFund>, epoch: u64) -> Result<()> {
        instructions::liquidation::insurance_fund::initialize_insurance_fund(ctx, epoch)
    }

    /// Set whether the insurance fund is enabled, its maximum event share and
    /// the minimum balance before liquidation may be enabled. Config
    /// authority; insurance cannot be turned off under an enabled policy.
    pub fn configure_insurance(ctx: Context<ConfigureInsurance>, epoch: u64, enabled: bool, max_event_share_bps: u16, min_enable_balance: u64) -> Result<()> {
        instructions::liquidation::insurance_fund::configure_insurance(ctx, epoch, enabled, max_event_share_bps, min_enable_balance)
    }

    /// Contribute USDaf to the insurance fund. Anyone; refused under the
    /// global pause; emits `InsuranceFunded`.
    pub fn fund_insurance(ctx: Context<FundInsurance>, epoch: u64, amount: u64) -> Result<()> {
        instructions::liquidation::insurance_fund::fund_insurance(ctx, epoch, amount)
    }

    /// Withdraw insurance surplus (balance less open event budgets, never
    /// below the enable minimum) to the fee wallet only. Config authority only; refused under the global pause and
    /// while the fee wallet cannot receive (`FeeWalletInvalid`); emits
    /// `InsuranceSurplusWithdrawn`.
    pub fn withdraw_insurance_surplus(ctx: Context<WithdrawInsuranceSurplus>, epoch: u64, amount: u64) -> Result<()> {
        instructions::liquidation::insurance_fund::withdraw_insurance_surplus(ctx, epoch, amount)
    }

    /// Part 1 of a trader's health snapshot: every held market. Anyone; by
    /// the liquidation key on an account below maintenance margin it also
    /// sets the pre-liquidation hold. Emits `HealthSnapshotWritten`.
    pub fn snapshot_health_positions<'info>(ctx: Context<'_, '_, '_, 'info, SnapshotHealthPositions<'info>>, epoch: u64) -> Result<()> {
        instructions::liquidation::health_snapshot::snapshot_health_positions(ctx, epoch)
    }

    /// Part 2 of a trader's health snapshot: cash, collateral and the credit
    /// line, under the part-1 `snapshot_seq`. The part-1 writer or the
    /// liquidation key; may be rerun alone. Emits `HealthSnapshotWritten`.
    pub fn snapshot_health_collateral<'info>(ctx: Context<'_, '_, '_, 'info, SnapshotHealthCollateral<'info>>, epoch: u64, snapshot_seq: u64) -> Result<()> {
        instructions::liquidation::health_snapshot::snapshot_health_collateral(ctx, epoch, snapshot_seq)
    }

    /// Close a health snapshot and return its rent to its payer: the
    /// liquidation key at any time, the payer once it is past its max age;
    /// never while the account is in an event. Emits `HealthSnapshotClosed`.
    pub fn close_health_snapshot(ctx: Context<CloseHealthSnapshot>, epoch: u64) -> Result<()> {
        instructions::liquidation::health_snapshot::close_health_snapshot(ctx, epoch)
    }

    /// Opens a trader account's liquidation event from the liquidation key's
    /// fresh health snapshot: locks the account, budgets insurance and
    /// registers the event's demand on each held market's round. Remaining
    /// accounts: per snapshot market, its `PerpMarket`, mark feed, safety
    /// feed and round account (writable).
    pub fn begin_liquidation<'info>(ctx: Context<'_, '_, '_, 'info, BeginLiquidation<'info>>, epoch: u64, trigger: LiquidationTrigger) -> Result<()> {
        instructions::liquidation::begin_liquidation::begin_liquidation(ctx, epoch, trigger)
    }

    /// Closes a market's liquidation round and opens the next with the
    /// keeper's declared book depth per side (bids, asks).
    pub fn next_liquidation_round<'info>(ctx: Context<'_, '_, '_, 'info, NextLiquidationRound<'info>>, epoch: u64, book_depth_q: [u64; 2]) -> Result<()> {
        instructions::liquidation::liquidation_round::next_liquidation_round(ctx, epoch, book_depth_q)
    }

    /// Splits one side's round quota into the events' fair shares.
    pub fn allocate_fair_shares(ctx: Context<AllocateFairShares>, epoch: u64, side: u8) -> Result<()> {
        instructions::liquidation::liquidation_round::allocate_fair_shares(ctx, epoch, side)
    }

    /// Ends an open liquidation event once it is cured, flat with nothing
    /// unsecured owed, or closed by the stage machine; anyone may call it.
    /// Remaining accounts: per market the event still counts demand on, its
    /// `PerpMarket` and round account (writable), in the event's order.
    pub fn finish_liquidation<'info>(ctx: Context<'_, '_, '_, 'info, FinishLiquidation<'info>>, epoch: u64) -> Result<()> {
        instructions::liquidation::finish_liquidation::finish_liquidation(ctx, epoch)
    }

    /// Covers a loss inside a liquidation event: the trader's own queued gain first, then, in the full build only, the
    /// credit line's draw and reassessment (the core build has no line: a loss the trader's shares do not cover stays
    /// pending, `Deferred { reason: BorrowDisabled }`); the liquidation key signs. Remaining accounts: `demand_pairs`
    /// (`PerpMarket`, round) pairs, then the build's cover accounts (the core build's leave out the credit-line accounts).
    pub fn cover_liquidation_loss<'info>(ctx: Context<'_, '_, '_, 'info, CoverLiquidationLoss<'info>>, epoch: u64, demand_pairs: u8) -> Result<()> {
        instructions::liquidation::cover_liquidation_loss::cover_liquidation_loss(ctx, epoch, demand_pairs)
    }

    /// Moves a liquidation event from `from` to `to` when that transition's
    /// condition holds; the liquidation key signs. Remaining accounts: a
    /// (`PerpMarket`, round) pair per market whose demand leaves or, when
    /// reduction resumes, is registered again.
    pub fn advance_liquidation_stage<'info>(ctx: Context<'_, '_, '_, 'info, AdvanceLiquidationStage<'info>>, epoch: u64, from: LiquidationStage, to: LiquidationStage) -> Result<()> {
        instructions::liquidation::advance_liquidation_stage::advance_liquidation_stage(ctx, epoch, from, to)
    }

    /// Repays the trader's credit line inside a liquidation event from the
    /// USDaf left after every loss and the kept cash; the liquidation key
    /// signs.
    #[cfg(feature = "borrow-auction")]
    pub fn repay_liquidation_loan<'info>(ctx: Context<'_, '_, '_, 'info, RepayLiquidationLoan<'info>>, epoch: u64) -> Result<()> {
        instructions::liquidation::repay_liquidation_loan::repay_liquidation_loan(ctx, epoch)
    }

    /// Writes what a liquidated trader's line still owes off as the lenders'
    /// loss once the event's sale ran out of collateral; the liquidation key
    /// signs. Moves no tokens.
    #[cfg(feature = "borrow-auction")]
    pub fn record_liquidation_lender_loss<'info>(ctx: Context<'_, '_, '_, 'info, RecordLiquidationLenderLoss<'info>>, epoch: u64) -> Result<()> {
        instructions::liquidation::record_liquidation_lender_loss::record_liquidation_lender_loss(ctx, epoch)
    }

    /// Closes part of a liquidated trader's position against a book maker's
    /// signed order. The settler submits and signs the transaction; the
    /// liquidation key signs only the liquidation order, carried with the
    /// maker's order in the preceding Ed25519 instruction. Remaining
    /// accounts, whole-read form: the maker's other-market triples,
    /// collateral pairs and line accounts, its event when it is locked, then
    /// any close-order proofs. Maker-snapshot form (unlocked makers only):
    /// the maker's own fresh `HealthSnapshot` first, then any close-order
    /// proofs.
    pub fn liquidation_fill<'info>(ctx: Context<'_, '_, 'info, 'info, LiquidationFill<'info>>, epoch: u64, args: LiquidationFillArgs) -> Result<()> {
        instructions::liquidation::liquidation_fill::liquidation_fill(ctx, epoch, args)
    }

    /// Domain 2 only, anyone signing. Pays what a liquidation lot's
    /// purchases held back while vega-liquidity's liquidation repayment path
    /// was closed: the locked loan part repays the line, the locked auction
    /// fee goes into the debt pool, a part the line no longer owes goes back
    /// to the trader's free cash; the lot closes when done. Refused under
    /// the global pause. Emits `LockedProceedsApplied`.
    #[cfg(feature = "borrow-auction")]
    pub fn apply_locked_proceeds<'info>(ctx: Context<'_, '_, '_, 'info, ApplyLockedProceeds<'info>>, epoch: u64, mint: Pubkey) -> Result<()> {
        instructions::auction::apply_locked_proceeds::apply_locked_proceeds(ctx, epoch, mint)
    }

    /// Domain 2 only, the liquidation key signing. Records a held mint the
    /// trader's liquidation event cannot sell (no auction market or a
    /// disabled one, or a price feed silent for the policy's threshold and
    /// a lot's life), so its units can be recovered and the Sale stage moves
    /// on. Moves nothing; refused while auctions are paused or off.
    /// Emits `CollateralMarkedUnsellable`.
    #[cfg(feature = "borrow-auction")]
    pub fn mark_collateral_unsellable<'info>(ctx: Context<'_, '_, '_, 'info, MarkCollateralUnsellable<'info>>, epoch: u64, mint: Pubkey) -> Result<()> {
        instructions::auction::mark_collateral_unsellable::mark_collateral_unsellable(ctx, epoch, mint)
    }

    /// The liquidation key moves every unit the trader holds of a mint its
    /// event recorded as unsellable into the mint's recovery vault, before
    /// the event may write the loan off or ask the insurance fund. Emits
    /// `UnsellableCollateralRecovered`.
    #[cfg(feature = "borrow-auction")]
    pub fn recover_unsellable_collateral<'info>(ctx: Context<'_, '_, '_, 'info, RecoverUnsellableCollateral<'info>>, epoch: u64, event_seq: u64, mint: Pubkey) -> Result<()> {
        instructions::auction::recover_unsellable_collateral::recover_unsellable_collateral(ctx, epoch, event_seq, mint)
    }

    /// Domain 2 only, the liquidation key signing. A liquidation event at its
    /// Sale stage takes over the trader's running uncovered-loss or
    /// voluntary lot of `mint`: vega-liquidity turns it into a liquidation
    /// lot of the event with the event's sale target (loss, loan beyond the
    /// counted collateral, both sale fees), keeping its ramp; the rest of the
    /// mint is locked into it. Emits `CollateralSaleTakenOver`.
    #[cfg(feature = "borrow-auction")]
    pub fn take_over_collateral_lot<'info>(ctx: Context<'_, '_, '_, 'info, TakeOverCollateralLot<'info>>, epoch: u64, mint: Pubkey) -> Result<()> {
        instructions::liquidation::take_over_collateral_lot::take_over_collateral_lot(ctx, epoch, mint)
    }

    /// Domain 2 only, the liquidation key signing. At the Insurance stage
    /// the trader's own queued gain is applied first, then the insurance
    /// fund pays the trading loss left, up to the event's unspent budget and
    /// the fund's balance. Never pays principal, interest or fees. Emits
    /// `LiquidationInsurancePaid`.
    pub fn apply_liquidation_insurance<'info>(ctx: Context<'_, '_, '_, 'info, ApplyLiquidationInsurance<'info>>, epoch: u64) -> Result<()> {
        instructions::liquidation::apply_liquidation_insurance::apply_liquidation_insurance(ctx, epoch)
    }

    /// Domain 2 only, the liquidation key signing. Once the order book has
    /// failed the trader's market side for the policy's rounds and time,
    /// closes `quantity` of the liquidated trader's position against an
    /// opposing counterparty's at the mark, with no fee; counterparties are
    /// taken in ADL-ranking order. Emits `LiquidationPositionAdl`.
    pub fn position_adl<'info>(ctx: Context<'_, '_, '_, 'info, PositionAdl<'info>>, epoch: u64, quantity: u64) -> Result<()> {
        instructions::liquidation::position_adl::position_adl(ctx, epoch, quantity)
    }

    /// Domain 2 only, the liquidation key signing. At the LossAdl stage
    /// covers `amount` of the trader's unpaid trading loss by lowering a
    /// winner's unrealized profit (its entry moves toward the mark); no cash
    /// moves. Winners are taken in ADL-ranking order. Emits
    /// `LiquidationLossAdl`.
    pub fn loss_adl<'info>(ctx: Context<'_, '_, '_, 'info, LossAdl<'info>>, epoch: u64, amount: u64) -> Result<()> {
        instructions::liquidation::loss_adl::loss_adl(ctx, epoch, amount)
    }

    /// Domain 2 only, the config authority signing. The escape for a
    /// liquidation event with no progress for the policy's
    /// `escape_after_secs`: `CloseStranded` ends it as it stands (lots
    /// cancelled, demand removed, unspent budget carried; positions and
    /// liabilities kept), `ReleaseMarket` drops one market whose prices are
    /// unusable or that left the policy. Moves no tokens. Emits
    /// `LiquidationEscalated`.
    pub fn escalate_liquidation<'info>(ctx: Context<'_, '_, '_, 'info, EscalateLiquidation<'info>>, epoch: u64, action: EscalateAction) -> Result<()> {
        instructions::liquidation::escalate_liquidation::escalate_liquidation(ctx, epoch, action)
    }

    /// Domain 2 only, anyone signing. Pays the junior liquidation fee a
    /// finished event left (`liquidation_fee_owed`) from the trader's free
    /// cash into the insurance fund, for an account with no open position
    /// and no event or hold. Emits `LiquidationFeeOwedPaid`.
    pub fn collect_liquidation_fee_owed<'info>(ctx: Context<'_, '_, '_, 'info, CollectLiquidationFeeOwed<'info>>, epoch: u64) -> Result<()> {
        instructions::liquidation::collect_liquidation_fee_owed::collect_liquidation_fee_owed(ctx, epoch)
    }

    /// Domain 2 only, the liquidation key signing. Collateral recovered for
    /// the trader's open event whose mint sells again goes back to the
    /// trader's collateral and the event back to Sale, where a liquidation
    /// lot sells it for the loss, the loan, both fees, then what the
    /// insurance fund paid and loss ADL covered (repaid to the fund) and a
    /// written-off loan (repaid to the debt pool), the surplus staying with
    /// the trader.
    /// Emits `RecoveredCollateralRestored`.
    #[cfg(feature = "borrow-auction")]
    pub fn restore_recovered_collateral<'info>(ctx: Context<'_, '_, '_, 'info, RestoreRecoveredCollateral<'info>>, epoch: u64, event_seq: u64, mint: Pubkey) -> Result<()> {
        instructions::auction::restore_recovered_collateral::restore_recovered_collateral(ctx, epoch, event_seq, mint)
    }

    /// Domain 2 only, the liquidation key signing. Recovered collateral that
    /// stayed unsellable for the escape delay stops backing the trader's
    /// loss: the loss goes to the insurance stage and the insurance fund
    /// becomes the units' first claimant. Moves no tokens. Emits
    /// `RecoveredBackingReleased`.
    #[cfg(feature = "borrow-auction")]
    pub fn release_recovered_backing<'info>(ctx: Context<'_, '_, '_, 'info, ReleaseRecoveredBacking<'info>>, epoch: u64, event_seq: u64) -> Result<()> {
        instructions::liquidation::release_recovered_backing::release_recovered_backing(ctx, epoch, event_seq)
    }

    /// Domain 2 only, the liquidation key signing. Opens a held sale of one
    /// record of a closed event's held units, the curve copied from the
    /// mint's auction market and registry entry. Moves no tokens. Emits
    /// `HeldSaleOpened`.
    #[cfg(feature = "borrow-auction")]
    pub fn open_held_sale(ctx: Context<OpenHeldSale>, epoch: u64, event_seq: u64, mint: Pubkey) -> Result<()> {
        instructions::auction::open_held_sale::open_held_sale(ctx, epoch, event_seq, mint)
    }

    /// Domain 2 only. Any buyer takes held units for USDaf at the held
    /// sale's curve price, atomically; the payment pays the event's held
    /// claim down (insurance fund, lenders by `recover_lender_loss`, loss-ADL
    /// cover to the insurance fund), only the last unit's overshoot to the
    /// trader. Emits `HeldCollateralSold`.
    #[cfg(feature = "borrow-auction")]
    pub fn buy_held_collateral<'info>(ctx: Context<'_, '_, '_, 'info, BuyHeldCollateral<'info>>, epoch: u64, event_seq: u64, mint: Pubkey, quantity: u64, max_payment: u64) -> Result<()> {
        instructions::auction::buy_held_collateral::buy_held_collateral(ctx, epoch, event_seq, mint, quantity, max_payment)
    }

    /// Domain 2 only, the liquidation key signing. Clears a held sale while
    /// no buyer can buy it (sale-stage pause, the trader locked or held, the
    /// mint unsellable or its price unusable), so a later open restarts the
    /// curve. Emits `HeldSaleCancelled`.
    #[cfg(feature = "borrow-auction")]
    pub fn cancel_held_sale(ctx: Context<CancelHeldSale>, epoch: u64, event_seq: u64, mint: Pubkey) -> Result<()> {
        instructions::auction::cancel_held_sale::cancel_held_sale(ctx, epoch, event_seq, mint)
    }

    /// Domain 2 only, anyone. Once nothing is owed out of an event's held
    /// units, moves one record's units back to the trader's collateral.
    /// Emits `HeldCollateralReturned`.
    #[cfg(feature = "borrow-auction")]
    pub fn return_held_collateral(ctx: Context<ReturnHeldCollateral>, epoch: u64, event_seq: u64, mint: Pubkey) -> Result<()> {
        instructions::auction::return_held_collateral::return_held_collateral(ctx, epoch, event_seq, mint)
    }

    /// Domain 2 only, anyone. Once no record of an event's held claim holds
    /// units, closes the claim and every one of its records, rent to the
    /// payers they recorded. Emits `HeldClaimClosed`.
    #[cfg(feature = "borrow-auction")]
    pub fn close_held_claim<'info>(ctx: Context<'_, '_, '_, 'info, CloseHeldClaim<'info>>, epoch: u64, event_seq: u64) -> Result<()> {
        instructions::auction::close_held_claim::close_held_claim(ctx, epoch, event_seq)
    }

    /// Bind the sUSDaf settlement rate (`["settlement_rate", vega_state]`)
    /// to the sUSDaf staking program's accounts and anchor it at the current
    /// reading. Config authority only, once; funding domain; not paused.
    /// `staking_state` must be the program's `["susdaf_state"]` PDA, owned by
    /// the build's `SUSDAF_PROGRAM_ID`, whose share mint is the root's
    /// settlement mint; `usdaf_mint` its underlying mint (6 decimals);
    /// `staking_vault` the state's canonical associated USDaf account
    /// (initialised, unfrozen, no delegate or close authority), then stored
    /// (`RateSourceInvalid` 9220 otherwise). A reading with no supply or
    /// balance is refused (`SettlementRateUnavailable` 8000);
    /// settings above 10,000 bps (`RateGuardInvalid` 9221). Emits
    /// `SettlementRateInitialized`.
    pub fn initialize_settlement_rate(
        ctx: Context<InitializeSettlementRate>,
        args: SettlementRateGuardArgs,
    ) -> Result<()> {
        instructions::admin::settlement_rate::initialize_settlement_rate(ctx, args)
    }

    /// Raise the settlement rate's anchor toward the reading, at most once
    /// per `min_refresh_secs` since the last refresh, by at most the step and
    /// the growth since the anchor last moved; never lowers it. Anyone;
    /// funding domain; not paused. A reading below the drop floor sets the
    /// alarm and emits `SettlementRateAlarm`. Refused too soon or on a clock
    /// behind (`RateGuardInvalid` 9221), on unbound accounts
    /// (`RateSourceInvalid` 9220) or a Broken reading
    /// (`SettlementRateUnavailable` 8000). Emits `SettlementRateRefreshed`.
    pub fn refresh_settlement_rate(ctx: Context<RefreshSettlementRate>) -> Result<()> {
        instructions::admin::settlement_rate::refresh_settlement_rate(ctx)
    }

    /// Record the settlement rate reading's class (Valid, Alarm, Broken) on
    /// the rate account: when a Broken or not-Valid stretch starts and ends.
    /// Collateral sales restart their discount curve at the recorded end of
    /// a stretch that blocked their buyers. Anyone; funding domain; not
    /// paused. Refused on unbound staking accounts (`RateSourceInvalid`
    /// 9220), a rate account that does not exist (Anchor's
    /// `AccountNotInitialized` 3012) or when nothing changes
    /// (`RateStateUnchanged` 8004: a no-op writes nothing). A Broken reading
    /// is recorded, not refused. Emits `SettlementRateStateRecorded`.
    #[cfg(feature = "borrow-auction")]
    pub fn record_settlement_rate_state(ctx: Context<RecordSettlementRateState>) -> Result<()> {
        instructions::admin::settlement_rate::record_settlement_rate_state(ctx)
    }

    /// Set the settlement rate guard's settings and lower (or keep) its
    /// anchor. Config authority only (`Unauthorized`). A new anchor must lie
    /// from the current reading up to the current anchor (`RateGuardInvalid`
    /// 9221 otherwise, also for a setting above 10,000 bps); while the
    /// reading is Broken only the settings may change
    /// (`SettlementRateUnavailable` 8000). The staking vault and mint must be
    /// the bound ones (`RateSourceInvalid` 9220 refuses every change,
    /// settings-only included). A lowered anchor or a raised growth setting
    /// restarts the growth clock from the new anchor. Re-classifies the alarm
    /// against the new anchor and, when the reading's class moves between
    /// Valid and Alarm, records it as `record_settlement_rate_state` would
    /// (`SettlementRateStateRecorded`); a Broken reading records nothing.
    /// Funding domain; not paused. Emits `SettlementRateGuardSet`.
    pub fn set_settlement_rate_guard(
        ctx: Context<SetSettlementRateGuard>,
        anchor: u64,
        args: SettlementRateGuardArgs,
    ) -> Result<()> {
        instructions::admin::settlement_rate::set_settlement_rate_guard(ctx, anchor, args)
    }
}
#[cfg(all(test, feature = "idl-build"))]
mod idl_protocol;
