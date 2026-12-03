//! `configure_liquidation_policy`: every change to a pool's liquidation
//! policy, by revision compare-and-swap.
//!
//! The config authority makes every change; the pause key may only set
//! stage pause bits. Remaining accounts, exactly, per variant:
//! - `SetMarket`: the market's `PerpMarket`, its round account (writable;
//!   created here on first use, the payer paying rent), then its
//!   `FundingMarket` in this pool;
//! - `RemoveMarket`: the market's `PerpMarket` (its open interest must be 0);
//! - `VerifyMarkets`: (PerpMarket, round, FundingMarket) for the next rows
//!   from the cursor;
//! - `SetEnabled(true)`: the pool's `InsuranceFund` only;
//! - every other variant: none.
use crate::constants::{
    CASH_POOL_SEED, INSURANCE_FUND_SEED, LIQUIDATION_POLICY_SEED, LIQUIDATION_ROUND_SEED,
    PERP_MARKET_SEED, PROTOCOL_CONFIG_SEED, VEGA_STATE_SEED,
};
use crate::{
    errors::{LiquidationError, LiquidationRecoveryError, VegaError},
    events::LiquidationPolicyChanged,
    instructions::copy::follower::create_pda,
    state::{
        check_global, check_market, config::COLLATERAL_RECOGNITION_OFF, funding::CashPool,
        InsuranceFund, LiquidationGlobalParams, LiquidationMarketRound, LiquidationPolicy,
        PerpMarket, PolicyMarket, ProtocolConfig, VegaState, LIQUIDATION_ROUND_VERSION,
    },
};
use anchor_lang::prelude::*;

/// Whether every liquidation stage an event can enter is built (the loan
/// repayment, the collateral sale, insurance, both ADLs, the write-off, the
/// escape, the recovery exits and the held sale of what a release leaves),
/// so no event can reach a stage with no exit. While it was false enabling
/// was refused on chain (`LiquidationStagesIncomplete`, kept declared and
/// checked: error codes are append-only, and a build that sets it false
/// again refuses enabling the same way). It may only be true with netting
/// against the trader's own gain off (`policy::NET_LOSS_AGAINST_OWN_GAIN`).
pub const LIQUIDATION_STAGES_COMPLETE: bool = true;

// A build that enables liquidation with netting on does not compile.
const _: () = assert!(
    !LIQUIDATION_STAGES_COMPLETE
        || !crate::instructions::settlement::policy::NET_LOSS_AGAINST_OWN_GAIN
);

/// One policy change. Append-only: the Borsh tag is the variant index.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum LiquidationPolicyUpdate {
    SetGlobal(LiquidationGlobalParams),
    SetMarket(PolicyMarket),
    RemoveMarket {
        market: Pubkey,
    },
    /// `set` bits are set, then `clear` bits cleared. The pause key may only
    /// set (`clear` must be 0).
    SetPauseBits {
        set: u8,
        clear: u8,
    },
    SetEnabled {
        enabled: bool,
    },
    /// Verifies the next rows for enabling, from `ready_cursor` in row order:
    /// remaining accounts are (PerpMarket, round, FundingMarket) per row, 1 to
    /// `MAX_VERIFY_CHUNK` rows a call.
    VerifyMarkets,
}

impl LiquidationPolicyUpdate {
    fn kind(&self) -> u8 {
        match self {
            Self::SetGlobal(_) => 0,
            Self::SetMarket(_) => 1,
            Self::RemoveMarket { .. } => 2,
            Self::SetPauseBits { .. } => 3,
            Self::SetEnabled { .. } => 4,
            Self::VerifyMarkets => 5,
        }
    }
}

#[derive(Accounts)]
#[instruction(epoch: u64)]
pub struct ConfigureLiquidationPolicy<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump = vega_state.bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    #[account(
        mut,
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
        mut,
        seeds = [LIQUIDATION_POLICY_SEED, vega_state.key().as_ref(), pool.key().as_ref()],
        bump = policy.bump,
    )]
    pub policy: Box<Account<'info, LiquidationPolicy>>,
    /// The config authority, or the pause key for `SetPauseBits` that only sets.
    pub signer: Signer<'info>,
    /// Pays the rent of a round account `SetMarket` creates.
    #[account(mut)]
    pub payer: Signer<'info>,
    pub system_program: Program<'info, System>,
}

pub fn configure_liquidation_policy<'info>(
    ctx: Context<'_, '_, '_, 'info, ConfigureLiquidationPolicy<'info>>,
    epoch: u64,
    expected_revision: u64,
    update: LiquidationPolicyUpdate,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let a = ctx.accounts;
    let remaining = ctx.remaining_accounts;
    let signer = a.signer.key();
    a.pool.require_binding(epoch, &a.vega_state.key())?;
    require!(
        a.config.version == crate::state::config::PROTOCOL_CONFIG_VERSION,
        crate::clearing_core::ClearingError::Binding
    );
    let is_authority = signer == a.vega_state.authority;
    let is_pause_key =
        a.config.pause_authority != Pubkey::default() && signer == a.config.pause_authority;
    let allowed = match update {
        LiquidationPolicyUpdate::SetPauseBits { set, clear } => {
            is_authority || (is_pause_key && clear == 0 && set != 0)
        }
        _ => is_authority,
    };
    require!(allowed, LiquidationError::WrongAuthority);
    require!(
        a.policy.revision == expected_revision,
        LiquidationError::PolicyRevisionStale
    );
    let pool = a.pool.key();
    let root = a.vega_state.key();
    let mut market = Pubkey::default();
    match update {
        LiquidationPolicyUpdate::SetGlobal(g) => {
            require!(remaining.is_empty(), LiquidationError::RoundAccountMismatch);
            require!(
                !(a.policy.enabled && g.event_insurance_share_bps == 0),
                LiquidationError::InsuranceRequired
            );
            // An enabled policy always keeps an escape: without one an event
            // that stops making progress, and recovered collateral that
            // never sells again, would keep the account locked for good.
            require!(
                !(a.policy.enabled && g.escape_after_secs == 0),
                LiquidationRecoveryError::EscapeDelayRequired
            );
            check_global(&g, a.policy.rows())?;
            // Each row was checked against its market's oracle staleness at
            // the current snapshot age (`check_market`); an enabled policy
            // may not raise the age past what was checked. Raising it means
            // disabling, setting, re-verifying the rows, and enabling again.
            require!(
                !(a.policy.enabled && g.snapshot_max_age_secs > a.policy.snapshot_max_age_secs),
                LiquidationError::PolicyValueInvalid
            );
            let p = &mut a.policy;
            p.target_health_bps = g.target_health_bps;
            p.close_order = g.close_order;
            p.event_insurance_share_bps = g.event_insurance_share_bps;
            p.weekly_window_start = g.weekly_window_start;
            p.weekly_window_end = g.weekly_window_end;
            p.reopen_delay_secs = g.reopen_delay_secs;
            p.escape_after_secs = g.escape_after_secs;
            p.begin_part2_max_slots = g.begin_part2_max_slots;
            p.snapshot_max_age_secs = g.snapshot_max_age_secs;
            p.repay_from_leftover_on_margin = g.repay_from_leftover_on_margin;
            p.max_hold_secs = g.max_hold_secs;
            p.default_safety_divergence_bps = g.default_safety_divergence_bps;
            p.default_snapshot_price_band_bps = g.default_snapshot_price_band_bps;
            p.feed_silent_secs = g.feed_silent_secs;
            p.unsold_lots_before_unsellable = g.unsold_lots_before_unsellable;
            p.ready_cursor = 0;
            a.config.bump_risk_epoch()?;
        }
        LiquidationPolicyUpdate::SetMarket(row) => {
            require!(remaining.len() == 3, LiquidationError::RoundAccountMismatch);
            let m = load_market(&remaining[0], &row.market, &root)?;
            require_listed_in(&remaining[2], &pool, &row.market)?;
            check_market(
                &row,
                m.maintenance_margin_bps,
                &m.oracle,
                crate::oracle::effective_max_staleness_secs(m.oracle_max_staleness_secs),
                a.policy.snapshot_max_age_secs,
            )?;
            let payer = a.payer.to_account_info();
            let system = a.system_program.to_account_info();
            ensure_round(
                &remaining[1],
                &pool,
                &row.market,
                m.market_index,
                &payer,
                &system,
            )?;
            a.policy.upsert(row)?;
            a.policy.ready_cursor = 0;
            market = row.market;
            a.config.bump_risk_epoch()?;
        }
        LiquidationPolicyUpdate::RemoveMarket { market: removed } => {
            // The market's account shows its open interest: a market traders
            // still hold keeps its row (its round account is never closed, so
            // a later SetMarket finds it again).
            require!(remaining.len() == 1, LiquidationError::RoundAccountMismatch);
            let m = load_market(&remaining[0], &removed, &root)?;
            require!(
                m.oi_long == 0 && m.oi_short == 0,
                LiquidationError::MarketOpenInterest
            );
            // While enabled, a market that can still open positions keeps its
            // row (set it reduce-only or halted first).
            if a.policy.enabled {
                let rules =
                    crate::state::market_rules::read_rules(&remaining[0].try_borrow_data()?)?;
                require!(
                    rules.status != crate::state::market_rules::MarketStatus::Active,
                    LiquidationError::MarketActive
                );
            }
            a.policy.remove(&removed)?;
            a.policy.ready_cursor = 0;
            market = removed;
            a.config.bump_risk_epoch()?;
        }
        LiquidationPolicyUpdate::SetPauseBits { set, clear } => {
            require!(remaining.is_empty(), LiquidationError::RoundAccountMismatch);
            a.policy
                .set_pause_bits(set, clear, Clock::get()?.unix_timestamp);
        }
        LiquidationPolicyUpdate::SetEnabled { enabled: false } => {
            require!(remaining.is_empty(), LiquidationError::RoundAccountMismatch);
            a.policy.enabled = false;
        }
        LiquidationPolicyUpdate::SetEnabled { enabled: true } => {
            require_enable(a, remaining, &pool)?;
            // Last, so every other enable rule still reports its own error.
            require!(
                LIQUIDATION_STAGES_COMPLETE,
                LiquidationError::LiquidationStagesIncomplete
            );
            a.policy.enabled = true;
        }
        LiquidationPolicyUpdate::VerifyMarkets => {
            verify_markets(a, remaining, &pool, &root)?;
        }
    }
    a.policy.bump_revision()?;
    emit!(LiquidationPolicyChanged {
        policy: a.policy.key(),
        pool,
        revision: a.policy.revision,
        kind: update.kind(),
        market,
        enabled: a.policy.enabled,
        pause_bits: a.policy.pause_bits,
        signer,
    });
    Ok(())
}

/// Loads the canonical `PerpMarket` of `expected` under this root.
pub(crate) fn load_market(ai: &AccountInfo, expected: &Pubkey, root: &Pubkey) -> Result<PerpMarket> {
    require!(
        ai.key() == *expected && *ai.owner == crate::ID && !ai.executable,
        LiquidationError::RoundAccountMismatch
    );
    let m = PerpMarket::try_deserialize(&mut ai.try_borrow_data()?.as_ref())?;
    let canonical = Pubkey::create_program_address(
        &[PERP_MARKET_SEED, &m.market_index.to_le_bytes(), &[m.bump]],
        &crate::ID,
    );
    require!(
        canonical.ok() == Some(*expected) && m.vega_state == *root,
        LiquidationError::RoundAccountMismatch
    );
    Ok(m)
}

/// The market is listed in `pool`: its `FundingMarket` exists at the
/// canonical `[FUNDING_MARKET_SEED, pool, market]` address, owned here and
/// bound to both. Coverage is checked against the pool's own markets, so a
/// row for a market of another pool or epoch can never stand in for one.
pub(crate) fn require_listed_in(ai: &AccountInfo, pool: &Pubkey, market: &Pubkey) -> Result<()> {
    let (key, _) = Pubkey::find_program_address(
        &[
            crate::constants::FUNDING_MARKET_SEED,
            pool.as_ref(),
            market.as_ref(),
        ],
        &crate::ID,
    );
    require!(
        ai.key() == key && *ai.owner == crate::ID && !ai.is_signer,
        LiquidationError::MarketNotCovered
    );
    let f =
        crate::state::funding::FundingMarket::try_deserialize(&mut ai.try_borrow_data()?.as_ref())
            .map_err(|_| error!(LiquidationError::MarketNotCovered))?;
    require!(
        f.pool == *pool && f.perp_market == *market,
        LiquidationError::MarketNotCovered
    );
    Ok(())
}

/// The canonical round PDA of (pool, market) and its bump.
pub(crate) fn round_address(pool: &Pubkey, market: &Pubkey) -> (Pubkey, u8) {
    crate::state::liquidation_round_address(pool, market)
}

/// Creates the market's round account on first use, or checks the existing
/// one is the canonical, bound account.
fn ensure_round<'info>(
    ai: &AccountInfo<'info>,
    pool: &Pubkey,
    market: &Pubkey,
    market_index: u16,
    payer: &AccountInfo<'info>,
    system: &AccountInfo<'info>,
) -> Result<()> {
    let (key, bump) = round_address(pool, market);
    require!(
        ai.key() == key && ai.is_writable && !ai.is_signer && !ai.executable,
        LiquidationError::RoundAccountMismatch
    );
    if *ai.owner == crate::ID {
        return check_round(ai, pool, market);
    }
    require!(
        *ai.owner == anchor_lang::system_program::ID && ai.data_is_empty(),
        LiquidationError::RoundAccountMismatch
    );
    let seeds: &[&[u8]] = &[
        LIQUIDATION_ROUND_SEED,
        pool.as_ref(),
        market.as_ref(),
        &[bump],
    ];
    create_pda(payer, ai, system, LiquidationMarketRound::LEN, seeds)?;
    let mut data = ai.try_borrow_mut_data()?;
    let disc = LiquidationMarketRound::DISCRIMINATOR;
    data[..disc.len()].copy_from_slice(disc);
    let r: &mut LiquidationMarketRound = bytemuck::try_from_bytes_mut(&mut data[disc.len()..])
        .map_err(|_| error!(LiquidationError::RoundAccountMismatch))?;
    r.version = LIQUIDATION_ROUND_VERSION;
    r.bump = bump;
    r.pool = *pool;
    r.perp_market = *market;
    r.set_market_index(market_index);
    Ok(())
}

/// An existing round account: owned here, the right size and type, bound
/// to (pool, market).
pub(crate) fn check_round(ai: &AccountInfo, pool: &Pubkey, market: &Pubkey) -> Result<()> {
    require!(
        *ai.owner == crate::ID && ai.data_len() == LiquidationMarketRound::LEN,
        LiquidationError::RoundAccountMismatch
    );
    let data = ai.try_borrow_data()?;
    let disc = LiquidationMarketRound::DISCRIMINATOR;
    require!(
        data[..disc.len()] == *disc,
        LiquidationError::RoundAccountMismatch
    );
    let r: &LiquidationMarketRound = bytemuck::try_from_bytes(&data[disc.len()..])
        .map_err(|_| error!(LiquidationError::RoundAccountMismatch))?;
    require!(
        r.version == LIQUIDATION_ROUND_VERSION && r.pool == *pool && r.perp_market == *market,
        LiquidationError::RoundAccountMismatch
    );
    Ok(())
}

/// `SetEnabled(true)`: a liquidation key, a settler key, an escape delay
/// above 0 (the release of recovered collateral waits for the same hold), a
/// ready insurance fund (the only
/// remaining account), at least one market, and every row verified at the
/// current risk settings (`VerifyMarkets`), so enabling takes a fixed
/// number of accounts whatever the row count.
fn require_enable(
    a: &ConfigureLiquidationPolicy,
    remaining: &[AccountInfo],
    pool: &Pubkey,
) -> Result<()> {
    require!(
        a.config.liquidation_key() != Pubkey::default(),
        LiquidationError::NotLiquidationKey
    );
    require!(
        a.config.settler != Pubkey::default(),
        LiquidationRecoveryError::SettlerKeyRequired
    );
    require!(
        a.policy.escape_after_secs > 0,
        LiquidationRecoveryError::EscapeDelayRequired
    );
    // Part 1's equity upper bound needs collateral capped by the line when
    // collateral counts: margin on with recognition off has no such bound.
    require!(
        !(a.config.collateral_margin
            && a.config.collateral_recognition == COLLATERAL_RECOGNITION_OFF),
        LiquidationError::PolicyValueInvalid
    );
    let rows = a.policy.rows();
    require!(!rows.is_empty(), LiquidationError::MarketNotInPolicy);
    // Every market listed in the pool has a row (rows are distinct
    // canonical markets of this root, verified one by one).
    require!(
        rows.len() == usize::from(a.pool.listed_markets),
        LiquidationError::MarketNotCovered
    );
    require!(
        usize::from(a.policy.ready_cursor) == rows.len()
            && a.policy.ready_risk_epoch == a.config.risk_epoch,
        LiquidationError::MarketsNotVerified
    );
    require!(remaining.len() == 1, LiquidationError::InsuranceNotReady);
    let (fund_key, _) =
        Pubkey::find_program_address(&[INSURANCE_FUND_SEED, pool.as_ref()], &crate::ID);
    let fund_ai = &remaining[0];
    require!(
        fund_ai.key() == fund_key && *fund_ai.owner == crate::ID,
        LiquidationError::InsuranceNotReady
    );
    let fund = InsuranceFund::try_deserialize(&mut fund_ai.try_borrow_data()?.as_ref())
        .map_err(|_| error!(LiquidationError::InsuranceNotReady))?;
    require!(
        fund.pool == *pool && fund.ready() && a.policy.event_insurance_share_bps > 0,
        LiquidationError::InsuranceNotReady
    );
    Ok(())
}

/// Verifies the next rows from `ready_cursor`: each market's safety feed,
/// fee and bands against its current margin rates and oracle, and its round
/// account. A risk-setting change since the verification began restarts it
/// from the first row.
fn verify_markets(
    a: &mut ConfigureLiquidationPolicy,
    remaining: &[AccountInfo],
    pool: &Pubkey,
    root: &Pubkey,
) -> Result<()> {
    if a.policy.ready_risk_epoch != a.config.risk_epoch {
        a.policy.ready_cursor = 0;
        a.policy.ready_risk_epoch = a.config.risk_epoch;
    }
    let start = usize::from(a.policy.ready_cursor);
    let rows = a.policy.rows();
    let n = remaining.len() / 3;
    require!(
        remaining.len() % 3 == 0
            && (1..=crate::state::MAX_VERIFY_CHUNK).contains(&n)
            && start + n <= rows.len(),
        LiquidationError::RoundAccountMismatch
    );
    for (row, pair) in rows[start..start + n].iter().zip(remaining.chunks_exact(3)) {
        let m = load_market(&pair[0], &row.market, root)?;
        require_listed_in(&pair[2], pool, &row.market)?;
        check_market(
            row,
            m.maintenance_margin_bps,
            &m.oracle,
            crate::oracle::effective_max_staleness_secs(m.oracle_max_staleness_secs),
            a.policy.snapshot_max_age_secs,
        )?;
        let (key, _) = round_address(pool, &row.market);
        require!(
            pair[1].key() == key && !pair[1].is_signer,
            LiquidationError::RoundAccountMismatch
        );
        check_round(&pair[1], pool, &row.market)?;
    }
    a.policy.ready_cursor =
        u16::try_from(start + n).map_err(|_| error!(VegaError::MathOverflow))?;
    Ok(())
}

#[cfg(test)]
mod tests;
