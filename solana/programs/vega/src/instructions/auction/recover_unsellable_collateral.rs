//! `recover_unsellable_collateral`: moves what a liquidated trader holds of
//! a mint its event recorded as unsellable (`mark_collateral_unsellable`, or
//! a lot that expired unsold) out of Vega's collateral vault into the mint's
//! recovery vault, so the trader never keeps collateral while its loan is
//! written off or the insurance fund pays its loss: the Sale exits to
//! LenderLoss and Insurance and the lender-loss record need no collateral
//! units left (`liquidation_sale::collateral_units_left`) other than the
//! surplus of a recovered mint. What moved is recorded per event and mint
//! (`RecoveredCollateral`), which outlives the event, so the lenders or the
//! insurance fund can claim against it later.
//!
//! The mint must still be unsellable at the recovery: the reasons of
//! `mark_collateral_unsellable` are read again from its price account and
//! auction market, or its liquidation lots ended their life unsold the
//! policy's `unsold_lots_before_unsellable` times in a row
//! (`MintSellableAgain` otherwise, for instance a market disabled only for a
//! moment); a lot then sells it instead. Collateral the event can still
//! sell goes first: any other held mint not recorded unsellable or already
//! recovered refuses the recovery (`CollateralSellable`).
//!
//! Only what covers the event's obligations moves (restored units answer
//! to the fund and the lenders first, see below): the pending loss plus what the line owes beyond loan
//! parts already held as locked proceeds (USDaf atoms; what sales and locked
//! proceeds paid is already out of both), plus what the insurance fund paid
//! and loss ADL covered on the event and the loan the lenders wrote off for
//! it, as far as no sale has paid them back yet (units restored after those
//! payments answer to the fund and the lenders before the trader;
//! `liquidation_sale::restored_claim_dues`), less the value of everything the
//! event already recovered, every mint together (`recovered_value`). Units
//! are valued at the mint's last published price less its auction market's
//! maximum discount (the entry's haircut when it has no market), the count
//! rounded up (against the trader); the rest stays with the trader as its
//! surplus. Without a usable price the recovery never stalls: once the
//! feed has given none for the policy's `feed_silent_secs` (a feed that
//! never published, at once) every unit moves unvalued, counted in the
//! record's `unvalued_units` so a later claim can return the surplus when a
//! price is published; before that it waits
//! (`AuctionPriceUnavailable`). A 100% discount values nothing and every
//! unit moves. A mint the earlier recoveries already cover moves nothing
//! but is recorded as recovered; once recovered and covered,
//! `NothingToRecover`.

//! The recovery vault of a mint is a token account at
//! `[COLLATERAL_RECOVERY_VAULT_SEED, ledger]` whose token owner is the
//! ledger PDA `[COLLATERAL_RECOVERY_SEED, vega_state, mint]` itself: no other
//! Vega vault uses that authority, so nothing but an instruction signing
//! with the ledger's seeds can move what it holds: back to the trader
//! (`restore_recovered_collateral`, `return_held_collateral`) or to a
//! buyer of a held sale (`buy_held_collateral`). The
//! ledger's `total_units` is its custody mirror, equal to the vault's
//! balance. The first recovery of a mint creates both, the payer funding
//! the rent. Registry entries are classic SPL Token only
//! (`add_collateral_asset`), so no transfer fee, hook or delegate applies;
//! both balances are still measured, and must move by exactly the units
//! (`CustodyMismatch`).
//!
//! The units leave the trader's collateral list (the entry is dropped and
//! the list shrunk, rent to the owner, once it holds nothing) and the
//! entry's custody mirror. The trader's health falls without a payment, so
//! `health_seq` advances (every snapshot taken before is void), and the
//! event's `sale.last_sale_ts` is set to now: a haircut credit read before
//! no longer reflects what is held (`liquidation_sale::h_current`).
//!
//! Checks, in order: the account constraints (canonical root, config, pool,
//! policy, trader, cash, collateral list, registry entry, its vault, the
//! vault authority, the ledger and record PDAs; the mint the entry's; the
//! entry's token program); funding domain; pool, config, policy, trader and
//! cash bound (`Binding`); the liquidation key (`NotLiquidationKey`); the
//! global pause (`Paused`); policy enabled (`PolicyDisabled`); the sale-stage
//! pause bit clear (`StagePaused`); the trader's open event (`EventMismatch`)
//! at Sale (`WrongStage`) with the sequence passed (`EventMismatch`); its
//! recovered collateral not yet released (`RecoveryReleased`); the
//! collateral list bound; the mint recorded unsellable by the event
//! (`CollateralSellable`); units of it held (`InsufficientCollateral`), none
//! locked in a lot and no event lot of it (`LotsStillOpen`); the remaining
//! accounts: the entry's price account (`OracleBinding`, on every path), the mint's auction
//! market at its canonical vega-liquidity address (`LiquidityBinding`; an
//! empty address is no market), then, while the trader's debt marker is set,
//! exactly vega-liquidity's program, Vega's caller PDA, its config, the debt
//! pool and the trader's line record (`DebtAccountsMismatch`,
//! `LiquidityBinding`), none repeated (`Dependencies`); the mint unsellable
//! now (`MintSellableAgain`); the settlement rate (`RateSourceInvalid`;
//! `SettlementRateUnavailable` while Broken; Alarm runs at the read);
//! something left to cover
//! (`NothingToRecover`); the mint of the
//! token program with the entry's decimals (`InvalidMint`,
//! `InvalidMintDecimals`); an existing ledger of this root and mint, and an
//! existing record of this trader, event and mint (`CollateralBinding`); the
//! collateral vault holding its mirror (`CustodyMismatch`); the recovery
//! vault a token account of the mint owned by the ledger (`InvalidTokenAccount`,
//! `TokenMintMismatch`, `VaultAuthorityMismatch`) holding at least its
//! ledger's total (`CustodyMismatch`): anyone can send units to the vault, and
//! such a donation must not block recoveries; the ledger stays the record of
//! what was recovered.
use crate::constants::{
    FUNDING_CASH_SEED, FUNDING_COLLATERAL_SEED, CASH_POOL_SEED, LIQUIDATION_POLICY_SEED,
    PROTOCOL_CONFIG_SEED, TRADER_SEED, VAULT_AUTHORITY_SEED, VEGA_STATE_SEED,
};
use crate::{
    clearing_core::ClearingError,
    instructions::auction::mark_collateral_unsellable::unsellable_reason,
    instructions::auction::bound_market,
    instructions::auction::liquidation_sale::restored_claim_dues,
    instructions::liquidation::rate_paths::pending_loss_atoms,
    instructions::liquidation::finish_liquidation::{load_live_line, FINISH_LINE_ACCOUNTS},
    oracle_feed,
    errors::{CollateralAuctionError, CollateralError, LiquidationError, SettlementError, VegaError},
    events::UnsellableCollateralRecovered,
    instructions::collateral::collateral_custody::{create_token_vault, shrink_exact, token_amount},
    instructions::collateral::collateral_value::require_collateral_list,
    instructions::liquidation::event_steps::{load_event, store_event},
    instructions::liquidation::health_snapshot::require_cash,
    spl,
    state::{
        check_mint_decimals,
        config::{ProtocolConfig, PROTOCOL_CONFIG_VERSION},
        funding::{FundingCash, CashPool},
        CollateralAsset, CollateralRecovery, FundingCollateral, LiquidationPolicy,
        LiquidationStage, RecoveredCollateral, TraderAccount, VegaState, COLLATERAL_ASSET_SEED,
        COLLATERAL_RECOVERY_SEED, COLLATERAL_RECOVERY_VAULT_SEED, COLLATERAL_RECOVERY_VERSION,
        PAUSE_SALE_STAGE, RECOVERED_COLLATERAL_SEED, RECOVERED_COLLATERAL_VERSION,
    },
};
use crate::instructions::settlement::rate_accounts::{
    SettlementRateAccounts, SettlementRateAccountsBumps, __client_accounts_settlement_rate_accounts,
    __cpi_client_accounts_settlement_rate_accounts,
};
use anchor_lang::prelude::*;

#[derive(Accounts)]
#[instruction(epoch: u64, event_seq: u64, mint: Pubkey)]
pub struct RecoverUnsellableCollateral<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump = vega_state.bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    #[account(
        seeds = [PROTOCOL_CONFIG_SEED, vega_state.key().as_ref()],
        bump = config.bump,
    )]
    pub config: Box<Account<'info, ProtocolConfig>>,
    #[account(
        seeds = [CASH_POOL_SEED, vega_state.key().as_ref(), vega_state.settlement_mint.as_ref(), &epoch.to_le_bytes()],
        bump = pool.bump,
    )]
    pub pool: Box<Account<'info, CashPool>>,
    #[account(
        seeds = [LIQUIDATION_POLICY_SEED, vega_state.key().as_ref(), pool.key().as_ref()],
        bump = policy.bump,
    )]
    pub policy: Box<Account<'info, LiquidationPolicy>>,
    #[account(
        seeds = [TRADER_SEED, trader_account.owner.as_ref(), &trader_account.account_index.to_le_bytes()],
        bump = trader_account.bump,
    )]
    pub trader_account: Box<Account<'info, TraderAccount>>,
    /// CHECK: the trader account's owner, who paid for the collateral list's
    /// entries; receives the rent of an entry the recovery empties.
    #[account(
        mut,
        address = trader_account.owner @ VegaError::Unauthorized,
    )]
    pub owner: UncheckedAccount<'info>,
    /// Writable: the recovery advances `health_seq`.
    #[account(
        mut,
        seeds = [FUNDING_CASH_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump = cash.bump,
    )]
    pub cash: Box<Account<'info, FundingCash>>,
    #[account(
        mut,
        seeds = [FUNDING_COLLATERAL_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump = funding_collateral.bump,
    )]
    pub funding_collateral: Box<Account<'info, FundingCollateral>>,
    /// CHECK: the trader's open event, loaded and bound to the lock in the
    /// handler (`EventMismatch` otherwise).
    #[account(mut)]
    pub event: UncheckedAccount<'info>,
    /// The registry entry of `mint`: its vault, decimals, token program and
    /// the custody mirror the units leave.
    #[account(
        mut,
        seeds = [COLLATERAL_ASSET_SEED, vega_state.key().as_ref(), mint.as_ref()],
        bump = collateral_asset.bump,
    )]
    pub collateral_asset: Box<Account<'info, CollateralAsset>>,
    /// CHECK: the entry's mint; owner and decimals checked in the handler.
    #[account(
        address = mint @ CollateralError::CollateralBinding,
    )]
    pub collateral_mint: UncheckedAccount<'info>,
    /// CHECK: the entry's vault, owned by the vault authority (checked in
    /// the handler by `token_amount`).
    #[account(
        mut,
        address = collateral_asset.vault @ CollateralError::CollateralBinding,
    )]
    pub collateral_vault: UncheckedAccount<'info>,
    /// CHECK: canonical PDA that owns the collateral vault and signs the
    /// transfer out of it.
    #[account(
        seeds = [VAULT_AUTHORITY_SEED],
        bump,
    )]
    pub vault_authority: UncheckedAccount<'info>,
    /// The mint's recovery ledger, created by its first recovery.
    #[account(
        init_if_needed,
        payer = payer,
        space = CollateralRecovery::LEN,
        seeds = [COLLATERAL_RECOVERY_SEED, vega_state.key().as_ref(), mint.as_ref()],
        bump,
    )]
    pub recovery: Box<Account<'info, CollateralRecovery>>,
    /// CHECK: the ledger's token vault at
    /// `[COLLATERAL_RECOVERY_VAULT_SEED, recovery]`, created here when empty;
    /// its mint and owner checked in the handler.
    #[account(
        mut,
        seeds = [COLLATERAL_RECOVERY_VAULT_SEED, recovery.key().as_ref()],
        bump,
    )]
    pub recovery_vault: UncheckedAccount<'info>,
    /// What this event moved of `mint`, created by its first recovery.
    #[account(
        init_if_needed,
        payer = payer,
        space = RecoveredCollateral::LEN,
        seeds = [
            RECOVERED_COLLATERAL_SEED,
            pool.key().as_ref(),
            trader_account.key().as_ref(),
            &event_seq.to_le_bytes(),
            mint.as_ref(),
        ],
        bump,
    )]
    pub recovered: Box<Account<'info, RecoveredCollateral>>,
    /// CHECK: the entry's token program (classic SPL Token).
    #[account(
        address = collateral_asset.token_program @ VegaError::InvalidTokenProgram,
        executable,
    )]
    pub token_program: UncheckedAccount<'info>,
    /// The liquidation key.
    pub signer: Signer<'info>,
    /// Funds the ledger, vault and record rent on a first recovery.
    #[account(mut)]
    pub payer: Signer<'info>,
    pub system_program: Program<'info, System>,
    /// The settlement rate the event's pending loss is read at (what the
    /// recovery covers): Alarm runs at the (lower) read; a Broken reading
    /// refuses (`SettlementRateUnavailable`).
    pub rate: SettlementRateAccounts<'info>,
}

pub fn recover_unsellable_collateral<'info>(
    ctx: Context<'_, '_, '_, 'info, RecoverUnsellableCollateral<'info>>,
    epoch: u64,
    event_seq: u64,
    mint: Pubkey,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let vault_authority_bump = ctx.bumps.vault_authority;
    let recovery_bump = ctx.bumps.recovery;
    let recovery_vault_bump = ctx.bumps.recovery_vault;
    let recovered_bump = ctx.bumps.recovered;
    let remaining = ctx.remaining_accounts;
    let a = ctx.accounts;
    let root = a.vega_state.key();
    let pool = a.pool.key();
    let trader = a.trader_account.key();
    a.pool.require_binding(epoch, &root)?;
    require!(
        a.config.version == PROTOCOL_CONFIG_VERSION
            && a.policy.pool == pool
            && a.trader_account.vega_state == root,
        ClearingError::Binding
    );
    require_cash(&a.cash, &pool, epoch, &trader)?;
    require!(
        a.config.is_liquidation_signer(&a.signer.key()),
        LiquidationError::NotLiquidationKey
    );
    require!(!a.vega_state.global_pause, VegaError::Paused);
    require!(a.policy.enabled, LiquidationError::PolicyDisabled);
    require!(
        a.policy.pause_bits & PAUSE_SALE_STAGE == 0,
        LiquidationError::StagePaused
    );
    let event_ai = a.event.to_account_info();
    let mut event = load_event(&event_ai, &trader, &pool, &a.cash)?;
    require!(event.stage == LiquidationStage::Sale, LiquidationError::WrongStage);
    require!(event.event_seq == event_seq, LiquidationError::EventMismatch);
    // One release per event: units recovered after it would have no exit
    // (the held claim already exists) and would mix the two release kinds.
    require!(
        !event.released(),
        crate::errors::LiquidationRecoveryError::RecoveryReleased
    );
    require_collateral_list(&a.funding_collateral, pool, epoch, trader)?;
    require!(event.unsellable(&mint), LiquidationError::CollateralSellable);
    let held = a.funding_collateral.balance(&mint);
    require!(held > 0, CollateralError::InsufficientCollateral);
    require!(
        event.lots.iter().all(|l| l.mint != mint),
        LiquidationError::LotsStillOpen
    );
    // None of the held units in a lot (`CollateralLocked` otherwise).
    a.funding_collateral.require_unlocked(&mint, held)?;
    let asset = &a.collateral_asset;
    require!(
        asset.vega_state == root && asset.mint == mint && mint != a.vega_state.settlement_mint,
        CollateralError::CollateralBinding
    );
    require_keys_eq!(
        *a.collateral_mint.owner,
        asset.token_program,
        CollateralError::InvalidMint
    );
    check_mint_decimals(&a.collateral_mint.try_borrow_data()?, asset.decimals)?;
    let now = Clock::get()?.unix_timestamp;
    let need = units_to_recover(a, &event, remaining, &mint, now)?;
    init_or_bind_recovery(a, &mint, recovery_bump, recovery_vault_bump)?;
    init_or_bind_record(a, &trader, &pool, event_seq, &mint, recovered_bump)?;
    // Units the insurance fund claims are not backing anything any more:
    // the event never recovers into such a record again.
    require!(
        a.recovered.claimant == crate::state::CLAIMANT_NONE,
        LiquidationError::NothingToRecover
    );
    // What the event still owes beyond the value already recovered for it,
    // every mint together.
    let left = need.owed.saturating_sub(event.recovered_value);
    let (units, value) = match need.price {
        Some(price) => recovery_units(left, price, need.decimals, need.discount_bps, held)?,
        // No price to value them at: every unit moves, valued at nothing, and
        // is recorded as unvalued so a later claim can return the surplus
        // once a price is published.
        None if left > 0 => (held, 0),
        None => (0, 0),
    };
    let unvalued = if need.price.is_none() { units } else { 0 };
    // A mint the earlier recoveries already cover moves nothing, but is
    // recorded as recovered so its units no longer hold the event at Sale.
    require!(units > 0 || !event.recovered(&mint), LiquidationError::NothingToRecover);
    let overflow = || error!(VegaError::MathOverflow);
    event.record_recovered(mint)?;
    event.recovered_value = event.recovered_value.checked_add(value).ok_or_else(overflow)?;
    event.last_progress_ts = now;
    if units == 0 {
        store_event(&event_ai, &event)?;
        emit!(UnsellableCollateralRecovered {
            trader_account: trader,
            event_seq,
            mint,
            units: 0,
            recovery_total: a.recovery.total_units,
        });
        return Ok(());
    }

    move_units(a, &mint, units, vault_authority_bump)?;

    if a.funding_collateral.debit(mint, units)? {
        let len = FundingCollateral::space(a.funding_collateral.balances.len())?;
        shrink_exact(
            &a.funding_collateral.to_account_info(),
            &a.owner.to_account_info(),
            len,
        )?;
    }
    a.collateral_asset.total_deposited = a
        .collateral_asset
        .total_deposited
        .checked_sub(units)
        .ok_or_else(overflow)?;
    a.recovery.record_in(units)?;
    // A record that held nothing now backs the event: the event cannot end
    // until it leaves through a restore or the release.
    if a.recovered.units == 0 {
        event.backing_records = event.backing_records.checked_add(1).ok_or_else(overflow)?;
    }
    a.recovered.record_in(units, now)?;
    a.recovered.record_unvalued(unvalued)?;
    a.recovered.record_value(value)?;
    // The haircut credit a snapshot read before this no longer reflects
    // what is held: as after a purchase.
    event.sale.last_sale_ts = now;
    store_event(&event_ai, &event)?;
    a.cash.bump_health_seq()?;
    emit!(UnsellableCollateralRecovered {
        trader_account: trader,
        event_seq,
        mint,
        units,
        recovery_total: a.recovery.total_units,
    });
    Ok(())
}

/// Sets up a new ledger and its vault (the first recovery of the mint), or
/// checks an existing ledger is this root's and mint's with its vault at the
/// address (`CollateralBinding`).
#[inline(never)]
fn init_or_bind_recovery<'info>(
    a: &mut RecoverUnsellableCollateral<'info>,
    mint: &Pubkey,
    bump: u8,
    vault_bump: u8,
) -> Result<()> {
    let root = a.vega_state.key();
    let ledger_key = a.recovery.key();
    if a.recovery.version == 0 {
        let seeds: &[&[u8]] = &[COLLATERAL_RECOVERY_VAULT_SEED, ledger_key.as_ref(), &[vault_bump]];
        create_token_vault(
            &a.recovery_vault.to_account_info(),
            &a.collateral_mint.to_account_info(),
            &a.token_program.to_account_info(),
            &a.payer.to_account_info(),
            &a.system_program.to_account_info(),
            seeds,
            &ledger_key,
        )?;
        a.recovery.set_inner(CollateralRecovery {
            version: COLLATERAL_RECOVERY_VERSION,
            bump,
            vault_bump,
            vega_state: root,
            mint: *mint,
            vault: a.recovery_vault.key(),
            token_program: a.token_program.key(),
            total_units: 0,
            total_moved: 0,
        });
    }
    let r = &a.recovery;
    require!(
        r.version == COLLATERAL_RECOVERY_VERSION
            && r.vega_state == root
            && r.mint == *mint
            && r.vault == a.recovery_vault.key()
            && r.token_program == a.token_program.key(),
        CollateralError::CollateralBinding
    );
    Ok(())
}

/// Sets up a new per-event record (the event's first recovery of the mint),
/// or checks an existing one is this trader's, event's and mint's
/// (`CollateralBinding`).
#[inline(never)]
fn init_or_bind_record(
    a: &mut RecoverUnsellableCollateral,
    trader: &Pubkey,
    pool: &Pubkey,
    event_seq: u64,
    mint: &Pubkey,
    bump: u8,
) -> Result<()> {
    if a.recovered.version == 0 {
        a.recovered.set_inner(RecoveredCollateral {
            version: RECOVERED_COLLATERAL_VERSION,
            bump,
            trader_account: *trader,
            pool: *pool,
            event_seq,
            mint: *mint,
            units: 0,
            last_ts: 0,
            unvalued_units: 0,
            value: 0,
            claimant: crate::state::CLAIMANT_NONE,
            restored_ts: 0,
            rent_payer: a.payer.key(),
            ..RecoveredCollateral::default()
        });
    }
    let r = &a.recovered;
    require!(
        r.version == RECOVERED_COLLATERAL_VERSION
            && r.trader_account == *trader
            && r.pool == *pool
            && r.event_seq == event_seq
            && r.mint == *mint,
        CollateralError::CollateralBinding
    );
    Ok(())
}

/// Moves `units` from the collateral vault to the recovery vault, signed by
/// the vault authority, and requires both balances to move by exactly
/// `units`; beforehand the collateral vault must hold at least its mirror
/// and the recovery vault at least its ledger's total (`CustodyMismatch`): a
/// unit someone sent to either vault never blocks a recovery.
#[inline(never)]
fn move_units(
    a: &RecoverUnsellableCollateral,
    mint: &Pubkey,
    units: u64,
    vault_authority_bump: u8,
) -> Result<()> {
    let program = a.token_program.key();
    require!(program == spl::SPL_TOKEN_PROGRAM_ID, VegaError::InvalidTokenProgram);
    let authority = a.vault_authority.key();
    let ledger = a.recovery.key();
    let vault_before = token_amount(&a.collateral_vault, &program, *mint, authority)?;
    let recovery_before = token_amount(&a.recovery_vault, &program, *mint, ledger)?;
    require!(
        vault_before >= a.collateral_asset.total_deposited
            && recovery_before >= a.recovery.total_units,
        SettlementError::CustodyMismatch
    );
    spl::transfer_checked_signed(
        &a.token_program.to_account_info(),
        &a.collateral_vault.to_account_info(),
        &a.collateral_mint.to_account_info(),
        &a.recovery_vault.to_account_info(),
        &a.vault_authority.to_account_info(),
        units,
        a.collateral_asset.decimals,
        vault_authority_bump,
    )?;
    let vault_after = token_amount(&a.collateral_vault, &program, *mint, authority)?;
    let recovery_after = token_amount(&a.recovery_vault, &program, *mint, ledger)?;
    require!(
        vault_before.checked_sub(units) == Some(vault_after)
            && recovery_before.checked_add(units) == Some(recovery_after),
        SettlementError::CustodyMismatch
    );
    Ok(())
}

/// What the recovery covers and how the mint is valued.
struct RecoveryNeed {
    /// The event's obligations, USDaf atoms: the pending loss, what the
    /// line owes beyond loan parts held as locked proceeds (what sales and
    /// locked proceeds have paid is already out of both) and what the
    /// insurance fund and the lenders are still owed for the event
    /// (`restored_claim_dues`).
    owed: u64,
    /// The mint's last published price (USD per whole token, 6 decimals);
    /// `None` when the feed has given no usable price for the silence
    /// threshold: every unit then moves unvalued.
    price: Option<u64>,
    decimals: u8,
    /// The discount the recovered units are valued at: the auction market's
    /// maximum discount, or the entry's haircut when there is no market.
    discount_bps: u16,
}

/// Re-checks the mint is unsellable now, that no sellable collateral is
/// left to sell first, and reads what the event still owes and the mint's
/// value, from the remaining accounts (module docs).
#[inline(never)]
fn units_to_recover<'info>(
    a: &RecoverUnsellableCollateral<'info>,
    event: &crate::state::LiquidationEvent,
    remaining: &[AccountInfo<'info>],
    mint: &Pubkey,
    now: i64,
) -> Result<Box<RecoveryNeed>> {
    let [oracle, market, line @ ..] = remaining else {
        return err!(CollateralError::CollateralSetIncomplete);
    };
    let named: Vec<Pubkey> = a.to_account_infos().iter().map(|x| x.key()).collect();
    for (i, ai) in remaining.iter().enumerate() {
        let k = ai.key();
        require!(
            !named.contains(&k) && !remaining[..i].iter().any(|x| x.key() == k),
            ClearingError::Dependencies
        );
    }
    let has_debt = a.funding_collateral.has_debt;
    require!(
        line.len() == if has_debt { FINISH_LINE_ACCOUNTS } else { 0 },
        SettlementError::DebtAccountsMismatch
    );
    // Collateral the event can still sell pays first: a recovery before it
    // could take what the sale was about to repay.
    let settlement_mint = a.vega_state.settlement_mint;
    require!(
        a.funding_collateral.balances.iter().all(|b| {
            b.amount == 0
                || b.mint == *mint
                || b.mint == settlement_mint
                || event.unsellable(&b.mint)
                || event.recovered(&b.mint)
        }),
        LiquidationError::CollateralSellable
    );
    // The price account is the entry's on every path, the unsold-streak one
    // included: it values what moves.
    require!(
        oracle.key() == a.collateral_asset.oracle && *oracle.owner == a.collateral_asset.oracle_owner,
        CollateralError::OracleBinding
    );
    let unsold = event.unsold_mint == *mint
        && event.unsold_lots >= a.policy.unsold_lots_before_unsellable;
    require!(
        unsold
            || unsellable_reason(&a.collateral_asset, oracle, market, mint, a.policy.feed_silent_secs, now)?
                .is_some(),
        LiquidationError::MintSellableAgain
    );
    let trader = a.trader_account.key();
    let live = load_live_line(line, has_debt, &settlement_mint, &trader, now)?;
    let debt = live.as_ref().map_or(0, |l| l.debt);
    let locked_loan = a.funding_collateral.locked_loan_total()?;
    let overflow = || error!(VegaError::MathOverflow);
    // After a restore of units the insurance fund, loss ADL or the lenders
    // had paid for, what is not yet paid back ranks before the trader's
    // surplus too: a failed restored sale must not leave the trader units
    // they have a claim on, and the event cannot close at Sale while the
    // trader holds them (`RestoredClaimsDue`).
    let dues = restored_claim_dues(event, live.as_ref().map(|l| l.lender_loss_recorded))?;
    // The loss at the instruction's rate (Alarm at the read, Broken waits).
    let rate = a.rate.read(&a.vega_state.key())?.protective()?;
    let owed = pending_loss_atoms(&a.cash, rate)?
        .checked_add(debt.checked_sub(debt.min(locked_loan)).ok_or_else(overflow)?)
        .and_then(|v| v.checked_add(dues))
        .ok_or_else(overflow)?;
    // The last published price, however old (an unsellable mint's feed may
    // be silent). Without a usable one the recovery never stalls: once the
    // feed has given none for the policy's silence threshold (a feed that
    // never published, at once), every unit moves unvalued; before that the
    // recovery waits (`AuctionPriceUnavailable`).
    let data = oracle.try_borrow_data()?;
    let price = match oracle_feed::read_index(&data, now, i64::MAX, u64::MAX) {
        Ok(p) => Some(p.price),
        Err(_) => {
            let published = oracle_feed::publish_ts(&data)?;
            require!(
                unvalued_due(published, a.policy.feed_silent_secs, now)?,
                CollateralAuctionError::AuctionPriceUnavailable
            );
            None
        }
    };
    drop(data);
    let discount_bps = match bound_market(market, mint, true)? {
        Some(m) => m.max_discount_bps,
        None => a.collateral_asset.haircut_bps,
    };
    Ok(Box::new(RecoveryNeed {
        owed,
        price,
        decimals: a.collateral_asset.decimals,
        discount_bps,
    }))
}

/// Whether units of a mint with no usable price may move unvalued: its feed
/// never published (`published` 0), or gave nothing usable for the policy's
/// `feed_silent_secs` since its last stamp.
pub(crate) fn unvalued_due(published: i64, feed_silent_secs: u32, now: i64) -> Result<bool> {
    if published <= 0 {
        return Ok(true);
    }
    let due = published
        .checked_add(i64::from(feed_silent_secs))
        .ok_or_else(|| error!(VegaError::MathOverflow))?;
    Ok(now >= due)
}

/// How many of the `held` units to recover, and their value: those whose
/// value at `price` (USD per whole token with 6 decimals, `decimals`) less
/// `discount_bps` covers `left` USDaf atoms, the count rounded up (against
/// the trader), at most `held`; the value of the units returned rounded down
/// (it never overstates what was recovered). A discount of 100% or more
/// values nothing: every held unit, value 0. Nothing left: none.
pub(crate) fn recovery_units(
    left: u64,
    price: u64,
    decimals: u8,
    discount_bps: u16,
    held: u64,
) -> Result<(u64, u64)> {
    let overflow = || error!(VegaError::MathOverflow);
    if left == 0 {
        return Ok((0, 0));
    }
    let kept_bps = 10_000u128.saturating_sub(u128::from(discount_bps));
    if price == 0 || kept_bps == 0 {
        return Ok((held, 0));
    }
    let scale = 10u128.checked_pow(u32::from(decimals)).ok_or_else(overflow)?;
    let per = u128::from(price).checked_mul(kept_bps).ok_or_else(overflow)?;
    let denom = scale.checked_mul(10_000).ok_or_else(overflow)?;
    let units = u128::from(left)
        .checked_mul(denom)
        .ok_or_else(overflow)?
        .div_ceil(per)
        .min(u128::from(held));
    let value = units.checked_mul(per).ok_or_else(overflow)? / denom;
    Ok((
        u64::try_from(units).map_err(|_| overflow())?,
        u64::try_from(value).unwrap_or(u64::MAX),
    ))
}

#[cfg(test)]
mod tests;
