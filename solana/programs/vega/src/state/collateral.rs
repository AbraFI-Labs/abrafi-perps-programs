//! Collateral registry of a pooled (domain-2) root.
//!
//! Each accepted mint has one `CollateralAsset` entry, configured by the config
//! authority; adding a token needs no program change. The entry whose mint is
//! the root's USDaf mint is the settlement entry: its vault is the pool's USDaf
//! vault and its custody mirror stays the pool's `VaultLedger`, so USDaf keeps
//! living only as `FundingCash`. Every other mint is held in its own vault, and a
//! trader's balances of those mints live in one growable `FundingCollateral`.
//! Non-USDaf collateral never enters cash, the pool's aggregate cash, the USDaf
//! custody mirror or the settlement ledger.
//!
//! Only classic SPL Token mints with no extensions are accepted.
use anchor_lang::prelude::*;

use crate::errors::CollateralError;

pub use crate::constants::COLLATERAL_ASSET_SEED;
pub use crate::constants::COLLATERAL_VAULT_SEED;
pub use crate::constants::FUNDING_COLLATERAL_SEED;
pub const COLLATERAL_ASSET_VERSION: u8 = 1;
pub const FUNDING_COLLATERAL_VERSION: u8 = 1;
/// Highest mint precision accepted. With a 6-decimal price it keeps
/// `amount × price × 10_000` inside u128 for the valuation.
pub const MAX_COLLATERAL_DECIMALS: u8 = 9;
/// The settlement mint's decimals, defined once in vega-liquidity. Settlement
/// tokens are credited to cash at `amount × BASE_SCALE`, so the mint must have
/// exactly this precision.
pub use vega_liquidity::constants::SETTLEMENT_DECIMALS;
const _: () = assert!(10i128.pow(SETTLEMENT_DECIMALS as u32) == crate::clearing::BASE_SCALE);
pub const MAX_BPS: u16 = 10_000;

/// Lifecycle of a registry entry.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum CollateralStatus {
    /// Deposits and withdrawals.
    Active,
    /// No new deposits; withdrawals continue.
    WithdrawOnly,
    /// No new deposits; withdrawals continue; the entry can be removed once empty.
    Disabled,
}

impl CollateralStatus {
    /// Allowed moves: Active and WithdrawOnly either way, either of them to
    /// Disabled, and Disabled back to WithdrawOnly. Staying put is not a move.
    pub fn can_become(self, next: CollateralStatus) -> bool {
        use CollateralStatus::*;
        matches!(
            (self, next),
            (Active, WithdrawOnly)
                | (WithdrawOnly, Active)
                | (Active, Disabled)
                | (WithdrawOnly, Disabled)
                | (Disabled, WithdrawOnly)
        )
    }
}

/// One registry entry, PDA `["collateral_asset", vega_state, mint]`.
#[account]
pub struct CollateralAsset {
    pub version: u8,
    pub vega_state: Pubkey,
    pub mint: Pubkey,
    /// Owner program of the mint and of every token account of this entry.
    pub token_program: Pubkey,
    pub decimals: u8,
    pub status: CollateralStatus,
    /// Margin haircut, 0..=10_000. Always 0 for the settlement entry.
    pub haircut_bps: u16,
    /// Concentration cap, 1..=10_000 (10_000: no cap).
    pub max_account_share_bps: u16,
    /// Price account; default for the settlement entry.
    pub oracle: Pubkey,
    /// Owner program the price account must have; default for the settlement entry.
    pub oracle_owner: Pubkey,
    pub max_staleness_secs: u32,
    pub max_conf_bps: u16,
    /// Venue-wide ceiling on raw units held (`u64::MAX`: no cap). For the
    /// settlement entry it bounds the pool's USDaf custody mirror.
    pub deposit_cap: u64,
    /// Per-trader ceiling on raw units held (`u64::MAX`: no cap). For the
    /// settlement entry it bounds the trader's USDaf cash.
    pub max_per_account: u64,
    /// Token account holding this mint: the pool vault for the settlement
    /// entry, `["collateral_vault", entry]` otherwise.
    pub vault: Pubkey,
    /// Non-USDaf custody mirror: the sum of every trader's balance of this mint.
    /// Stays 0 for the settlement entry, whose mirror is the `VaultLedger`.
    pub total_deposited: u64,
    /// The mint's expected freeze authority (`None`: the mint must have none).
    pub freeze_authority: Option<Pubkey>,
    pub bump: u8,
    /// Liquidation threshold (loan health), bps of the token's value:
    /// 0 = unset (the token counts 0 in the liquidation value L), else
    /// strictly above the borrow share `10,000 − haircut` and at most
    /// 10,000. Always 0 for the settlement entry. No instruction writes it
    /// yet: `add_collateral_asset` stores 0, and the config authority's
    /// threshold setter is still to be built.
    pub liquidation_threshold_bps: u16,
    /// Where the token's price comes from: `PRICE_SOURCE_ORACLE` (a
    /// vega-oracle feed, the only source accepted so far) or
    /// `PRICE_SOURCE_VAULT_RATE` (a vault's tracked exchange rate).
    pub price_source: u8,
    /// Vault-rate guard: the last good rate (USDaf per share × 10^9) and
    /// when it was set. 0 while unset or for an oracle-priced entry.
    pub rate_anchor: u64,
    pub rate_anchor_ts: i64,
    /// Vault-rate guard: the most the anchor may grow per year and per
    /// refresh, the least time between refreshes, and how far below the
    /// anchor a reading may fall before it is invalid. 0 = unset.
    pub max_rate_growth_bps_per_year: u16,
    pub max_rate_step_bps: u16,
    pub min_refresh_secs: u32,
    pub max_rate_drop_bps: u16,
    pub reserved: [u8; 35],
}

/// `CollateralAsset.price_source`: a vega-oracle feed.
pub const PRICE_SOURCE_ORACLE: u8 = 0;
/// `CollateralAsset.price_source`: a vault's tracked exchange rate.
pub const PRICE_SOURCE_VAULT_RATE: u8 = 1;

impl CollateralAsset {
    pub const LEN: usize =
        8 + 1 + 32 + 32 + 32 + 1 + 1 + 2 + 2 + 32 + 32 + 4 + 2 + 8 + 8 + 32 + 8 + 33 + 1
        + 2 // liquidation_threshold_bps
        + 1 // price_source
        + 8 + 8 // rate_anchor, rate_anchor_ts
        + 2 + 2 + 4 + 2 // growth, step, min refresh, drop
        + 35; // reserved

    /// True for the root's settlement (USDaf) entry.
    pub fn is_settlement(&self, settlement_mint: Pubkey) -> bool {
        self.mint == settlement_mint
    }

    /// Whether the entry's token can count at all: a Disabled entry and a
    /// 10,000 haircut count 0 whatever the price. The one home of that rule
    /// (margin's `entry_counts` and `counts_for_loan` use it). A haircut
    /// above 10,000 is refused when stored (`check_params`); `<` keeps one
    /// out anyway.
    pub fn counts(&self) -> bool {
        self.status != CollateralStatus::Disabled && self.haircut_bps < MAX_BPS
    }

    /// Whether the entry counts toward a trader's borrow limit: not the
    /// settlement entry, and counting at all (`counts`).
    pub fn counts_for_loan(&self, settlement_mint: Pubkey) -> bool {
        !self.is_settlement(settlement_mint) && self.counts()
    }

    /// Whether the entry is counted in `ProtocolConfig.unthresholded_assets`:
    /// it counts toward the borrow limit with no liquidation threshold set.
    pub fn lacks_threshold(&self, settlement_mint: Pubkey) -> bool {
        self.counts_for_loan(settlement_mint) && self.liquidation_threshold_bps == 0
    }
}

/// The settings `add_collateral_asset` takes; the price account is passed as an
/// account. Bounds in `check_params`. `status` is the entry's starting status;
/// the settlement entry must start Active.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub struct CollateralAssetParams {
    pub haircut_bps: u16,
    pub max_account_share_bps: u16,
    pub oracle_owner: Pubkey,
    pub max_staleness_secs: u32,
    pub max_conf_bps: u16,
    pub deposit_cap: u64,
    pub max_per_account: u64,
    pub freeze_authority: Option<Pubkey>,
    pub status: CollateralStatus,
}

/// A new price binding; the price account itself is passed as an account.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub struct OracleParams {
    pub oracle_owner: Pubkey,
    pub max_staleness_secs: u32,
    pub max_conf_bps: u16,
}

/// A new expected freeze authority (`key: None`: the mint must have none).
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub struct FreezeAuthorityUpdate {
    pub key: Option<Pubkey>,
}

/// `update_collateral_asset` changes only the fields that are `Some`.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct UpdateCollateralAssetParams {
    pub haircut_bps: Option<u16>,
    pub max_account_share_bps: Option<u16>,
    pub oracle: Option<OracleParams>,
    pub deposit_cap: Option<u64>,
    pub max_per_account: Option<u64>,
    pub freeze_authority: Option<FreezeAuthorityUpdate>,
}

/// Bounds every entry's stored settings must meet. The settlement entry has
/// no haircut (USDaf is cash at par) and no price binding.
pub fn check_params(entry: &CollateralAsset, settlement: bool) -> Result<()> {
    require!(
        entry.haircut_bps <= MAX_BPS
            && (1..=MAX_BPS).contains(&entry.max_account_share_bps)
            && entry.deposit_cap > 0
            && entry.max_per_account > 0,
        CollateralError::InvalidCollateralParams
    );
    if settlement {
        require!(
            entry.haircut_bps == 0
                && entry.oracle == Pubkey::default()
                && entry.oracle_owner == Pubkey::default()
                && entry.max_staleness_secs == 0
                && entry.max_conf_bps == 0,
            CollateralError::InvalidCollateralParams
        );
    } else {
        require!(
            entry.max_staleness_secs > 0 && entry.max_conf_bps > 0,
            CollateralError::InvalidCollateralParams
        );
    }
    // A stored threshold must stay strictly above the borrow share whatever
    // else changes (a lower haircut raises the share); the settlement entry
    // takes none.
    let lt = entry.liquidation_threshold_bps;
    require!(
        lt == 0 || (!settlement && lt <= MAX_BPS && lt > MAX_BPS - entry.haircut_bps),
        CollateralError::ThresholdInvalid
    );
    Ok(())
}

/// Price-account owners an entry may name: only the vega-oracle program this
/// build trusts. Vega publishes no prices of its own.
pub fn oracle_owner_allowed(owner: &Pubkey) -> bool {
    *owner == vega_oracle::ID
}

/// Decimals and freeze authority of an initialised classic SPL mint (82 bytes:
/// decimals at 44, initialised flag at 45, freeze-authority option at 46..82).
pub fn parse_mint(data: &[u8]) -> Result<(u8, Option<Pubkey>)> {
    require!(
        data.len() == 82 && data[45] == 1,
        CollateralError::InvalidMint
    );
    // Fixed offsets inside the 82 bytes checked above.
    let mut tag = [0u8; 4];
    tag.copy_from_slice(&data[46..50]);
    let freeze = match u32::from_le_bytes(tag) {
        0 => None,
        1 => {
            let mut key = [0u8; 32];
            key.copy_from_slice(&data[50..82]);
            Some(Pubkey::new_from_array(key))
        }
        _ => return err!(CollateralError::InvalidMint),
    };
    Ok((data[44], freeze))
}

/// The mint still matches its entry: precision and freeze authority. Checked
/// on deposits, so a changed freeze authority stops new deposits.
pub fn screen_mint(data: &[u8], decimals: u8, freeze_authority: Option<Pubkey>) -> Result<()> {
    let freeze = check_mint_decimals(data, decimals)?;
    require!(
        freeze == freeze_authority,
        CollateralError::FreezeAuthorityMismatch
    );
    Ok(())
}

/// The mint keeps its entry's precision; returns its freeze authority.
/// Withdrawals and payouts check only this, so a changed freeze authority
/// never traps tokens already deposited.
pub fn check_mint_decimals(data: &[u8], decimals: u8) -> Result<Option<Pubkey>> {
    let (actual, freeze) = parse_mint(data)?;
    require!(actual == decimals, CollateralError::InvalidMintDecimals);
    Ok(freeze)
}

/// One mint a trader holds, in raw token units.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct FundingCollateralBalance {
    pub mint: Pubkey,
    /// Everything held, locked or not. Health and collateral value count all
    /// of it: locked collateral stays the trader's until a buyer takes it.
    pub amount: u64,
    /// Raw units an open auction lot holds for sale (never above `amount`).
    /// Only a purchase lowers `amount` and this together; no other path may
    /// take `amount` below it.
    pub locked_in_lot: u64,
    /// USDaf atoms of the trader's cash held back for a repayment still due
    /// from this mint's sale. USDaf withdrawals exclude the sum over all
    /// entries. The entry stays while it is non-zero, even at `amount` 0.
    /// Set by a liquidation lot's purchase while vega-liquidity's liquidation
    /// repayment path is closed; cleared by `apply_locked_proceeds`.
    pub proceeds_locked: u64,
    /// The part of `proceeds_locked` owed to the debt pool as the auction
    /// fee; the rest repays the line. Kept here, not on the liquidation
    /// event, so the split outlives an event that finished with its
    /// obligations covered by the locked proceeds.
    pub fee_locked: u64,
}

impl FundingCollateralBalance {
    /// Units a withdrawal or a new lot may use: `amount − locked_in_lot`.
    /// Refused if the entry ever held more locked than it has, rather than
    /// reading a broken entry as free collateral.
    pub fn unlocked(&self) -> Result<u64> {
        self.amount
            .checked_sub(self.locked_in_lot)
            .ok_or_else(|| error!(crate::errors::CollateralAuctionError::CollateralLocked))
    }

    /// Takes `qty` out of the unlocked part: more than `amount` is
    /// `InsufficientCollateral`, more than the unlocked part is
    /// `CollateralLocked`. The one place any non-sale debit checks the lock.
    pub fn debit_unlocked(&mut self, qty: u64) -> Result<()> {
        require!(qty <= self.amount, CollateralError::InsufficientCollateral);
        require!(
            qty <= self.unlocked()?,
            crate::errors::CollateralAuctionError::CollateralLocked
        );
        self.amount -= qty;
        Ok(())
    }

    /// Nothing held and nothing owed from a sale: the entry can go.
    pub fn is_empty(&self) -> bool {
        self.amount == 0 && self.proceeds_locked == 0
    }
}

/// A trader's non-USDaf collateral in a pool, PDA
/// `["funding_collateral", pool, trader_account]`. The list has one entry per
/// held mint, sorted by mint, each with a non-zero amount or locked proceeds.
/// It grows (rent paid by the depositor) when a mint is first deposited and
/// shrinks (rent returned to the withdrawer) when an entry holds nothing and
/// has no locked proceeds; the program sets no limit on the number of mints.
#[account]
pub struct FundingCollateral {
    pub version: u8,
    pub epoch: u64,
    pub pool: Pubkey,
    pub trader_account: Pubkey,
    pub bump: u8,
    /// The trader's line record owes principal, interest or reservation fee,
    /// or holds a funded reservation (`debt_margin::line_marks_debt`). Set by
    /// `reserve_credit_line` and by a draw in `cover_pending_loss`. While
    /// set, every margin check of this trader (fills, both withdrawals) must
    /// be given the line record and counts what it owes as a liability, so
    /// leaving the record out cannot make the trader look healthier; a USDaf
    /// deposit must then take the debt accounts and repays the line first.
    /// Cleared by a USDaf deposit or a `release_credit_line` that leaves the
    /// line owing nothing and holding no reservation. Lives on the
    /// collateral list of the one cash pool the line is bound to
    /// (`BorrowConsent::cash_pool`).
    pub has_debt: bool,
    pub balances: Vec<FundingCollateralBalance>,
}

impl FundingCollateral {
    /// Size with no balances.
    pub const EMPTY_LEN: usize = 8 + 1 + 8 + 32 + 32 + 1 + 1 + 4;
    /// One balance entry: mint, amount, locked_in_lot, proceeds_locked,
    /// fee_locked.
    pub const BALANCE_LEN: usize = 32 + 8 + 8 + 8 + 8;

    /// Account size holding `count` balances.
    pub fn space(count: usize) -> Result<usize> {
        count
            .checked_mul(Self::BALANCE_LEN)
            .and_then(|n| n.checked_add(Self::EMPTY_LEN))
            .ok_or_else(|| error!(crate::errors::VegaError::MathOverflow))
    }

    /// Raw units of `mint` held, locked included (0 when absent).
    pub fn balance(&self, mint: &Pubkey) -> u64 {
        self.balances
            .binary_search_by(|b| b.mint.cmp(mint))
            .map_or(0, |i| self.balances[i].amount)
    }

    /// Adds `amount` (> 0) of `mint`, inserting it in mint order when new.
    /// Returns true when the list grew.
    pub fn credit(&mut self, mint: Pubkey, amount: u64) -> Result<bool> {
        require!(amount > 0, crate::errors::VegaError::ZeroAmount);
        match self.balances.binary_search_by(|b| b.mint.cmp(&mint)) {
            Ok(i) => {
                let b = &mut self.balances[i];
                b.amount = b
                    .amount
                    .checked_add(amount)
                    .ok_or_else(|| error!(crate::errors::VegaError::MathOverflow))?;
                Ok(false)
            }
            Err(i) => {
                self.balances.insert(
                    i,
                    FundingCollateralBalance {
                        mint,
                        amount,
                        ..Default::default()
                    },
                );
                Ok(true)
            }
        }
    }

    /// Removes `amount` (> 0) of `mint` from its unlocked part
    /// (`FundingCollateralBalance::debit_unlocked`), dropping the entry once
    /// it holds nothing and has no locked proceeds. Returns true when the
    /// list shrank.
    pub fn debit(&mut self, mint: Pubkey, amount: u64) -> Result<bool> {
        require!(amount > 0, crate::errors::VegaError::ZeroAmount);
        let i = self
            .balances
            .binary_search_by(|b| b.mint.cmp(&mint))
            .map_err(|_| error!(CollateralError::InsufficientCollateral))?;
        self.balances[i].debit_unlocked(amount)?;
        if self.balances[i].is_empty() {
            self.balances.remove(i);
            return Ok(true);
        }
        Ok(false)
    }

    /// `qty` of `mint` is held and not locked in a lot: more than held is
    /// `InsufficientCollateral`, more than the unlocked part
    /// `CollateralLocked`.
    pub fn require_unlocked(&self, mint: &Pubkey, qty: u64) -> Result<()> {
        let i = self
            .balances
            .binary_search_by(|b| b.mint.cmp(mint))
            .map_err(|_| error!(CollateralError::InsufficientCollateral))?;
        // The same rule as the debit itself, tried on a copy.
        let mut b = self.balances[i];
        b.debit_unlocked(qty)
    }

    /// Locks `qty` more units of `mint` for an auction lot, under the same
    /// rule as a debit (`require_unlocked`). The amount held is unchanged:
    /// locked units stay the trader's, and count in full, until sold.
    pub fn lock_in_lot(&mut self, mint: &Pubkey, qty: u64) -> Result<()> {
        self.require_unlocked(mint, qty)?;
        let b = self.entry_mut(mint)?;
        b.locked_in_lot = b
            .locked_in_lot
            .checked_add(qty)
            .ok_or_else(|| error!(crate::errors::VegaError::MathOverflow))?;
        Ok(())
    }

    /// Releases `qty` locked units of `mint` back to the unlocked part. More
    /// than is locked means the lot and this list disagree, so it is refused
    /// rather than floored.
    pub fn unlock_from_lot(&mut self, mint: &Pubkey, qty: u64) -> Result<()> {
        let b = self.entry_mut(mint)?;
        b.locked_in_lot = b
            .locked_in_lot
            .checked_sub(qty)
            .ok_or_else(|| error!(crate::errors::VegaError::MathOverflow))?;
        Ok(())
    }

    /// A buyer took `qty` units of `mint` from its open lot: the amount held
    /// and the locked part fall together, so the units no lot holds stay
    /// free. More than is locked is refused (`CollateralLocked`): only
    /// locked units can be sold. Drops the entry once it holds nothing and
    /// has no locked proceeds; returns true when the list shrank.
    pub fn sell_from_lot(&mut self, mint: &Pubkey, qty: u64) -> Result<bool> {
        require!(qty > 0, crate::errors::VegaError::ZeroAmount);
        let i = self
            .balances
            .binary_search_by(|b| b.mint.cmp(mint))
            .map_err(|_| error!(CollateralError::InsufficientCollateral))?;
        let b = &mut self.balances[i];
        require!(
            qty <= b.locked_in_lot && b.locked_in_lot <= b.amount,
            crate::errors::CollateralAuctionError::CollateralLocked
        );
        b.locked_in_lot -= qty;
        b.amount -= qty;
        if b.is_empty() {
            self.balances.remove(i);
            return Ok(true);
        }
        Ok(false)
    }

    /// USDaf atoms held back for a repayment due from `mint`'s sale (0 when
    /// the mint has no entry).
    #[cfg(test)]
    pub fn locked_proceeds(&self, mint: &Pubkey) -> u64 {
        self.balances
            .binary_search_by(|b| b.mint.cmp(mint))
            .map_or(0, |i| self.balances[i].proceeds_locked)
    }

    /// Holds `amount` more USDaf atoms of the trader's cash back for a
    /// repayment due from `mint`'s sale, `fee` of them (at most `amount`)
    /// the auction fee. A sale that sold the mint's last unit dropped its
    /// entry: it comes back with nothing held, so the hold is never lost.
    /// Returns true when the list grew.
    pub fn lock_proceeds(&mut self, mint: &Pubkey, amount: u64, fee: u64) -> Result<bool> {
        require!(amount > 0, crate::errors::VegaError::ZeroAmount);
        require!(fee <= amount, crate::errors::VegaError::MathOverflow);
        let overflow = || error!(crate::errors::VegaError::MathOverflow);
        match self.balances.binary_search_by(|b| b.mint.cmp(mint)) {
            Ok(i) => {
                let b = &mut self.balances[i];
                b.proceeds_locked = b.proceeds_locked.checked_add(amount).ok_or_else(overflow)?;
                b.fee_locked = b.fee_locked.checked_add(fee).ok_or_else(overflow)?;
                Ok(false)
            }
            Err(i) => {
                self.balances.insert(
                    i,
                    FundingCollateralBalance {
                        mint: *mint,
                        proceeds_locked: amount,
                        fee_locked: fee,
                        ..Default::default()
                    },
                );
                Ok(true)
            }
        }
    }

    /// The locked proceeds of `mint` as (loan part, auction fee), USDaf
    /// atoms ((0, 0) when the mint has no entry). A fee above the total is a
    /// broken entry: `MathOverflow`.
    pub fn locked_parts(&self, mint: &Pubkey) -> Result<(u64, u64)> {
        let Ok(i) = self.balances.binary_search_by(|b| b.mint.cmp(mint)) else {
            return Ok((0, 0));
        };
        let b = &self.balances[i];
        let loan = b
            .proceeds_locked
            .checked_sub(b.fee_locked)
            .ok_or_else(|| error!(crate::errors::VegaError::MathOverflow))?;
        Ok((loan, b.fee_locked))
    }

    /// The loan parts locked across every entry: cash already set aside to
    /// repay the line once vega-liquidity's path reopens.
    pub fn locked_loan_total(&self) -> Result<u64> {
        self.balances.iter().try_fold(0u64, |sum, b| {
            b.proceeds_locked
                .checked_sub(b.fee_locked)
                .and_then(|loan| sum.checked_add(loan))
                .ok_or_else(|| error!(crate::errors::VegaError::MathOverflow))
        })
    }

    /// Releases every atom held back for `mint`'s sale and returns how many,
    /// dropping the entry when it then holds nothing (the bool: the list
    /// shrank).
    pub fn release_proceeds(&mut self, mint: &Pubkey) -> (u64, bool) {
        let Ok(i) = self.balances.binary_search_by(|b| b.mint.cmp(mint)) else {
            return (0, false);
        };
        let released = core::mem::take(&mut self.balances[i].proceeds_locked);
        self.balances[i].fee_locked = 0;
        if self.balances[i].is_empty() {
            self.balances.remove(i);
            return (released, true);
        }
        (released, false)
    }

    /// Raw units of `mint` an open lot holds (0 when the mint has no entry,
    /// as after a lot sold its last unit).
    pub fn locked_in_lot(&self, mint: &Pubkey) -> u64 {
        self.balances
            .binary_search_by(|b| b.mint.cmp(mint))
            .map_or(0, |i| self.balances[i].locked_in_lot)
    }

    fn entry_mut(&mut self, mint: &Pubkey) -> Result<&mut FundingCollateralBalance> {
        let i = self
            .balances
            .binary_search_by(|b| b.mint.cmp(mint))
            .map_err(|_| error!(CollateralError::InsufficientCollateral))?;
        Ok(&mut self.balances[i])
    }

    /// USDaf atoms held back from withdrawal across every entry.
    pub fn proceeds_locked_total(&self) -> Result<u64> {
        self.balances.iter().try_fold(0u64, |sum, b| {
            sum.checked_add(b.proceeds_locked)
                .ok_or_else(|| error!(crate::errors::VegaError::MathOverflow))
        })
    }

    /// The list is sorted by mint, without repeats or empty entries, and no
    /// entry has more locked than it holds.
    #[cfg(test)]
    pub fn is_canonical(&self) -> bool {
        self.balances
            .iter()
            .all(|b| !b.is_empty() && b.locked_in_lot <= b.amount)
            && self.balances.windows(2).all(|w| w[0].mint < w[1].mint)
    }
}

#[cfg(test)]
mod tests;
