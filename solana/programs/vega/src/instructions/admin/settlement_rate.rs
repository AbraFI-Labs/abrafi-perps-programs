//! The sUSDaf settlement rate's instructions:
//!
//! - `initialize_settlement_rate` (config authority, once): binds
//!   `SettlementRate` to the staking program's accounts and anchors the rate
//!   at the current reading, which must be readable.
//! - `refresh_settlement_rate` (anyone; the keeper cranks it): at most once
//!   per `min_refresh_secs`, raises the anchor toward the reading within the
//!   step and growth caps, never lowers it; reports an Alarm.
//! - `record_settlement_rate_state` (anyone; the keeper sends it when the
//!   reading changes class): records when a Broken or not-Valid reading
//!   starts and ends (`SettlementRate`'s block marks), so a collateral
//!   sale's discount does not deepen over time nobody could buy. A call that
//!   changes no mark is refused: a no-op writes nothing. The refresh and
//!   the guard setter record the class of their own reading too (the
//!   setter never a Broken one).
//! - `set_settlement_rate_guard` (config authority): sets the four guard
//!   settings and may lower the anchor, but never below the current reading
//!   and never while the reading is Broken. Lowering it to a fallen reading
//!   clears an Alarm; a class change it causes is recorded in the marks.
//!
//! The binding is permanent: a staking migration (for example
//! `finalize_mint_authority` moving the vault ownership and the mint
//! authority) refuses every read with `RateSourceInvalid` until a Vega
//! program upgrade (under the upgrade Squads) handles it. Meanwhile the config
//! authority can only lower the anchor, down to the reading, and only the
//! refresh raises it, within its caps.
//!
//! None moves money, so none is paused: an operator must be able to lower
//! the anchor while trading is paused, and the refresh only bounds what
//! later instructions may convert at.
use crate::constants::{SETTLEMENT_RATE_SEED, SUSDAF_PROGRAM_ID, VEGA_STATE_SEED};
use crate::errors::{CollateralError, SettlementRateError, VegaError};
use crate::events::{
    SettlementRateAlarm, SettlementRateGuardSet, SettlementRateInitialized,
    SettlementRateRefreshed, SettlementRateStateRecorded,
};
use crate::instructions::admin::clearing_funding_state::FundingAdmissionError;
use crate::state::settlement_rate::{
    broken_error, source_error, SettlementRate, SETTLEMENT_RATE_VERSION,
};
use crate::state::VegaState;
use anchor_lang::prelude::*;
use settlement_rate::guard::{self, GuardSettings, RateState, Reading, RefreshError};
use settlement_rate::layout::{
    self, AccountView, Binding, ASSOCIATED_TOKEN_PROGRAM_ID, SPL_TOKEN_PROGRAM_ID,
    SUSDAF_STATE_SEED,
};

/// The guard settings, as the setters take them.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct SettlementRateGuardArgs {
    pub max_growth_bps_per_year: u16,
    pub max_step_bps: u16,
    pub min_refresh_secs: u32,
    pub max_drop_bps: u16,
}

impl From<SettlementRateGuardArgs> for GuardSettings {
    fn from(a: SettlementRateGuardArgs) -> Self {
        GuardSettings {
            max_growth_bps_per_year: a.max_growth_bps_per_year,
            max_step_bps: a.max_step_bps,
            min_refresh_secs: a.min_refresh_secs,
            max_drop_bps: a.max_drop_bps,
        }
    }
}

fn view<'a>(key: &'a [u8; 32], owner: &'a [u8; 32], data: &'a [u8]) -> AccountView<'a> {
    AccountView { key, owner, data }
}

#[derive(Accounts)]
pub struct InitializeSettlementRate<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump = vega_state.bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    #[account(
        init,
        payer = payer,
        space = SettlementRate::LEN,
        seeds = [SETTLEMENT_RATE_SEED, vega_state.key().as_ref()],
        bump,
    )]
    pub settlement_rate: Box<Account<'info, SettlementRate>>,
    /// CHECK: the staking program's `ProgramState`: its key, owner, length,
    /// discriminator and share mint are checked in the handler.
    pub staking_state: UncheckedAccount<'info>,
    /// CHECK: the state's underlying mint; checked in the handler.
    pub usdaf_mint: UncheckedAccount<'info>,
    /// CHECK: the staking vault; checked in the handler (the canonical
    /// associated token account) and stored.
    pub staking_vault: UncheckedAccount<'info>,
    /// CHECK: the root's settlement mint; checked in the handler.
    #[account(
        address = vega_state.settlement_mint @ CollateralError::RateSourceInvalid,
    )]
    pub susdaf_mint: UncheckedAccount<'info>,
    #[account(
        constraint = authority.key() == vega_state.authority @ VegaError::Unauthorized,
    )]
    pub authority: Signer<'info>,
    #[account(mut)]
    pub payer: Signer<'info>,
    pub system_program: Program<'info, System>,
}

/// What a binding found: the keys, and the first reading.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Bound {
    pub binding: Binding,
    pub balance: u64,
    pub supply: u64,
    pub read: u64,
}

/// The canonical staking vault: the associated USDaf account of the state
/// under classic SPL Token.
pub(crate) fn canonical_vault(state: &Pubkey, usdaf_mint: &Pubkey) -> Pubkey {
    Pubkey::find_program_address(
        &[state.as_ref(), &SPL_TOKEN_PROGRAM_ID, usdaf_mint.as_ref()],
        &Pubkey::new_from_array(ASSOCIATED_TOKEN_PROGRAM_ID),
    )
    .0
}

/// Checks the staking program's accounts for a binding and reads them once.
/// `state_key` is the state PDA the caller derived. Any account refused
/// (the vault included, unless it is the canonical associated token
/// account): `RateSourceInvalid`; a reading with no supply, no balance or out
/// of range: `SettlementRateUnavailable`.
pub(crate) fn bind(
    state: AccountView,
    usdaf: AccountView,
    vault: AccountView,
    mint: AccountView,
    staking_program: &[u8; 32],
    state_key: &[u8; 32],
    settlement_mint: &[u8; 32],
) -> Result<Bound> {
    let (usdaf_mint, susdaf_mint) =
        layout::check_staking_state(state, staking_program, state_key, settlement_mint)
            .map_err(source_error)?;
    let offset = layout::check_usdaf_mint(usdaf, &usdaf_mint).map_err(source_error)?;
    let binding = Binding {
        staking_state: *state_key,
        usdaf_mint,
        staking_vault: *vault.key,
        susdaf_mint,
        offset,
    };
    let canonical = canonical_vault(
        &Pubkey::new_from_array(*state_key),
        &Pubkey::new_from_array(usdaf_mint),
    )
    .to_bytes();
    layout::check_vault_for_binding(vault, &binding, &canonical).map_err(source_error)?;
    let (balance, supply) = layout::read_source(&binding, vault, mint).map_err(source_error)?;
    let read = guard::read_rate(balance, supply, offset).map_err(broken_error)?;
    Ok(Bound {
        binding,
        balance,
        supply,
        read,
    })
}

/// `bind` on the four staking accounts an instruction was given, the state
/// PDA derived from the build's staking program.
fn bind_accounts(
    staking_state: &AccountInfo,
    usdaf_mint: &AccountInfo,
    staking_vault: &AccountInfo,
    susdaf_mint: &AccountInfo,
    settlement_mint: &Pubkey,
) -> Result<Bound> {
    let (state_key, _) = Pubkey::find_program_address(&[SUSDAF_STATE_SEED], &SUSDAF_PROGRAM_ID);
    let (sd, ud, vd, md) = (
        staking_state.try_borrow_data()?,
        usdaf_mint.try_borrow_data()?,
        staking_vault.try_borrow_data()?,
        susdaf_mint.try_borrow_data()?,
    );
    let keys = [
        staking_state.key.to_bytes(),
        staking_state.owner.to_bytes(),
        usdaf_mint.key.to_bytes(),
        usdaf_mint.owner.to_bytes(),
        staking_vault.key.to_bytes(),
        staking_vault.owner.to_bytes(),
        susdaf_mint.key.to_bytes(),
        susdaf_mint.owner.to_bytes(),
    ];
    bind(
        view(&keys[0], &keys[1], &sd[..]),
        view(&keys[2], &keys[3], &ud[..]),
        view(&keys[4], &keys[5], &vd[..]),
        view(&keys[6], &keys[7], &md[..]),
        &SUSDAF_PROGRAM_ID.to_bytes(),
        &state_key.to_bytes(),
        &settlement_mint.to_bytes(),
    )
}

/// Writes a binding and anchors the rate at its reading, at `now`.
fn write_binding(rate: &mut SettlementRate, bound: &Bound, now: i64) {
    rate.staking_program = SUSDAF_PROGRAM_ID;
    rate.staking_state = Pubkey::new_from_array(bound.binding.staking_state);
    rate.usdaf_mint = Pubkey::new_from_array(bound.binding.usdaf_mint);
    rate.staking_vault = Pubkey::new_from_array(bound.binding.staking_vault);
    rate.susdaf_mint = Pubkey::new_from_array(bound.binding.susdaf_mint);
    rate.offset = bound.binding.offset;
    rate.anchor = bound.read;
    rate.anchor_ts = now;
    rate.growth_base = bound.read;
    rate.last_read = bound.read;
    rate.last_read_ts = now;
    rate.alarm = false;
}

pub fn initialize_settlement_rate(
    ctx: Context<InitializeSettlementRate>,
    args: SettlementRateGuardArgs,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    require!(
        ctx.remaining_accounts.is_empty(),
        FundingAdmissionError::Binding
    );
    let settings = GuardSettings::from(args);
    require!(settings.is_valid(), CollateralError::RateGuardInvalid);
    let a = &ctx.accounts;
    let bound = bind_accounts(
        &a.staking_state.to_account_info(),
        &a.usdaf_mint.to_account_info(),
        &a.staking_vault.to_account_info(),
        &a.susdaf_mint.to_account_info(),
        &a.vega_state.settlement_mint,
    )?;
    let now = Clock::get()?.unix_timestamp;
    let rate = &mut ctx.accounts.settlement_rate;
    rate.version = SETTLEMENT_RATE_VERSION;
    rate.bump = ctx.bumps.settlement_rate;
    write_binding(rate, &bound, now);
    rate.set_settings(&settings);
    rate.reserved = [0; 24];
    emit!(SettlementRateInitialized {
        settlement_rate: rate.key(),
        staking_program: rate.staking_program,
        staking_state: rate.staking_state,
        usdaf_mint: rate.usdaf_mint,
        staking_vault: rate.staking_vault,
        susdaf_mint: rate.susdaf_mint,
        offset: rate.offset,
        balance: bound.balance,
        supply: bound.supply,
        anchor: rate.anchor,
        max_growth_bps_per_year: settings.max_growth_bps_per_year,
        max_step_bps: settings.max_step_bps,
        min_refresh_secs: settings.min_refresh_secs,
        max_drop_bps: settings.max_drop_bps,
        authority: ctx.accounts.authority.key(),
        ts: now,
    });
    Ok(())
}

#[derive(Accounts)]
pub struct RefreshSettlementRate<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump = vega_state.bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    #[account(
        mut,
        seeds = [SETTLEMENT_RATE_SEED, vega_state.key().as_ref()],
        bump = settlement_rate.bump,
    )]
    pub settlement_rate: Box<Account<'info, SettlementRate>>,
    /// CHECK: the bound staking vault; checked against `settlement_rate`.
    pub staking_vault: UncheckedAccount<'info>,
    /// CHECK: the bound sUSDaf mint; checked against `settlement_rate`.
    pub susdaf_mint: UncheckedAccount<'info>,
}

/// A refresh's outcome on `rate` at `now`, before anything is written.
/// Too soon or a clock behind: `RateGuardInvalid`; Broken:
/// `SettlementRateUnavailable`.
pub(crate) fn plan_refresh(
    rate: &SettlementRate,
    balance: u64,
    supply: u64,
    now: i64,
) -> Result<guard::Refresh> {
    let read = guard::read_rate(balance, supply, rate.offset).map_err(broken_error)?;
    guard::refresh(
        read,
        rate.anchor,
        rate.growth_base,
        rate.anchor_ts,
        rate.last_read_ts,
        &rate.settings(),
        now,
    )
    .map_err(|e| match e {
        RefreshError::NoAnchor => error!(SettlementRateError::SettlementRateUnavailable),
        RefreshError::ClockBehind | RefreshError::TooSoon => {
            msg!("settlement rate refresh refused: {:?}", e);
            error!(CollateralError::RateGuardInvalid)
        }
    })
}

/// Writes a refresh's outcome.
pub(crate) fn apply_refresh(rate: &mut SettlementRate, r: &guard::Refresh, now: i64) {
    rate.anchor = r.anchor_after;
    rate.anchor_ts = r.anchor_ts_after;
    rate.last_read = r.reading.read;
    rate.last_read_ts = now;
    rate.alarm = r.reading.state == RateState::Alarm;
}

pub fn refresh_settlement_rate(ctx: Context<RefreshSettlementRate>) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    require!(
        ctx.remaining_accounts.is_empty(),
        FundingAdmissionError::Binding
    );
    let a = &ctx.accounts;
    let (balance, supply) = a.settlement_rate.source(
        &a.staking_vault.to_account_info(),
        &a.susdaf_mint.to_account_info(),
    )?;
    let now = Clock::get()?.unix_timestamp;
    let r = plan_refresh(&a.settlement_rate, balance, supply, now)?;
    let key = ctx.accounts.settlement_rate.key();
    apply_refresh(&mut ctx.accounts.settlement_rate, &r, now);
    if ctx
        .accounts
        .settlement_rate
        .note_state(Some(r.reading.state), now)
    {
        emit_state(
            &ctx.accounts.settlement_rate,
            key,
            Some(r.reading.state),
            now,
        );
    }
    let reading = r.reading;
    if reading.state == RateState::Alarm {
        emit!(SettlementRateAlarm {
            settlement_rate: key,
            read: reading.read,
            anchor: reading.anchor,
            floor: reading.floor,
            ts: now,
        });
    }
    emit!(SettlementRateRefreshed {
        settlement_rate: key,
        balance,
        supply,
        read: reading.read,
        floor: reading.floor,
        anchor_before: r.anchor_before,
        anchor_after: r.anchor_after,
        anchor_ts: r.anchor_ts_after,
        alarm: reading.state == RateState::Alarm,
        ts: now,
    });
    Ok(())
}

/// `record_settlement_rate_state`'s accounts: `refresh_settlement_rate`'s.
#[cfg(feature = "borrow-auction")]
#[derive(Accounts)]
pub struct RecordSettlementRateState<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump = vega_state.bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    #[account(
        mut,
        seeds = [SETTLEMENT_RATE_SEED, vega_state.key().as_ref()],
        bump = settlement_rate.bump,
    )]
    pub settlement_rate: Box<Account<'info, SettlementRate>>,
    /// CHECK: the bound staking vault; checked against `settlement_rate`.
    pub staking_vault: UncheckedAccount<'info>,
    /// CHECK: the bound sUSDaf mint; checked against `settlement_rate`.
    pub susdaf_mint: UncheckedAccount<'info>,
}

fn emit_state(rate: &SettlementRate, key: Pubkey, state: Option<RateState>, now: i64) {
    emit!(SettlementRateStateRecorded {
        settlement_rate: key,
        state: match state {
            Some(RateState::Valid) => crate::instructions::settlement::rate_accounts::RATE_VALID,
            Some(RateState::Alarm) => crate::instructions::settlement::rate_accounts::RATE_ALARM,
            None => crate::instructions::settlement::rate_accounts::RATE_BROKEN,
        },
        broken_since_ts: rate.broken_since_ts,
        broken_ended_ts: rate.broken_ended_ts,
        not_valid_since_ts: rate.not_valid_since_ts,
        not_valid_ended_ts: rate.not_valid_ended_ts,
        ts: now,
    });
}

#[cfg(feature = "borrow-auction")]
pub fn record_settlement_rate_state(ctx: Context<RecordSettlementRateState>) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    require!(
        ctx.remaining_accounts.is_empty(),
        FundingAdmissionError::Binding
    );
    let a = &ctx.accounts;
    // Refused staking accounts stay `RateSourceInvalid`; a Broken reading
    // is what this records.
    let reading = a.settlement_rate.try_read(
        &a.staking_vault.to_account_info(),
        &a.susdaf_mint.to_account_info(),
    )?;
    let state = reading.ok().map(|r| r.state);
    let now = Clock::get()?.unix_timestamp;
    let key = ctx.accounts.settlement_rate.key();
    require!(
        ctx.accounts.settlement_rate.note_state(state, now),
        SettlementRateError::RateStateUnchanged
    );
    emit_state(&ctx.accounts.settlement_rate, key, state, now);
    Ok(())
}

#[derive(Accounts)]
pub struct SetSettlementRateGuard<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump = vega_state.bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    #[account(
        mut,
        seeds = [SETTLEMENT_RATE_SEED, vega_state.key().as_ref()],
        bump = settlement_rate.bump,
    )]
    pub settlement_rate: Box<Account<'info, SettlementRate>>,
    /// CHECK: the bound staking vault; checked against `settlement_rate`.
    pub staking_vault: UncheckedAccount<'info>,
    /// CHECK: the bound sUSDaf mint; checked against `settlement_rate`.
    pub susdaf_mint: UncheckedAccount<'info>,
    #[account(
        constraint = authority.key() == vega_state.authority @ VegaError::Unauthorized,
    )]
    pub authority: Signer<'info>,
}

/// What a guard change does, before anything is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct GuardChange {
    pub settings: GuardSettings,
    pub anchor_after: u64,
    pub anchor_ts_after: i64,
    pub growth_base_after: u64,
    /// The alarm flag after the change: re-classified against the new anchor
    /// when the vault reads; unchanged on a Broken reading.
    pub alarm_after: bool,
    pub reading: Option<Reading>,
}

/// Checks a guard change. The settings must be in bounds; the anchor may
/// stay as it is (a settings-only change, also while the reading is
/// Broken), or be lowered to a value from the current reading up to the
/// current anchor. Below the reading every balance would be valued under
/// what a share redeems for, and the capped refresh would take years to
/// recover; so a lower or higher anchor is `RateGuardInvalid`, and any
/// anchor change while Broken (`read` is `None`) is
/// `SettlementRateUnavailable`.
///
/// A lowered anchor, or a raised growth setting, restarts the growth clock
/// at `now` from the new anchor: time already accrued is not re-priced at a
/// higher growth, and a lower anchor grows from itself.
pub(crate) fn plan_guard_change(
    rate: &SettlementRate,
    args: SettlementRateGuardArgs,
    anchor: u64,
    read: Option<u64>,
    now: i64,
) -> Result<GuardChange> {
    let settings = GuardSettings::from(args);
    require!(settings.is_valid(), CollateralError::RateGuardInvalid);
    if anchor != rate.anchor {
        let Some(read) = read else {
            return err!(SettlementRateError::SettlementRateUnavailable);
        };
        require!(
            read <= anchor && anchor < rate.anchor,
            CollateralError::RateGuardInvalid
        );
    }
    let restart =
        anchor != rate.anchor || settings.max_growth_bps_per_year > rate.max_growth_bps_per_year;
    let (anchor_ts_after, growth_base_after) = if restart {
        (now, anchor)
    } else {
        (rate.anchor_ts, rate.growth_base)
    };
    let reading = read.and_then(|r| guard::classify(r, anchor, settings.max_drop_bps).ok());
    Ok(GuardChange {
        settings,
        anchor_after: anchor,
        anchor_ts_after,
        growth_base_after,
        alarm_after: reading.map_or(rate.alarm, |r| r.state == RateState::Alarm),
        reading,
    })
}

pub fn set_settlement_rate_guard(
    ctx: Context<SetSettlementRateGuard>,
    anchor: u64,
    args: SettlementRateGuardArgs,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    require!(
        ctx.remaining_accounts.is_empty(),
        FundingAdmissionError::Binding
    );
    let a = &ctx.accounts;
    // The accounts must be the bound ones: a refused source
    // (`RateSourceInvalid`) blocks every change, settings-only included. A
    // Broken reading still lets the settings change (nothing converts on
    // it anyway).
    let (balance, supply) = a.settlement_rate.source(
        &a.staking_vault.to_account_info(),
        &a.susdaf_mint.to_account_info(),
    )?;
    let read = guard::read_rate(balance, supply, a.settlement_rate.offset).ok();
    let now = Clock::get()?.unix_timestamp;
    let change = plan_guard_change(&a.settlement_rate, args, anchor, read, now)?;
    let by = a.authority.key();
    let rate = &mut ctx.accounts.settlement_rate;
    let old = rate.settings();
    let anchor_before = rate.anchor;
    rate.set_settings(&change.settings);
    rate.anchor = change.anchor_after;
    rate.anchor_ts = change.anchor_ts_after;
    rate.growth_base = change.growth_base_after;
    rate.alarm = change.alarm_after;
    // A new anchor or drop setting can move the class between Valid and
    // Alarm; record it here as the refresh does, or the marks would stay
    // stale until someone records it. A Broken reading changes no mark:
    // only `record_settlement_rate_state` records a Broken start.
    let key = rate.key();
    if let Some(reading) = change.reading {
        if rate.note_state(Some(reading.state), now) {
            emit_state(rate, key, Some(reading.state), now);
        }
    }
    emit!(SettlementRateGuardSet {
        settlement_rate: key,
        by,
        anchor_before,
        anchor_after: change.anchor_after,
        old_max_growth_bps_per_year: old.max_growth_bps_per_year,
        new_max_growth_bps_per_year: change.settings.max_growth_bps_per_year,
        old_max_step_bps: old.max_step_bps,
        new_max_step_bps: change.settings.max_step_bps,
        old_min_refresh_secs: old.min_refresh_secs,
        new_min_refresh_secs: change.settings.min_refresh_secs,
        old_max_drop_bps: old.max_drop_bps,
        new_max_drop_bps: change.settings.max_drop_bps,
        read: read.unwrap_or(0),
        alarm: change.alarm_after,
        ts: now,
    });
    Ok(())
}

#[cfg(test)]
mod tests;
