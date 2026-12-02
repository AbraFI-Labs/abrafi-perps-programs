//! `buy_collateral_lot`: any buyer takes units of an open lot of a trader's
//! collateral for sUSDaf, in one atomic exchange. The buyer's sUSDaf goes
//! into Vega's settlement vault and the units leave Vega's collateral vault to the
//! buyer in the same instruction as vega-liquidity's record of the fill
//! (`fill_lot`, by CPI), so either everything happens or nothing does.
//!
//! The price is the lot's own: the collateral's oracle index, read here from
//! the registry entry's vega-oracle feed (fresh and within confidence, else
//! `AuctionPriceUnavailable`), less the lot's discount at this moment, using
//! the same `auction_math` vega-liquidity re-checks; buyer and keeper never
//! supply a price. The discount runs from the curve's start
//! (`lot_curve_start`): the lot's opening, or the end of a block on every
//! buyer (vega-liquidity's pause, Vega's global pause, or a recorded
//! settlement-rate block the lot waits for; Vega passes the later of its own
//! two to `fill_lot`). The price is USD (`cost`, what vega-liquidity
//! records); the buyer pays `ceil(cost / R)` whole sUSDaf share atoms at the
//! instruction's settlement rate `R` (`sale_shares::payment_shares`), and
//! bounds what it pays with `max_payment` (share atoms). A forced or
//! liquidation lot runs in Alarm at the (lower) read, so the buyer pays more
//! shares; a voluntary lot needs a Valid reading (`SettlementRateAlarm`); a
//! Broken reading refuses every purchase (`SettlementRateUnavailable`).
//!
//! The payment is the trader's: its shares are credited to the trader's
//! bucket as a deposit's are, and the bucket normalises at `R`, so it first
//! pays any pending USD loss (`ceil(L / R)` shares). Then:
//!
//! - a forced uncovered-loss lot pays its sale fees from the rest, leaves
//!   what is left as the trader's shares (the overshoot of the last unit
//!   sold) and does not repay the line. It sells only while
//!   the trader still has a cross loss (the loss the cover covers and the
//!   proceeds can pay), and never more than that loss (or the rest of the
//!   target, whichever is smaller) still needs (`SaleNotRequired`): a loss
//!   paid meanwhile by a deposit ends the sale;
//! - a voluntary lot repays the credit line from the rest of this payment,
//!   by the same repayment a deposit makes (reservation fee,
//!   interest, principal; never paused).
//!
//! Either way the credit line's debt must stay covered: the haircut value
//! of the collateral the trader still holds after the sale must be at least
//! what the line owes after it (`WouldUnsecureDebt`). A voluntary sale also
//! passes when the debt was already short of its cover and the sale does
//! not widen that gap (`debt_stays_secured`). The collateral is valued as
//! margin values it, each mint capped at its share (`held_value`). And a
//! voluntary purchase must pay at least the haircut value of the units it
//! takes, at the lower of the lot's snapshot haircut and the entry's
//! current one (`PostSaleHealth`), so a sale never lowers the trader's
//! health; the discount is clamped at the snapshot haircut, so this fails
//! only if the entry's haircut was lowered after the lot opened. Any owner
//! may open a voluntary sale, healthy or not.
//!
//! The USDaf entry's freeze-authority screen applies as for a deposit; its
//! status and caps do not (the proceeds convert the trader's own collateral,
//! and a forced sale must not stall on a deposit cap). Neither the soft
//! pause nor vega-liquidity's debt pauses stop a purchase: it only reduces
//! risk.
//!
//! A wallet the Vega compliance program restricts cannot buy any lot
//! (`WalletRestricted`); its registry record address is the first remaining
//! account. A voluntary lot is the seller's own trade, so it cannot be
//! bought while the seller is restricted either (`WalletRestricted`; the
//! seller's record is the second remaining account). A forced or liquidation
//! lot is bought whatever its seller's status, so its loss is paid.
//!
//! A liquidation lot (`ForcedLiquidation`, bound to the trader's event)
//! pays the event's waterfall instead, with its own remaining accounts and
//! completion rule: see `liquidation_sale`. When the lot has sold all its units or raised its
//! target, or an uncovered-loss lot's purchase has paid the trader's cross
//! loss, the units still locked are released and the lot is closed
//! (`close_lot`, rent to the payer recorded at opening). An entry the sale
//! empties is dropped and its rent goes to the trader account's owner.
//!
//! Remaining accounts: first, always, the buyer's Vega compliance record
//! address `["restriction", buyer]` under the Vega compliance program (it need not
//! exist: no record is an unrestricted wallet; another address or a malformed
//! record is `RestrictionBinding`). For a voluntary lot only, the seller's
//! (`owner`'s) record address `["restriction", owner]` follows, checked the
//! same way. They are passed here rather than named in the context, whose
//! account checks already fill the SBF stack frame. Then,
//! only while the trader's debt marker
//! (`FundingCollateral::has_debt`) is set, so a buyer cannot leave them out:
//! one (`CollateralAsset`, price account) pair per other mint the trader
//! holds, sorted by mint; then, for a voluntary lot, the debt pool
//! (writable), its vault (writable), its repay pull authority, the trader's
//! line record (writable) and that record's rent payer (writable), as the
//! deposit's repayment takes them; for an uncovered-loss lot, the debt pool
//! and the line record. Without the marker none (`DebtAccountsMismatch`).
use crate::constants::{TRADER_SEED, VAULT_AUTHORITY_SEED, VAULT_LEDGER_SEED, VEGA_STATE_SEED};
use crate::instructions::auction::liquidation_sale::{
    check_liquidation_buy, end_event_lot, liquidation_lot_done, pay_waterfall, sale_need,
    LiquidationBuy, Waterfall, WaterfallAccounts, BUY_EVENT_ACCOUNTS,
};
use crate::instructions::auction::uncovered_fees::{
    check_fee_tail, fees_due, pay_uncovered_fees, split_fee_tail, waive_fees, FeePayment,
};
use crate::instructions::auction::{take_buyer_payment, BuyerPayment};
use crate::instructions::liquidation::event_steps::store_event;
use crate::instructions::liquidation::rate_paths::credit_shares_from_custody;
use crate::instructions::settlement::rate_accounts::{
    SettlementRateAccounts, SettlementRateAccountsBumps,
    __client_accounts_settlement_rate_accounts, __cpi_client_accounts_settlement_rate_accounts,
};
use crate::math::sale_shares::{atoms_value, debited_atoms, payment_shares};
use crate::math::share_ledger::Normalised;
use crate::{
    clearing::BASE_SCALE,
    clearing_core::ClearingError,
    errors::{
        CollateralAuctionError, CollateralError, LiquidationError, SettlementError, VegaError,
    },
    events::{CollateralSaleKind, CollateralSold, DebtMarkerCleared},
    instructions::admin::clearing_funding_state::{
        bind_settlement, store_owned, FundingAdmissionError, CASH_POOL_SEED, FUNDING_CASH_SEED,
    },
    instructions::auction::{
        buyers_back_ts, held_value, line_debt, load_lot, lot_curve_start, read_price,
        uncovered_loss_atoms, LotCpi,
    },
    instructions::collateral::collateral_custody::{
        require_collateral_binding, require_settlement_asset, shrink_exact, token_amount,
    },
    instructions::collateral::collateral_value::{quote_at, read_quotes, CollateralQuote},
    instructions::debt::{
        debt_margin,
        deposit_repay::{
            book_repayment, check_repay_accounts, repay_amount, repay_line, Repaid, RepayAccounts,
            RepayLine,
        },
    },
    math::clearing_funding::FundingCashState,
    spl,
    state::{
        check_mint_decimals,
        funding::{CashPool, FundingCash},
        trader_loss, CollateralAsset, FundingCollateral, TraderAccount, VaultLedger, VegaState,
        COLLATERAL_ASSET_SEED, FUNDING_COLLATERAL_SEED, MAX_BPS, MAX_COLLATERAL_DECIMALS,
    },
};
use anchor_lang::prelude::*;
use vega_liquidity::auction_math::{cost_atoms, discount_bps, need_quantity, unit_price_6dec};
use vega_liquidity::constants::{
    AUCTION_MARKET_SEED, COLLATERAL_LOT_SEED, INTERFACE_VERSION, SETTLEMENT_DECIMALS,
    VEGA_LIQUIDITY_CALLER_SEED,
};
use vega_liquidity::instructions::FillLotArgs;
use vega_liquidity::state::{AuctionMarket, CollateralLot, LotCloseReason, LotKind};

/// USDaf's decimals: the settlement entry's precision, the scale of
/// `BASE_SCALE`.

/// Debt accounts a voluntary purchase takes after the pairs while the
/// marker is set (the repayment's), and an uncovered-loss purchase.
const VOLUNTARY_DEBT_ACCOUNTS: usize = 5;
const FORCED_DEBT_ACCOUNTS: usize = 2;

#[derive(Accounts)]
pub struct BuyCollateralLot<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump = vega_state.bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    /// The cash pool: its aggregate cash follows the proceeds.
    #[account(
        mut,
        seeds = [CASH_POOL_SEED, vega_state.key().as_ref(), vega_state.settlement_mint.as_ref(), &pool.epoch.to_le_bytes()],
        bump = pool.bump,
    )]
    pub pool: Box<Account<'info, CashPool>>,
    /// The seller. It does not sign: a purchase needs no trader signature.
    #[account(
        seeds = [TRADER_SEED, trader_account.owner.as_ref(), &trader_account.account_index.to_le_bytes()],
        bump = trader_account.bump,
    )]
    pub trader_account: Box<Account<'info, TraderAccount>>,
    /// CHECK: the trader account's owner, who paid for the collateral list's
    /// entries; receives the rent of an entry the sale empties.
    #[account(
        mut,
        address = trader_account.owner @ VegaError::Unauthorized,
    )]
    pub owner: UncheckedAccount<'info>,
    /// The trader's cross cash, credited with the payment.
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
    /// its recorded loss follows what the proceeds paid.
    #[account(mut)]
    pub settlement: UncheckedAccount<'info>,
    /// CHECK: the pool's settlement ledger, bound by `bind_settlement`.
    #[account(mut)]
    pub settlement_ledger: UncheckedAccount<'info>,
    /// The trader's collateral list: the sold units and their lock leave it.
    #[account(
        mut,
        seeds = [FUNDING_COLLATERAL_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump = funding_collateral.bump,
    )]
    pub funding_collateral: Box<Account<'info, FundingCollateral>>,
    /// The registry entry of the lot's mint: oracle binding, haircut, vault
    /// and the custody mirror the sold units leave.
    #[account(
        mut,
        seeds = [COLLATERAL_ASSET_SEED, vega_state.key().as_ref(), collateral_mint.key().as_ref()],
        bump = collateral_asset.bump,
    )]
    pub collateral_asset: Box<Account<'info, CollateralAsset>>,
    /// CHECK: the entry's price account, bound by `require_fresh_oracle`.
    pub collateral_oracle: UncheckedAccount<'info>,
    /// CHECK: the lot's mint (the entry and the lot are derived from it);
    /// owner and decimals checked in the handler.
    pub collateral_mint: UncheckedAccount<'info>,
    /// CHECK: the entry's vault, owned by the vault authority (checked in
    /// the handler).
    #[account(
        mut,
        address = collateral_asset.vault @ CollateralError::CollateralBinding,
    )]
    pub collateral_vault: UncheckedAccount<'info>,
    /// CHECK: canonical PDA that owns both vaults, signs the collateral
    /// transfer and approves the repayment.
    #[account(
        seeds = [VAULT_AUTHORITY_SEED],
        bump,
    )]
    pub vault_authority: UncheckedAccount<'info>,
    /// CHECK: the entry's token program (registry entries are classic SPL
    /// Token only); both transfers use it, and it must be the auction
    /// market's and USDaf's too.
    #[account(
        address = collateral_asset.token_program @ VegaError::InvalidTokenProgram,
        executable,
    )]
    pub token_program: UncheckedAccount<'info>,
    /// Pays the USDaf and receives the units.
    #[account(mut)]
    pub buyer: Signer<'info>,
    /// CHECK: the buyer's USDaf token account (owner, mint, state checked in
    /// the handler).
    #[account(mut)]
    pub buyer_settlement: UncheckedAccount<'info>,
    /// CHECK: the buyer's token account of the lot's mint (checked in the
    /// handler).
    #[account(mut)]
    pub buyer_collateral: UncheckedAccount<'info>,
    /// CHECK: the pool's USDaf vault, owned by the vault authority.
    #[account(
        mut,
        address = pool.vault_token_account @ FundingAdmissionError::Binding,
    )]
    pub settlement_vault: UncheckedAccount<'info>,
    /// CHECK: the root's settlement mint.
    #[account(address = vega_state.settlement_mint @ FundingAdmissionError::Binding)]
    pub settlement_mint: UncheckedAccount<'info>,
    /// The USDaf registry entry: its freeze-authority screen applies to the
    /// payment as to a deposit (`require_settlement_asset`).
    #[account(
        seeds = [COLLATERAL_ASSET_SEED, vega_state.key().as_ref(), settlement_mint.key().as_ref()],
        bump = settlement_asset.bump,
    )]
    pub settlement_asset: Box<Account<'info, CollateralAsset>>,
    /// USDaf's custody mirror.
    #[account(
        mut,
        seeds = [VAULT_LEDGER_SEED, settlement_mint.key().as_ref()],
        bump = vault_ledger.bump,
        constraint = vault_ledger.vega_state == vega_state.key() @ FundingAdmissionError::Binding,
        constraint = vault_ledger.mint == settlement_mint.key() @ FundingAdmissionError::Binding,
        constraint = vault_ledger.vault_authority == vault_authority.key() @ FundingAdmissionError::Binding,
    )]
    pub vault_ledger: Box<Account<'info, VaultLedger>>,
    /// CHECK: Vega's data-less PDA that signs the CPIs; vega-liquidity
    /// accepts only the caller its config names (checked here too).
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
    /// CHECK: the auction market of the lot's mint, at its canonical
    /// vega-liquidity address; its token program is checked.
    #[account(
        seeds = [AUCTION_MARKET_SEED, collateral_mint.key().as_ref()],
        bump,
        seeds::program = vega_liquidity::ID,
        owner = vega_liquidity::ID @ SettlementError::LiquidityBinding,
    )]
    pub auction_market: UncheckedAccount<'info>,
    /// CHECK: the lot's canonical vega-liquidity address for this trader and
    /// mint; owner, layout, trader and mint checked by `load_lot`.
    #[account(
        mut,
        seeds = [COLLATERAL_LOT_SEED, trader_account.key().as_ref(), collateral_mint.key().as_ref()],
        bump,
        seeds::program = vega_liquidity::ID,
    )]
    pub collateral_lot: UncheckedAccount<'info>,
    /// CHECK: the payer the lot recorded at opening; gets the lot's rent
    /// back when this purchase completes it.
    #[account(mut)]
    pub lot_rent_payer: UncheckedAccount<'info>,
    /// CHECK: the seller's health snapshot address (it may hold no account).
    /// A forced purchase credits a standing snapshot at the higher of the
    /// snapshot's price and the current price for the units it takes, so
    /// the credit never overstates health. Bound to its canonical address
    /// in the handler (a seeds constraint here would overflow this
    /// context's SBF stack frame); a snapshot there of another length,
    /// layout version or pool is `SnapshotMismatch`.
    pub seller_snapshot: UncheckedAccount<'info>,
    /// The settlement rate the payment converts at (`payment_shares`), the
    /// waterfall pays at and the trader's cash is read at. A forced or
    /// liquidation lot runs in Alarm at the (lower) read, so the buyer pays
    /// more shares; a voluntary lot needs a Valid reading
    /// (`SettlementRateAlarm`); a Broken reading refuses every purchase
    /// (`SettlementRateUnavailable`).
    pub rate: SettlementRateAccounts<'info>,
}

/// Token balances read before the transfers, so each can be measured.
struct Before {
    settlement_vault: u64,
    buyer_settlement: u64,
    collateral_vault: u64,
    buyer_collateral: u64,
}

/// Buys `quantity` raw units of the open lot `lot_id` for at most
/// `max_payment` sUSDaf share atoms. See the module docs.
///
/// Checks, in order (nothing is written or moved before the CPI `fill_lot`):
/// funding domain; global pause (`Paused`); supported root (`Unsupported`);
/// pool of `epoch`, trader, collateral list and registry entry bound, and
/// the mint not USDaf (`Binding`, `CollateralBinding`,
/// `SettlementAssetRoute`); cash bound (`Binding`); `quantity` above 0
/// (`ZeroAmount`); vega-liquidity's config canonical and naming Vega's
/// caller, a lot of this trader and mint at the address, its rent payer
/// passed, its decimals the entry's, the entry's lock equal to the lot's
/// unsold units (`LiquidityBinding`); for a liquidation lot its own
/// accounts and limits (`liquidation_sale`); the buyer's vega-compliance
/// record address (the first remaining account) and a readable record
/// (`RestrictionBinding`) and the buyer not restricted (`WalletRestricted`);
/// for a voluntary lot, the same for the seller's record (the second);
/// the market's token program the entry's
/// (`LiquidityBinding`); the lot's mint of that program with its decimals
/// (`InvalidMint`, `InvalidMintDecimals`); the USDaf entry's screen (the
/// deposit's errors, a changed freeze authority included); the buyer's
/// accounts not Vega's vaults (`CollateralBinding`); the four token
/// accounts of that program, initialised (not frozen), of the right mint
/// and owner (`InvalidTokenAccount`, `TokenMintMismatch`,
/// `VaultAuthorityMismatch`); both vaults hold their custody mirrors and
/// USDaf has no other claims (`CustodyMismatch`, `Obligations`); the
/// settlement rate (`RateSourceInvalid`; `SettlementRateUnavailable` while
/// Broken; `SettlementRateAlarm` in Alarm for a voluntary lot); the price
/// usable now (`AuctionPriceUnavailable`); `ceil(cost / R) <= max_payment`
/// (`SlippageExceeded`); settlement accounts bound (`SettlementBinding`);
/// the debt accounts (`DebtAccountsMismatch`, `Dependencies`, the
/// repayment's `LiquidityBinding`); for an uncovered-loss lot, a loss still
/// open and `quantity` within what it needs (`SaleNotRequired`). Then
/// `fill_lot` (lot id, quantity and target rules, expiry, limit price, its
/// pauses and flag: its own codes; there is no minimum fill), the
/// ledger, both measured transfers (`CustodyMismatch`), the proceeds and
/// the repayment, the post-sale checks (`PostSaleHealth`,
/// `WouldUnsecureDebt`), completion and `CollateralSold`.
pub fn buy_collateral_lot<'info>(
    ctx: Context<'_, '_, '_, 'info, BuyCollateralLot<'info>>,
    epoch: u64,
    lot_id: u64,
    quantity: u64,
    max_payment: u64,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let a = ctx.accounts;
    require!(!a.vega_state.global_pause, VegaError::Paused);
    require_collateral_binding(
        &a.vega_state,
        &a.pool,
        &a.trader_account,
        a.owner.key(),
        &a.funding_collateral,
        &a.collateral_asset,
        epoch,
    )?;
    let (pool, trader) = (a.pool.key(), a.trader_account.key());
    require!(
        a.cash.version == crate::state::funding::FUNDING_CASH_VERSION
            && a.cash.units == 1
            && a.cash.epoch == epoch
            && a.cash.pool == pool
            && a.cash.trader_account == trader
            && a.pool.vault_ledger == a.vault_ledger.key(),
        FundingAdmissionError::Binding
    );
    require!(quantity > 0, VegaError::ZeroAmount);
    let mint = a.collateral_mint.key();
    let config = debt_margin::load_config(&a.liquidity_config, &a.vega_state.settlement_mint)?;
    require!(
        config.vega_caller == a.liquidity_caller.key(),
        SettlementError::LiquidityBinding
    );
    let lot = load_lot(&a.collateral_lot, &trader, &mint)?
        .ok_or_else(|| error!(SettlementError::LiquidityBinding))?;
    require!(
        a.lot_rent_payer.key() == lot.rent_payer
            && lot.collateral_decimals == a.collateral_asset.decimals,
        SettlementError::LiquidityBinding
    );
    require_lock_matches(&a.funding_collateral, &mint, &lot)?;
    // A voluntary lot is the seller's own order: while the seller is held
    // for liquidation (or locked in an event) it cannot fill, so a stream of
    // purchases cannot keep the seller's snapshot moving. Forced lots sell.
    if lot.kind == LotKind::Voluntary {
        a.cash.require_not_held(Clock::get()?.unix_timestamp)?;
    }
    // A restricted wallet buys nothing, whatever the lot. A voluntary lot is
    // the seller's own trade, so a restricted seller's lot cannot be bought
    // either (its record follows the buyer's); a forced lot sells whatever
    // the seller's status, so its loss is paid.
    let (_, mut remaining) = crate::instructions::auction::require_unrestricted_wallet(
        ctx.remaining_accounts,
        &a.buyer.key(),
    )?;
    if lot.kind == LotKind::Voluntary {
        (_, remaining) =
            crate::instructions::auction::require_unrestricted_wallet(remaining, &a.owner.key())?;
    }
    let before = check_tokens(a, &lot)?;
    // One reading for the whole purchase. A voluntary lot is the owner's
    // choice and waits for a Valid reading; a forced or liquidation lot
    // reduces risk and runs in Alarm at the (lower) read, so the buyer pays
    // more shares. Broken refuses both.
    let read = a.rate.read(&a.vega_state.key())?;
    let rate = if lot.kind == LotKind::Voluntary {
        read.valid()?
    } else {
        read.protective()?
    };
    let index = read_price(&a.collateral_asset, &a.collateral_oracle)?;
    let now = Clock::get()?.unix_timestamp;
    // From the curve's start, as vega-liquidity prices the fill: a pause
    // or a recorded rate block that stopped every buyer restarts it (a
    // voluntary lot waits for a Valid reading, every other lot only for a
    // usable one).
    let unblocked = read
        .blocks
        .unblocked_ts(lot.kind == LotKind::Voluntary, now);
    let start = lot_curve_start(lot.opened_ts, &config, &a.vega_state, unblocked, now);
    let discount = discount_bps(
        start,
        now,
        lot.max_discount_bps,
        lot.ramp_secs,
        lot.haircut_bps,
    );
    let unit = unit_price_6dec(index.price, discount)?;
    // The lot's price is USD (vega-liquidity records it); the buyer pays
    // `ceil(cost / R)` whole sUSDaf share atoms, bounded by `max_payment`
    // (share atoms).
    let cost = cost_atoms(quantity, unit, lot.collateral_decimals)?;
    let payment = payment_shares(cost, rate)?;
    require!(
        payment <= max_payment,
        CollateralAuctionError::SlippageExceeded
    );
    let mut bound = bind_settlement(
        pool,
        epoch,
        trader,
        &a.portfolio,
        &a.compartment,
        &a.settlement,
        &a.settlement_ledger,
    )?;
    // An uncovered-loss lot with a sale fee due passes the fee accounts
    // last; the rest of the remaining accounts keep their layout.
    let uncovered = lot.kind == LotKind::ForcedUncoveredLoss;
    let due = uncovered && fees_due(&a.cash)? > 0;
    let (remaining, fee_tail) = split_fee_tail(remaining, due)?;
    let fee_accounts = if due {
        let named: Vec<Pubkey> = a.to_account_infos().iter().map(|x| x.key()).collect();
        Some(check_fee_tail(
            &named,
            remaining,
            fee_tail,
            &pool,
            &a.vega_state.settlement_mint,
            &a.liquidity_config,
        )?)
    } else {
        None
    };
    let liquidation = lot.kind == LotKind::ForcedLiquidation;
    // A liquidation lot takes its own accounts and is not held to the
    // secured-debt rule: it sells to repay the loan the collateral does not
    // secure, which is the event's target.
    let mut liq = if liquidation {
        Some(check_liquidation(a, remaining, &lot, quantity, unit, rate)?)
    } else {
        None
    };
    let debt = if liquidation {
        None
    } else {
        check_debt_accounts(a, remaining, lot.kind, &mint)?
    };
    let carry = bound.carry.as_ref().map(|c| &c.isolated_carry);
    let loss_before = trader_loss(
        a.cash.bucket().view(rate)?,
        a.cash.carry,
        &bound.portfolio,
        carry,
        None,
    )?;
    if lot.kind == LotKind::ForcedUncoveredLoss {
        let loss = uncovered_loss_atoms(a.cash.bucket().view(rate)?, a.cash.carry)?;
        require_loss_needs(&lot, loss, fees_due(&a.cash)?, quantity, unit)?;
    }
    // The collateral and the line before the sale, at this price.
    let secured = match debt.as_ref() {
        Some(d) => Some(Secured::read(
            a,
            remaining,
            d,
            &mint,
            index.price,
            now,
            rate,
        )?),
        None => None,
    };

    let cpi = LotCpi {
        program: &a.liquidity_program,
        config: &a.liquidity_config,
        caller: &a.liquidity_caller,
        caller_bump: ctx.bumps.liquidity_caller,
    };
    cpi.fill(
        &a.collateral_lot,
        FillLotArgs {
            interface_version: INTERFACE_VERSION,
            lot_id,
            quantity,
            oracle_price_6dec: index.price,
            oracle_ts: index.publish_ts,
            buyer: a.buyer.key(),
            payment: cost,
            vega_unpaused_ts: buyers_back_ts(&a.vega_state, unblocked),
        },
    )?;
    // Before the tokens move; a later failure reverts the whole instruction.
    let shrank = a.funding_collateral.sell_from_lot(&mint, quantity)?;
    exchange(a, &before, quantity, payment, ctx.bumps.vault_authority)?;
    let credited = credit_proceeds(a, payment, rate)?;
    let loss_after = trader_loss(
        a.cash.bucket().view(rate)?,
        a.cash.carry,
        &bound.portfolio,
        carry,
        None,
    )?;
    bound
        .settlement
        .reconcile_loss(&mut bound.ledger, loss_after)?;
    // The USD loss the payment paid, whole atoms rounded up (the credit
    // only ever lowers the loss by what it added), and the share atoms it
    // took, rounded up: what is left of the payment pays the rest.
    let loss_paid = u64::try_from(
        loss_before
            .checked_sub(loss_after)
            .ok_or_else(|| error!(VegaError::MathOverflow))?
            .div_ceil(BASE_SCALE as u128),
    )
    .map_err(|_| error!(VegaError::MathOverflow))?;
    let loss_paid_shares = debited_atoms(credited.shares_debited, payment)?;
    let rest = payment
        .checked_sub(loss_paid_shares)
        .ok_or_else(|| error!(VegaError::MathOverflow))?;

    let mut fees = Waterfall::default();
    let repaid = if let Some(buy) = liq.as_mut() {
        let (split, repaid) = liquidation_waterfall(
            a,
            remaining,
            buy,
            rest,
            rate,
            ctx.bumps.vault_authority,
            ctx.bumps.liquidity_caller,
        )?;
        fees = split;
        repaid
    } else if lot.kind == LotKind::Voluntary {
        let repaid = repay_from_sale(
            a,
            remaining,
            debt.as_ref().map(|d| &d.line),
            rest,
            ctx.bumps.vault_authority,
        )?;
        // Health counts the units at the entry's current haircut, the lot's
        // discount is clamped at its snapshot haircut: the lower of the two
        // gives the higher value, so the purchase never removes more health
        // than it pays. With the haircut unchanged since the opening this
        // holds by construction (the clamp); it is reachable only when the
        // admin lowered the haircut after the lot opened.
        let haircut = lot.haircut_bps.min(a.collateral_asset.haircut_bps);
        // Compared in USD: the lot's cost (the payment's shares are worth
        // at least that).
        require!(
            cost >= haircut_value_ceil(quantity, lot.collateral_decimals, haircut, index.price)?,
            CollateralAuctionError::PostSaleHealth
        );
        repaid
    } else {
        if let Some(fee) = fee_accounts.as_ref() {
            let p = FeePayment {
                fees: fee,
                trader_account: a.trader_account.as_ref().as_ref(),
                vega_settlement_vault: &a.settlement_vault,
                settlement_mint: &a.settlement_mint,
                token_program: &a.token_program,
                vault_authority: &a.vault_authority,
                lot_cpi: LotCpi {
                    program: &a.liquidity_program,
                    config: &a.liquidity_config,
                    caller: &a.liquidity_caller,
                    caller_bump: ctx.bumps.liquidity_caller,
                },
            };
            fees = pay_uncovered_fees(
                &p,
                &mut a.cash,
                &mut a.pool,
                &mut a.vault_ledger,
                &mut a.funding_collateral,
                &mint,
                rest,
                rate,
                ctx.bumps.vault_authority,
            )?;
        }
        Repaid::default()
    };
    if let (Some(d), Some(before)) = (debt.as_ref(), secured.as_ref()) {
        let debt_after = read_line_debt(a, remaining, d, now)?;
        let h_after = held_value(
            &before.quotes,
            &a.funding_collateral.balances,
            None,
            cross_of(&a.cash, rate)?,
            debt_after,
        )?;
        require!(
            debt_stays_secured(lot.kind, before.held, before.debt, h_after, debt_after)?,
            CollateralAuctionError::WouldUnsecureDebt
        );
    }
    if let Some(buy) = liq.as_mut() {
        let paid = Paid {
            cost,
            payment,
            rate,
        };
        end_liquidation_purchase(
            a,
            remaining,
            buy,
            &mint,
            lot_id,
            &paid,
            &fees,
            &repaid,
            ctx.bumps.liquidity_caller,
        )?;
    } else {
        complete_if_done(a, &mint, lot_id, rate, ctx.bumps.liquidity_caller)?;
    }
    // A sale that emptied an entry drops it; locked proceeds of that mint
    // bring it back, so the list is resized only if it really shrank.
    let len = FundingCollateral::space(a.funding_collateral.balances.len())?;
    if shrank && len < a.funding_collateral.to_account_info().data_len() {
        shrink_exact(
            &a.funding_collateral.to_account_info(),
            &a.owner.to_account_info(),
            len,
        )?;
    }
    store_owned(&a.settlement, &*bound.settlement)?;
    store_owned(&a.settlement_ledger, &*bound.ledger)?;

    // The share atoms the trader kept, less what it owed and repaid from
    // them (the loss, the line's fee, interest and principal, a locked loan
    // part): the rest is its free shares.
    let kept_shares = forced_purchase_kept(payment, &fees)?;
    let surplus_shares = kept_shares
        .checked_sub(loss_paid_shares)
        .and_then(|v| v.checked_sub(repaid.fee_paid))
        .and_then(|v| v.checked_sub(repaid.interest_paid))
        .and_then(|v| v.checked_sub(repaid.principal_paid))
        .and_then(|v| v.checked_sub(if fees.locked { fees.loan } else { 0 }))
        .ok_or_else(|| error!(VegaError::MathOverflow))?;
    emit!(CollateralSold {
        trader_account: trader,
        mint,
        buyer: a.buyer.key(),
        quantity,
        payment: cost,
        discount_bps: discount,
        loss_paid,
        fee_paid: repaid.fee_paid,
        interest_paid: repaid.interest_paid,
        principal_paid: repaid.principal_paid,
        surplus: atoms_value(surplus_shares, rate)?,
        lot_kind: CollateralSaleKind::from(lot.kind),
        sale_liquidation_fee: fees.liquidation_fee,
        auction_fee: fees.auction_fee,
        payment_shares: payment,
        loss_paid_shares,
        surplus_shares,
        sale_liquidation_fee_shares: fees.liquidation_fee_atoms,
        rate,
        rate_state: read.state_code(),
    });
    // A voluntary purchase is the trader's own order and voids any health
    // snapshot. A forced purchase never does, so no stream of purchases can
    // void or postpone a liquidation's snapshot: the units are valued at the
    // entry's current haircut and at the higher of the snapshot's price for
    // the token and the current price (rounded against the trader); a payment
    // above that value is a credit, a payment below it (the price fell since
    // the snapshot, or the haircut was lowered after the lot opened) a debit,
    // and the snapshot's readers add the one and subtract the other. The
    // kept shares enter at this rate: the event snapshot is rebased here
    // (`end_liquidation_purchase`), so its readers revalue them; a standing
    // `HealthSnapshot` is not written by a purchase, so a fall of the rate
    // within its age is not charged on them until the next snapshot (the
    // same bound as every credit since a snapshot).
    if lot.kind == LotKind::Voluntary {
        a.cash.bump_health_seq()?;
    } else {
        let price = index
            .price
            .max(snapshot_price(&a.seller_snapshot, &trader, &pool, &mint)?);
        let value = haircut_value_ceil(
            quantity,
            lot.collateral_decimals,
            a.collateral_asset.haircut_bps,
            price,
        )?;
        let cash = crate::instructions::debt::debt_margin::atoms_to_cash;
        // Only what stays with the trader counts (an auction fee held under
        // a closed repayment path is owed all the same), valued at the rate
        // rounded down.
        let kept = atoms_value(kept_shares, rate)?;
        if kept >= value {
            a.cash.add_quote_credit(cash(kept - value)?)?;
        } else {
            a.cash.add_quote_debit(cash(value - kept)?)?;
        }
    }
    Ok(())
}

/// The token side: the market's token program is the entry's; both mints
/// belong to it with their registered decimals; the four token accounts are
/// initialised (a frozen one is refused) and of the right mint and owner;
/// the buyer's are not Vega's vaults; each vault holds at least its custody
/// mirror and USDaf carries no other claim (the deposit's rule). Returns the
/// balances the transfers are measured against.
#[inline(never)]
fn check_tokens(a: &BuyCollateralLot, lot: &CollateralLot) -> Result<Box<Before>> {
    let market = AuctionMarket::try_deserialize(&mut a.auction_market.try_borrow_data()?.as_ref())
        .map_err(|_| error!(SettlementError::LiquidityBinding))?;
    let tp = a.token_program.key();
    require!(
        market.token_program == tp && market.collateral_mint == lot.collateral_mint,
        SettlementError::LiquidityBinding
    );
    let asset = &a.collateral_asset;
    let (mint, usdaf) = (a.collateral_mint.key(), a.settlement_mint.key());
    require_keys_eq!(*a.collateral_mint.owner, tp, CollateralError::InvalidMint);
    check_mint_decimals(&a.collateral_mint.try_borrow_data()?, asset.decimals)?;
    // The deposit's screen of USDaf: entry bound to the pool's vault, its
    // token program, precision and unchanged freeze authority. Not its
    // status or caps.
    require_settlement_asset(
        &a.settlement_asset,
        a.vega_state.key(),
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
    // Owners differ (the buyer cannot sign as the vault authority), so this
    // is a backstop that names the aliasing.
    require!(
        a.buyer_settlement.key() != a.settlement_vault.key()
            && a.buyer_collateral.key() != a.collateral_vault.key(),
        CollateralError::CollateralBinding
    );
    let authority = a.vault_authority.key();
    let buyer = a.buyer.key();
    let before = Box::new(Before {
        settlement_vault: token_amount(&a.settlement_vault, &tp, usdaf, authority)?,
        buyer_settlement: token_amount(&a.buyer_settlement, &tp, usdaf, buyer)?,
        collateral_vault: token_amount(&a.collateral_vault, &tp, mint, authority)?,
        buyer_collateral: token_amount(&a.buyer_collateral, &tp, mint, buyer)?,
    });
    require!(
        before.collateral_vault >= asset.total_deposited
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

/// An uncovered-loss lot sells only while the trader still has a loss or
/// the lot still has a sale fee to raise and raised the loss itself
/// (`SaleNotRequired` once a deposit or a credit draw has paid any part of
/// the loss: the fees are then waived by the key's cancel), and only what
/// raises the smaller of that loss plus the fees due (`loss_atoms`, the
/// cross loss in whole atoms rounded up, `uncovered_loss_atoms`; `fees`)
/// and the rest of the target at this price (`SaleNotRequired` beyond it).
fn require_loss_needs(
    lot: &CollateralLot,
    loss_atoms: u64,
    fees: u64,
    quantity: u64,
    unit: u64,
) -> Result<()> {
    let owed = loss_atoms
        .checked_add(fees)
        .ok_or_else(|| error!(VegaError::MathOverflow))?;
    require!(owed > 0, CollateralAuctionError::SaleNotRequired);
    // Fees alone sell only after the lot itself raised the loss: a loss a
    // deposit or a draw paid clears the lot, and its fees are waived.
    require!(
        loss_atoms > 0 || lot_raised_its_loss(lot, fees),
        CollateralAuctionError::SaleNotRequired
    );
    let left = lot
        .target_proceeds
        .saturating_sub(lot.proceeds_total)
        .min(owed);
    let remaining = lot
        .remaining()
        .map_err(|_| error!(VegaError::MathOverflow))?;
    let need = need_quantity(left, remaining, unit, lot.collateral_decimals)?;
    require!(quantity <= need, CollateralAuctionError::SaleNotRequired);
    Ok(())
}

/// Whether an uncovered-loss lot raised its whole loss itself: its target
/// is the loss plus both fees at the open, and each purchase pays the loss
/// before any fee, so `proceeds = target − fees still due` exactly when no
/// other source paid part of the loss.
pub(crate) fn lot_raised_its_loss(lot: &CollateralLot, fees_due: u64) -> bool {
    lot.proceeds_total >= lot.target_proceeds.saturating_sub(fees_due)
}

/// The trader's lock on `mint` is exactly the lot's unsold units
/// (`LiquidityBinding` otherwise). Vega writes the lock and vega-liquidity
/// the lot in the same instructions, so they always agree; a mismatch means
/// one was changed some other way, and nothing is sold or released on it.
pub(crate) fn require_lock_matches(
    list: &FundingCollateral,
    mint: &Pubkey,
    lot: &CollateralLot,
) -> Result<()> {
    let remaining = lot
        .remaining()
        .map_err(|_| error!(VegaError::MathOverflow))?;
    require!(
        list.locked_in_lot(mint) == remaining,
        SettlementError::LiquidityBinding
    );
    Ok(())
}

/// The trader's cross cash as the margin checks read it: the bucket at
/// `rate`.
fn cross_of(cash: &FundingCash, rate: u64) -> Result<FundingCashState> {
    Ok(FundingCashState {
        cash_numerator: cash.bucket().view(rate)?,
        remainder: cash.carry,
    })
}

/// The debt accounts a marked trader's purchase takes, checked before any
/// token moves (see the module docs).
struct DebtAccounts {
    /// Where the collateral pairs end and the debt accounts start.
    pairs_end: usize,
    /// Voluntary lots: the repayment's line reading (default otherwise).
    line: RepayLine,
}

/// Checks the remaining accounts against the debt marker: none without it;
/// with it, the other mints' pairs and then the kind's debt accounts, none
/// of them repeating a named account or each other (`Dependencies`), except
/// that the record's rent payer may be the owner. A voluntary lot's
/// repayment accounts are bound here (`check_repay_accounts`); the pairs
/// and the uncovered-loss debt accounts are bound when read.
#[inline(never)]
fn check_debt_accounts<'info>(
    a: &BuyCollateralLot<'info>,
    remaining: &[AccountInfo<'info>],
    kind: LotKind,
    mint: &Pubkey,
) -> Result<Option<DebtAccounts>> {
    if !a.funding_collateral.has_debt {
        require!(remaining.is_empty(), SettlementError::DebtAccountsMismatch);
        return Ok(None);
    }
    let pairs_end = other_mints(&a.funding_collateral, mint)
        .len()
        .checked_mul(2)
        .ok_or_else(|| error!(VegaError::MathOverflow))?;
    let tail = if kind == LotKind::Voluntary {
        VOLUNTARY_DEBT_ACCOUNTS
    } else {
        FORCED_DEBT_ACCOUNTS
    };
    require!(
        remaining.len() == pairs_end + tail,
        SettlementError::DebtAccountsMismatch
    );
    let debt = &remaining[pairs_end..];
    // As the deposit's repayment: no debt account repeats another or any
    // named account, except that the record's rent payer may be the owner,
    // whose consent paid for the record.
    let named: Vec<Pubkey> = a.to_account_infos().iter().map(|x| x.key()).collect();
    let owner = a.owner.key();
    let mut seen: Vec<Pubkey> = Vec::with_capacity(debt.len());
    for (i, ai) in debt.iter().enumerate() {
        let k = ai.key();
        let rent_payer_is_owner = kind == LotKind::Voluntary && i == tail - 1 && k == owner;
        require!(
            rent_payer_is_owner || (!named.contains(&k) && !seen.contains(&k)),
            ClearingError::Dependencies
        );
        seen.push(k);
    }
    let line = if kind == LotKind::Voluntary {
        check_repay_accounts(&repay_accounts(a, debt)?, &a.vega_state.settlement_mint)?
    } else {
        RepayLine::default()
    };
    Ok(Some(DebtAccounts { pairs_end, line }))
}

/// The trader's other held mints, sorted (the list is). The same before and
/// after the sale: a sale only ever removes `mint`'s own entry.
fn other_mints(list: &FundingCollateral, mint: &Pubkey) -> Vec<Pubkey> {
    list.balances
        .iter()
        .map(|b| b.mint)
        .filter(|m| m != mint)
        .collect()
}

/// The repayment's accounts: `debt` is the voluntary debt accounts (after
/// the pairs).
fn repay_accounts<'a, 'info>(
    a: &'a BuyCollateralLot<'info>,
    debt: &'a [AccountInfo<'info>],
) -> Result<RepayAccounts<'a, 'info>> {
    let [debt_pool, pool_vault, pull, record, rent_payer] = debt else {
        return err!(SettlementError::DebtAccountsMismatch);
    };
    Ok(RepayAccounts {
        program: &a.liquidity_program,
        caller: &a.liquidity_caller,
        config: &a.liquidity_config,
        debt_pool,
        pool_vault,
        pull,
        record,
        rent_payer,
        trader_account: a.trader_account.as_ref().as_ref(),
        vega_settlement_vault: &a.settlement_vault,
        settlement_mint: &a.settlement_mint,
        token_program: &a.token_program,
        vault_authority: &a.vault_authority,
    })
}

/// Both transfers, each measured on both sides: exactly `payment` sUSDaf
/// share atoms from the buyer into Vega's vault, and exactly `quantity` units from
/// Vega's vault to the buyer (`CustodyMismatch`), so a transfer fee or hook
/// can never make either side receive less unnoticed. The registry entry's
/// custody mirror follows the units out.
#[inline(never)]
fn exchange(
    a: &mut BuyCollateralLot,
    before: &Before,
    quantity: u64,
    payment: u64,
    vault_authority_bump: u8,
) -> Result<()> {
    let tp = a.token_program.key();
    let mint = a.collateral_mint.key();
    let (authority, buyer) = (a.vault_authority.key(), a.buyer.key());
    take_buyer_payment(
        &BuyerPayment {
            token_program: &a.token_program.to_account_info(),
            buyer_settlement: &a.buyer_settlement.to_account_info(),
            settlement_mint: &a.settlement_mint.to_account_info(),
            vault: &a.settlement_vault.to_account_info(),
            buyer: &a.buyer.to_account_info(),
            vault_authority: authority,
            buyer_before: before.buyer_settlement,
            vault_before: before.settlement_vault,
        },
        payment,
    )?;
    spl::transfer_checked_signed(
        &a.token_program.to_account_info(),
        &a.collateral_vault.to_account_info(),
        &a.collateral_mint.to_account_info(),
        &a.buyer_collateral.to_account_info(),
        &a.vault_authority.to_account_info(),
        quantity,
        a.collateral_asset.decimals,
        vault_authority_bump,
    )?;
    require!(
        Some(token_amount(&a.collateral_vault, &tp, mint, authority)?)
            == before.collateral_vault.checked_sub(quantity)
            && Some(token_amount(&a.buyer_collateral, &tp, mint, buyer)?)
                == before.buyer_collateral.checked_add(quantity),
        SettlementError::CustodyMismatch
    );
    a.collateral_asset.total_deposited = a
        .collateral_asset
        .total_deposited
        .checked_sub(quantity)
        .ok_or_else(|| error!(SettlementError::CustodyMismatch))?;
    Ok(())
}

/// The payment's share atoms become the trader's shares, as a deposit's
/// do: the custody mirror (and its claims) and the bucket rise by them, and
/// the bucket normalises at `rate`, so a USD loss takes `ceil(L / R)` of
/// them and the rest stays the trader's (`credit_shares_from_custody`).
#[inline(never)]
fn credit_proceeds(a: &mut BuyCollateralLot, payment: u64, rate: u64) -> Result<Normalised> {
    credit_shares_from_custody(&mut a.cash, &mut a.pool, &mut a.vault_ledger, payment, rate)
}

/// A voluntary lot repays the credit line from `rest` (the payment's share
/// atoms the loss did not take), at most the trader's whole shares and what
/// the line owes, as a deposit does (`deposit_repay`; one share atom per
/// USD atom until the debt pool converts at the rate). A line left owing
/// nothing and holding no reservation clears the debt marker.
#[inline(never)]
fn repay_from_sale<'info>(
    a: &mut BuyCollateralLot<'info>,
    remaining: &[AccountInfo<'info>],
    line: Option<&RepayLine>,
    rest: u64,
    vault_authority_bump: u8,
) -> Result<Repaid> {
    let Some(line) = line else {
        return Ok(Repaid::default());
    };
    // The bucket was normalised by the credit: its par value is its shares,
    // or its USD loss (nothing to repay from).
    let pay = repay_amount(rest, a.cash.bucket().par()?, a.cash.carry, line.debt)?;
    let mut repaid = Repaid {
        debt_after: line.debt,
        reserved_after: line.reserved,
        ..Repaid::default()
    };
    if pay > 0 {
        let debt = &remaining[remaining.len() - VOLUNTARY_DEBT_ACCOUNTS..];
        let accounts = repay_accounts(a, debt)?;
        repaid = repay_line(
            &accounts,
            &a.vega_state.settlement_mint,
            line.caller_bump,
            vault_authority_bump,
            pay,
            line.debt,
            vega_liquidity::instructions::RepaySource::TraderUsdaf,
        )?;
        book_repayment(&mut a.cash, &mut a.pool, &mut a.vault_ledger, pay)?;
    }
    if !debt_margin::line_marks_debt(repaid.debt_after, repaid.reserved_after) {
        a.funding_collateral.has_debt = false;
        emit!(DebtMarkerCleared {
            pool: a.pool.key(),
            trader_account: a.trader_account.key(),
            record_closed: !line.record_exists,
        });
    }
    Ok(repaid)
}

/// Haircut value of `quantity` units at `price` (USD per whole token, 6
/// decimals), in USDaf atoms, rounded up against the purchase:
/// `ceil(quantity × price × (10000 − haircut) / (10^decimals × 10000))`.
/// Not a second valuation: health counts collateral with `token_value`,
/// which rounds down in cash units; this is the purchase's floor, which
/// must round the other way.
pub(crate) fn haircut_value_ceil(
    quantity: u64,
    decimals: u8,
    haircut_bps: u16,
    price: u64,
) -> Result<u64> {
    let overflow = || error!(VegaError::MathOverflow);
    require!(
        haircut_bps <= MAX_BPS && decimals <= MAX_COLLATERAL_DECIMALS,
        CollateralError::InvalidCollateralParams
    );
    let num = u128::from(quantity)
        .checked_mul(u128::from(price))
        .and_then(|v| v.checked_mul(u128::from(MAX_BPS - haircut_bps)))
        .ok_or_else(overflow)?;
    let den = 10u128
        .checked_pow(u32::from(decimals))
        .and_then(|v| v.checked_mul(u128::from(MAX_BPS)))
        .ok_or_else(overflow)?;
    u64::try_from(num.div_ceil(den)).map_err(|_| overflow())
}

/// What secured the credit line before the sale: the quotes of every held
/// mint (the sold one at the price just read, another whose price cannot be
/// used at 0: `read_quotes`, `quote_at`, one valuation rule), the haircut
/// value of the collateral then held, and what the line owed.
struct Secured {
    quotes: Vec<CollateralQuote>,
    held: u128,
    debt: u128,
}

impl Secured {
    #[inline(never)]
    fn read<'info>(
        a: &BuyCollateralLot<'info>,
        remaining: &[AccountInfo<'info>],
        d: &DebtAccounts,
        mint: &Pubkey,
        price: u64,
        now: i64,
        rate: u64,
    ) -> Result<Box<Self>> {
        let list = &a.funding_collateral;
        let others = other_mints(list, mint);
        let mut quotes = read_quotes(a.vega_state.key(), &others, &remaining[..d.pairs_end], now)?;
        quotes.push(quote_at(&a.collateral_asset, price));
        quotes.sort_by_key(|q| q.mint);
        let debt = read_line_debt(a, remaining, d, now)?;
        let held = held_value(
            &quotes,
            &list.balances,
            None,
            cross_of(&a.cash, rate)?,
            debt,
        )?;
        Ok(Box::new(Self { quotes, held, debt }))
    }
}

/// What the line owes now, from the debt pool and the record: the first and
/// fourth of the voluntary repayment's accounts, the two uncovered-loss
/// debt accounts.
fn read_line_debt<'info>(
    a: &BuyCollateralLot<'info>,
    remaining: &[AccountInfo<'info>],
    d: &DebtAccounts,
    now: i64,
) -> Result<u128> {
    let debt = &remaining[d.pairs_end..];
    let (pool, record) = if debt.len() == VOLUNTARY_DEBT_ACCOUNTS {
        (&debt[0], &debt[3])
    } else {
        (&debt[0], &debt[1])
    };
    line_debt(
        &a.vega_state.settlement_mint,
        a.trader_account.key(),
        &a.liquidity_config,
        pool,
        record,
        now,
    )
}

/// The credit line stays secured after the sale (`WouldUnsecureDebt`
/// otherwise): the haircut value of the collateral still held covers what
/// the line owes. A voluntary sale also passes when the debt was already
/// short of its cover and the sale does not widen the gap
/// (`debt_after − held_after <= debt_before − held_before`): it then only
/// repays the lender, so refusing it would leave the lender worse off. An
/// uncovered-loss sale repays nothing, so for it the strict rule stands.
pub(crate) fn debt_stays_secured(
    kind: LotKind,
    held_before: u128,
    debt_before: u128,
    held_after: u128,
    debt_after: u128,
) -> Result<bool> {
    if held_after >= debt_after {
        return Ok(true);
    }
    if kind != LotKind::Voluntary {
        return Ok(false);
    }
    let gap = |debt: u128, held: u128| {
        i128::try_from(debt)
            .ok()
            .zip(i128::try_from(held).ok())
            .and_then(|(d, h)| d.checked_sub(h))
            .ok_or_else(|| error!(VegaError::MathOverflow))
    };
    Ok(gap(debt_after, held_after)? <= gap(debt_before, held_before)?)
}

/// When the lot has sold every unit or raised its target, or it is an
/// uncovered-loss lot and this purchase left the trader no cross loss (the
/// loss a purchase caps by, `uncovered_loss_atoms`) and no sale fee due,
/// releases the units it
/// still holds and closes it, its rent to the payer recorded at opening.
/// A lot whose loss is paid could sell nothing more (`SaleNotRequired`), so
/// its units are not left locked until the keeper cancels it.
/// vega-liquidity refuses the close while proceeds of this mint are held
/// for a repayment.
#[inline(never)]
fn complete_if_done(
    a: &mut BuyCollateralLot,
    mint: &Pubkey,
    lot_id: u64,
    rate: u64,
    caller_bump: u8,
) -> Result<()> {
    let lot = load_lot(&a.collateral_lot, &a.trader_account.key(), mint)?
        .ok_or_else(|| error!(SettlementError::LiquidityBinding))?;
    let sold_out = lot.quantity_sold == lot.quantity_locked;
    let raised = lot.has_target() && lot.proceeds_total >= lot.target_proceeds;
    let loss_paid = lot.kind == LotKind::ForcedUncoveredLoss
        && uncovered_loss_atoms(a.cash.bucket().view(rate)?, a.cash.carry)? == 0
        && fees_due(&a.cash)? == 0;
    if !(sold_out || raised || loss_paid) {
        return Ok(());
    }
    // What the lot did not raise of its sale fees is waived.
    if lot.kind == LotKind::ForcedUncoveredLoss {
        waive_fees(&mut a.cash);
    }
    let rest = lot
        .remaining()
        .map_err(|_| error!(VegaError::MathOverflow))?;
    if rest > 0 {
        a.funding_collateral.unlock_from_lot(mint, rest)?;
    }
    // Locked proceeds (an uncovered-loss lot's auction fee held while
    // vega-liquidity refused it, or what an earlier liquidation left on the
    // mint) are held by the collateral list, not by this lot.
    let proceeds_locked = false;
    LotCpi {
        program: &a.liquidity_program,
        config: &a.liquidity_config,
        caller: &a.liquidity_caller,
        caller_bump,
    }
    .close(
        &a.collateral_lot,
        &a.lot_rent_payer,
        lot_id,
        LotCloseReason::Completed,
        proceeds_locked,
    )
}

/// A liquidation lot's accounts and limits, checked before anything moves
/// (`liquidation_sale::check_liquidation_buy`): something of the loss, the
/// loan part or the fees must be left to pay, and the purchase takes no
/// more than they need (`SaleNotRequired`).
#[inline(never)]
fn check_liquidation<'info>(
    a: &BuyCollateralLot<'info>,
    remaining: &[AccountInfo<'info>],
    lot: &CollateralLot,
    quantity: u64,
    unit: u64,
    rate: u64,
) -> Result<Box<LiquidationBuy>> {
    require!(
        remaining.len() == BUY_EVENT_ACCOUNTS,
        SettlementError::DebtAccountsMismatch
    );
    let named: Vec<Pubkey> = a.to_account_infos().iter().map(|x| x.key()).collect();
    let repay = repay_accounts(a, &remaining[3..])?;
    let buy = check_liquidation_buy(
        &named,
        &a.owner.key(),
        remaining,
        &a.collateral_lot.key(),
        lot,
        &a.trader_account.key(),
        &a.pool.key(),
        &a.cash,
        &repay,
        &a.vega_state.settlement_mint,
    )?;
    let loss = uncovered_loss_atoms(a.cash.bucket().view(rate)?, a.cash.carry)?;
    let left = sale_need(loss, &buy.event.sale, buy.line.debt, lot)?;
    require!(left > 0, CollateralAuctionError::SaleNotRequired);
    let rest = lot
        .remaining()
        .map_err(|_| error!(VegaError::MathOverflow))?;
    let need = need_quantity(left, rest, unit, lot.collateral_decimals)?;
    require!(quantity <= need, CollateralAuctionError::SaleNotRequired);
    Ok(buy)
}

/// Pays what the loss left of the payment (`rest`, share atoms) down the
/// liquidation waterfall at `rate`: the loan part, the sale liquidation fee, the auction fee, the
/// insurance fund's payments, the written-off loan paid back to the debt
/// pool, the loss-ADL cover paid into the insurance fund.
#[inline(never)]
fn liquidation_waterfall<'info>(
    a: &mut BuyCollateralLot<'info>,
    remaining: &[AccountInfo<'info>],
    buy: &mut LiquidationBuy,
    rest: u64,
    rate: u64,
    vault_authority_bump: u8,
    caller_bump: u8,
) -> Result<(Waterfall, Repaid)> {
    let [_, fund, fund_vault, debt_pool, pool_vault, pull, record, rent_payer] = remaining else {
        return err!(SettlementError::DebtAccountsMismatch);
    };
    let w = WaterfallAccounts {
        repay: RepayAccounts {
            program: &a.liquidity_program,
            caller: &a.liquidity_caller,
            config: &a.liquidity_config,
            debt_pool,
            pool_vault,
            pull,
            record,
            rent_payer,
            trader_account: a.trader_account.as_ref().as_ref(),
            vega_settlement_vault: &a.settlement_vault,
            settlement_mint: &a.settlement_mint,
            token_program: &a.token_program,
            vault_authority: &a.vault_authority,
        },
        fund,
        fund_vault,
        fund_authority: buy.fund_authority,
        lot_cpi: LotCpi {
            program: &a.liquidity_program,
            config: &a.liquidity_config,
            caller: &a.liquidity_caller,
            caller_bump,
        },
    };
    pay_waterfall(
        &w,
        &mut a.cash,
        &mut a.pool,
        &mut a.vault_ledger,
        &mut a.funding_collateral,
        &buy.line,
        &mut buy.event.sale,
        &a.collateral_mint.key(),
        rest,
        rate,
        vault_authority_bump,
    )
}

/// Books the purchase on the event (totals, the last sale, progress) and,
/// when the lot is done (`liquidation_lot_done`), unlocks its unsold units,
/// closes it and takes it off the event's list; then writes the event back.
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn end_liquidation_purchase<'info>(
    a: &mut BuyCollateralLot<'info>,
    remaining: &[AccountInfo<'info>],
    buy: &mut LiquidationBuy,
    mint: &Pubkey,
    lot_id: u64,
    paid: &Paid,
    fees: &Waterfall,
    repaid: &Repaid,
    caller_bump: u8,
) -> Result<()> {
    let overflow = || error!(VegaError::MathOverflow);
    let now = Clock::get()?.unix_timestamp;
    let e = &mut buy.event;
    let add = |x: u64, y: u64| x.checked_add(y).ok_or_else(overflow);
    // The lot's USD and the share atoms that paid it.
    e.totals.sale_proceeds = add(e.totals.sale_proceeds, paid.cost)?;
    e.totals.sale_proceeds_shares = add(e.totals.sale_proceeds_shares, paid.payment)?;
    // Locked parts are counted when `apply_locked_proceeds` pays them.
    let (loan_paid, auction_fee_paid) = if fees.locked {
        (0, 0)
    } else {
        (fees.loan, fees.auction_fee)
    };
    e.totals.sale_fees = add(
        e.totals.sale_fees,
        add(fees.liquidation_fee, auction_fee_paid)?,
    )?;
    e.totals.loan_repaid = add(e.totals.loan_repaid, loan_paid)?;
    if fees.insurance > 0 || fees.adl_cover > 0 {
        e.totals.insurance_repaid = add(e.totals.insurance_repaid, fees.insurance)?;
        e.totals.adl_repaid = add(e.totals.adl_repaid, fees.adl_cover)?;
        emit!(crate::events::LiquidationInsuranceRepaid {
            trader_account: a.trader_account.key(),
            event_seq: e.event_seq,
            insurance: fees.insurance,
            adl_cover: fees.adl_cover,
            insurance_left: e.totals.insurance_unrepaid(),
            adl_left: e.totals.adl_unrepaid(),
            insurance_shares: fees.insurance_atoms,
            adl_cover_shares: fees.adl_cover_atoms,
            rate: paid.rate,
        });
    }
    if fees.lender_loss > 0 {
        e.totals.lender_loss_recovered = add(e.totals.lender_loss_recovered, fees.lender_loss)?;
        emit!(crate::events::LiquidationLenderLossRepaid {
            trader_account: a.trader_account.key(),
            event_seq: e.event_seq,
            amount: fees.lender_loss,
            lender_loss_left: e.totals.lender_loss_unrecovered(),
        });
    }
    e.sale.last_sale_ts = now;
    e.last_progress_ts = now;
    // The purchase credits what stays with the trader through the snapshot's
    // counters, valued at this rate; the snapshot's shares are valued at
    // this rate from here on, the kept shares included, so a later fall of
    // the rate is charged on them too (as every write of a cash delta into
    // the event snapshot does).
    e.snapshot.rebase_rate(paid.rate)?;
    e.snapshot.shares_at = a.cash.shares;
    let lot = load_lot(&a.collateral_lot, &a.trader_account.key(), mint)?
        .ok_or_else(|| error!(SettlementError::LiquidityBinding))?;
    let debt_after = if loan_paid > 0 {
        repaid.debt_after
    } else {
        buy.line.debt
    };
    let loss_after = uncovered_loss_atoms(a.cash.bucket().view(paid.rate)?, a.cash.carry)?;
    // A lot holding locked proceeds stays open until they are applied.
    if !e.sale.locked() && liquidation_lot_done(&lot, loss_after, &e.sale, debt_after) {
        let rest = lot
            .remaining()
            .map_err(|_| error!(VegaError::MathOverflow))?;
        if rest > 0 {
            a.funding_collateral.unlock_from_lot(mint, rest)?;
        }
        // This lot's proceeds are not locked (checked above); a lock an
        // earlier event left on the mint is held by the collateral list.
        let proceeds_locked = false;
        LotCpi {
            program: &a.liquidity_program,
            config: &a.liquidity_config,
            caller: &a.liquidity_caller,
            caller_bump,
        }
        .close(
            &a.collateral_lot,
            &a.lot_rent_payer,
            lot_id,
            LotCloseReason::Completed,
            proceeds_locked,
        )?;
        end_event_lot(e, &a.collateral_lot.key());
    }
    store_event(&remaining[0], e)
}

/// The share atoms of a forced purchase's payment that stay with the
/// trader, in health terms: the loss and the loan part repaid lower what
/// the trader owes by as much as they take, so they count as kept; the sale
/// fees, the insurance fund's payments paid back, the written-off loan paid
/// to the lenders and the loss-ADL cover paid into the insurance fund leave
/// the trader with nothing owed lowered in return, so they do not.
pub(crate) fn forced_purchase_kept(payment: u64, fees: &Waterfall) -> Result<u64> {
    payment
        .checked_sub(fees.atoms_to_others()?)
        .ok_or_else(|| error!(VegaError::MathOverflow))
}

/// What a liquidation-lot purchase paid: the lot's USD cost, the buyer's
/// share atoms and the rate between them.
struct Paid {
    cost: u64,
    payment: u64,
    rate: u64,
}

#[cfg(test)]
mod tests;

/// The seller's standing snapshot price for `mint` (6 decimals), or 0 when
/// its address holds no snapshot or the snapshot does not hold the token.
/// A snapshot the purchase cannot read for this pool (another length,
/// layout version or pool) is `SnapshotMismatch`: read as "no snapshot" it
/// would value the units at the current price alone, below the snapshot's
/// when the price fell, and credit the trader more than the sale added to
/// the snapshot's valuation. The liquidation key's next snapshot replaces
/// such an account (`snapshot_health_positions` part 1 rewrites a snapshot
/// of another pool), so the refusal holds a purchase only until then.
#[inline(never)]
fn snapshot_price(ai: &AccountInfo, trader: &Pubkey, pool: &Pubkey, mint: &Pubkey) -> Result<u64> {
    let (key, _) = Pubkey::find_program_address(
        &[crate::constants::HEALTH_SNAPSHOT_SEED, trader.as_ref()],
        &crate::ID,
    );
    require_keys_eq!(ai.key(), key, SettlementError::LiquidityBinding);
    if *ai.owner == anchor_lang::system_program::ID && ai.data_is_empty() {
        return Ok(0);
    }
    require!(*ai.owner == crate::ID, SettlementError::LiquidityBinding);
    require!(
        ai.data_len() == crate::state::HealthSnapshot::LEN,
        LiquidationError::SnapshotMismatch
    );
    let s = Box::new(
        crate::state::HealthSnapshot::try_deserialize(&mut ai.try_borrow_data()?.as_ref())
            .map_err(|_| error!(LiquidationError::SnapshotMismatch))?,
    );
    require!(
        s.version == crate::state::HEALTH_SNAPSHOT_VERSION
            && s.trader_account == *trader
            && s.pool == *pool,
        LiquidationError::SnapshotMismatch
    );
    Ok(s.data
        .mints()
        .iter()
        .find(|m| m.mint == *mint)
        .map_or(0, |m| m.price))
}
