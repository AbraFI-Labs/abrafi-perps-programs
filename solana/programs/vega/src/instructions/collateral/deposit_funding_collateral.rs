//! `deposit_funding_collateral`: the trader owner moves a non-USDaf registry
//! token into its vault and the trader's `FundingCollateral` balance grows by
//! exactly the amount the vault received.
//!
//! Non-USDaf collateral is custody only: it is never cash, never part of the
//! pool's aggregate cash or USDaf custody mirror, and never pays a pending
//! gain. It counts toward cross margin (its haircut value) only while
//! `ProtocolConfig.collateral_margin` is on.
//!
//! While the account is locked in a liquidation event, only more of a mint
//! already on its collateral list is accepted (curing the event); a new mint
//! is refused (`NewCollateralMintLocked`): the event's sale and recovery
//! work on the mints it began with, and a new one could not be recovered
//! once the event's recovered collateral was released.
use crate::constants::{
    FUNDING_CASH_SEED, PROTOCOL_CONFIG_SEED, TRADER_SEED, VAULT_AUTHORITY_SEED, VEGA_STATE_SEED,
};
use crate::state::ProtocolConfig;
use crate::{
    errors::{CollateralError, LiquidationRecoveryError, SettlementError, VegaError},
    events::FundingCollateralDeposited,
    instructions::admin::clearing_funding_state::{supported_root, CASH_POOL_SEED},
    instructions::collateral::collateral_custody::{
        distinct_accounts, require_collateral_binding, resize_exact, token_amount,
    },
    spl,
    state::{
        funding::{CashPool, FundingCash},
        screen_mint, CollateralAsset, CollateralStatus, FundingCollateral, TraderAccount,
        VegaState, COLLATERAL_ASSET_SEED, FUNDING_COLLATERAL_SEED,
    },
};
use anchor_lang::prelude::*;

#[derive(Accounts)]
pub struct DepositFundingCollateral<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump = vega_state.bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    #[account(
        seeds = [TRADER_SEED, owner.key().as_ref(), &trader_account.account_index.to_le_bytes()],
        bump = trader_account.bump,
    )]
    pub trader_account: Box<Account<'info, TraderAccount>>,
    #[account(
        seeds = [CASH_POOL_SEED, vega_state.key().as_ref(), vega_state.settlement_mint.as_ref(), &pool.epoch.to_le_bytes()],
        bump = pool.bump,
    )]
    pub pool: Box<Account<'info, CashPool>>,
    #[account(
        mut,
        seeds = [FUNDING_COLLATERAL_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump = funding_collateral.bump,
    )]
    pub funding_collateral: Box<Account<'info, FundingCollateral>>,
    #[account(
        mut,
        seeds = [COLLATERAL_ASSET_SEED, vega_state.key().as_ref(), mint.key().as_ref()],
        bump = collateral_asset.bump,
    )]
    pub collateral_asset: Box<Account<'info, CollateralAsset>>,
    /// CHECK: the entry's mint; owner, decimals and freeze authority re-checked in the handler.
    pub mint: UncheckedAccount<'info>,
    /// CHECK: must be the entry's vault, owned by the vault authority.
    #[account(
        mut,
        address = collateral_asset.vault @ CollateralError::CollateralBinding,
    )]
    pub vault: UncheckedAccount<'info>,
    /// CHECK: Vega's token authority PDA, bound by its seeds (`[VAULT_AUTHORITY_SEED]`);
    /// the handler requires the entry's vault to be owned by it.
    #[account(
        seeds = [VAULT_AUTHORITY_SEED],
        bump,
    )]
    pub vault_authority: UncheckedAccount<'info>,
    /// CHECK: the depositor's token account of the mint; checked in the handler.
    #[account(mut)]
    pub trader_token_account: UncheckedAccount<'info>,
    /// CHECK: must be the entry's token program (classic SPL Token).
    #[account(
        address = collateral_asset.token_program @ VegaError::InvalidTokenProgram,
        executable,
    )]
    pub token_program: UncheckedAccount<'info>,
    /// Signs the transfer and pays the rent of a new balance entry.
    #[account(mut)]
    pub owner: Signer<'info>,
    pub system_program: Program<'info, System>,
    /// The trader's cash: whether it is locked in a liquidation event, and
    /// the collateral credit of a deposit made while a health snapshot
    /// stands.
    #[account(
        mut,
        seeds = [FUNDING_CASH_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump = cash.bump,
    )]
    pub cash: Box<Account<'info, FundingCash>>,
    /// Holds the compliance attester whose approval the deposit needs.
    #[account(
        seeds = [PROTOCOL_CONFIG_SEED, vega_state.key().as_ref()],
        bump = config.bump,
    )]
    pub config: Box<Account<'info, ProtocolConfig>>,
    /// CHECK: the instructions sysvar, by address; read only through the
    /// checked loaders (`kyt_approval::require_approval`).
    #[account(address = anchor_lang::solana_program::sysvar::instructions::ID)]
    pub instructions_sysvar: UncheckedAccount<'info>,
    /// CHECK: the owner wallet's Vega compliance record address,
    /// derived and read by `require_unrestricted`.
    pub restriction: UncheckedAccount<'info>,
}

pub fn deposit_funding_collateral(
    ctx: Context<DepositFundingCollateral>,
    epoch: u64,
    amount: u64,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    // The wallet's Vega compliance entry, then the compliance approval,
    // before every other check and any write (`KytAccounts::require`). The
    // approval's mint is the collateral entry's (its seeds bind the two).
    let approval = {
        use crate::instructions::collateral::kyt_approval::*;
        let a = &ctx.accounts;
        KytAccounts {
            config: &a.config,
            instructions_sysvar: &a.instructions_sysvar,
            restriction: &a.restriction,
        }
        .require(
            &ApprovalRequest {
                action: KytAction::DepositCollateral,
                owner: a.owner.key(),
                mint: a.mint.key(),
                amount,
                token_account: a.trader_token_account.key(),
            },
            Clock::get()?.unix_timestamp,
        )?
    };
    let a = ctx.accounts;
    // Both pauses and the root's obligations, as for the USDaf deposit.
    supported_root(&a.vega_state)?;
    require_collateral_binding(
        &a.vega_state,
        &a.pool,
        &a.trader_account,
        a.owner.key(),
        &a.funding_collateral,
        &a.collateral_asset,
        epoch,
    )?;
    let asset = &a.collateral_asset;
    require!(
        asset.status == CollateralStatus::Active,
        CollateralError::AssetNotActive
    );
    require!(amount > 0, VegaError::ZeroAmount);
    distinct_accounts(&a.to_account_infos(), &asset.token_program)?;
    require_keys_eq!(
        *a.mint.owner,
        asset.token_program,
        CollateralError::InvalidMint
    );
    screen_mint(
        &a.mint.try_borrow_data()?,
        asset.decimals,
        asset.freeze_authority,
    )?;
    let mint = asset.mint;
    require!(
        a.cash.liquidation_event_seq == 0
            || a.funding_collateral.balances.iter().any(|b| b.mint == mint),
        LiquidationRecoveryError::NewCollateralMintLocked
    );
    let before = token_amount(
        &a.vault,
        &asset.token_program,
        mint,
        a.vault_authority.key(),
    )?;
    let source = token_amount(
        &a.trader_token_account,
        &asset.token_program,
        mint,
        a.owner.key(),
    )?;
    require!(source >= amount, CollateralError::InsufficientTokenBalance);
    // The vault never holds less than the trader balances it backs.
    require!(
        before >= asset.total_deposited,
        SettlementError::CustodyMismatch
    );
    let total = asset
        .total_deposited
        .checked_add(amount)
        .ok_or_else(|| error!(VegaError::MathOverflow))?;
    require!(
        total <= asset.deposit_cap,
        CollateralError::DepositCapExceeded
    );
    let balance = a
        .funding_collateral
        .balance(&mint)
        .checked_add(amount)
        .ok_or_else(|| error!(VegaError::MathOverflow))?;
    require!(
        balance <= asset.max_per_account,
        CollateralError::AccountCapExceeded
    );
    let expected = before
        .checked_add(amount)
        .ok_or_else(|| error!(VegaError::MathOverflow))?;

    // A trader holds at most as many distinct tokens as a health snapshot
    // can value: a ninth would make the account impossible to snapshot, and
    // so impossible to liquidate.
    require!(
        a.funding_collateral.balances.iter().any(|b| b.mint == mint)
            || a.funding_collateral.balances.len() < crate::state::MAX_SNAPSHOT_MINTS,
        CollateralError::TooManyCollateralMints
    );
    // Updated in place: a later failure reverts the whole instruction.
    if a.funding_collateral.credit(mint, amount)? {
        let len = FundingCollateral::space(a.funding_collateral.balances.len())?;
        resize_exact(
            &a.funding_collateral.to_account_info(),
            &a.owner.to_account_info(),
            &a.system_program.to_account_info(),
            len,
        )?;
    }
    spl::transfer_checked(
        &a.token_program.to_account_info(),
        &a.trader_token_account.to_account_info(),
        &a.mint.to_account_info(),
        &a.vault.to_account_info(),
        &a.owner.to_account_info(),
        amount,
        asset.decimals,
    )?;
    let after = token_amount(
        &a.vault,
        &asset.token_program,
        mint,
        a.vault_authority.key(),
    )?;
    require!(after == expected, SettlementError::CustodyMismatch);

    a.collateral_asset.total_deposited = total;
    credit_snapshot(
        ctx.remaining_accounts,
        &mut a.cash,
        &a.pool.key(),
        epoch,
        &a.trader_account.key(),
        &mint,
        amount,
    )?;
    emit!(FundingCollateralDeposited {
        owner: a.owner.key(),
        trader_account: a.trader_account.key(),
        pool: a.pool.key(),
        mint,
        amount,
        balance,
        total_deposited: total,
    });
    approval.emit_used(a.trader_account.key())
}

/// The collateral credit of a deposit made while a health snapshot of the
/// trader stands. Remaining accounts: none (no credit; the deposit counts at
/// the next snapshot), or exactly the trader's `HealthSnapshot`, writable
/// (the credit goes on the named cash account). The deposit is credited at the
/// snapshot's price for the token less the snapshot's band, after haircut,
/// rounded down, and only by the increase it makes in the recognized
/// collateral (under the line cap, in `min(H, P + R)`); 0 while collateral
/// does not count, for a token the snapshot does not hold, or when the
/// snapshot is incomplete or already void (`health_seq` moved). A credit never
/// bumps `health_seq`. Out of line: its accounts are read on the heap,
/// not in the handler's SBF stack frame.
#[inline(never)]
fn credit_snapshot(
    remaining: &[AccountInfo],
    cash: &mut FundingCash,
    pool: &Pubkey,
    epoch: u64,
    trader: &Pubkey,
    mint: &Pubkey,
    amount: u64,
) -> Result<()> {
    use crate::constants::HEALTH_SNAPSHOT_SEED;
    use crate::math::health_snapshot::{collateral_deposit_credit, CreditBase};
    use crate::state::{HealthSnapshot, SNAPSHOT_COMPLETE};
    if remaining.is_empty() {
        return Ok(());
    }
    let [snap_ai] = remaining else {
        return err!(CollateralError::CollateralBinding);
    };
    let (snap_key, _) =
        Pubkey::find_program_address(&[HEALTH_SNAPSHOT_SEED, trader.as_ref()], &crate::ID);
    require!(
        snap_ai.key() == snap_key
            && *snap_ai.owner == crate::ID
            && snap_ai.is_writable
            && !snap_ai.is_signer,
        CollateralError::CollateralBinding
    );
    require!(
        cash.version == crate::state::funding::FUNDING_CASH_VERSION
            && cash.epoch == epoch
            && cash.pool == *pool
            && cash.trader_account == *trader,
        CollateralError::CollateralBinding
    );
    let mut snap = Box::new(HealthSnapshot::try_deserialize(
        &mut snap_ai.try_borrow_data()?.as_ref(),
    )?);
    require!(
        snap.trader_account == *trader
            && snap.pool == *pool
            && snap.version == crate::state::HEALTH_SNAPSHOT_VERSION,
        CollateralError::CollateralBinding
    );
    let d = &snap.data;
    let Some(index) = d.mints().iter().position(|m| m.mint == *mint) else {
        return Ok(());
    };
    if d.parts_done != SNAPSHOT_COMPLETE
        || d.health_seq_at != cash.health_seq
        || !d.collateral_counts
    {
        return Ok(());
    }
    let base = CreditBase {
        values: d
            .mints()
            .iter()
            .map(|m| crate::math::collateral::CollateralValue {
                value: m.value,
                share_bps: m.share_bps,
            })
            .collect(),
        own_cash: d.own_cash_at,
        principal: d.principal,
        reserved: d.reserved,
        recognition: d.recognition,
    };
    let m = d.mints[index];
    let (credit, value) = collateral_deposit_credit(
        &base,
        index,
        amount,
        m.decimals,
        m.price,
        m.haircut_bps,
        d.collateral_band_bps,
    )?;
    snap.data.mints[index].value = value;
    cash.add_collateral_credit(credit)?;
    let mut out = snap_ai.try_borrow_mut_data()?;
    let mut w: &mut [u8] = &mut out[..];
    snap.try_serialize(&mut w)
}
