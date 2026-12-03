//! `open_forced_collateral_sale`: the liquidation key puts a trader's
//! collateral up for auction to pay a pending loss the credit line cannot
//! cover. Vega locks the whole unlocked balance of one mint and opens an
//! uncovered-loss lot in vega-liquidity by CPI; buyers take it later
//! (`buy_collateral_lot`) at the oracle price less the lot's rising
//! discount, and only for what the loss still needs.
//!
//! A sale is opened only when the cover's classifier asks for one on the
//! current state valued at the settlement rate: the same classifier
//! (`cover_outcome::classify_cover`) reads facts built by the same steps
//! (`cover_pending_loss::judge_cover`) from the same accounts, so a pool cash
//! shortage, a pause, a switched-off feature, the minimum draw, the
//! per-record cap or an unusable price never opens a lot. The one state on
//! which the two differ is a bucket holding sUSDaf shares beside a USD loss
//! (a deposit while the rate was Broken): `cover_pending_loss` takes no rate
//! and defers it (`UnconvertedShares`), while this instruction values the
//! shares at the rate and may open a lot for the loss left at that value. When the cover would still net the trader's own queued gain,
//! draw from the reservation or grow the line, nothing is opened either:
//! those come first, and the keeper runs the cover. The lot's target is the
//! part of the loss the classifier says a sale is for, in whole USDaf atoms,
//! plus both sale fees on it (`math::liquidation::sale_target`, each
//! rounded up): the sale liquidation fee to the insurance fund and the
//! auction fee to the debt pool, raised after the loss and recorded on the
//! trader's cash account (`FundingCash::forced_lot_*_fee_due`) until the
//! lot ends.
//!
//! The lot must be able to do its job (`NotFillable` otherwise): at the
//! current price and the market's full discount (the worst point of its
//! ramp), the smallest quantity whose cost reaches the target must exist and
//! selling it must leave the credit line's debt covered by the collateral
//! still held, as every purchase of the lot is checked (`WouldUnsecureDebt`).
//! The discount is clamped at the haircut, so a sale raises at least the
//! haircut value it removes and a lot that passes at the full discount
//! passes at every earlier point of the ramp at that price.
//!
//! One forced lot per trader at a time, and none while any other lot of the
//! trader is open, voluntary or forced, on any mint (`LotAlreadyOpen`): two
//! forced lots running together could each sell up to the whole loss, more
//! than the classification asked for; one at a time also keeps the sale
//! order sequential. The keeper first cancels a blocking voluntary lot (the
//! liquidation key may while a sale is required) or waits for the running
//! forced lot to end.
//!
//! Mints are sold in the order of their auction markets' `sale_priority`,
//! highest first: a mint of higher priority must hold nothing, have no
//! enabled market, or fail that same test (`SaleOrder`); equal priorities
//! may go in either order. A higher-priority mint whose entry counts nothing
//! (Disabled, or a 100% haircut) is not passed over: selling it removes no
//! haircut value, so it goes first. One whose price cannot be used now is
//! passed over (it cannot be priced for a lot); a sale opened meanwhile may
//! therefore not follow the order while that feed is down.
//!
//! Refused under the global pause. The soft pause is not checked here, but
//! the cover's classifier defers while it is on whenever the line would need
//! reassessing, which every sale case does, so in practice no forced lot
//! opens under the soft pause for an unlocked account. For an account
//! locked in a liquidation event (the hand-off of a loss the line cannot
//! cover) the classifier ignores the soft pause: it never stops a
//! liquidation stage. vega-liquidity checks its own pauses,
//! auction flag and that the market is enabled. A liquidation lot follows
//! the rules of `liquidation_sale`.
//!
//! Remaining accounts, in order: one (PerpMarket, oracle, FundingMarket)
//! triple per position, sorted by market, as `cover_pending_loss` takes them,
//! or none at all (the classification then refuses a health read with
//! `CollateralSetIncomplete`), or, in their place, the trader's own
//! `HealthSnapshot` and the pool's `LiquidationPolicy` (a health read then
//! takes the positions and the collateral from the snapshot, as the cover
//! does inside a liquidation event; for an account whose whole read does not
//! fit the account-lock limit, eight positions and eight mints say). The
//! snapshot must be the trader's, complete and fresh by the rules every
//! reader of one applies (`SnapshotMismatch`, `MakerSnapshotRequired`,
//! `SnapshotSettingsChanged`, `SnapshotExpired`), and its equity is the one
//! every reader of a snapshot takes (`snapshot_equity`, valued at the
//! instruction's rate). Then one (`CollateralAsset`, price account) pair
//! per held mint, sorted by mint, the sold one included; then the auction
//! market of each other held mint with units held, sorted by mint, at its
//! canonical vega-liquidity address (an address holding no account means no
//! market).
use crate::constants::{TRADER_SEED, VEGA_STATE_SEED};
use crate::{
    clearing_core::ClearingError,
    errors::{CollateralAuctionError, CollateralError, LiquidationError, SettlementError, VegaError},
    events::{CollateralSaleKind, CollateralSaleOpened},
    instructions::admin::clearing_funding_state::CASH_POOL_SEED,
    instructions::auction::liquidation_sale::{load_policy, open_liquidation_lot},
    instructions::liquidation::adl_party::load_health_snapshot,
    instructions::liquidation::event_steps::snapshot_equity,
    state::HealthSnapshot,
    instructions::auction::sale_trigger::{split_health, SaleTrigger},
    instructions::auction::{
        bound_market, load_lot, read_price, require_no_lot, sale_fills, LotCpi,
    },
    instructions::collateral::collateral_value::{
        quote_at, read_quotes, require_collateral_list, CollateralQuote,
    },
    instructions::settlement::claim_pending_gain::bind_trader_state,
    instructions::debt::debt_margin,
    instructions::settlement::funded_health::require_distinct_except_feeds,
    math::clearing_funding::FundingCashState,
    math::liquidation::sale_target,
    state::{
        funding::{FundingCash, CashPool, FundingPortfolio},
        CollateralAsset, FundingCollateral, FundingCollateralBalance, FundingSettlement,
        ProtocolConfig, TraderAccount, VegaState, BORROW_CONSENT_SEED, FUNDING_COLLATERAL_SEED,
        PROTOCOL_CONFIG_SEED,
    },
};
use crate::instructions::settlement::rate_accounts::{
    SettlementRateAccounts, SettlementRateAccountsBumps, __client_accounts_settlement_rate_accounts,
    __cpi_client_accounts_settlement_rate_accounts,
};
use anchor_lang::prelude::*;
use vega_liquidity::auction_math::{discount_bps, unit_price_6dec};
use vega_liquidity::constants::{
    AUCTION_MARKET_SEED, COLLATERAL_LOT_SEED, INTERFACE_VERSION, VEGA_LIQUIDITY_CALLER_SEED,
};
use vega_liquidity::instructions::OpenLotArgs;
use vega_liquidity::state::{AuctionMarket, LotKind};

#[derive(Accounts)]
#[instruction(epoch: u64, mint: Pubkey)]
pub struct OpenForcedCollateralSale<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump = vega_state.bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    /// The root's protocol config: collateral margin, recognition and the
    /// sale switch shape the classification, as for the cover.
    #[account(
        seeds = [PROTOCOL_CONFIG_SEED, vega_state.key().as_ref()],
        bump = config.bump,
    )]
    pub config: Box<Account<'info, ProtocolConfig>>,
    #[account(
        seeds = [CASH_POOL_SEED, vega_state.key().as_ref(), vega_state.settlement_mint.as_ref(), &pool.epoch.to_le_bytes()],
        bump = pool.bump,
    )]
    pub pool: Box<Account<'info, CashPool>>,
    /// The seller. It does not sign: a forced sale needs no trader signature.
    #[account(
        seeds = [TRADER_SEED, trader_account.owner.as_ref(), &trader_account.account_index.to_le_bytes()],
        bump = trader_account.bump,
    )]
    pub trader_account: Box<Account<'info, TraderAccount>>,
    /// The trader's settlement account (its queued own gain, which the cover
    /// nets first while netting is on); bound by `require_bound`.
    pub settlement: Box<Account<'info, FundingSettlement>>,
    /// The trader's cross cash, whose negative part is the loss; bound by
    /// `bind_trader_state`. Writable: the open advances `health_seq`.
    #[account(mut)]
    pub cash: Box<Account<'info, FundingCash>>,
    /// The trader's positions, for the classification's health read; bound
    /// by `bind_trader_state`.
    pub portfolio: Box<Account<'info, FundingPortfolio>>,
    /// CHECK: the portfolio's compartment carry companion, checked by
    /// `bind_trader_state`.
    pub compartment: UncheckedAccount<'info>,
    /// The trader's collateral list in this pool; the lock is written here.
    #[account(
        mut,
        seeds = [FUNDING_COLLATERAL_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump = funding_collateral.bump,
    )]
    pub funding_collateral: Box<Account<'info, FundingCollateral>>,
    /// CHECK: the trader's standing borrow consent at its canonical address
    /// (an empty system account when there is none); read by
    /// `debt_margin::load_consent`.
    #[account(
        seeds = [BORROW_CONSENT_SEED, vega_state.key().as_ref(), trader_account.key().as_ref()],
        bump,
    )]
    pub borrow_consent: UncheckedAccount<'info>,
    /// CHECK: vega-liquidity's config; checked by
    /// `debt_margin::load_line_accounts` (canonical, naming Vega's caller).
    pub liquidity_config: UncheckedAccount<'info>,
    /// CHECK: the debt pool of the USDaf mint; checked by
    /// `debt_margin::load_line_accounts`.
    pub debt_pool: UncheckedAccount<'info>,
    /// CHECK: the trader's line record (an empty account when there is
    /// none); checked by `debt_margin::load_line_accounts`.
    pub borrow_record: UncheckedAccount<'info>,
    /// CHECK: Vega's data-less PDA that signs the CPI; vega-liquidity accepts
    /// only the caller its config names (checked here before the CPI too).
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
    /// CHECK: the auction market of `mint`, at its canonical vega-liquidity
    /// address and owned by vega-liquidity; its curve and priority are read
    /// here, and vega-liquidity refuses it while disabled.
    #[account(
        mut,
        seeds = [AUCTION_MARKET_SEED, mint.as_ref()],
        bump,
        seeds::program = vega_liquidity::ID,
        owner = vega_liquidity::ID @ SettlementError::LiquidityBinding,
    )]
    pub auction_market: UncheckedAccount<'info>,
    /// CHECK: the lot's canonical vega-liquidity address for this trader and
    /// mint; it must hold no account (`require_no_lot`), and vega-liquidity
    /// creates the lot there.
    #[account(
        mut,
        seeds = [COLLATERAL_LOT_SEED, trader_account.key().as_ref(), mint.as_ref()],
        bump,
        seeds::program = vega_liquidity::ID,
    )]
    pub collateral_lot: UncheckedAccount<'info>,
    /// The liquidation key (`ProtocolConfig::liquidation_authority`; no
    /// fallback while unset).
    pub authority: Signer<'info>,
    /// Pays the lot's rent, which returns to it when the lot closes. May be
    /// the authority.
    #[account(mut)]
    pub payer: Signer<'info>,
    pub system_program: Program<'info, System>,
    /// The settlement rate the trader's cash is valued at (the lot's target
    /// and its fill test are USD). A forced sale reduces risk: it runs in
    /// Alarm at the (lower) read; a Broken reading refuses
    /// (`SettlementRateUnavailable`).
    pub rate: SettlementRateAccounts<'info>,
}

/// Locks the whole unlocked balance of `mint` and opens a forced lot of it:
/// an uncovered-loss lot (`ForcedUncoveredLoss`, below), or a liquidation
/// lot of the trader's open event at its Sale stage (`ForcedLiquidation`,
/// `liquidation_sale`).
///
/// Checks for an uncovered-loss lot, in order: the account constraints;
/// funding domain; the signer is the liquidation key (`NotLiquidationKey`);
/// global pause (`Paused`); `kind` (`SaleNotRequired` for a voluntary one); supported root, pool of `epoch`, trader, settlement,
/// cash, portfolio, compartment and collateral list bound (`Unsupported`,
/// `Binding`, `SettlementBinding`, `CollateralBinding`); no lot of the
/// trader open, on any mint (`LotAlreadyOpen`); `mint` held
/// (`InsufficientCollateral`); the remaining accounts' count,
/// with or without the triples (`CollateralSetIncomplete`) and no account
/// repeated (`Dependencies`;
/// price feeds may repeat); the settlement rate (`RateSourceInvalid`,
/// `SettlementRateUnavailable` while Broken; Alarm runs at the read);
/// vega-liquidity's line accounts and the consent
/// (`LiquidityBinding`, `Binding`); the cover's classification is
/// `SaleRequired` (`SaleNotRequired`); no lot open for this trader and mint
/// (`LotAlreadyOpen`); every held mint's pair (`CollateralSetIncomplete`,
/// `CollateralBinding`, `OracleBinding`); the sold mint's price usable now
/// (`AuctionPriceUnavailable`); its market's mint and decimals the entry's
/// (`LiquidityBinding`); the lot can fill (`NotFillable`); the sale order
/// (`LiquidityBinding` for a market at the wrong address, `SaleOrder`).
/// Then the lock, the CPI `open_lot` (kind `ForcedUncoveredLoss`, the
/// target, the entry's current haircut; vega-liquidity's own refusals keep
/// their codes) and `CollateralSaleOpened`.
pub fn open_forced_collateral_sale<'info>(
    ctx: Context<'_, '_, '_, 'info, OpenForcedCollateralSale<'info>>,
    epoch: u64,
    mint: Pubkey,
    kind: CollateralSaleKind,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    // No fallback: while no liquidation key has accepted, no forced sale
    // opens.
    require!(
        ctx.accounts
            .config
            .is_liquidation_signer(&ctx.accounts.authority.key()),
        LiquidationError::NotLiquidationKey
    );
    require!(!ctx.accounts.vega_state.global_pause, VegaError::Paused);
    match kind {
        CollateralSaleKind::ForcedUncoveredLoss => {}
        CollateralSaleKind::ForcedLiquidation => {
            let root = ctx.accounts.vega_state.key();
            let read = ctx.accounts.rate.read(&root)?;
            return open_liquidation_lot(
                ctx.accounts,
                ctx.remaining_accounts,
                ctx.bumps.liquidity_caller,
                epoch,
                mint,
                || read.protective(),
            );
        }
        CollateralSaleKind::Voluntary => return err!(CollateralAuctionError::SaleNotRequired),
    }
    let a = ctx.accounts;
    let remaining = ctx.remaining_accounts;
    let root = a.vega_state.key();
    let (pool, trader) = (a.pool.key(), a.trader_account.key());
    require!(
        a.pool.epoch == epoch
            && a.pool.version == crate::state::funding::CASH_POOL_VERSION
            && a.pool.units == 1
            && a.pool.vega_state == root
            && a.pool.quote_mint == a.vega_state.settlement_mint
            && a.trader_account.vega_state == root,
        ClearingError::Binding
    );
    a.settlement
        .require_bound(a.settlement.key(), pool, epoch, trader)?;
    require_collateral_list(&a.funding_collateral, pool, epoch, trader)?;
    let companion = bind_trader_state(pool, epoch, trader, &a.cash, &a.portfolio, &a.compartment)?;
    let carry = companion.as_deref();
    // A lot locks units at opening and releases the rest when it ends, so a
    // trader with nothing locked has no lot open.
    require!(
        a.funding_collateral
            .balances
            .iter()
            .all(|b| b.locked_in_lot == 0),
        CollateralAuctionError::LotAlreadyOpen
    );
    sold_balance(&a.funding_collateral, &mint)?;
    let layout = Layout::of(&a.portfolio, &a.funding_collateral, &mint, remaining.len())?;
    // The payer may be the authority; any other repeat is refused.
    let mut named = a.to_account_infos();
    if a.payer.key() == a.authority.key() {
        if let Some(i) = named.iter().rposition(|x| x.key() == a.payer.key()) {
            named.remove(i);
        }
    }
    // The snapshot and the policy are bound to their canonical addresses
    // below, so only the pairs need the distinctness check on that route.
    let checked = if layout.by_snapshot {
        &remaining[layout.markets_end..layout.pairs_end]
    } else {
        &remaining[..layout.pairs_end]
    };
    require_distinct_except_feeds(&named, checked, layout.positions_read())?;

    // Alarm runs at the (lower) read; Broken waits.
    let rate = a.rate.read(&root)?.protective()?;
    let now = Clock::get()?.unix_timestamp;
    let snapshot = if layout.by_snapshot {
        Some(fresh_snapshot(a, &remaining[0], &remaining[1], now, rate)?)
    } else {
        None
    };
    let verdict = SaleTrigger {
        root: &a.vega_state,
        config: &a.config,
        pool: &a.pool,
        trader: &a.trader_account,
        settlement: &a.settlement,
        cash: &a.cash,
        portfolio: &a.portfolio,
        carry,
        collateral: &a.funding_collateral,
        consent: &a.borrow_consent,
        liquidity_config: &a.liquidity_config,
        debt_pool: &a.debt_pool,
        borrow_record: &a.borrow_record,
        caller: a.liquidity_caller.key(),
        rate,
        snapshot: snapshot.as_ref().map(|(s, c)| (&s.data, *c)),
    }
    .judge(
        layout.health(remaining, a.config.collateral_margin),
        layout.markets_omitted,
        now,
    )?;
    let (target, debt) = (verdict.sale(), verdict.debt);
    require!(target > 0, CollateralAuctionError::SaleNotRequired);
    require_no_lot(&a.collateral_lot)?;
    let quantity = sold_balance(&a.funding_collateral, &mint)?.unlocked()?;
    require!(quantity > 0, CollateralError::InsufficientCollateral);

    let pairs = &remaining[layout.markets_end..layout.pairs_end];
    let mut quotes = read_quotes(root, &layout.mints, pairs, now)?;
    let i = layout
        .mints
        .binary_search(&mint)
        .map_err(|_| error!(CollateralError::InsufficientCollateral))?;
    // `read_quotes` has bound the pair to the canonical entry of `mint`.
    let asset = CollateralAsset::try_deserialize(&mut pairs[2 * i].try_borrow_data()?.as_ref())?;
    let price = read_price(&asset, &pairs[2 * i + 1])?.price;
    quotes[i] = quote_at(&asset, price);
    let market = bound_market(&a.auction_market, &mint, false)?
        .ok_or_else(|| error!(SettlementError::LiquidityBinding))?;
    require!(
        market.collateral_decimals == asset.decimals,
        SettlementError::LiquidityBinding
    );
    let balances = &a.funding_collateral.balances;
    // The cash at the rate: the fill test adds the sale's USD cost to it.
    let cross = FundingCashState {
        cash_numerator: a.cash.bucket().view(rate)?,
        remainder: a.cash.carry,
    };
    let fills = |m: Pubkey, q: &CollateralQuote, mk: &AuctionMarket, available: u64| {
        let Some(price) = q.price else {
            return Ok(false);
        };
        let unit = unit_price_6dec(price, full_discount(mk, q.haircut_bps))?;
        sale_fills(
            &quotes, balances, cross, m, q.decimals, available, unit, target, debt,
        )
    };
    // The sold mint at the price just read, whatever its entry's status.
    let sold_quote = CollateralQuote {
        price: Some(price),
        ..quotes[i]
    };
    require!(
        fills(mint, &sold_quote, &market, quantity)?,
        CollateralAuctionError::NotFillable
    );
    for (m, ai) in layout
        .order_mints
        .iter()
        .zip(&remaining[layout.pairs_end..])
    {
        let Some(other) = bound_market(ai, m, true)? else {
            continue;
        };
        if !other.enabled || other.sale_priority <= market.sale_priority {
            continue;
        }
        let j = layout
            .mints
            .binary_search(m)
            .map_err(|_| error!(CollateralError::CollateralSetIncomplete))?;
        // Priced from its own feed, so an entry that counts nothing is
        // still sold first; a price that cannot be used now passes it over.
        let entry =
            CollateralAsset::try_deserialize(&mut pairs[2 * j].try_borrow_data()?.as_ref())?;
        let order_price = match read_price(&entry, &pairs[2 * j + 1]) {
            Ok(index) => index.price,
            Err(e) if is_price_unavailable(&e) => continue,
            Err(e) => return Err(e),
        };
        let order_quote = CollateralQuote {
            price: Some(order_price),
            ..quotes[j]
        };
        let available = balances[j].unlocked()?;
        require!(
            !fills(*m, &order_quote, &other, available)?,
            CollateralAuctionError::SaleOrder
        );
    }

    // Both sale fees on the loss the lot is for, added to its target and
    // raised after the loss. The fill check above uses the loss alone: a
    // fee the collateral cannot raise is waived, it never blocks the sale.
    let liquidity = debt_margin::load_config(&a.liquidity_config, &a.vega_state.settlement_mint)?;
    let fees = sale_target(
        target,
        0,
        liquidity.sale_liquidation_fee_bps,
        liquidity.auction_fee_bps,
        LotKind::ForcedUncoveredLoss,
    )?;
    a.funding_collateral.lock_in_lot(&mint, quantity)?;
    a.cash.forced_lot_liquidation_fee_due = fees.liquidation_fee;
    a.cash.forced_lot_auction_fee_due = fees.auction_fee;
    LotCpi {
        program: &a.liquidity_program,
        config: &a.liquidity_config,
        caller: &a.liquidity_caller,
        caller_bump: ctx.bumps.liquidity_caller,
    }
    .open(
        &a.payer.to_account_info(),
        &a.auction_market,
        &a.trader_account.to_account_info(),
        &a.collateral_lot,
        &a.system_program.to_account_info(),
        OpenLotArgs {
            interface_version: INTERFACE_VERSION,
            kind: LotKind::ForcedUncoveredLoss,
            target_proceeds: fees.target,
            quantity,
            min_price_6dec: 0,
            expiry_ts: 0,
            liquidation_event: Pubkey::default(),
            haircut_bps: asset.haircut_bps,
        },
    )?;
    let lot = load_lot(&a.collateral_lot, &trader, &mint)?
        .ok_or_else(|| error!(SettlementError::LiquidityBinding))?;
    emit!(CollateralSaleOpened {
        trader_account: trader,
        mint,
        kind: CollateralSaleKind::ForcedUncoveredLoss,
        target: fees.target,
        quantity,
        oracle_price: price,
        lot_id: lot.lot_id,
    });
    // Can worsen health: any health snapshot taken before it is void.
    a.cash.bump_health_seq()?;
    Ok(())
}

/// Where each part of the remaining accounts ends, and the mints the sale
/// order reads.
struct Layout {
    /// 0 when the triples are left out; `SNAPSHOT_ACCOUNTS` on the snapshot
    /// route.
    markets_end: usize,
    markets_omitted: bool,
    /// The health is read from the trader's `HealthSnapshot` (and the
    /// policy that dates it) passed in place of the triples.
    by_snapshot: bool,
    pairs_end: usize,
    /// Every held mint, sorted (the list is).
    mints: Vec<Pubkey>,
    /// The other held mints with units held, sorted.
    order_mints: Vec<Pubkey>,
}

impl Layout {
    /// The layout of `len` remaining accounts, the triples present or left
    /// out (`CollateralSetIncomplete` for any other count).
    fn of(
        portfolio: &FundingPortfolio,
        list: &FundingCollateral,
        mint: &Pubkey,
        len: usize,
    ) -> Result<Self> {
        let positions = usize::from(portfolio.state.position_count);
        let mints: Vec<Pubkey> = list.balances.iter().map(|b| b.mint).collect();
        // No lot is open (checked before), so every unit held is free.
        let order_mints: Vec<Pubkey> = list
            .balances
            .iter()
            .filter(|b| b.mint != *mint && b.amount > 0)
            .map(|b| b.mint)
            .collect();
        let pairs = 2 * mints.len();
        let health = len
            .checked_sub(order_mints.len())
            .ok_or_else(|| error!(CollateralError::CollateralSetIncomplete))?;
        // `3 · positions` is never 2, so the routes cannot be confused.
        let (markets_end, markets_omitted, by_snapshot) = if health == SNAPSHOT_ACCOUNTS + pairs {
            (SNAPSHOT_ACCOUNTS, false, true)
        } else {
            let (end, omitted) = split_health(health, positions, pairs)?;
            (end, omitted, false)
        };
        Ok(Self {
            markets_end,
            markets_omitted,
            by_snapshot,
            pairs_end: markets_end + pairs,
            mints,
            order_mints,
        })
    }

    /// The positions whose triples are passed (none on the snapshot route).
    fn positions_read(&self) -> usize {
        if self.by_snapshot {
            0
        } else {
            self.markets_end / 3
        }
    }

    /// What the classification reads: the triples, then the pairs while
    /// collateral counts for margin (the cover reads none otherwise); on
    /// the snapshot route nothing (the snapshot holds both).
    fn health<'b, 'info>(
        &self,
        remaining: &'b [AccountInfo<'info>],
        collateral_margin: bool,
    ) -> &'b [AccountInfo<'info>] {
        if self.by_snapshot {
            &remaining[..0]
        } else if collateral_margin {
            &remaining[..self.pairs_end]
        } else {
            &remaining[..self.markets_end]
        }
    }
}

/// The accounts that replace the market triples on the snapshot route: the
/// trader's `HealthSnapshot`, then the pool's `LiquidationPolicy`.
const SNAPSHOT_ACCOUNTS: usize = 2;

/// The trader's own `HealthSnapshot` (`load_health_snapshot`) and its
/// equity now. As at `begin_liquidation`, only a snapshot the liquidation
/// key wrote opens a sale (`SnapshotMismatch`), and its part 2 must be
/// within the policy's `begin_part2_max_slots` (`SnapshotPart2TooOld`), so
/// nobody else can pick the moment a sale is judged. No per-market price
/// band is checked: that needs the market accounts the route leaves out.
/// The equity is taken as every reader takes it (`snapshot_equity`: refused
/// unless complete, taken under the current risk epoch and funding
/// publications, the account unchanged in a way that can worsen it since,
/// within the policy's maximum age and in the current UTC hour; the credits
/// and debits since added, the interest bound charged and the shares valued
/// at `rate`).
fn fresh_snapshot(
    a: &OpenForcedCollateralSale,
    snapshot: &AccountInfo,
    policy: &AccountInfo,
    now: i64,
    rate: u64,
) -> Result<(Box<HealthSnapshot>, i128)> {
    let (root, pool, trader) = (a.vega_state.key(), a.pool.key(), a.trader_account.key());
    let s = load_health_snapshot(snapshot, &trader, &pool)?;
    require!(
        a.config.is_liquidation_signer(&s.data.writer),
        LiquidationError::SnapshotMismatch
    );
    let policy = load_policy(policy, &root, &pool)?;
    let since_part2 = Clock::get()?
        .slot
        .checked_sub(s.data.part2_slot)
        .ok_or_else(|| error!(VegaError::MathOverflow))?;
    require!(
        since_part2 <= u64::from(policy.begin_part2_max_slots),
        LiquidationError::SnapshotPart2TooOld
    );
    let equity = snapshot_equity(&s.data, &a.config, &a.pool, &policy, &a.cash, now, rate)?;
    Ok((s, equity))
}

fn sold_balance<'a>(
    list: &'a FundingCollateral,
    mint: &Pubkey,
) -> Result<&'a FundingCollateralBalance> {
    list.balances
        .iter()
        .find(|b| b.mint == *mint)
        .ok_or_else(|| error!(CollateralError::InsufficientCollateral))
}

/// The discount at the end of `market`'s ramp, clamped at the haircut: the
/// lowest price a lot opened now can reach.
fn full_discount(market: &AuctionMarket, haircut_bps: u16) -> u16 {
    discount_bps(
        0,
        i64::from(market.ramp_secs),
        market.max_discount_bps,
        market.ramp_secs,
        haircut_bps,
    )
}

/// `AuctionPriceUnavailable`: the price cannot be used right now.
fn is_price_unavailable(e: &Error) -> bool {
    matches!(e, Error::AnchorError(x)
        if x.error_code_number == u32::from(CollateralAuctionError::AuctionPriceUnavailable))
}
