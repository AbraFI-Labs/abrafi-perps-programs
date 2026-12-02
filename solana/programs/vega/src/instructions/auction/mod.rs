//! Collateral sale by auction: Vega's side of a lot of a trader's non-USDaf
//! collateral. Vega keeps the locks (`FundingCollateralBalance::locked_in_lot`)
//! and moves the tokens; vega-liquidity keeps the lot (its curve snapshot,
//! fills and close) and is reached only by CPI signed by Vega's liquidity
//! caller PDA, as for the credit line.
use crate::errors::SettlementError;
use crate::events::{CollateralSaleCancelReason, CollateralSaleKind};
use anchor_lang::prelude::*;
use vega_liquidity::state::{LotCloseReason, LotKind};
#[cfg(feature = "borrow-auction")]
use crate::errors::{CollateralAuctionError, VegaError};
#[cfg(feature = "borrow-auction")]
use crate::instructions::collateral::collateral_value::{
    balance_values, cross_credit, no_usable_price, CollateralQuote,
};
#[cfg(feature = "borrow-auction")]
use crate::oracle_feed::{read_index_unless_ahead, FeedIndex};
#[cfg(feature = "borrow-auction")]
use crate::state::{exact_debt, CollateralAsset, FundingCollateralBalance};
#[cfg(feature = "borrow-auction")]
use vega_liquidity::auction_math::{cost_atoms, need_quantity};
#[cfg(feature = "borrow-auction")]
use vega_liquidity::constants::{ACCOUNT_VERSION, INTERFACE_VERSION, VEGA_LIQUIDITY_CALLER_SEED};
#[cfg(feature = "borrow-auction")]
use vega_liquidity::instructions::{CloseLotArgs, FillLotArgs, OpenLotArgs};
#[cfg(feature = "borrow-auction")]
use vega_liquidity::state::CollateralLot;
#[cfg(feature = "borrow-auction")]
use crate::clearing::BASE_SCALE;
#[cfg(feature = "borrow-auction")]
use crate::instructions::collateral::collateral_custody::require_fresh_oracle;
#[cfg(feature = "borrow-auction")]
use crate::instructions::debt::cover_pending_loss::atoms_needed;
#[cfg(feature = "borrow-auction")]
use crate::instructions::debt::debt_margin;
#[cfg(feature = "borrow-auction")]
use crate::math::clearing_funding::FundingCashState;
#[cfg(feature = "borrow-auction")]
use crate::state::config::COLLATERAL_RECOGNITION_OFF;

#[cfg(feature = "borrow-auction")]
pub mod apply_locked_proceeds;
#[cfg(feature = "borrow-auction")]
pub mod buy_collateral_lot;
#[cfg(feature = "borrow-auction")]
pub mod buy_held_collateral;
#[cfg(feature = "borrow-auction")]
pub mod cancel_collateral_sale;
#[cfg(feature = "borrow-auction")]
pub mod cancel_held_sale;
#[cfg(feature = "borrow-auction")]
pub mod close_held_claim;
#[cfg(feature = "borrow-auction")]
pub(crate) mod held_sale;
pub mod liquidation_sale;
#[cfg(feature = "borrow-auction")]
pub mod mark_collateral_unsellable;
#[cfg(feature = "borrow-auction")]
pub mod recover_unsellable_collateral;
#[cfg(feature = "borrow-auction")]
pub mod restore_recovered_collateral;
#[cfg(feature = "borrow-auction")]
pub mod return_held_collateral;
#[cfg(feature = "borrow-auction")]
pub mod open_forced_collateral_sale;
#[cfg(feature = "borrow-auction")]
pub mod open_held_sale;
#[cfg(feature = "borrow-auction")]
pub mod open_voluntary_collateral_sale;
#[cfg(feature = "borrow-auction")]
pub mod uncovered_fees;
#[cfg(feature = "borrow-auction")]
pub(crate) mod sale_trigger;

/// The registry screen of a collateral purchase: the first of `remaining`
/// is `wallet`'s Vega compliance record address (`RestrictionBinding`
/// when missing, another address or malformed) and the wallet is not
/// restricted (`WalletRestricted`). Returns the record and the accounts after
/// it. Called for the buyer on every purchase and, on a voluntary lot, for
/// the seller.
#[cfg(feature = "borrow-auction")]
pub(crate) fn require_unrestricted_wallet<'a, 'info>(
    remaining: &'a [AccountInfo<'info>],
    wallet: &Pubkey,
) -> Result<(&'a AccountInfo<'info>, &'a [AccountInfo<'info>])> {
    let (record, rest) = remaining
        .split_first()
        .ok_or_else(|| error!(crate::errors::ComplianceError::RestrictionBinding))?;
    crate::state::restriction::require_unrestricted(record, wallet)?;
    Ok((record, rest))
}

/// The accounts and balances of a buyer's payment into Vega's vault
/// (`take_buyer_payment`).
#[cfg(feature = "borrow-auction")]
pub(crate) struct BuyerPayment<'a, 'info> {
    pub(crate) token_program: &'a AccountInfo<'info>,
    pub(crate) buyer_settlement: &'a AccountInfo<'info>,
    pub(crate) settlement_mint: &'a AccountInfo<'info>,
    pub(crate) vault: &'a AccountInfo<'info>,
    pub(crate) buyer: &'a AccountInfo<'info>,
    pub(crate) vault_authority: Pubkey,
    pub(crate) buyer_before: u64,
    pub(crate) vault_before: u64,
}

/// The buyer's payment into Vega's vault, measured on both sides: exactly
/// `payment` USDaf leaves `buyer_settlement` (holding `buyer_before`) and
/// reaches `vault` (holding `vault_before`, owned by `vault_authority`), or
/// `CustodyMismatch`, so a transfer fee or hook can never make Vega receive
/// less unnoticed. The buyer signs.
#[inline(never)]
#[cfg(feature = "borrow-auction")]
pub(crate) fn take_buyer_payment(p: &BuyerPayment, payment: u64) -> Result<()> {
    let tp = p.token_program.key();
    let usdaf = p.settlement_mint.key();
    crate::spl::transfer_checked(
        p.token_program,
        p.buyer_settlement,
        p.settlement_mint,
        p.vault,
        p.buyer,
        payment,
        vega_liquidity::constants::SETTLEMENT_DECIMALS,
    )?;
    let token_amount = crate::instructions::collateral::collateral_custody::token_amount;
    require!(
        Some(token_amount(p.vault, &tp, usdaf, p.vault_authority)?)
            == p.vault_before.checked_add(payment)
            && Some(token_amount(p.buyer_settlement, &tp, usdaf, p.buyer.key())?)
                == p.buyer_before.checked_sub(payment),
        SettlementError::CustodyMismatch
    );
    Ok(())
}

/// The uncovered loss a forced sale exists for, in whole USDaf atoms
/// rounded up: the negative part of the trader's cross cash, the loss
/// `cover_pending_loss` covers. A sale's proceeds are credited to cross
/// cash, so an isolated compartment's loss is not one a sale can pay.
#[cfg(feature = "borrow-auction")]
pub(crate) fn uncovered_loss_atoms(cash: i128, carry: i128) -> Result<u64> {
    atoms_needed(exact_debt(cash, carry)?)
}

/// The entry's oracle index, fresh and within the entry's confidence. A
/// price that cannot be used now (stale, too uncertain, out of bounds, or
/// stamped after the cluster clock) is `AuctionPriceUnavailable`: nothing is
/// opened or sold on a bad price. A wrong or broken price account keeps its
/// own error. Unlike a margin read, the entry's status and haircut do not
/// matter: a lot of any status sells at the market price.
#[inline(never)]
#[cfg(feature = "borrow-auction")]
pub(crate) fn read_price(asset: &CollateralAsset, oracle: &AccountInfo) -> Result<FeedIndex> {
    match require_fresh_oracle(asset, oracle) {
        Ok(index) => Ok(index),
        Err(e) if no_usable_price(&e) || stamped_ahead(asset, oracle)? => {
            err!(CollateralAuctionError::AuctionPriceUnavailable)
        }
        Err(e) => Err(e),
    }
}

/// The bound feed's index is stamped after the cluster clock (the only
/// `InvalidOracle` that means "no price yet" rather than a broken feed).
#[cfg(feature = "borrow-auction")]
fn stamped_ahead(asset: &CollateralAsset, oracle: &AccountInfo) -> Result<bool> {
    if oracle.key() != asset.oracle || *oracle.owner != asset.oracle_owner {
        return Ok(false);
    }
    let ahead = read_index_unless_ahead(
        &oracle.try_borrow_data()?,
        Clock::get()?.unix_timestamp,
        i64::from(asset.max_staleness_secs),
        u64::from(asset.max_conf_bps),
    );
    Ok(matches!(ahead, Ok(None)))
}

/// What the collateral in `balances` secures the credit line with, in cash
/// units, `removed` taken out of one mint first: the collateral credit the
/// margin checks count (`collateral_value::cross_credit`), each mint's
/// haircut value at `quotes` capped at its share of the collateral plus the
/// trader's own cash (cross cash `cross` less the line's `debt`, cash
/// units). One valuation for margin and for "the debt stays covered", so a
/// mint above its share never covers debt that margin would not count it for.
#[cfg(feature = "borrow-auction")]
pub(crate) fn held_value(
    quotes: &[CollateralQuote],
    balances: &[FundingCollateralBalance],
    removed: Option<(Pubkey, u64)>,
    cross: FundingCashState,
    debt: u128,
) -> Result<u128> {
    cross_credit(cross, &balance_values(quotes, balances, removed)?, debt)
}

/// `cross` with a purchase's `payment` (USDaf atoms) credited, as
/// `buy_collateral_lot` credits it: the cross cash a purchase leaves.
#[cfg(feature = "borrow-auction")]
pub(crate) fn with_payment(cross: FundingCashState, payment: u64) -> Result<FundingCashState> {
    let units = i128::from(payment)
        .checked_mul(BASE_SCALE)
        .and_then(|u| cross.cash_numerator.checked_add(u))
        .ok_or_else(|| error!(VegaError::MathOverflow))?;
    Ok(FundingCashState {
        cash_numerator: units,
        ..cross
    })
}

/// What trader `trader`'s line owes now (principal, interest and fee, in
/// cash units), read from vega-liquidity's config, debt pool and the
/// trader's record (`debt_margin::read_debts`, recognition off).
#[cfg(feature = "borrow-auction")]
pub(crate) fn line_debt<'info>(
    settlement_mint: &Pubkey,
    trader: Pubkey,
    config: &AccountInfo<'info>,
    pool: &AccountInfo<'info>,
    record: &AccountInfo<'info>,
    now: i64,
) -> Result<u128> {
    let accounts = [config.clone(), pool.clone(), record.clone()];
    let [line] = debt_margin::read_debts(
        settlement_mint,
        [(trader, true)],
        COLLATERAL_RECOGNITION_OFF,
        &accounts,
        now,
    )?;
    Ok(line.debt)
}

/// Whether a forced sale of `mint` can do its job at `unit` (USD per whole
/// token after the discount, 6 decimals): the smallest quantity of the
/// `available` units whose cost reaches `target` atoms exists (not "all of
/// it and still short"), and selling it leaves the collateral held, valued
/// at `quotes` with the trader's cross cash `cross` plus the sale's payment
/// (`held_value`), worth at least `debt` (cash units). This is the
/// purchase's own rule (`WouldUnsecureDebt`), so a lot that passes here can
/// sell.
#[allow(clippy::too_many_arguments)]
#[cfg(feature = "borrow-auction")]
pub(crate) fn sale_fills(
    quotes: &[CollateralQuote],
    balances: &[FundingCollateralBalance],
    cross: FundingCashState,
    mint: Pubkey,
    decimals: u8,
    available: u64,
    unit: u64,
    target: u64,
    debt: u128,
) -> Result<bool> {
    let q = need_quantity(target, available, unit, decimals)?;
    if q == 0 {
        return Ok(false);
    }
    if cost_atoms(q, unit, decimals)? < target {
        return Ok(false);
    }
    sale_keeps_debt_covered(quotes, balances, cross, mint, decimals, q, unit, debt)
}

/// Whether a purchase of `quantity` raw units of `mint` at `unit` leaves
/// the collateral still held, valued at `quotes` with the trader's cross
/// cash `cross` plus the purchase's payment (`held_value`), worth at least
/// `debt` (cash units): the purchase's own rule (`WouldUnsecureDebt`).
#[allow(clippy::too_many_arguments)]
#[cfg(feature = "borrow-auction")]
pub(crate) fn sale_keeps_debt_covered(
    quotes: &[CollateralQuote],
    balances: &[FundingCollateralBalance],
    cross: FundingCashState,
    mint: Pubkey,
    decimals: u8,
    quantity: u64,
    unit: u64,
    debt: u128,
) -> Result<bool> {
    let cost = cost_atoms(quantity, unit, decimals)?;
    Ok(held_value(
        quotes,
        balances,
        Some((mint, quantity)),
        with_payment(cross, cost)?,
        debt,
    )? >= debt)
}

/// When Vega last let buyers back after a block on every buyer of a sale:
/// the end of its global pause (`global_unpaused_ts`) or of a recorded
/// settlement-rate block the sale waits for (`rate_unblocked_ts`,
/// `RateBlocks::unblocked_ts`). Vega passes this time to vega-liquidity's
/// `fill_lot` as `vega_unpaused_ts`, so both programs price a fill from the
/// same curve start.
#[cfg(feature = "borrow-auction")]
pub(crate) fn buyers_back_ts(root: &crate::state::VegaState, rate_unblocked_ts: i64) -> i64 {
    root.global_unpaused_ts.max(rate_unblocked_ts)
}

/// When the discount curve of a sale opened at `opened_ts` starts at `now`
/// (`auction_math::curve_start`): its opening, or later when
/// vega-liquidity's auctions (`auctions_resumed_ts`) or Vega
/// (`buyers_back_ts`: its global pause, or a recorded settlement-rate block
/// on the sale's buyers) came back inside its life. Vega and vega-liquidity
/// price every fill from this same start.
#[cfg(feature = "borrow-auction")]
pub(crate) fn lot_curve_start(
    opened_ts: i64,
    liquidity: &vega_liquidity::state::LiquidityConfig,
    root: &crate::state::VegaState,
    rate_unblocked_ts: i64,
    now: i64,
) -> i64 {
    vega_liquidity::auction_math::curve_start(
        opened_ts,
        liquidity.auctions_resumed_ts,
        buyers_back_ts(root, rate_unblocked_ts),
        now,
    )
}

/// Whether a curve that started at `opened_ts` (`lot_curve_start`) with a
/// `ramp_secs` discount ramp has reached its full discount at `now`. A zero
/// ramp is done at once.
#[cfg(feature = "borrow-auction")]
pub(crate) fn ramp_done(opened_ts: i64, ramp_secs: u32, now: i64) -> Result<bool> {
    let end = opened_ts
        .checked_add(i64::from(ramp_secs))
        .ok_or_else(|| error!(VegaError::MathOverflow))?;
    Ok(now >= end)
}

/// Whether no purchase of an uncovered-loss lot can pass now
/// (`cancel_collateral_sale`'s `Unfillable`): `left` atoms are still to be
/// raised (the rest of the target, capped by the loss), and neither one raw
/// unit nor the whole quantity `left` needs (capped at `available`) keeps
/// the line's debt covered. Both ends are tried because the value held is
/// not monotone in the quantity: while the payment only pays the loss, each
/// unit sold lowers it, but the last unit may overshoot the loss and the
/// cash it leaves counts again, so the whole need can pass where one unit
/// fails. A lot the forced open would accept (`sale_fills` with the same
/// need) is therefore never unfillable. Nothing left to raise or sell is
/// not unfillable.
#[allow(clippy::too_many_arguments)]
#[cfg(feature = "borrow-auction")]
pub(crate) fn no_fill_passes(
    quotes: &[CollateralQuote],
    balances: &[FundingCollateralBalance],
    cross: FundingCashState,
    mint: Pubkey,
    decimals: u8,
    available: u64,
    unit: u64,
    left: u64,
    debt: u128,
) -> Result<bool> {
    let need = need_quantity(left, available, unit, decimals)?;
    if need == 0 {
        return Ok(false);
    }
    for quantity in [1, need] {
        if sale_keeps_debt_covered(
            quotes, balances, cross, mint, decimals, quantity, unit, debt,
        )? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// vega-liquidity's config is canonical, for the root's USDaf mint, and names
/// this program's caller PDA `caller`, so a lot CPI can only act as Vega
/// (`LiquidityBinding` otherwise).
#[cfg(feature = "borrow-auction")]
pub(crate) fn require_auction_config(
    config: &AccountInfo,
    settlement_mint: &Pubkey,
    caller: &Pubkey,
) -> Result<()> {
    let c = debt_margin::load_config(config, settlement_mint)?;
    require!(c.vega_caller == *caller, SettlementError::LiquidityBinding);
    Ok(())
}

/// vega-liquidity's auction market of `mint` at its canonical address:
/// owned by vega-liquidity, of this layout, for `mint`, at the address its
/// stored bump gives (`LiquidityBinding` otherwise). With `absent_ok`, an
/// empty system account at the canonical address reads as no market
/// (`None`).
pub(crate) fn bound_market(
    ai: &AccountInfo,
    mint: &Pubkey,
    absent_ok: bool,
) -> Result<Option<vega_liquidity::state::AuctionMarket>> {
    use vega_liquidity::constants::AUCTION_MARKET_SEED;
    if absent_ok && *ai.owner == anchor_lang::system_program::ID && ai.data_is_empty() {
        let (key, _) = Pubkey::find_program_address(
            &[AUCTION_MARKET_SEED, mint.as_ref()],
            &vega_liquidity::ID,
        );
        require_keys_eq!(ai.key(), key, SettlementError::LiquidityBinding);
        return Ok(None);
    }
    require!(
        *ai.owner == vega_liquidity::ID,
        SettlementError::LiquidityBinding
    );
    let market =
        vega_liquidity::state::AuctionMarket::try_deserialize(&mut ai.try_borrow_data()?.as_ref())
            .map_err(|_| error!(SettlementError::LiquidityBinding))?;
    let key = Pubkey::create_program_address(
        &[AUCTION_MARKET_SEED, mint.as_ref(), &[market.bump]],
        &vega_liquidity::ID,
    )
    .map_err(|_| error!(SettlementError::LiquidityBinding))?;
    require!(
        ai.key() == key && market.collateral_mint == *mint,
        SettlementError::LiquidityBinding
    );
    Ok(Some(market))
}

/// Refuses the liquidation key's lot cancel or unsellable mark while no buyer
/// could take a lot: Vega's global pause (`Paused`), or vega-liquidity's
/// program-wide pause, its auction pause or its auction flag off
/// (`AuctionsClosed`), exactly the gates a purchase passes. A lot that found
/// no buyer while purchases were impossible says nothing about its mint, so
/// neither a cancel nor a mark may follow from it until auctions run again.
/// `liquidity_config` is vega-liquidity's config at its canonical address
/// (`LiquidityBinding`).
#[cfg(feature = "borrow-auction")]
pub(crate) fn require_purchases_possible(
    vega_state: &crate::state::VegaState,
    liquidity_config: &AccountInfo,
) -> Result<()> {
    require!(!vega_state.global_pause, VegaError::Paused);
    let c = debt_margin::load_config(liquidity_config, &vega_state.settlement_mint)?;
    require!(
        !c.global_paused && !c.auction_paused && c.auction_enabled,
        crate::errors::LiquidationError::AuctionsClosed
    );
    Ok(())
}

/// Whether an auction market's maximum discount fits a mint's haircut: below
/// it, so a deficit sale shrinks the deficit with each purchase, or 0 (a
/// sale at the oracle price), which a zero-haircut mint needs: such a sale
/// repays exactly the haircut credit it removes, so the deficit stays and
/// the collateral sells out before the rest goes to the lenders. Never a
/// discount above a zero haircut, which would widen the deficit.
pub(crate) fn discount_fits_haircut(max_discount_bps: u16, haircut_bps: u16) -> bool {
    max_discount_bps < haircut_bps || max_discount_bps == 0
}

/// Refuses a collateral haircut at or below the maximum discount of the
/// mint's enabled auction market (`market_ai`, the canonical market address,
/// empty while none exists; `LiquidityBinding` for any other account). A
/// deficit liquidation sale converges only while the discount stays below
/// the haircut (`liquidation_sale` module docs); vega-liquidity's market
/// setter checks the same pair from its side, so neither order of setting
/// the two can store a market that cannot converge. A disabled market opens
/// no lot, and enabling it re-checks there.
pub(crate) fn require_discount_below_haircut(
    market_ai: &AccountInfo,
    mint: &Pubkey,
    haircut_bps: u16,
) -> Result<()> {
    if let Some(market) = bound_market(market_ai, mint, true)? {
        require!(
            !market.enabled || discount_fits_haircut(market.max_discount_bps, haircut_bps),
            crate::errors::LiquidationError::DiscountNotBelowHaircut
        );
    }
    Ok(())
}

/// The collateral setters' side of `require_discount_below_haircut`: every
/// mint but the settlement mint must name its auction market address
/// (`LiquidityBinding` when missing); the settlement entry, never auctioned,
/// names none (`CollateralBinding`).
pub(crate) fn require_auction_discount(
    market_ai: Option<&UncheckedAccount>,
    settlement: bool,
    mint: &Pubkey,
    haircut_bps: u16,
) -> Result<()> {
    match (market_ai, settlement) {
        (None, true) => Ok(()),
        (Some(_), true) => err!(crate::errors::CollateralError::CollateralBinding),
        (None, false) => err!(SettlementError::LiquidityBinding),
        (Some(m), false) => require_discount_below_haircut(m, mint, haircut_bps),
    }
}

/// The lot at its canonical address (checked by the caller's seeds): `None`
/// while the address holds no account. An existing account must be a
/// vega-liquidity `CollateralLot` of the current layout version for
/// `trader_account` and `mint`
/// (`LiquidityBinding` otherwise).
#[cfg(feature = "borrow-auction")]
pub(crate) fn load_lot(
    ai: &AccountInfo,
    trader_account: &Pubkey,
    mint: &Pubkey,
) -> Result<Option<CollateralLot>> {
    if *ai.owner == anchor_lang::system_program::ID && ai.data_is_empty() {
        return Ok(None);
    }
    require!(
        *ai.owner == vega_liquidity::ID,
        SettlementError::LiquidityBinding
    );
    let lot = CollateralLot::try_deserialize(&mut ai.try_borrow_data()?.as_ref())
        .map_err(|_| error!(SettlementError::LiquidityBinding))?;
    // The version as well as the layout: a later lot layout of the same
    // length must not be read as this one.
    require!(
        lot.version == ACCOUNT_VERSION
            && lot.trader_account == *trader_account
            && lot.collateral_mint == *mint,
        SettlementError::LiquidityBinding
    );
    Ok(Some(lot))
}

/// One lot per trader and mint: the canonical lot address must hold no
/// account (`LotAlreadyOpen`). Any account there, whatever its owner, means
/// the address is taken, and vega-liquidity's `init` would fail on it anyway.
#[cfg(feature = "borrow-auction")]
pub(crate) fn require_no_lot(ai: &AccountInfo) -> Result<()> {
    require!(
        *ai.owner == anchor_lang::system_program::ID && ai.data_is_empty(),
        CollateralAuctionError::LotAlreadyOpen
    );
    Ok(())
}

impl From<LotKind> for CollateralSaleKind {
    fn from(k: LotKind) -> Self {
        match k {
            LotKind::ForcedUncoveredLoss => Self::ForcedUncoveredLoss,
            LotKind::ForcedLiquidation => Self::ForcedLiquidation,
            LotKind::Voluntary => Self::Voluntary,
        }
    }
}

impl From<CollateralSaleCancelReason> for LotCloseReason {
    fn from(r: CollateralSaleCancelReason) -> Self {
        match r {
            CollateralSaleCancelReason::CancelledByOwner => Self::CancelledByOwner,
            CollateralSaleCancelReason::TriggerCleared => Self::TriggerCleared,
            CollateralSaleCancelReason::Unfillable => Self::Unfillable,
            CollateralSaleCancelReason::Expired => Self::Expired,
        }
    }
}

/// vega-liquidity's program, config and Vega's caller PDA, shared by the lot
/// CPIs.
#[cfg(feature = "borrow-auction")]
pub(crate) struct LotCpi<'a, 'info> {
    pub(crate) program: &'a AccountInfo<'info>,
    pub(crate) config: &'a AccountInfo<'info>,
    pub(crate) caller: &'a AccountInfo<'info>,
    pub(crate) caller_bump: u8,
}

#[cfg(feature = "borrow-auction")]
impl<'info> LotCpi<'_, 'info> {
    /// vega-liquidity declares its caller as an unchecked account and checks
    /// the signature itself, so the caller's meta is marked signer here and
    /// Vega's caller PDA signs. `rest` follows the config and caller in
    /// vega-liquidity's order.
    pub(crate) fn invoke_with(&self, rest: &[(AccountInfo<'info>, bool, bool)], data: Vec<u8>) -> Result<()> {
        self.invoke(rest, data)
    }

    fn invoke(&self, rest: &[(AccountInfo<'info>, bool, bool)], data: Vec<u8>) -> Result<()> {
        use anchor_lang::solana_program::instruction::{AccountMeta, Instruction};
        let mut accounts = vec![
            AccountMeta::new_readonly(self.config.key(), false),
            AccountMeta::new_readonly(self.caller.key(), true),
        ];
        let mut infos = vec![self.config.clone(), self.caller.clone()];
        for (ai, writable, signer) in rest {
            accounts.push(if *writable {
                AccountMeta::new(ai.key(), *signer)
            } else {
                AccountMeta::new_readonly(ai.key(), *signer)
            });
            infos.push(ai.clone());
        }
        infos.push(self.program.clone());
        let ix = Instruction {
            program_id: vega_liquidity::ID,
            accounts,
            data,
        };
        let seeds: &[&[u8]] = &[VEGA_LIQUIDITY_CALLER_SEED, &[self.caller_bump]];
        anchor_lang::solana_program::program::invoke_signed(&ix, &infos, &[seeds])
            .map_err(Into::into)
    }

    /// `open_lot`: `payer` (a signer of this instruction) funds the lot's
    /// rent and gets it back when the lot closes.
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn open(
        &self,
        payer: &AccountInfo<'info>,
        auction_market: &AccountInfo<'info>,
        trader_account: &AccountInfo<'info>,
        collateral_lot: &AccountInfo<'info>,
        system_program: &AccountInfo<'info>,
        args: OpenLotArgs,
    ) -> Result<()> {
        use anchor_lang::InstructionData;
        self.invoke(
            &[
                (payer.clone(), true, true),
                (auction_market.clone(), true, false),
                (trader_account.clone(), false, false),
                (collateral_lot.clone(), true, false),
                (system_program.clone(), false, false),
            ],
            vega_liquidity::instruction::OpenLot { args }.data(),
        )
    }

    /// `fill_lot`: records a purchase on the lot.
    #[inline(never)]
    pub(crate) fn fill(
        &self,
        collateral_lot: &AccountInfo<'info>,
        args: FillLotArgs,
    ) -> Result<()> {
        use anchor_lang::InstructionData;
        self.invoke(
            &[(collateral_lot.clone(), true, false)],
            vega_liquidity::instruction::FillLot { args }.data(),
        )
    }

    /// `close_lot`, the rent going to `rent_payer` (vega-liquidity requires
    /// the payer recorded at opening).
    #[inline(never)]
    pub(crate) fn close(
        &self,
        collateral_lot: &AccountInfo<'info>,
        rent_payer: &AccountInfo<'info>,
        lot_id: u64,
        reason: LotCloseReason,
        proceeds_locked: bool,
    ) -> Result<()> {
        use anchor_lang::InstructionData;
        self.invoke(
            &[
                (collateral_lot.clone(), true, false),
                (rent_payer.clone(), true, false),
            ],
            vega_liquidity::instruction::CloseLot {
                args: CloseLotArgs {
                    interface_version: INTERFACE_VERSION,
                    lot_id,
                    reason,
                    proceeds_locked,
                },
            }
            .data(),
        )
    }
}

// The helpers under test are built only with the auction and the line.
#[cfg(all(test, feature = "borrow-auction"))]
mod tests;
