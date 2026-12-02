//! `buy_held_collateral`: any buyer takes held units of an open held sale
//! (`held_sale` module docs) for sUSDaf, in one atomic exchange: the buyer's
//! sUSDaf goes into Vega's settlement vault and the units leave the mint's
//! recovery vault to the buyer (signed by the recovery ledger, the vault's
//! token owner), each measured on both sides, and in the same instruction
//! the payment is split down the event's held claim (`HeldClaim::take_sale`,
//! the lenders' part capped at the trader's live line record):
//!
//! - the insurance fund's payments, then the loss-ADL cover, into the
//!   insurance vault (`InsuranceFund::credit_repayment`);
//! - the loan the debt pool wrote off, back into the debt pool by
//!   vega-liquidity's `recover_lender_loss` (which refuses more than the
//!   line record still shows written off);
//! - the rest, at most the last unit's overshoot, to the trader's shares.
//!
//! The price is USD; the buyer pays `ceil(cost / R)` whole sUSDaf share
//! atoms at the instruction's settlement rate `R` (`max_payment` bounds the
//! share atoms). Each USD due of the claim takes `ceil(due / R)` share atoms
//! while the proceeds last (the lenders' one per USD atom, the debt pool's
//! unit until it converts at the rate); a due paid short is credited with
//! its atoms' value rounded down and the rest stays owed in USD. A held sale
//! runs in Alarm at the (lower) read; a Broken reading refuses
//! (`SettlementRateUnavailable`).
//!
//! A purchase never takes more than the claim still needs at this price
//! (`HeldSaleQuantity`): the units the claim does not need go back to the
//! trader by `return_held_collateral`, never sold at a discount.
//!
//! The price is the entry's oracle index (fresh and within confidence,
//! else `AuctionPriceUnavailable`) less the record's curve at this moment:
//! the discount ramps from 0 at the curve's start (`held_curve_start`: the
//! opening, restarted once a pause, the sale-stage pause, a recorded
//! Broken settlement rate or the trader's lock or hold that blocked every
//! buyer ended) to the snapshotted maximum
//! over the snapshotted ramp, clamped at the snapshotted haircut. The buyer
//! pays the rounded-up cost and bounds it with `max_payment`.
//!
//! No sale fee and no keeper reward: the units only settle the claim, and
//! what the claim does not need goes back to the trader.
//!
//! Remaining accounts, exactly nine (`DebtAccountsMismatch` otherwise): the
//! buyer's Vega compliance record address `["restriction", buyer]` under
//! the Vega compliance program (no record is an unrestricted wallet), the pool's insurance fund and its vault (writable), the
//! lenders' repayment accounts: vega-liquidity's debt pool and its vault
//! (writable), its repay pull authority, the trader's line record
//! (writable) and its rent payer (writable); and the mint's auction market
//! at its canonical vega-liquidity address. With the 29 named accounts and
//! the programs invoked that is about 40 keys, more than a legacy
//! transaction's 1,232 bytes carry, so the purchase is sent as a version-0
//! transaction with an address lookup table.
//!
//! Checks, in order (nothing is written or moved before them): the account
//! constraints; funding domain; pool, config, policy, trader, USDaf's
//! custody mirror and cash bound (`Binding`); Vega's global pause
//! (`Paused`); the sale-stage pause (`StagePaused`); vega-liquidity's
//! config canonical and naming Vega's caller (`LiquidityBinding`), its
//! auctions open (its own codes); the claim's event closed
//! (`HeldEventOpen`), the trader neither locked nor held (`EventLocked`,
//! `LiquidationHold`); the held claim (`HeldClaimMismatch`) and the record
//! (`CollateralBinding`) bound, its units held (`UnitsNotHeld`,
//! `NothingToRecover`), a sale open (`HeldSaleNotOpen`); `quantity` above 0
//! (`ZeroAmount`); nine remaining accounts (`DebtAccountsMismatch`); the
//! token side (`check_tokens`): the entry this root's and `mint`'s, not
//! USDaf (`CollateralBinding`), classic SPL Token (`InvalidTokenProgram`),
//! the record's `sale_decimals` the entry's (`CollateralBinding`), the mint
//! (`InvalidMint`, `InvalidMintDecimals`), the recovery ledger and its vault
//! (`CollateralBinding`, or the token account's own errors), USDaf's entry
//! screen (the deposit's errors) and decimals (`InvalidMintDecimals`), the
//! buyer's accounts not Vega's vaults (`CollateralBinding`), the token
//! accounts (`InvalidTokenAccount`, `TokenMintMismatch`,
//! `VaultAuthorityMismatch`), each vault holding at least its mirror
//! (`CustodyMismatch`) and USDaf carrying no other claim (`Obligations`);
//! the restriction record (`RestrictionBinding`) and the buyer not restricted
//! (`WalletRestricted`; the trader's own wallet is not read: the sale repays
//! others); the
//! repayment accounts canonical (`LiquidityBinding`, `Dependencies`); the
//! insurance fund and vault the pool's (`Binding`); the settlement accounts
//! (`SettlementBinding`); the auction market canonical (`LiquidityBinding`)
//! and enabled (`MintStillUnsellable`); the settlement rate
//! (`RateSourceInvalid`, `SettlementRateUnavailable` while Broken); the price usable
//! (`AuctionPriceUnavailable`); `payment <= max_payment`
//! (`SlippageExceeded`); something owed (`HeldClaimSettled`) and `quantity`
//! within the record and the need (`HeldSaleQuantity`). Then both transfers
//! (`CustodyMismatch`), the insurance transfer (`InvalidTokenAccount`) and
//! the lenders' CPI (`RepayMismatch`, vega-liquidity's 10006 and 10070).
use crate::constants::{
    CASH_POOL_SEED, COLLATERAL_ASSET_SEED, FUNDING_CASH_SEED, LIQUIDATION_POLICY_SEED,
    PROTOCOL_CONFIG_SEED, TRADER_SEED, VAULT_AUTHORITY_SEED, VAULT_LEDGER_SEED, VEGA_STATE_SEED,
};
use crate::instructions::auction::{take_buyer_payment, BuyerPayment};
use crate::instructions::liquidation::rate_paths::credit_shares_from_custody;
use crate::math::sale_shares::{atoms_value, payment_shares};
use crate::instructions::liquidation::insurance_fund::bind_pool_insurance_fund;
use crate::{
    clearing_core::ClearingError,
    errors::{
        CollateralAuctionError, CollateralError, LiquidationError, LiquidationRecoveryError,
        SettlementError, VegaError,
    },
    events::HeldCollateralSold,
    instructions::admin::clearing_funding_state::{
        bind_settlement, store_owned, FundingAdmissionError,
    },
    instructions::auction::held_sale::{
        bind_held_claim, bind_record, bind_recovery, held_curve_start, require_held_quantity,
        require_held_units, require_held_window,
    },
    instructions::auction::liquidation_sale::{pay_lender_loss, transfer_to_insurance_vault},
    instructions::auction::{bound_market, read_price, LotCpi},
    instructions::collateral::collateral_custody::{require_settlement_asset, token_amount},
    instructions::debt::{
        debt_margin,
        deposit_repay::{check_repay_accounts, RepayAccounts, RepayLine},
    },
    instructions::liquidation::health_snapshot::require_cash,
    spl,
    state::{
        check_mint_decimals,
        config::{ProtocolConfig, PROTOCOL_CONFIG_VERSION},
        funding::{CashPool, FundingCash},
        trader_loss, CollateralAsset, CollateralRecovery, HeldClaim, HeldSaleSplit, InsuranceFund,
        LiquidationPolicy, RecoveredCollateral, TraderAccount, VaultLedger, VegaState,
        COLLATERAL_RECOVERY_SEED, PAUSE_SALE_STAGE,
    },
};
use crate::instructions::settlement::rate_accounts::{
    SettlementRateAccounts, SettlementRateAccountsBumps, __client_accounts_settlement_rate_accounts,
    __cpi_client_accounts_settlement_rate_accounts,
};
use anchor_lang::prelude::*;
use vega_liquidity::auction_math::{cost_atoms, discount_bps, unit_price_6dec};
use vega_liquidity::constants::{SETTLEMENT_DECIMALS, VEGA_LIQUIDITY_CALLER_SEED};

#[derive(Accounts)]
#[instruction(epoch: u64, event_seq: u64, mint: Pubkey)]
pub struct BuyHeldCollateral<'info> {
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
    /// The cash pool: its aggregate cash follows the trader's part.
    #[account(
        mut,
        seeds = [
            CASH_POOL_SEED,
            vega_state.key().as_ref(),
            vega_state.settlement_mint.as_ref(),
            &epoch.to_le_bytes(),
        ],
        bump = pool.bump,
    )]
    pub pool: Box<Account<'info, CashPool>>,
    /// Its sale-stage pause stops held sales too.
    #[account(
        seeds = [LIQUIDATION_POLICY_SEED, vega_state.key().as_ref(), pool.key().as_ref()],
        bump = policy.bump,
    )]
    pub policy: Box<Account<'info, LiquidationPolicy>>,
    /// The trader whose units are sold. It does not sign.
    #[account(
        seeds = [
            TRADER_SEED,
            trader_account.owner.as_ref(),
            &trader_account.account_index.to_le_bytes(),
        ],
        bump = trader_account.bump,
    )]
    pub trader_account: Box<Account<'info, TraderAccount>>,
    /// The trader's cross cash, credited with the trader's part.
    #[account(
        mut,
        seeds = [FUNDING_CASH_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump = cash.bump,
    )]
    pub cash: Box<Account<'info, FundingCash>>,
    /// CHECK: the trader's funding portfolio, bound by `bind_settlement`.
    pub portfolio: UncheckedAccount<'info>,
    /// CHECK: the portfolio's compartment carry companion, bound by
    /// `bind_settlement`.
    pub compartment: UncheckedAccount<'info>,
    /// CHECK: the trader's settlement account, bound by `bind_settlement`;
    /// its recorded loss follows what the trader's part paid.
    #[account(mut)]
    pub settlement: UncheckedAccount<'info>,
    /// CHECK: the pool's settlement ledger, bound by `bind_settlement`.
    #[account(mut)]
    pub settlement_ledger: UncheckedAccount<'info>,
    /// The event's held claim, paid down by the sale; its address is checked
    /// in the handler.
    #[account(mut)]
    pub held_claim: Box<Account<'info, HeldClaim>>,
    /// The event's record of `mint`; its address is checked in the handler.
    #[account(mut)]
    pub recovered: Box<Account<'info, RecoveredCollateral>>,
    /// The mint's recovery ledger; it signs the transfer out of its vault.
    #[account(mut)]
    pub recovery: Box<Account<'info, CollateralRecovery>>,
    /// CHECK: the ledger's token vault; mint, owner and address checked in
    /// the handler.
    #[account(mut)]
    pub recovery_vault: UncheckedAccount<'info>,
    /// The registry entry of `mint`: price account, decimals, token program.
    #[account(
        seeds = [COLLATERAL_ASSET_SEED, vega_state.key().as_ref(), mint.as_ref()],
        bump = collateral_asset.bump,
    )]
    pub collateral_asset: Box<Account<'info, CollateralAsset>>,
    /// CHECK: the entry's price account, bound by `read_price`.
    pub collateral_oracle: UncheckedAccount<'info>,
    /// CHECK: the entry's mint; owner and decimals checked in the handler.
    #[account(
        address = mint @ CollateralError::CollateralBinding,
    )]
    pub collateral_mint: UncheckedAccount<'info>,
    /// CHECK: the entry's token program (classic SPL Token), USDaf's too.
    #[account(
        address = collateral_asset.token_program @ VegaError::InvalidTokenProgram,
        executable,
    )]
    pub token_program: UncheckedAccount<'info>,
    /// Pays the USDaf and receives the units.
    #[account(mut)]
    pub buyer: Signer<'info>,
    /// CHECK: the buyer's USDaf token account (checked in the handler).
    #[account(mut)]
    pub buyer_settlement: UncheckedAccount<'info>,
    /// CHECK: the buyer's token account of `mint` (checked in the handler).
    #[account(mut)]
    pub buyer_collateral: UncheckedAccount<'info>,
    /// CHECK: the pool's USDaf vault, owned by the vault authority.
    #[account(
        mut,
        address = pool.vault_token_account @ FundingAdmissionError::Binding,
    )]
    pub settlement_vault: UncheckedAccount<'info>,
    /// CHECK: the root's settlement mint.
    #[account(
        address = vega_state.settlement_mint @ FundingAdmissionError::Binding,
    )]
    pub settlement_mint: UncheckedAccount<'info>,
    /// The USDaf registry entry: its freeze-authority screen applies to the
    /// payment as to a deposit.
    #[account(
        seeds = [
            COLLATERAL_ASSET_SEED,
            vega_state.key().as_ref(),
            settlement_mint.key().as_ref(),
        ],
        bump = settlement_asset.bump,
    )]
    pub settlement_asset: Box<Account<'info, CollateralAsset>>,
    /// USDaf's custody mirror.
    #[account(
        mut,
        seeds = [VAULT_LEDGER_SEED, settlement_mint.key().as_ref()],
        bump = vault_ledger.bump,
        constraint = vault_ledger.vega_state == vega_state.key()
            @ FundingAdmissionError::Binding,
        constraint = vault_ledger.mint == settlement_mint.key()
            @ FundingAdmissionError::Binding,
        constraint = vault_ledger.vault_authority == vault_authority.key()
            @ FundingAdmissionError::Binding,
    )]
    pub vault_ledger: Box<Account<'info, VaultLedger>>,
    /// CHECK: canonical PDA that owns Vega's vaults, signs the insurance
    /// transfer and approves the lenders' repayment.
    #[account(
        seeds = [VAULT_AUTHORITY_SEED],
        bump,
    )]
    pub vault_authority: UncheckedAccount<'info>,
    /// CHECK: Vega's data-less PDA that signs the CPI.
    #[account(
        seeds = [VEGA_LIQUIDITY_CALLER_SEED],
        bump,
    )]
    pub liquidity_caller: UncheckedAccount<'info>,
    /// CHECK: the vega-liquidity program of this build.
    #[account(
        address = vega_liquidity::ID @ SettlementError::LiquidityBinding,
        executable,
    )]
    pub liquidity_program: UncheckedAccount<'info>,
    /// CHECK: vega-liquidity's config, checked by `debt_margin::load_config`.
    pub liquidity_config: UncheckedAccount<'info>,
    /// The settlement rate the payment converts at and the claim's dues are
    /// paid at: a held sale reduces risk and runs in Alarm at the (lower) read
    /// (the buyer pays more shares); a Broken reading refuses
    /// (`SettlementRateUnavailable`).
    pub rate: SettlementRateAccounts<'info>,
}

/// The remaining accounts by role, in this order (module docs). They are
/// passed here rather than named in the context, whose account checks
/// already fill the SBF stack frame.
struct Tail<'a, 'info> {
    buyer_record: &'a AccountInfo<'info>,
    fund: &'a AccountInfo<'info>,
    fund_vault: &'a AccountInfo<'info>,
    debt_pool: &'a AccountInfo<'info>,
    pool_vault: &'a AccountInfo<'info>,
    pull: &'a AccountInfo<'info>,
    record: &'a AccountInfo<'info>,
    rent_payer: &'a AccountInfo<'info>,
    auction_market: &'a AccountInfo<'info>,
}

/// Exactly the nine remaining accounts (`DebtAccountsMismatch`).
fn split_tail<'a, 'info>(remaining: &'a [AccountInfo<'info>]) -> Result<Tail<'a, 'info>> {
    let [buyer_record, fund, fund_vault, debt_pool, pool_vault, pull, record, rent_payer, auction_market] =
        remaining
    else {
        return err!(SettlementError::DebtAccountsMismatch);
    };
    Ok(Tail {
        buyer_record,
        fund,
        fund_vault,
        debt_pool,
        pool_vault,
        pull,
        record,
        rent_payer,
        auction_market,
    })
}

/// Token balances read before the transfers, so each can be measured.
struct Before {
    settlement_vault: u64,
    buyer_settlement: u64,
    recovery_vault: u64,
    buyer_collateral: u64,
}

/// Buys `quantity` raw held units of `mint` from the event `event_seq`'s
/// record for at most `max_payment` sUSDaf share atoms. See the module docs.
pub fn buy_held_collateral<'info>(
    ctx: Context<'_, '_, '_, 'info, BuyHeldCollateral<'info>>,
    epoch: u64,
    event_seq: u64,
    mint: Pubkey,
    quantity: u64,
    max_payment: u64,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let remaining = ctx.remaining_accounts;
    let vault_bump = ctx.bumps.vault_authority;
    let caller_bump = ctx.bumps.liquidity_caller;
    let a = ctx.accounts;
    let root = a.vega_state.key();
    let pool = a.pool.key();
    let trader = a.trader_account.key();
    a.pool.require_binding(epoch, &root)?;
    require!(
        a.config.version == PROTOCOL_CONFIG_VERSION
            && a.policy.pool == pool
            && a.trader_account.vega_state == root
            && a.pool.vault_ledger == a.vault_ledger.key(),
        ClearingError::Binding
    );
    require_cash(&a.cash, &pool, epoch, &trader)?;
    require!(!a.vega_state.global_pause, VegaError::Paused);
    require!(
        a.policy.pause_bits & PAUSE_SALE_STAGE == 0,
        LiquidationError::StagePaused
    );
    let settlement_mint = a.vega_state.settlement_mint;
    let liquidity = debt_margin::load_config(&a.liquidity_config, &settlement_mint)?;
    require!(
        liquidity.vega_caller == a.liquidity_caller.key(),
        SettlementError::LiquidityBinding
    );
    liquidity.require_auction_open()?;
    let now = Clock::get()?.unix_timestamp;
    require_held_window(&a.cash, event_seq, now)?;
    bind_held_claim(
        &a.held_claim.key(),
        &a.held_claim,
        &pool,
        &trader,
        event_seq,
    )?;
    bind_record(
        &a.recovered.key(),
        &a.recovered,
        &pool,
        &trader,
        event_seq,
        &mint,
    )?;
    require_held_units(&a.recovered)?;
    require!(
        a.recovered.sale_open(),
        LiquidationRecoveryError::HeldSaleNotOpen
    );
    require!(quantity > 0, VegaError::ZeroAmount);
    let tail = split_tail(remaining)?;
    let before = check_tokens(a, &tail, &mint)?;
    crate::state::restriction::require_unrestricted(tail.buyer_record, &a.buyer.key())?;
    let line = check_repay_accounts(&repay_accounts(a, &tail), &settlement_mint)?;
    let fund_authority =
        bind_pool_insurance_fund(tail.fund, tail.fund_vault, &pool, &settlement_mint)?.authority;
    let mut bound = bind_settlement(
        pool,
        epoch,
        trader,
        &a.portfolio,
        &a.compartment,
        &a.settlement,
        &a.settlement_ledger,
    )?;

    require_market_enabled(tail.auction_market, &mint)?;
    // Alarm runs at the (lower) read: the buyer pays more shares. Broken
    // waits (`SettlementRateUnavailable`).
    let read = a.rate.read(&root)?;
    let rate = read.protective()?;
    let record = &a.recovered;
    let index = read_price(&a.collateral_asset, &a.collateral_oracle)?;
    let start = held_curve_start(
        record.sale_opened_ts,
        liquidity.auctions_resumed_ts,
        // Vega's global pause, or a recorded Broken stretch: both stop
        // every buyer.
        a.vega_state
            .global_unpaused_ts
            .max(read.blocks.unblocked_ts(false, now)),
        a.policy.sale_unpaused_ts,
        a.cash.unblocked_ts(now),
        now,
    );
    let discount = discount_bps(
        start,
        now,
        record.sale_max_discount_bps,
        record.sale_ramp_secs,
        record.sale_haircut_bps,
    );
    let unit = unit_price_6dec(index.price, discount)?;
    // The price is USD; the buyer pays `ceil(cost / R)` whole share atoms,
    // bounded by `max_payment` (share atoms).
    let cost = cost_atoms(quantity, unit, record.sale_decimals)?;
    let payment = payment_shares(cost, rate)?;
    require!(
        payment <= max_payment,
        CollateralAuctionError::SlippageExceeded
    );
    let owed = a.held_claim.owed_now(line.lender_loss_recorded)?;
    require_held_quantity(quantity, owed, record.units, unit, record.sale_decimals)?;

    exchange(a, &before, &mint, quantity, payment)?;
    a.recovery.record_out(quantity)?;
    let split = a.held_claim.take_sale(payment, line.lender_loss_recorded, rate)?;
    pay_claimants(
        a,
        &tail,
        &line,
        &split,
        fund_authority,
        vault_bump,
        caller_bump,
    )?;
    let carry = bound.carry.as_ref().map(|c| &c.isolated_carry);
    // The trader's share atoms stay in Vega's vault as its own: the mirror
    // and its bucket rise by them, and the bucket normalises at the rate (a
    // USD loss takes `ceil(L / R)` of them).
    if split.trader > 0 {
        credit_shares_from_custody(&mut a.cash, &mut a.pool, &mut a.vault_ledger, split.trader, rate)?;
    }
    let loss = trader_loss(
        a.cash.bucket().view(rate)?,
        a.cash.carry,
        &bound.portfolio,
        carry,
        None,
    )?;
    bound.settlement.reconcile_loss(&mut bound.ledger, loss)?;
    store_owned(&a.settlement, &*bound.settlement)?;
    store_owned(&a.settlement_ledger, &*bound.ledger)?;
    if a.recovered.sell_out(quantity, cost)? {
        a.held_claim.record_emptied()?;
    }
    let c = &a.held_claim;
    emit!(HeldCollateralSold {
        trader_account: trader,
        pool,
        event_seq,
        mint,
        buyer: a.buyer.key(),
        quantity,
        payment: cost,
        unit_price: unit,
        discount_bps: discount,
        insurance: split.insurance,
        lenders: split.lenders,
        adl_cover: split.adl_cover,
        trader: atoms_value(split.trader, rate)?,
        units_left: a.recovered.units,
        insurance_owed: c.insurance_owed,
        lender_owed: c.lender_owed,
        adl_owed: c.adl_owed,
        payment_shares: payment,
        insurance_shares: split.insurance_atoms,
        lenders_shares: split.lenders,
        adl_cover_shares: split.adl_cover_atoms,
        trader_shares: split.trader,
        rate,
        rate_state: read.state_code(),
    });
    Ok(())
}

/// The mint's auction market, at its canonical vega-liquidity address
/// (`LiquidityBinding`), exists and is enabled (`MintStillUnsellable`): an
/// operator who disables it stops held sales of the mint as well as lots.
fn require_market_enabled(market: &AccountInfo, mint: &Pubkey) -> Result<()> {
    require!(
        bound_market(market, mint, true)?.is_some_and(|m| m.enabled),
        LiquidationRecoveryError::MintStillUnsellable
    );
    Ok(())
}

/// The repayment's accounts.
fn repay_accounts<'a, 'info>(
    a: &'a BuyHeldCollateral<'info>,
    t: &Tail<'a, 'info>,
) -> RepayAccounts<'a, 'info> {
    RepayAccounts {
        program: &a.liquidity_program,
        caller: &a.liquidity_caller,
        config: &a.liquidity_config,
        debt_pool: t.debt_pool,
        pool_vault: t.pool_vault,
        pull: t.pull,
        record: t.record,
        rent_payer: t.rent_payer,
        trader_account: a.trader_account.as_ref().as_ref(),
        vega_settlement_vault: &a.settlement_vault,
        settlement_mint: &a.settlement_mint,
        token_program: &a.token_program,
        vault_authority: &a.vault_authority,
    }
}

/// The token side, checked before anything moves: the entry is this root's
/// and `mint`'s, not USDaf; the mint belongs to the entry's token program
/// with its decimals; the recovery ledger and its vault are the mint's;
/// USDaf's entry screen as for a deposit; the buyer's accounts are not
/// Vega's vaults; the four token accounts of the right mint and owner; each
/// vault holds at least its mirror and USDaf carries no other claim.
#[inline(never)]
fn check_tokens(a: &BuyHeldCollateral, t: &Tail, mint: &Pubkey) -> Result<Box<Before>> {
    let root = a.vega_state.key();
    let asset = &a.collateral_asset;
    let tp = a.token_program.key();
    require!(
        asset.vega_state == root && asset.mint == *mint && *mint != a.vega_state.settlement_mint,
        CollateralError::CollateralBinding
    );
    // One token program moves both USDaf and the units, and every amount is
    // measured on both sides; classic SPL Token only, as for the return.
    require_keys_eq!(
        tp,
        spl::SPL_TOKEN_PROGRAM_ID,
        VegaError::InvalidTokenProgram
    );
    require!(
        a.recovered.sale_decimals == asset.decimals,
        CollateralError::CollateralBinding
    );
    require_keys_eq!(*a.collateral_mint.owner, tp, CollateralError::InvalidMint);
    check_mint_decimals(&a.collateral_mint.try_borrow_data()?, asset.decimals)?;
    let recovery_vault = bind_recovery(
        &a.recovery.key(),
        &a.recovery,
        &a.recovery_vault,
        &root,
        mint,
        &tp,
    )?;
    require_settlement_asset(
        &a.settlement_asset,
        root,
        a.vega_state.settlement_mint,
        a.pool.vault_token_account,
        &a.settlement_mint,
        &a.token_program,
        true,
    )?;
    require!(
        a.settlement_asset.decimals == SETTLEMENT_DECIMALS,
        CollateralError::InvalidMintDecimals
    );
    // Owners differ (the buyer cannot sign as a vault's owner), so this is a
    // backstop that names the aliasing.
    require!(
        a.buyer_settlement.key() != a.settlement_vault.key()
            && a.buyer_collateral.key() != a.recovery_vault.key()
            && a.buyer_settlement.key() != t.fund_vault.key(),
        CollateralError::CollateralBinding
    );
    let usdaf = a.settlement_mint.key();
    let (authority, buyer) = (a.vault_authority.key(), a.buyer.key());
    let before = Box::new(Before {
        settlement_vault: token_amount(&a.settlement_vault, &tp, usdaf, authority)?,
        buyer_settlement: token_amount(&a.buyer_settlement, &tp, usdaf, buyer)?,
        recovery_vault,
        buyer_collateral: token_amount(&a.buyer_collateral, &tp, *mint, buyer)?,
    });
    require!(
        before.recovery_vault >= a.recovery.total_units
            && before.settlement_vault >= a.vault_ledger.total_deposited,
        SettlementError::CustodyMismatch
    );
    require!(
        a.vault_ledger.total_locked == 0
            && a.vault_ledger.total_claimed == a.vault_ledger.total_deposited,
        FundingAdmissionError::Obligations
    );
    Ok(before)
}

/// Both transfers, each measured on both sides: exactly `payment` USDaf from
/// the buyer into Vega's vault, and exactly `quantity` units from the
/// recovery vault to the buyer, signed by the recovery ledger
/// (`CustodyMismatch`). Moves only `quantity`: a donation to the recovery
/// vault stays there.
#[inline(never)]
fn exchange(
    a: &BuyHeldCollateral,
    before: &Before,
    mint: &Pubkey,
    quantity: u64,
    payment: u64,
) -> Result<()> {
    let tp = a.token_program.key();
    let buyer = a.buyer.key();
    take_buyer_payment(
        &BuyerPayment {
            token_program: &a.token_program.to_account_info(),
            buyer_settlement: &a.buyer_settlement.to_account_info(),
            settlement_mint: &a.settlement_mint.to_account_info(),
            vault: &a.settlement_vault.to_account_info(),
            buyer: &a.buyer.to_account_info(),
            vault_authority: a.vault_authority.key(),
            buyer_before: before.buyer_settlement,
            vault_before: before.settlement_vault,
        },
        payment,
    )?;
    let root = a.vega_state.key();
    let bump = [a.recovery.bump];
    let seeds: &[&[u8]] = &[
        COLLATERAL_RECOVERY_SEED,
        root.as_ref(),
        mint.as_ref(),
        &bump,
    ];
    spl::transfer_checked_signed_by(
        &a.token_program.to_account_info(),
        &a.recovery_vault.to_account_info(),
        &a.collateral_mint.to_account_info(),
        &a.buyer_collateral.to_account_info(),
        &a.recovery.to_account_info(),
        quantity,
        a.collateral_asset.decimals,
        seeds,
    )?;
    let ledger = a.recovery.key();
    require!(
        Some(token_amount(&a.recovery_vault, &tp, *mint, ledger)?)
            == before.recovery_vault.checked_sub(quantity)
            && Some(token_amount(&a.buyer_collateral, &tp, *mint, buyer)?)
                == before.buyer_collateral.checked_add(quantity),
        SettlementError::CustodyMismatch
    );
    Ok(())
}

/// Pays the claimants out of Vega's vault, in the same instruction as the
/// purchase: the insurance fund's part and the loss-ADL cover into the
/// insurance vault, booked as the fund's repayment; the lenders' part into
/// the debt pool by `recover_lender_loss` (measured, `RepayMismatch`).
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn pay_claimants<'info>(
    a: &BuyHeldCollateral<'info>,
    t: &Tail<'_, 'info>,
    line: &RepayLine,
    split: &HeldSaleSplit,
    fund_authority: Pubkey,
    vault_bump: u8,
    caller_bump: u8,
) -> Result<()> {
    let repay = repay_accounts(a, t);
    let to_fund = split.to_insurance()?;
    if to_fund > 0 {
        transfer_to_insurance_vault(
            &repay.auction_fee_accounts(),
            t.fund_vault,
            fund_authority,
            to_fund,
            vault_bump,
        )?;
        let fund_ai = t.fund;
        let mut fund = InsuranceFund::try_deserialize(&mut fund_ai.try_borrow_data()?.as_ref())?;
        fund.credit_repayment(to_fund)?;
        store_owned(fund_ai, &fund)?;
    }
    if split.lenders > 0 {
        require!(line.record_exists, SettlementError::LiquidityBinding);
        let cpi = LotCpi {
            program: &a.liquidity_program,
            config: &a.liquidity_config,
            caller: &a.liquidity_caller,
            caller_bump,
        };
        pay_lender_loss(&repay, &cpi, split.lenders, vault_bump)?;
    }
    Ok(())
}
