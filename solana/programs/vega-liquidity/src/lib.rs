//! vega-liquidity: the debt pool and the collateral auction that Vega calls
//! through CPI during settlement. Entry points only; logic lives in
//! `instructions/`.

use anchor_lang::prelude::*;

pub mod auction_math;
pub mod caller;
pub mod constants;
pub mod errors;
pub mod events;
pub mod instructions;
pub mod math;
pub mod preflight;
pub mod state;
pub mod token;

use instructions::*;
use state::{AuctionMarketParams, DebtParams, LineParams, PauseScope, Role};

include!(concat!(env!("OUT_DIR"), "/declare_id.rs"));

#[program]
pub mod vega_liquidity {
    use super::*;

    /// Creates the global config. Signed by the program upgrade authority.
    /// Records the USDaf mint, Vega's caller PDA and Vega's USDaf vault, and
    /// the admin, pause and treasury keys. Every flag starts off except
    /// `settle_reassess_enabled`, which only acts once reservations are on.
    pub fn initialize(ctx: Context<Initialize>, args: InitializeArgs) -> Result<()> {
        initialize_handler(ctx, args)
    }

    /// Admin proposes a new key for a role; the default key cancels.
    pub fn propose_role(ctx: Context<ProposeRole>, role: Role, new_key: Pubkey) -> Result<()> {
        propose_role_handler(ctx, role, new_key)
    }

    /// The proposed key accepts its role.
    pub fn accept_role(ctx: Context<AcceptRole>, role: Role) -> Result<()> {
        accept_role_handler(ctx, role)
    }

    /// Pause (pause authority or admin) or unpause (admin only) a scope;
    /// the debt pool is accrued first, as no interest runs while it is paused.
    pub fn set_pause(ctx: Context<SetPause>, scope: PauseScope, paused: bool) -> Result<()> {
        set_pause_handler(ctx, scope, paused)
    }

    /// Admin sets the borrow, auction, liquidation-hook, auto-repay,
    /// reserve and settlement-reassessment feature flags.
    pub fn set_feature_flags(ctx: Context<SetFeatureFlags>, args: FeatureFlagsArgs) -> Result<()> {
        set_feature_flags_handler(ctx, args)
    }

    /// Admin sets the debt-pool rate curve and borrow limits, within bounds.
    pub fn set_debt_params(ctx: Context<SetDebtParams>, params: DebtParams) -> Result<()> {
        set_debt_params_handler(ctx, params)
    }

    /// Admin sets the credit-line parameters (reservation fee,
    /// re-reservation, per-record cap, reserve step), within bounds; the pool
    /// is accrued at the old fee first.
    pub fn set_line_params(ctx: Context<SetLineParams>, params: LineParams) -> Result<()> {
        set_line_params_handler(ctx, params)
    }

    /// Admin creates or updates the auction market of a collateral mint,
    /// within bounds; a keeper reward is refused. Running lots keep the curve
    /// they opened with.
    pub fn set_auction_market(
        ctx: Context<SetAuctionMarket>,
        params: AuctionMarketParams,
    ) -> Result<()> {
        set_auction_market_handler(ctx, params)
    }

    /// Vega opens a lot of collateral it has locked for a trader, copying
    /// the market's curve and the haircut Vega passes. One lot per trader
    /// and mint.
    pub fn open_lot(ctx: Context<OpenLot>, args: OpenLotArgs) -> Result<()> {
        open_lot_handler(ctx, args)
    }

    /// Vega records a purchase from a lot after this program re-prices it
    /// from the lot's snapshot and the oracle value Vega read. Vega moves
    /// the tokens in the same instruction.
    pub fn fill_lot(ctx: Context<FillLot>, args: FillLotArgs) -> Result<()> {
        fill_lot_handler(ctx, args)
    }

    /// Vega closes a lot for a reason that fits it and returns the rent to
    /// its payer. Never paused; refused while Vega holds proceeds locked
    /// (reserved for the liquidation's repayment; no Vega instruction sets
    /// that hold yet).
    pub fn close_lot(ctx: Context<CloseLot>, args: CloseLotArgs) -> Result<()> {
        close_lot_handler(ctx, args)
    }

    /// Vega turns an uncovered-loss or voluntary lot into a liquidation lot,
    /// keeping its opening time and curve. Reserved for the liquidation
    /// takeover: no Vega instruction calls it yet.
    pub fn convert_lot(ctx: Context<ConvertLot>, args: ConvertLotArgs) -> Result<()> {
        convert_lot_handler(ctx, args)
    }

    /// Admin sets the two forced-sale fees (insurance and auction), each at
    /// most `MAX_SALE_FEE_BPS`.
    pub fn set_sale_fees(ctx: Context<SetSaleFees>, args: SaleFeesArgs) -> Result<()> {
        set_sale_fees_handler(ctx, args)
    }

    /// Vega pays a forced sale's auction fee into the debt pool. Gated as a
    /// liquidation repayment.
    pub fn receive_auction_fee(
        ctx: Context<ReceiveAuctionFee>,
        args: ReceiveAuctionFeeArgs,
    ) -> Result<()> {
        receive_auction_fee_handler(ctx, args)
    }

    /// Vega writes off what a line still owes after its trader's collateral
    /// is all sold. Moves no tokens; not stopped by the debt pause.
    pub fn record_lender_loss(
        ctx: Context<RecordLenderLoss>,
        args: RecordLenderLossArgs,
    ) -> Result<()> {
        record_lender_loss_handler(ctx, args)
    }

    /// Vega pays back part of a loss the pool wrote off for a line, from the
    /// sale of collateral its liquidation had recovered.
    pub fn recover_lender_loss(
        ctx: Context<RecoverLenderLoss>,
        args: RecoverLenderLossArgs,
    ) -> Result<()> {
        recover_lender_loss_handler(ctx, args)
    }

    /// Admin creates the debt pool of the configured USDaf mint and its vault.
    pub fn init_debt_pool(ctx: Context<InitDebtPool>) -> Result<()> {
        init_debt_pool_handler(ctx)
    }

    /// Treasury adds lendable USDaf to the pool.
    pub fn fund_debt_pool(ctx: Context<FundDebtPool>, amount: u64) -> Result<()> {
        fund_debt_pool_handler(ctx, amount)
    }

    /// Treasury takes free (unlent) USDaf out of the pool.
    pub fn withdraw_debt_pool(ctx: Context<WithdrawDebtPool>, amount: u64) -> Result<()> {
        withdraw_debt_pool_handler(ctx, amount)
    }

    /// Anyone brings the pool's rate accumulator up to now.
    pub fn accrue_interest(ctx: Context<AccrueInterest>) -> Result<()> {
        accrue_interest_handler(ctx)
    }

    /// Vega writes the authorized limit and consent version of a trader's
    /// credit line, creating the line record on the first call. Moves no
    /// money; never paused.
    pub fn set_line_authorization(
        ctx: Context<SetLineAuthorization>,
        args: SetLineAuthorizationArgs,
    ) -> Result<()> {
        set_line_authorization_handler(ctx, args)
    }

    /// Vega sets pool cash aside for a trader's line, within the authorized
    /// limit and the pool's unreserved cash.
    pub fn reserve_line(ctx: Context<ReserveLine>, args: ReserveLineArgs) -> Result<()> {
        reserve_line_handler(ctx, args)
    }

    /// Vega gives part of a trader's reservation back to the pool's free
    /// cash. Never paused.
    pub fn release_line(ctx: Context<ReleaseLine>, args: ReleaseLineArgs) -> Result<()> {
        release_line_handler(ctx, args)
    }

    /// Vega draws part or all of a trader's reservation into its USDaf vault
    /// to cover a settlement or liquidation loss.
    pub fn draw_line(ctx: Context<DrawLine>, args: DrawLineArgs) -> Result<()> {
        draw_line_handler(ctx, args)
    }

    /// Vega repays a trader's debt from its USDaf vault: reservation fee,
    /// then interest, then principal. A line record is never closed.
    pub fn repay(ctx: Context<Repay>, args: RepayArgs) -> Result<()> {
        repay_handler(ctx, args)
    }
}
