//! `SettlementRate`: what Vega reads the sUSDaf rate from, and the guard on
//! it. One per root, `[SETTLEMENT_RATE_SEED, vega_state]`, created by
//! `initialize_settlement_rate` and written only by
//! `refresh_settlement_rate`, `set_settlement_rate_guard` and
//! `record_settlement_rate_state` (the last only the block marks). The binding is
//! permanent: after a staking migration every read is refused until a Vega
//! program upgrade.
//!
//! The staking program's keys are bound once: the program (the build's
//! `SUSDAF_PROGRAM_ID`), its state (`[SUSDAF_STATE_SEED]` under it), the
//! USDaf mint the state names, the staking vault (checked to be the
//! canonical associated token account at binding, then stored and checked on
//! every read, as defence in depth, rather than derived again) and the
//! sUSDaf mint (the root's settlement mint). Every read checks the vault
//! and the mint against these keys (`settlement_rate::layout`).
//!
//! An instruction that converts takes three read-only accounts (this one,
//! the staking vault, the sUSDaf mint), loads this account with
//! [`SettlementRate::load_checked`] and reads with [`SettlementRate::read`].
//! One reading serves every conversion of the instruction.
use crate::constants::SETTLEMENT_RATE_SEED;
use crate::errors::{CollateralError, SettlementRateError};
use anchor_lang::prelude::*;
use settlement_rate::guard::{self, Broken, GuardSettings, RateState, Reading};
use settlement_rate::layout::{self, AccountView, Binding, SourceError};

pub const SETTLEMENT_RATE_VERSION: u8 = 1;

#[account]
#[derive(Debug)]
pub struct SettlementRate {
    pub version: u8,
    pub bump: u8,
    /// The sUSDaf staking program (abrafi-staking-liquid, sUSDaf instance).
    pub staking_program: Pubkey,
    /// Its `ProgramState`, `[SUSDAF_STATE_SEED]` under the program.
    pub staking_state: Pubkey,
    /// The state's underlying mint (USDaf).
    pub usdaf_mint: Pubkey,
    /// The USDaf token account the staking program holds for its stakers.
    pub staking_vault: Pubkey,
    /// The state's share mint, the root's settlement mint.
    pub susdaf_mint: Pubkey,
    /// The staking program's virtual offset, `10^usdaf_decimals` (10^6).
    pub offset: u64,
    /// The last good rate (USDaf per share × 10^9). Never 0 once bound.
    pub anchor: u64,
    /// The start of the unused growth allowance: a rise moves it forward by
    /// the allowance it used (never past now); the allowance counts at most
    /// a week back.
    pub anchor_ts: i64,
    /// The fixed base the yearly growth is a share of: the anchor when the
    /// growth clock was last set (binding, a lowered anchor, a raised growth
    /// setting), so the growth does not compound across refreshes.
    pub growth_base: u64,
    pub max_growth_bps_per_year: u16,
    pub max_step_bps: u16,
    pub min_refresh_secs: u32,
    pub max_drop_bps: u16,
    /// The reading of the last refresh (or of the binding).
    pub last_read: u64,
    /// When the last refresh ran (the refresh interval runs from here).
    pub last_read_ts: i64,
    /// Set while the last refresh's reading was below the drop floor. Each
    /// converting path classifies its own reading; this flag is a report.
    pub alarm: bool,
    /// When a Broken reading was recorded and no later non-Broken one yet
    /// (`record_settlement_rate_state`; the refresh and the guard setter
    /// record a non-Broken one); 0 when none is recorded. A Broken
    /// reading blocks every collateral purchase.
    pub broken_since_ts: i64,
    /// When the last recorded Broken stretch was recorded as over (0 =
    /// never): every sale's discount curve restarts there.
    pub broken_ended_ts: i64,
    /// As `broken_since_ts`, for any reading that is not Valid (Alarm or
    /// Broken), which blocks voluntary-lot purchases.
    pub not_valid_since_ts: i64,
    /// As `broken_ended_ts`, for the not-Valid stretch: a voluntary lot's
    /// curve restarts there.
    pub not_valid_ended_ts: i64,
    pub reserved: [u8; 24],
}

impl SettlementRate {
    pub const LEN: usize =
        8 + 1 + 1 + 32 * 5 + 8 + 8 + 8 + 8 + 2 + 2 + 4 + 2 + 8 + 8 + 1 + 8 * 4 + 24;

    /// Records the class of a reading taken at `now` (`None`: Broken).
    /// A block starts the first time it is recorded and ends, at `now`, the
    /// first time a reading outside it is recorded. Returns whether any
    /// mark changed.
    pub fn note_state(&mut self, state: Option<RateState>, now: i64) -> bool {
        let broken = state.is_none();
        let not_valid = state != Some(RateState::Valid);
        let a = note_block(
            &mut self.broken_since_ts,
            &mut self.broken_ended_ts,
            broken,
            now,
        );
        let b = note_block(
            &mut self.not_valid_since_ts,
            &mut self.not_valid_ended_ts,
            not_valid,
            now,
        );
        a || b
    }

    /// The recorded blocks, for the purchases' curve start.
    pub fn blocks(&self) -> RateBlocks {
        RateBlocks {
            broken_since_ts: self.broken_since_ts,
            broken_ended_ts: self.broken_ended_ts,
            not_valid_since_ts: self.not_valid_since_ts,
            not_valid_ended_ts: self.not_valid_ended_ts,
        }
    }

    pub fn binding(&self) -> Binding {
        Binding {
            staking_state: self.staking_state.to_bytes(),
            usdaf_mint: self.usdaf_mint.to_bytes(),
            staking_vault: self.staking_vault.to_bytes(),
            susdaf_mint: self.susdaf_mint.to_bytes(),
            offset: self.offset,
        }
    }

    pub fn settings(&self) -> GuardSettings {
        GuardSettings {
            max_growth_bps_per_year: self.max_growth_bps_per_year,
            max_step_bps: self.max_step_bps,
            min_refresh_secs: self.min_refresh_secs,
            max_drop_bps: self.max_drop_bps,
        }
    }

    pub fn set_settings(&mut self, s: &GuardSettings) {
        self.max_growth_bps_per_year = s.max_growth_bps_per_year;
        self.max_step_bps = s.max_step_bps;
        self.min_refresh_secs = s.min_refresh_secs;
        self.max_drop_bps = s.max_drop_bps;
    }

    /// Loads the rate account an instruction was given for `vega_state`.
    /// Any key other than the root's canonical address, any other owner, a
    /// wrong length or discriminator, an unknown version or bump:
    /// `RateSourceInvalid`. The canonical address not created yet (a
    /// system-owned empty account): `SettlementRateUnavailable`.
    pub fn load_checked(info: &AccountInfo, vega_state: &Pubkey) -> Result<SettlementRate> {
        if info.owner != &crate::ID {
            // The canonical address first: any other key (an empty one
            // included) is `RateSourceInvalid`, and only the root's own
            // unbound address reads as `SettlementRateUnavailable`. The bump
            // search runs only on this refusing path; a bound account is
            // checked with its stored bump below, at a fixed cost.
            let (expected, _) = Pubkey::find_program_address(
                &[SETTLEMENT_RATE_SEED, vega_state.as_ref()],
                &crate::ID,
            );
            require_keys_eq!(*info.key, expected, CollateralError::RateSourceInvalid);
            if info.owner == &anchor_lang::system_program::ID && info.data_is_empty() {
                return err!(SettlementRateError::SettlementRateUnavailable);
            }
            return err!(CollateralError::RateSourceInvalid);
        }
        let data = info.try_borrow_data()?;
        require!(data.len() == Self::LEN, CollateralError::RateSourceInvalid);
        let rate = SettlementRate::try_deserialize(&mut &data[..])
            .map_err(|_| error!(CollateralError::RateSourceInvalid))?;
        require!(
            rate.version == SETTLEMENT_RATE_VERSION,
            CollateralError::RateSourceInvalid
        );
        // Only Vega creates and writes this account, with the canonical bump.
        let expected = Pubkey::create_program_address(
            &[SETTLEMENT_RATE_SEED, vega_state.as_ref(), &[rate.bump]],
            &crate::ID,
        )
        .map_err(|_| error!(CollateralError::RateSourceInvalid))?;
        require_keys_eq!(*info.key, expected, CollateralError::RateSourceInvalid);
        Ok(rate)
    }

    /// The staking vault's balance and the sUSDaf supply, after the per-read
    /// checks (`RateSourceInvalid`, the reason logged).
    pub fn source(&self, vault: &AccountInfo, mint: &AccountInfo) -> Result<(u64, u64)> {
        let vault_data = vault.try_borrow_data()?;
        let mint_data = mint.try_borrow_data()?;
        let (vk, vo, mk, mo) = (
            vault.key.to_bytes(),
            vault.owner.to_bytes(),
            mint.key.to_bytes(),
            mint.owner.to_bytes(),
        );
        layout::read_source(
            &self.binding(),
            AccountView {
                key: &vk,
                owner: &vo,
                data: &vault_data[..],
            },
            AccountView {
                key: &mk,
                owner: &mo,
                data: &mint_data[..],
            },
        )
        .map_err(source_error)
    }

    /// The instruction's reading: Valid or Alarm, or
    /// `SettlementRateUnavailable` when Broken.
    pub fn read(&self, vault: &AccountInfo, mint: &AccountInfo) -> Result<Reading> {
        self.try_read(vault, mint)?.map_err(broken_error)
    }

    /// The reading, with a Broken one returned rather than refused, for a
    /// path that still runs without a rate (a deposit credits shares and
    /// skips every conversion). Refused staking accounts are still
    /// `RateSourceInvalid`.
    pub fn try_read(
        &self,
        vault: &AccountInfo,
        mint: &AccountInfo,
    ) -> Result<core::result::Result<Reading, Broken>> {
        let (balance, supply) = self.source(vault, mint)?;
        Ok(guard::reading(
            balance,
            supply,
            self.offset,
            self.anchor,
            self.max_drop_bps,
        ))
    }
}

/// One block's marks after a reading that is (`blocked`) or is not in it.
fn note_block(since: &mut i64, ended: &mut i64, blocked: bool, now: i64) -> bool {
    if blocked && *since == 0 {
        *since = now;
        true
    } else if !blocked && *since != 0 {
        *since = 0;
        *ended = now;
        true
    } else {
        false
    }
}

/// The settlement rate's recorded blocks on buyers (`SettlementRate`'s
/// marks): a Broken reading blocks every collateral purchase, a reading
/// that is not Valid blocks voluntary-lot purchases. Time nobody could buy
/// never deepens a sale's discount, so the curve restarts once a block
/// that touched the sale's life is over.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RateBlocks {
    pub broken_since_ts: i64,
    pub broken_ended_ts: i64,
    pub not_valid_since_ts: i64,
    pub not_valid_ended_ts: i64,
}

impl RateBlocks {
    fn marks(&self, needs_valid: bool) -> (i64, i64) {
        if needs_valid {
            (self.not_valid_since_ts, self.not_valid_ended_ts)
        } else {
            (self.broken_since_ts, self.broken_ended_ts)
        }
    }

    /// When buyers of a sale that needs a Valid reading (`needs_valid`, a
    /// voluntary lot) or only a usable one (every other sale) could buy
    /// again, as recorded: the end of the last recorded block, or `now`
    /// while a block is recorded and its end is not (the end is unknown,
    /// so the discount restarts rather than deepens). 0 when no block was
    /// ever recorded. A block nobody recorded is not seen.
    pub fn unblocked_ts(&self, needs_valid: bool, now: i64) -> i64 {
        let (since, ended) = self.marks(needs_valid);
        if since != 0 {
            now
        } else {
            ended
        }
    }

    /// Whether a recorded block touched a sale's life that began at
    /// `opened_ts`: one is recorded and not over, or one ended after the
    /// opening.
    pub fn blocked_since(&self, needs_valid: bool, opened_ts: i64) -> bool {
        let (since, ended) = self.marks(needs_valid);
        since != 0 || ended > opened_ts
    }
}

/// Every staking-account refusal is `RateSourceInvalid`; the reason is
/// logged for operators.
pub fn source_error(e: SourceError) -> Error {
    msg!("settlement rate source refused: {:?}", e);
    error!(CollateralError::RateSourceInvalid)
}

/// A Broken reading: `SettlementRateUnavailable`, the reason logged.
pub fn broken_error(e: Broken) -> Error {
    msg!("settlement rate unavailable: {:?}", e);
    error!(SettlementRateError::SettlementRateUnavailable)
}

#[cfg(test)]
pub(crate) mod tests;
