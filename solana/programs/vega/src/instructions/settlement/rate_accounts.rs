//! The three read-only accounts an instruction that converts between USD
//! and sUSDaf shares takes, after its fixed accounts and before any
//! remaining account: Vega's `SettlementRate`, the staking vault and the
//! sUSDaf mint. One reading per instruction serves every conversion in it
//! (one guarded rate for the instruction, so its legs convert alike).
//!
//! Checks: `settlement_rate` is Vega's canonical PDA for this root, at the
//! current version and length (`SettlementRate::load_checked`: absent is
//! `SettlementRateUnavailable`, anything else wrong `RateSourceInvalid`);
//! the vault and the mint are the keys the rate account bound, owned by
//! classic SPL Token, with the per-read checks (`SettlementRate::try_read`,
//! `RateSourceInvalid`). None of them is written.
use crate::math::settlement_rate::require_valid;
use crate::state::settlement_rate::{broken_error, RateBlocks, SettlementRate};
use anchor_lang::prelude::*;
use settlement_rate::guard::{Broken, RateState, Reading};

/// `rate_state` in the quote events: the reading's state.
pub const RATE_VALID: u8 = 0;
/// Below the drop floor: the path ran at the (lower) read.
pub const RATE_ALARM: u8 = 1;
/// No reading: nothing was converted.
pub const RATE_BROKEN: u8 = 2;

#[derive(Accounts)]
pub struct SettlementRateAccounts<'info> {
    /// CHECK: `SettlementRate::load_checked` (canonical PDA of the root,
    /// owner, length, discriminator, version).
    pub settlement_rate: UncheckedAccount<'info>,
    /// CHECK: the bound staking vault; `SettlementRate::try_read`.
    pub staking_vault: UncheckedAccount<'info>,
    /// CHECK: the bound sUSDaf mint (the root's settlement mint);
    /// `SettlementRate::try_read`.
    pub susdaf_mint: UncheckedAccount<'info>,
}

/// An instruction's reading, kept with the anchor for the paths that run
/// without a rate.
#[derive(Clone, Copy, Debug)]
pub struct RateRead {
    pub reading: core::result::Result<Reading, Broken>,
    /// The last good rate (never 0 once bound).
    pub anchor: u64,
    /// The rate account's recorded blocks on buyers.
    pub blocks: RateBlocks,
}

impl RateRead {
    /// The rate of a path that runs in Valid and in Alarm (at the lower
    /// read); `None` when Broken.
    pub fn any(&self) -> Option<u64> {
        self.reading.as_ref().ok().map(|r| r.rate)
    }

    /// The rate of a path that needs a Valid reading: Alarm is
    /// `SettlementRateAlarm`, Broken `SettlementRateUnavailable`.
    pub fn valid(&self) -> Result<u64> {
        match &self.reading {
            Ok(r) => require_valid(r),
            Err(b) => Err(broken_error(*b)),
        }
    }

    /// The rate of a protective path (a liquidation stage, the insurance
    /// payment, ADL, the finish and its fee, the fee owed, the escape): the
    /// guarded rate when Valid and the lower read in Alarm, so a real fall
    /// still liquidates at what the shares are worth; Broken is
    /// `SettlementRateUnavailable` (the event waits for a reading).
    pub fn protective(&self) -> Result<u64> {
        match &self.reading {
            // The reading's rate is the guarded rate when Valid and the
            // (lower) read in Alarm.
            Ok(r) => Ok(r.rate),
            Err(b) => Err(broken_error(*b)),
        }
    }

    /// The rate a step that converts no value reads a pending loss at: the
    /// protective rate, or `None` while Broken, when the caller values the
    /// shares at 0 (`pending_loss_atoms_without_shares`): the USD part and
    /// the carry alone, an upper bound on the loss, so a gate that waits
    /// for a loss errs toward waiting. The escape uses it so a stalled event
    /// can still end while no reading is available. An unbound rate (no
    /// anchor) is `SettlementRateUnavailable`.
    pub fn loss_read_rate(&self) -> Result<Option<u64>> {
        match &self.reading {
            Ok(r) => Ok(Some(r.rate)),
            Err(_) if self.anchor > 0 => Ok(None),
            Err(b) => Err(broken_error(*b)),
        }
    }

    /// The state for events: `RATE_VALID`, `RATE_ALARM` or `RATE_BROKEN`.
    pub fn state_code(&self) -> u8 {
        match &self.reading {
            Ok(r) if r.state == RateState::Valid => RATE_VALID,
            Ok(_) => RATE_ALARM,
            Err(_) => RATE_BROKEN,
        }
    }
}

impl<'info> SettlementRateAccounts<'info> {
    /// Loads and reads the rate for `vega_state`. A Broken reading is
    /// returned, not refused; refused accounts are errors.
    pub fn read(&self, vega_state: &Pubkey) -> Result<RateRead> {
        let rate =
            SettlementRate::load_checked(&self.settlement_rate.to_account_info(), vega_state)?;
        let reading = rate.try_read(
            &self.staking_vault.to_account_info(),
            &self.susdaf_mint.to_account_info(),
        )?;
        Ok(RateRead {
            reading,
            anchor: rate.anchor,
            blocks: rate.blocks(),
        })
    }

    /// The recorded blocks on buyers alone: the rate account is checked
    /// (`SettlementRate::load_checked`) but the staking accounts are not
    /// read, for a step that converts nothing.
    pub fn blocks(&self, vega_state: &Pubkey) -> Result<RateBlocks> {
        Ok(
            SettlementRate::load_checked(&self.settlement_rate.to_account_info(), vega_state)?
                .blocks(),
        )
    }

    /// Checks the group's rate account for a step that reads neither a
    /// value nor the marks (the owner's cancel of its own voluntary lot, the
    /// key's cancel of an expired voluntary lot or one on a locked account):
    /// the root's canonical rate account (`SettlementRate::load_checked`),
    /// returned as its recorded blocks, or its canonical address not created
    /// yet (`None`), which such a step accepts so that it never waits for a
    /// rate. Any other account is `RateSourceInvalid`. The staking accounts
    /// are not read, so a Broken reading or a refused staking source never
    /// holds the step.
    pub fn check_unread(&self, vega_state: &Pubkey) -> Result<Option<RateBlocks>> {
        let info = self.settlement_rate.to_account_info();
        if *info.owner == anchor_lang::system_program::ID && info.data_is_empty() {
            let (expected, _) = Pubkey::find_program_address(
                &[crate::constants::SETTLEMENT_RATE_SEED, vega_state.as_ref()],
                &crate::ID,
            );
            require_keys_eq!(
                *info.key,
                expected,
                crate::errors::CollateralError::RateSourceInvalid
            );
            return Ok(None);
        }
        Ok(Some(SettlementRate::load_checked(&info, vega_state)?.blocks()))
    }

    /// The group's keys, for the aliasing checks against an instruction's
    /// other accounts.
    pub(crate) fn keys(&self) -> [Pubkey; 3] {
        [
            self.settlement_rate.key(),
            self.staking_vault.key(),
            self.susdaf_mint.key(),
        ]
    }
}

#[cfg(test)]
mod tests;
