//! Account layouts. Every account carries `version` and a `reserved` tail so
//! later fields are appended without a realloc. Sizes include the 8-byte
//! discriminator and are pinned in `state/tests.rs`.
//!
//! The collateral-auction account `AuctionMarket` is written by the admin
//! setter; `CollateralLot` is written by the lot instructions Vega calls.
//!
//! Debt-pool ledger changes go through the `DebtPool` methods below, so the
//! instructions and the property tests (`state/proptests.rs`) run the same
//! arithmetic.

use anchor_lang::prelude::*;

use crate::constants::{MAX_AUCTION_DISCOUNT_BPS, MAX_AUCTION_RAMP_SECS, MIN_AUCTION_RAMP_SECS};
use crate::errors::LiquidityError;
use crate::math::{self, Accrual, FeeAccrual};

/// Debt-pool rate and limit parameters, set by the admin.
///
/// PROPOSED: they live on `LiquidityConfig`, not on `DebtPool` as the design
/// first drew, because rates are admin config and the config is the only
/// state the debt and auction modules may share. Values are open; only safety
/// bounds are constants.
#[derive(
    AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug, Default, PartialEq, Eq, InitSpace,
)]
pub struct DebtParams {
    /// Annual rate up to the kink, in bps. 0 means "not configured yet":
    /// a 0% rate is refused (interest is required), so borrowing stays shut
    /// until the admin sets a rate.
    pub base_rate_bps: u32,
    /// Extra annual rate at 100% utilisation above `base_rate_bps`, in bps.
    /// `base_rate_bps + slope_bps` is at most `MAX_RATE_BPS`, which is the
    /// rate's ceiling, so no separate cap is stored.
    pub slope_bps: u32,
    /// Utilisation where the linear part starts, in bps (decided: 5,000).
    pub kink_utilisation_bps: u16,
    /// Smallest borrow, USDaf raw units (dust guard).
    pub min_borrow: u64,
    /// Largest debt one borrow record could carry under the removed
    /// principal-only `borrow`. Kept for the layout only: no instruction
    /// reads it and `set_debt_params` accepts only 0 (the line's cap is
    /// `LineParams::max_line_per_record`, set by `set_line_params`).
    pub max_debt_per_record: u64,
}

/// Credit-line parameters, set by the admin with `set_line_params`. Values
/// are open; only safety bounds are checked (`math::validate_line_params`).
#[derive(
    AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug, Default, PartialEq, Eq, InitSpace,
)]
pub struct LineParams {
    /// Annual fee on the funded, undrawn reservation, in bps (simple,
    /// ACT/365, like interest). 0 charges nothing.
    pub reservation_fee_bps: u16,
    /// Whether reservation released without being drawn may be reserved
    /// again. While off, released capacity counts against the authorized
    /// limit (`released_never_drawn`).
    pub re_reserve_released: bool,
    /// Largest reservation plus consumed capacity one record may hold, USDaf
    /// raw units. 0 = no limit; otherwise at least `min_borrow`.
    pub max_line_per_record: u64,
    /// Smallest reservation increase Vega asks for, USDaf raw units. Read by
    /// Vega; this program does not enforce it.
    pub min_reserve_step: u64,
}

/// Global config, seeds `["config"]`. One per program; never closed.
#[account]
#[derive(InitSpace, Debug)]
pub struct LiquidityConfig {
    pub version: u8,
    pub bump: u8,
    /// Config authority (the config Squad, timelocked off chain).
    pub admin: Pubkey,
    /// Two-step rotation; `Pubkey::default()` = none.
    pub pending_admin: Pubkey,
    /// May pause, never unpause.
    pub pause_authority: Pubkey,
    pub pending_pause_authority: Pubkey,
    /// Funds and empties the debt pool.
    pub treasury: Pubkey,
    pub pending_treasury: Pubkey,
    pub settlement_mint: Pubkey,
    /// SPL Token or Token-2022; the owner of `settlement_mint`.
    pub settlement_token_program: Pubkey,
    /// Vega's `["liquidity_caller"]` PDA under `VEGA_PROGRAM_ID`.
    pub vega_caller: Pubkey,
    /// Vega's `["vault_authority"]` PDA under `VEGA_PROGRAM_ID`.
    pub vega_vault_authority: Pubkey,
    /// Vega's pooled USDaf vault: the only place borrowed USDaf and auction
    /// proceeds may go.
    pub vega_settlement_vault: Pubkey,
    pub interface_version: u16,
    /// Stops every money-moving instruction.
    pub global_paused: bool,
    /// Stops the debt-pool money paths.
    pub debt_paused: bool,
    /// Stops collateral auctions.
    pub auction_paused: bool,
    /// Feature flag for debt-pool borrowing. Off at creation.
    pub borrow_enabled: bool,
    /// Feature flag for collateral auctions. Off at creation.
    pub auction_enabled: bool,
    /// Liquidation hook: liquidation draws and repayments. Off at creation;
    /// the admin switches it.
    pub liquidation_use_enabled: bool,
    pub debt_params: DebtParams,
    /// Feature flag for repaying debt from a trader's settlement gains
    /// without a trader action. Off at creation; stays off until the owner
    /// decides the automatic-repayment policy.
    pub auto_repay_enabled: bool,
    /// Feature flag for new credit-line reservations. Off at creation.
    pub reserve_enabled: bool,
    /// Feature flag Vega reads before it reassesses and enlarges a line at
    /// settlement. On at creation; this program does not read it.
    pub settle_reassess_enabled: bool,
    pub line_params: LineParams,
    /// Fee on every forced collateral sale, paid from the proceeds to Vega's
    /// insurance fund, in bps of the loss and deficit the sale pays. 0 at
    /// creation; at most `MAX_SALE_FEE_BPS`.
    pub sale_liquidation_fee_bps: u16,
    /// Fee on every forced collateral sale, paid from the proceeds into the
    /// debt pool, in bps of the same base. 0 at creation; at most
    /// `MAX_SALE_FEE_BPS`.
    pub auction_fee_bps: u16,
    /// When collateral purchases last became possible again (unix seconds):
    /// the program-wide or auction pause lifted, or auctions switched on.
    /// 0 until then. Vega reads it so a lot whose life overlapped a time
    /// when nobody could buy is never taken as evidence that its mint cannot
    /// be sold.
    pub auctions_resumed_ts: i64,
    pub reserved: [u8; 94],
}

impl LiquidityConfig {
    pub const LEN: usize = 8 + Self::INIT_SPACE;

    /// Every money-moving instruction calls this first.
    pub fn require_not_globally_paused(&self) -> Result<()> {
        require!(!self.global_paused, LiquidityError::Paused);
        Ok(())
    }

    /// No interest runs while the debt pool is paused: by its own pause
    /// (`debt_paused`, which stops borrowing) or by the program-wide pause
    /// (`global_paused`, which stops it too). The auction pause does not
    /// touch debt. Every accrual passes this, and `set_pause` accrues before
    /// it changes either flag, so each interval is charged at the state in
    /// force during it.
    pub fn interest_paused(&self) -> bool {
        self.global_paused || self.debt_paused
    }

    /// Gate for debt-pool money paths that are not borrows.
    pub fn require_debt_open(&self) -> Result<()> {
        self.require_not_globally_paused()?;
        require!(!self.debt_paused, LiquidityError::Paused);
        Ok(())
    }

    /// Gate for a draw (`draw_line`): debt path open, flag on, and a rate
    /// configured.
    pub fn require_borrow_open(&self) -> Result<()> {
        self.require_debt_open()?;
        require!(self.borrow_enabled, LiquidityError::BorrowDisabled);
        require!(
            self.debt_params.base_rate_bps > 0,
            LiquidityError::InvalidRateParams
        );
        Ok(())
    }

    /// Gate for a credit-line reservation: every draw gate (debt path open,
    /// borrow flag on, a rate configured) and the reserve flag. A
    /// reservation that could not be drawn would lock pool cash and charge
    /// the fee for nothing, so none is made.
    pub fn require_reserve_open(&self) -> Result<()> {
        self.require_borrow_open()?;
        require!(self.reserve_enabled, LiquidityError::ReserveDisabled);
        Ok(())
    }

    /// Gate for opening and buying from a collateral lot: the program-wide
    /// pause, then the auction pause, then the auction flag. Cancelling a
    /// lot only unlocks collateral and does not pass this gate.
    pub fn require_auction_open(&self) -> Result<()> {
        self.require_not_globally_paused()?;
        require!(!self.auction_paused, LiquidityError::AuctionPaused);
        require!(self.auction_enabled, LiquidityError::AuctionDisabled);
        Ok(())
    }

    /// Gate for `repay` from settlement gains.
    pub fn require_auto_repay(&self) -> Result<()> {
        require!(self.auto_repay_enabled, LiquidityError::AutoRepayDisabled);
        Ok(())
    }

    /// Gate for the liquidation reasons of `repay`.
    pub fn require_liquidation_use(&self) -> Result<()> {
        require!(self.liquidation_use_enabled, LiquidityError::OnHold);
        Ok(())
    }

    pub fn role_key(&self, role: Role) -> Pubkey {
        match role {
            Role::Admin => self.admin,
            Role::PauseAuthority => self.pause_authority,
            Role::Treasury => self.treasury,
        }
    }

    pub fn pending_role_key(&self, role: Role) -> Pubkey {
        match role {
            Role::Admin => self.pending_admin,
            Role::PauseAuthority => self.pending_pause_authority,
            Role::Treasury => self.pending_treasury,
        }
    }

    pub fn set_pending_role_key(&mut self, role: Role, key: Pubkey) {
        match role {
            Role::Admin => self.pending_admin = key,
            Role::PauseAuthority => self.pending_pause_authority = key,
            Role::Treasury => self.pending_treasury = key,
        }
    }

    pub fn set_role_key(&mut self, role: Role, key: Pubkey) {
        match role {
            Role::Admin => self.admin = key,
            Role::PauseAuthority => self.pause_authority = key,
            Role::Treasury => self.treasury = key,
        }
    }

    /// PROPOSED role separation: a role key is never the default key
    /// and never equals another role's current key.
    pub fn require_role_key_allowed(&self, role: Role, key: Pubkey) -> Result<()> {
        require!(key != Pubkey::default(), LiquidityError::InvalidAuthority);
        for other in Role::ALL {
            if other != role {
                require!(
                    self.role_key(other) != key,
                    LiquidityError::InvalidAuthority
                );
            }
        }
        Ok(())
    }
}

/// A rotatable config key.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Admin,
    PauseAuthority,
    Treasury,
}

impl Role {
    pub const ALL: [Role; 3] = [Role::Admin, Role::PauseAuthority, Role::Treasury];
}

/// What `set_pause` changes. Append-only: the Borsh tag is the position.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum PauseScope {
    Global,
    Debt,
    /// Collateral auctions (opening lots and buying from them).
    Auction,
}

/// Debt pool, seeds `["debt_pool", settlement_mint]`. Its rate parameters and
/// flags are on `LiquidityConfig` (see `DebtParams`).
///
/// Interest is simple on drawn principal (see `math`). The pool keeps the
/// running `rate_accumulator`; each record turns its share into whole atoms
/// of `accrued_interest` when touched (`accrue_record`). Pool totals are the
/// exact sums over records of what has been accrued into them:
/// `total_principal = sum(principal_outstanding)`,
/// `total_accrued_interest = sum(accrued_interest)`, and over the pool's
/// life `total_interest_accrued = total_interest_repaid + total_accrued_interest`.
#[account]
#[derive(InitSpace, Debug)]
pub struct DebtPool {
    pub version: u8,
    pub bump: u8,
    /// Bump of `["pool_authority", pool]`.
    pub authority_bump: u8,
    pub config: Pubkey,
    pub mint: Pubkey,
    /// `["pool_vault", pool]` token account.
    pub vault: Pubkey,
    /// USDaf the pool holds and can lend, raw units. Tracked, not read from
    /// the vault, so a donation cannot move utilisation.
    pub cash: u64,
    /// Principal drawn and not yet repaid, summed over records.
    pub total_principal: u64,
    /// Interest accrued into records and not yet paid, whole atoms, summed
    /// over records. Interest a record has earned since it was last touched
    /// is not in it until that record is accrued.
    pub total_accrued_interest: u64,
    /// Sum of `rate_bps * seconds` since the pool was created (bps x seconds).
    pub rate_accumulator: u128,
    pub last_accrual_ts: i64,
    pub total_borrowed: u64,
    pub total_repaid_principal: u64,
    pub total_interest_repaid: u64,
    pub total_funded: u64,
    pub total_withdrawn: u64,
    /// Interest accrued into records over the pool's life, whole atoms
    /// (including the rounding atom a full interest payment collects).
    pub total_interest_accrued: u64,
    /// Bump of `["pull_authority", pool]`, the delegate Vega approves on its
    /// USDaf vault for a repayment. It signs nothing else.
    pub pull_authority_bump: u8,
    /// Funded, undrawn reservations summed over records. Part of `cash`
    /// that no other record and no withdrawal may use.
    pub total_reserved: u64,
    /// Consumed capacity (all confirmed draws) summed over records.
    pub total_consumed: u64,
    /// Sum of `reservation_fee_bps * seconds` since the pool was created
    /// (bps x seconds), at the fee rate in force; stands still while the
    /// debt pool is paused.
    pub fee_accumulator: u128,
    pub fee_last_ts: i64,
    /// Reservation fee accrued into records over the pool's life, whole
    /// atoms (including the rounding atom a full fee payment collects).
    pub total_fee_accrued: u64,
    pub total_fee_repaid: u64,
    /// Principal and interest written off by the liquidation path.
    pub total_lender_loss: u64,
    /// Auction fees received from forced collateral sales; part of `cash`.
    pub total_auction_fees: u64,
    /// Written-off loss later paid back from the sale of collateral a
    /// liquidation had recovered: it left `total_lender_loss` and joined
    /// `cash`.
    pub total_lender_loss_recovered: u64,
    pub reserved: [u8; 47],
}

/// What a repayment changed. Amounts in USDaf raw units.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RepayOutcome {
    pub paid: u64,
    pub fee_part: u64,
    pub interest_part: u64,
    pub principal_part: u64,
    /// What the record still owes after the payment (`record_owed`:
    /// principal, interest and reservation fee), rounded up.
    pub debt_after: u64,
    /// The record owes and holds nothing and was never a credit line (no
    /// consent written, nothing reserved, released or consumed): it may be
    /// closed. A line record is never closed, as its consent sequence and
    /// used capacity must survive.
    pub closed: bool,
}

/// What a write-off recorded. Amounts in USDaf raw units.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WriteOff {
    pub principal: u64,
    pub interest: u64,
    pub fee: u64,
    /// The reservation released with it.
    pub released: u64,
    /// What the record still owes afterwards (0 when written off in full).
    pub debt_after: u64,
}

fn add_u64(a: u64, b: u64) -> Result<u64> {
    a.checked_add(b)
        .ok_or_else(|| error!(LiquidityError::MathOverflow))
}

fn sub_u64(a: u64, b: u64) -> Result<u64> {
    a.checked_sub(b)
        .ok_or_else(|| error!(LiquidityError::AccountingInvariant))
}

impl DebtPool {
    pub const LEN: usize = 8 + Self::INIT_SPACE;

    /// Computes the accrual up to `now` at `params` and `paused` (the
    /// parameters and pause state in force since the last accrual) without
    /// writing it. See `math::accrue`.
    pub fn quote_accrual(&self, now: i64, params: &DebtParams, paused: bool) -> Result<Accrual> {
        math::accrue(
            self.cash,
            self.total_principal,
            self.rate_accumulator,
            self.last_accrual_ts,
            now,
            params,
            paused,
        )
    }

    /// Writes an accrual computed by `quote_accrual` on this same state.
    pub fn apply_accrual(&mut self, a: &Accrual) -> Result<()> {
        require!(
            a.accumulator_before == self.rate_accumulator
                && a.accumulator_after >= a.accumulator_before,
            LiquidityError::AccountingInvariant
        );
        self.rate_accumulator = a.accumulator_after;
        self.last_accrual_ts = a.accrued_to;
        Ok(())
    }

    /// Advances the rate accumulator to `now` and writes it.
    pub fn accrue(&mut self, now: i64, params: &DebtParams, paused: bool) -> Result<Accrual> {
        let a = self.quote_accrual(now, params, paused)?;
        self.apply_accrual(&a)?;
        Ok(a)
    }

    /// Computes the reservation-fee accrual up to `now` at `fee_bps` and
    /// `paused` (the fee rate and pause state in force since the last fee
    /// accrual) without writing it. See `math::accrue_fee`.
    pub fn quote_fee_accrual(&self, now: i64, fee_bps: u16, paused: bool) -> Result<FeeAccrual> {
        math::accrue_fee(self.fee_accumulator, self.fee_last_ts, now, fee_bps, paused)
    }

    /// Writes a fee accrual computed by `quote_fee_accrual` on this same state.
    pub fn apply_fee_accrual(&mut self, a: &FeeAccrual) -> Result<()> {
        require!(
            a.accumulator_before == self.fee_accumulator
                && a.accumulator_after >= a.accumulator_before,
            LiquidityError::AccountingInvariant
        );
        self.fee_accumulator = a.accumulator_after;
        self.fee_last_ts = a.accrued_to;
        Ok(())
    }

    /// Both accruals at the settings `config` holds now: interest at the
    /// rate curve, the reservation fee at `reservation_fee_bps`, neither
    /// while the debt pool is paused. Writes nothing.
    pub fn quote_line_accrual(
        &self,
        now: i64,
        config: &LiquidityConfig,
    ) -> Result<(Accrual, FeeAccrual)> {
        let paused = config.interest_paused();
        Ok((
            self.quote_accrual(now, &config.debt_params, paused)?,
            self.quote_fee_accrual(now, config.line_params.reservation_fee_bps, paused)?,
        ))
    }

    /// Writes both accruals computed by `quote_line_accrual` on this state.
    pub fn apply_line_accrual(&mut self, a: &Accrual, f: &FeeAccrual) -> Result<()> {
        self.apply_accrual(a)?;
        self.apply_fee_accrual(f)
    }

    /// Advances both accumulators to `now` at `config`'s settings and writes
    /// them. Every change to a rate, the fee or the pause state calls this
    /// first, so each interval is charged at the settings in force during it.
    pub fn accrue_line(
        &mut self,
        now: i64,
        config: &LiquidityConfig,
    ) -> Result<(Accrual, FeeAccrual)> {
        let (a, f) = self.quote_line_accrual(now, config)?;
        self.apply_line_accrual(&a, &f)?;
        Ok((a, f))
    }

    /// Debt the pool has booked: drawn principal plus interest accrued into
    /// records (not yet paid). Excludes interest records have earned since
    /// they were last touched.
    pub fn total_debt(&self) -> Result<u64> {
        add_u64(self.total_principal, self.total_accrued_interest)
    }

    /// A record's debt if the accumulator stood at `accumulator`: principal,
    /// accrued interest, and the interest since its checkpoint, rounded up.
    /// Writes nothing; Vega reads margin with it.
    pub fn record_debt_at(record: &BorrowRecord, accumulator: u128) -> Result<u64> {
        let delta = accumulator
            .checked_sub(record.accumulator_checkpoint)
            .ok_or(LiquidityError::AccountingInvariant)?;
        let (whole, remainder) = math::interest_for(
            record.principal_outstanding,
            delta,
            record.interest_remainder,
        )?;
        let interest = math::interest_owed(add_u64(record.accrued_interest, whole)?, remainder)?;
        add_u64(record.principal_outstanding, interest)
    }

    /// Debt of one record at the pool's current accumulator, rounded up.
    pub fn record_debt(&self, record: &BorrowRecord) -> Result<u64> {
        Self::record_debt_at(record, self.rate_accumulator)
    }

    /// A record's reservation fee owed if the fee accumulator stood at
    /// `fee_accumulator`: the fee accrued plus the fee on its reservation
    /// since its checkpoint, rounded up. Writes nothing.
    pub fn record_fee_owed_at(record: &BorrowRecord, fee_accumulator: u128) -> Result<u64> {
        let delta = fee_accumulator
            .checked_sub(record.fee_checkpoint)
            .ok_or(LiquidityError::AccountingInvariant)?;
        let (whole, remainder) = math::fee_for(record.reserved, delta, record.fee_remainder)?;
        math::fee_owed(add_u64(record.fee_owed, whole)?, remainder)
    }

    /// Everything a record owes if the accumulators stood at `accumulator`
    /// and `fee_accumulator`, rounded up: principal, interest and reservation
    /// fee. Writes nothing; Vega reads margin with it.
    pub fn record_owed_at(
        record: &BorrowRecord,
        accumulator: u128,
        fee_accumulator: u128,
    ) -> Result<u64> {
        add_u64(
            Self::record_debt_at(record, accumulator)?,
            Self::record_fee_owed_at(record, fee_accumulator)?,
        )
    }

    /// Everything a record owes at the pool's current accumulators, rounded
    /// up: principal, interest and reservation fee.
    pub fn record_owed(&self, record: &BorrowRecord) -> Result<u64> {
        Self::record_owed_at(record, self.rate_accumulator, self.fee_accumulator)
    }

    /// Turns the record's interest and reservation fee since its checkpoints
    /// into whole atoms of `accrued_interest` and `fee_owed` (the sub-atom
    /// parts stay in their remainders) and moves both checkpoints to the
    /// pool's accumulators. Call after the pool is accrued. Every change to
    /// a record's principal or reservation calls this first, so the old
    /// amount is charged up to now and the new one only from now.
    pub fn accrue_record(&mut self, record: &mut BorrowRecord) -> Result<()> {
        let fee_delta = self
            .fee_accumulator
            .checked_sub(record.fee_checkpoint)
            .ok_or(LiquidityError::AccountingInvariant)?;
        let (fee_whole, fee_remainder) =
            math::fee_for(record.reserved, fee_delta, record.fee_remainder)?;
        let delta = self
            .rate_accumulator
            .checked_sub(record.accumulator_checkpoint)
            .ok_or(LiquidityError::AccountingInvariant)?;
        let (whole, remainder) = math::interest_for(
            record.principal_outstanding,
            delta,
            record.interest_remainder,
        )?;
        record.accrued_interest = add_u64(record.accrued_interest, whole)?;
        record.interest_remainder = remainder;
        record.accumulator_checkpoint = self.rate_accumulator;
        record.last_accrual_ts = self.last_accrual_ts;
        self.total_accrued_interest = add_u64(self.total_accrued_interest, whole)?;
        self.total_interest_accrued = add_u64(self.total_interest_accrued, whole)?;
        record.fee_owed = add_u64(record.fee_owed, fee_whole)?;
        record.fee_remainder = fee_remainder;
        record.fee_checkpoint = self.fee_accumulator;
        self.total_fee_accrued = add_u64(self.total_fee_accrued, fee_whole)?;
        Ok(())
    }

    /// Cash no reservation backs: what may be lent outside a reservation or
    /// withdrawn.
    pub fn free_cash(&self) -> Result<u64> {
        sub_u64(self.cash, self.total_reserved)
    }

    /// The vault must hold at least the cash the pool tracks before any
    /// USDaf leaves it, so the pool never pays out money it does not have.
    pub fn require_vault_covers_cash(&self, vault_amount: u64) -> Result<()> {
        require!(vault_amount >= self.cash, LiquidityError::PoolVaultShort);
        Ok(())
    }

    /// Treasury funding of `amount` (already received in the vault).
    pub fn record_fund(&mut self, amount: u64) -> Result<()> {
        require!(amount > 0, LiquidityError::ZeroAmount);
        self.cash = add_u64(self.cash, amount)?;
        self.total_funded = add_u64(self.total_funded, amount)?;
        Ok(())
    }

    /// Treasury withdrawal of `amount`: only free cash, never lent or
    /// reserved funds (a reservation cannot be promised twice).
    pub fn record_withdraw(&mut self, amount: u64) -> Result<()> {
        require!(amount > 0, LiquidityError::ZeroAmount);
        require!(amount <= self.cash, LiquidityError::InsufficientPoolCash);
        require!(
            amount <= self.free_cash()?,
            LiquidityError::InsufficientFreeCash
        );
        self.cash -= amount;
        self.total_withdrawn = add_u64(self.total_withdrawn, amount)?;
        Ok(())
    }

    /// Principal of `amount` lent now without a reservation and without
    /// consuming capacity. Test only: no instruction lends outside a line
    /// (`record_draw`), so P <= C holds for every deployed record; the
    /// interest and repayment tests use it to set up principal directly.
    /// Accrues the record first, so the new principal earns interest only
    /// from this moment.
    #[cfg(test)]
    pub(crate) fn record_borrow(&mut self, record: &mut BorrowRecord, amount: u64) -> Result<()> {
        require!(amount > 0, LiquidityError::ZeroAmount);
        // Lends only unreserved cash.
        require!(
            amount <= self.free_cash()?,
            LiquidityError::InsufficientPoolCash
        );
        self.accrue_record(record)?;
        self.cash -= amount;
        self.total_principal = add_u64(self.total_principal, amount)?;
        self.total_borrowed = add_u64(self.total_borrowed, amount)?;
        record.principal_outstanding = add_u64(record.principal_outstanding, amount)?;
        record.total_borrowed = add_u64(record.total_borrowed, amount)?;
        Ok(())
    }

    /// A repayment of `pay` (at most what the record owes, `record_owed`).
    /// Accrues the record first, then pays the reservation fee, then
    /// interest, then principal. Paying all of the fee or all of the
    /// interest also clears its sub-atom remainder (its rounded-up atom is
    /// part of the amount owed). All of `pay` joins the pool's cash.
    /// Consumed capacity is never lowered: a repaid line stays used.
    pub fn record_repay(&mut self, record: &mut BorrowRecord, pay: u64) -> Result<RepayOutcome> {
        self.accrue_record(record)?;
        require!(pay > 0, LiquidityError::NothingToRepay);
        let fee_owed = math::fee_owed(record.fee_owed, record.fee_remainder)?;
        let owed = math::interest_owed(record.accrued_interest, record.interest_remainder)?;
        let (fee_part, interest_part, principal_part) =
            math::split_line_repayment(pay, fee_owed, owed, record.principal_outstanding)
                .map_err(|_| error!(LiquidityError::AccountingInvariant))?;
        if fee_part == fee_owed {
            // As for interest below: the remainder's atom joins the lifetime total.
            let rounding = fee_owed - record.fee_owed;
            self.total_fee_accrued = add_u64(self.total_fee_accrued, rounding)?;
            record.fee_owed = 0;
            record.fee_remainder = 0;
        } else {
            record.fee_owed = sub_u64(record.fee_owed, fee_part)?;
        }
        if interest_part == owed {
            // The remainder's atom (if any) is paid now: it was never in the
            // pool's accrued totals, so it is added to the lifetime total here.
            let rounding = owed - record.accrued_interest;
            self.total_accrued_interest =
                sub_u64(self.total_accrued_interest, record.accrued_interest)?;
            self.total_interest_accrued = add_u64(self.total_interest_accrued, rounding)?;
            record.accrued_interest = 0;
            record.interest_remainder = 0;
        } else {
            record.accrued_interest = sub_u64(record.accrued_interest, interest_part)?;
            self.total_accrued_interest = sub_u64(self.total_accrued_interest, interest_part)?;
        }
        record.principal_outstanding = sub_u64(record.principal_outstanding, principal_part)?;
        self.total_principal = sub_u64(self.total_principal, principal_part)?;
        let closed = record.principal_outstanding == 0
            && record.accrued_interest == 0
            && record.interest_remainder == 0
            && record.fee_owed == 0
            && record.fee_remainder == 0
            && record.reserved == 0
            && record.consumed == 0
            && record.released_never_drawn == 0
            && record.consent_seq == 0
            && record.authorized_limit == 0
            // A record still showing a written-off loss is what Vega reads
            // as the lenders' live claim on held collateral: closing it
            // would read as 0 and forgive that claim.
            && record.lender_loss_recorded == 0;
        record.total_principal_repaid = add_u64(record.total_principal_repaid, principal_part)?;
        record.total_interest_paid = add_u64(record.total_interest_paid, interest_part)?;
        record.total_fee_paid = add_u64(record.total_fee_paid, fee_part)?;
        self.cash = add_u64(self.cash, pay)?;
        self.total_repaid_principal = add_u64(self.total_repaid_principal, principal_part)?;
        self.total_interest_repaid = add_u64(self.total_interest_repaid, interest_part)?;
        self.total_fee_repaid = add_u64(self.total_fee_repaid, fee_part)?;
        Ok(RepayOutcome {
            paid: pay,
            fee_part,
            interest_part,
            principal_part,
            debt_after: self.record_owed(record)?,
            closed,
        })
    }

    /// Records an auction fee of `amount` the pool's vault received: it joins
    /// the lenders' cash.
    pub fn record_auction_fee(&mut self, amount: u64) -> Result<()> {
        require!(amount > 0, LiquidityError::ZeroAmount);
        self.cash = add_u64(self.cash, amount)?;
        self.total_auction_fees = add_u64(self.total_auction_fees, amount)?;
        Ok(())
    }

    /// Books `amount` of a record's written-off loss paid back into the
    /// pool's vault (the sale of collateral a liquidation had recovered): it
    /// joins `cash` and leaves `total_lender_loss` and the record's
    /// `lender_loss_recorded`. At most what the record has written off
    /// (`LenderLossNotRecorded`), so the pool's books stay exact.
    pub fn record_loss_recovery(&mut self, record: &mut BorrowRecord, amount: u64) -> Result<()> {
        require!(amount > 0, LiquidityError::ZeroAmount);
        require!(
            amount <= record.lender_loss_recorded && amount <= self.total_lender_loss,
            LiquidityError::LenderLossNotRecorded
        );
        record.lender_loss_recorded = sub_u64(record.lender_loss_recorded, amount)?;
        self.total_lender_loss = sub_u64(self.total_lender_loss, amount)?;
        self.total_lender_loss_recovered = add_u64(self.total_lender_loss_recovered, amount)?;
        self.cash = add_u64(self.cash, amount)?;
        Ok(())
    }

    /// Writes off what a record still owes once a liquidation has sold all
    /// of the trader's collateral: up to `max_interest_fee` of reservation
    /// fee then interest (each rounded up, as a repayment counts them), and
    /// up to `max_principal` of principal. Accrues the record first and
    /// releases its whole reservation (nothing can draw on it any more),
    /// kept as `released_never_drawn` while re-reservation is off. Moves no
    /// cash: the written-off principal leaves `total_principal`, the
    /// interest leaves `total_accrued_interest`, and both join
    /// `total_lender_loss` and the record's `lender_loss_recorded`.
    /// `NothingToRepay` when nothing is left to write off.
    pub fn record_write_off(
        &mut self,
        record: &mut BorrowRecord,
        max_principal: u64,
        max_interest_fee: u64,
        re_reserve_released: bool,
    ) -> Result<WriteOff> {
        self.accrue_record(record)?;
        let released = record.reserved;
        if released > 0 {
            record.reserved = 0;
            self.total_reserved = sub_u64(self.total_reserved, released)?;
            if !re_reserve_released {
                record.released_never_drawn = add_u64(record.released_never_drawn, released)?;
            }
        }
        let fee_owed = math::fee_owed(record.fee_owed, record.fee_remainder)?;
        let interest_owed = math::interest_owed(record.accrued_interest, record.interest_remainder)?;
        let fee_part = fee_owed.min(max_interest_fee);
        let interest_part = interest_owed.min(sub_u64(max_interest_fee, fee_part)?);
        let principal_part = record.principal_outstanding.min(max_principal);
        let written = add_u64(add_u64(fee_part, interest_part)?, principal_part)?;
        require!(written > 0, LiquidityError::NothingToRepay);
        if fee_part == fee_owed {
            // As a repayment books it: the remainder's rounded-up atom joins
            // the lifetime total, so the pool's books stay exact.
            let rounding = sub_u64(fee_owed, record.fee_owed)?;
            self.total_fee_accrued = add_u64(self.total_fee_accrued, rounding)?;
            record.fee_owed = 0;
            record.fee_remainder = 0;
        } else {
            record.fee_owed = sub_u64(record.fee_owed, fee_part)?;
        }
        if interest_part == interest_owed {
            let rounding = sub_u64(interest_owed, record.accrued_interest)?;
            self.total_accrued_interest =
                sub_u64(self.total_accrued_interest, record.accrued_interest)?;
            self.total_interest_accrued = add_u64(self.total_interest_accrued, rounding)?;
            record.accrued_interest = 0;
            record.interest_remainder = 0;
        } else {
            record.accrued_interest = sub_u64(record.accrued_interest, interest_part)?;
            self.total_accrued_interest = sub_u64(self.total_accrued_interest, interest_part)?;
        }
        record.principal_outstanding = sub_u64(record.principal_outstanding, principal_part)?;
        self.total_principal = sub_u64(self.total_principal, principal_part)?;
        self.total_lender_loss = add_u64(self.total_lender_loss, written)?;
        record.lender_loss_recorded = add_u64(record.lender_loss_recorded, written)?;
        Ok(WriteOff {
            principal: principal_part,
            interest: interest_part,
            fee: fee_part,
            released,
            debt_after: self.record_owed(record)?,
        })
    }

    /// Writes the authorized limit `limit` and consent version `consent_seq`
    /// Vega holds for the record. A newer consent only: an older or replayed
    /// one is refused. The limit may not fall below what the line already
    /// uses (`BorrowRecord::used`), so a lower consent cannot strand a
    /// reservation or a draw.
    ///
    /// A record whose principal exceeds its consumed capacity was lent
    /// outside a credit line (by the removed `borrow`; no instruction can do
    /// that now) and is refused with `AccountingInvariant`: adopting it would
    /// break `P <= C`, and no limit fixes that. Its debt must be repaid
    /// (which closes it) first.
    pub fn record_authorize(
        record: &mut BorrowRecord,
        limit: u64,
        consent_seq: u64,
        re_reserve_released: bool,
    ) -> Result<()> {
        require!(
            record.principal_outstanding <= record.consumed,
            LiquidityError::AccountingInvariant
        );
        require!(
            consent_seq > record.consent_seq,
            LiquidityError::StaleConsent
        );
        require!(
            limit >= record.used(re_reserve_released)?,
            LiquidityError::AuthorizationBelowUsed
        );
        record.authorized_limit = limit;
        record.consent_seq = consent_seq;
        Ok(())
    }

    /// Reserves `amount` of the pool's unreserved cash for the record.
    /// Accrues the record first, so the fee runs on the new reservation only
    /// from now. Refused when the line would exceed the authorized limit
    /// (`AuthorizationExceeded`), the per-record cap (`DebtLimitExceeded`) or
    /// the pool's unreserved cash (`PoolCapacityExceeded`).
    pub fn record_reserve(
        &mut self,
        record: &mut BorrowRecord,
        amount: u64,
        line: &LineParams,
    ) -> Result<()> {
        require!(amount > 0, LiquidityError::ZeroAmount);
        let used_after = add_u64(record.used(line.re_reserve_released)?, amount)?;
        require!(
            used_after <= record.authorized_limit,
            LiquidityError::AuthorizationExceeded
        );
        if line.max_line_per_record > 0 {
            let line_after = add_u64(add_u64(record.consumed, record.reserved)?, amount)?;
            require!(
                line_after <= line.max_line_per_record,
                LiquidityError::DebtLimitExceeded
            );
        }
        let total_reserved = add_u64(self.total_reserved, amount)?;
        require!(
            total_reserved <= self.cash,
            LiquidityError::PoolCapacityExceeded
        );
        self.accrue_record(record)?;
        record.reserved = add_u64(record.reserved, amount)?;
        self.total_reserved = total_reserved;
        Ok(())
    }

    /// Releases `amount` of the record's reservation back to free cash.
    /// While re-reservation is off the released amount is kept as
    /// `released_never_drawn` and still counts against the limit.
    pub fn record_release(
        &mut self,
        record: &mut BorrowRecord,
        amount: u64,
        re_reserve_released: bool,
    ) -> Result<()> {
        require!(amount > 0, LiquidityError::ZeroAmount);
        require!(
            amount <= record.reserved,
            LiquidityError::ReservationExceeded
        );
        self.accrue_record(record)?;
        record.reserved -= amount;
        self.total_reserved = sub_u64(self.total_reserved, amount)?;
        if !re_reserve_released {
            record.released_never_drawn = add_u64(record.released_never_drawn, amount)?;
        }
        Ok(())
    }

    /// Draws `amount` of the record's reservation as principal. Accrues the
    /// record first, so the fee stops and interest starts on the drawn
    /// amount at the same moment. The amount leaves the pool's cash and
    /// becomes consumed capacity, which repayment never lowers.
    pub fn record_draw(&mut self, record: &mut BorrowRecord, amount: u64) -> Result<()> {
        require!(amount > 0, LiquidityError::ZeroAmount);
        require!(
            amount <= record.reserved,
            LiquidityError::ReservationExceeded
        );
        require!(amount <= self.cash, LiquidityError::InsufficientPoolCash);
        self.accrue_record(record)?;
        record.reserved -= amount;
        self.total_reserved = sub_u64(self.total_reserved, amount)?;
        self.cash -= amount;
        self.total_principal = add_u64(self.total_principal, amount)?;
        self.total_borrowed = add_u64(self.total_borrowed, amount)?;
        self.total_consumed = add_u64(self.total_consumed, amount)?;
        record.principal_outstanding = add_u64(record.principal_outstanding, amount)?;
        record.consumed = add_u64(record.consumed, amount)?;
        record.total_borrowed = add_u64(record.total_borrowed, amount)?;
        Ok(())
    }
}

/// One per (pool, Vega trader account), seeds `["borrow", pool, trader_account]`.
#[account]
#[derive(InitSpace, Debug)]
pub struct BorrowRecord {
    pub version: u8,
    pub pool: Pubkey,
    /// Vega `TraderAccount` PDA.
    pub trader_account: Pubkey,
    /// Principal drawn and not yet repaid; the only amount interest accrues on.
    pub principal_outstanding: u64,
    /// Interest accrued and not yet paid, whole atoms.
    pub accrued_interest: u64,
    /// Interest below one atom carried to the next accrual, as a numerator
    /// over `INTEREST_DENOMINATOR` (always below it).
    pub interest_remainder: u64,
    /// The pool's `rate_accumulator` when this record was last accrued.
    pub accumulator_checkpoint: u128,
    /// When this record was last accrued (the pool's `last_accrual_ts` then).
    pub last_accrual_ts: i64,
    pub total_borrowed: u64,
    pub total_principal_repaid: u64,
    pub total_interest_paid: u64,
    pub opened_ts: i64,
    /// Receives the rent when the record closes.
    pub rent_payer: Pubkey,
    pub bump: u8,
    /// Authorized limit: Vega's mirror of the owner's consent, the most the
    /// line may ever consume plus hold reserved.
    pub authorized_limit: u64,
    /// Version of the consent Vega last wrote; reserves and draws name it,
    /// so a stale consent is refused.
    pub consent_seq: u64,
    /// Funded, undrawn reservation: pool cash set aside for this record.
    pub reserved: u64,
    /// Consumed capacity: the sum of all draws. Repayment never lowers it.
    pub consumed: u64,
    /// Reservation released without being drawn, kept while re-reservation
    /// is off.
    pub released_never_drawn: u64,
    /// Reservation fee accrued and not yet paid, whole atoms.
    pub fee_owed: u64,
    /// Fee below one atom carried to the next accrual, as a numerator over
    /// `INTEREST_DENOMINATOR` (always below it).
    pub fee_remainder: u128,
    /// The pool's `fee_accumulator` when this record was last accrued.
    pub fee_checkpoint: u128,
    pub total_fee_paid: u64,
    /// Principal and interest written off by the liquidation path.
    pub lender_loss_recorded: u64,
    pub reserved_tail: [u8; 32],
}

impl BorrowRecord {
    pub const LEN: usize = 8 + Self::INIT_SPACE;

    /// Capacity the line uses against its authorized limit: consumed plus
    /// reserved, plus the released-never-drawn amount while re-reservation
    /// is off.
    pub fn used(&self, re_reserve_released: bool) -> Result<u64> {
        let used = add_u64(self.consumed, self.reserved)?;
        if re_reserve_released {
            Ok(used)
        } else {
            add_u64(used, self.released_never_drawn)
        }
    }
}

/// Auction settings of one collateral mint, set by the admin with
/// `set_auction_market`, seeds `["auction_market", collateral_mint]`. A lot
/// copies the curve when it opens, so a later change never reprices a
/// running lot.
#[account]
#[derive(InitSpace, Debug)]
pub struct AuctionMarket {
    pub version: u8,
    pub bump: u8,
    pub collateral_mint: Pubkey,
    /// No new lot of this mint opens while off. Off at creation.
    pub enabled: bool,
    /// Discount the ramp reaches, in bps (at most `MAX_AUCTION_DISCOUNT_BPS`).
    pub max_discount_bps: u16,
    /// Seconds from a lot's opening to its full discount.
    pub ramp_secs: u32,
    /// Order in which a trader's collateral mints are sold: higher first.
    pub sale_priority: u8,
    /// Always 0: no keeper reward is paid on a collateral sale until a funded
    /// reward is approved.
    pub keeper_reward_bps: u16,
    /// Owner of `collateral_mint` (SPL Token or Token-2022) when the market
    /// was created, so a lot's transfers can be bound to it.
    pub token_program: Pubkey,
    /// Id the next lot of this mint takes. Starts at 1 and only grows, so a
    /// lot id is never reused for this mint, even after a lot account is
    /// closed and reopened at the same address.
    pub next_lot_id: u64,
    /// `collateral_mint`'s decimals, read when the market was created. A
    /// mint's decimals never change, so a lot copies them from here and
    /// never reads the mint.
    pub collateral_decimals: u8,
    pub reserved: [u8; 31],
}

impl AuctionMarket {
    pub const LEN: usize = 8 + Self::INIT_SPACE;

    /// Takes the next lot id. The counter only grows, so an id is never
    /// reused for this mint; reaching the end refuses rather than wraps.
    pub fn take_lot_id(&mut self) -> Result<u64> {
        let id = self.next_lot_id;
        self.next_lot_id = id
            .checked_add(1)
            .ok_or_else(|| error!(LiquidityError::MathOverflow))?;
        Ok(id)
    }

    pub fn params(&self) -> AuctionMarketParams {
        AuctionMarketParams {
            enabled: self.enabled,
            max_discount_bps: self.max_discount_bps,
            ramp_secs: self.ramp_secs,
            sale_priority: self.sale_priority,
            keeper_reward_bps: self.keeper_reward_bps,
        }
    }

    pub fn set_params(&mut self, p: &AuctionMarketParams) {
        self.enabled = p.enabled;
        self.max_discount_bps = p.max_discount_bps;
        self.ramp_secs = p.ramp_secs;
        self.sale_priority = p.sale_priority;
        self.keeper_reward_bps = p.keeper_reward_bps;
    }
}

/// The admin-set fields of an `AuctionMarket`.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct AuctionMarketParams {
    pub enabled: bool,
    pub max_discount_bps: u16,
    pub ramp_secs: u32,
    pub sale_priority: u8,
    pub keeper_reward_bps: u16,
}

/// Proposed launch values, still to be confirmed with Risk: a 15% discount
/// reached over two hours, no keeper reward, and the market off until the
/// admin enables it. There is no minimum fill: any buyer may buy any whole
/// raw unit, and dust policy is the keeper's. The program never applies these on
/// its own; the admin passes every field to `set_auction_market`.
impl Default for AuctionMarketParams {
    fn default() -> Self {
        Self {
            enabled: false,
            max_discount_bps: 1_500,
            ramp_secs: 7_200,
            sale_priority: 0,
            keeper_reward_bps: 0,
        }
    }
}

impl AuctionMarketParams {
    /// Safety bounds. A keeper reward has its own error: it is refused until
    /// a funded reward is approved, not because the value is out of range.
    pub fn validate(&self) -> Result<()> {
        require!(
            self.keeper_reward_bps == 0,
            LiquidityError::KeeperRewardNotApproved
        );
        require!(
            self.max_discount_bps <= MAX_AUCTION_DISCOUNT_BPS,
            LiquidityError::InvalidAuctionParams
        );
        require!(
            (MIN_AUCTION_RAMP_SECS..=MAX_AUCTION_RAMP_SECS).contains(&self.ramp_secs),
            LiquidityError::InvalidAuctionParams
        );
        Ok(())
    }
}

/// Why a lot was opened. Append-only: the Borsh tag is the position.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug, PartialEq, Eq, InitSpace)]
pub enum LotKind {
    /// Sells collateral to cover a settlement loss the credit line could not.
    ForcedUncoveredLoss,
    /// Sells collateral for a liquidation.
    ForcedLiquidation,
    /// The trader's own sale.
    Voluntary,
}

/// Why a lot was closed. Append-only: the Borsh tag is the position.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum LotCloseReason {
    /// Target raised or quantity sold, or, for an uncovered-loss lot, the
    /// loss it sold for paid.
    Completed,
    /// The trader cancelled a voluntary lot.
    CancelledByOwner,
    /// The loss or shortfall that forced the sale no longer exists.
    TriggerCleared,
    /// Nothing left that a buyer could take at the market minimum.
    Unfillable,
    /// The liquidation that opened the lot ended.
    LiquidationEnded,
    /// A liquidation lot outlived its life without being sold out; the
    /// liquidation key ends it.
    Expired,
}

/// One trader's collateral of one mint on sale, seeds
/// `["collateral_lot", trader_account, collateral_mint]`. Closed when the
/// sale ends (rent back to `rent_payer`), so a later lot of the same pair
/// can be opened.
#[account]
#[derive(InitSpace, Debug)]
pub struct CollateralLot {
    pub version: u8,
    pub bump: u8,
    pub trader_account: Pubkey,
    pub collateral_mint: Pubkey,
    /// The market's `next_lot_id` at opening. A buyer names it, so a fill
    /// meant for one lot cannot land on a later lot at the same address.
    pub lot_id: u64,
    pub kind: LotKind,
    /// Vega's liquidation event for a `ForcedLiquidation` lot; the default
    /// key otherwise.
    pub liquidation_event: Pubkey,
    /// Start of the discount ramp.
    pub opened_ts: i64,
    /// The market's curve and the collateral haircut copied at opening.
    pub max_discount_bps: u16,
    pub ramp_secs: u32,
    pub haircut_bps: u16,
    /// USDaf atoms the sale must raise; 0 for a voluntary lot, which sells
    /// a quantity instead.
    pub target_proceeds: u64,
    /// Collateral atoms locked in Vega for this lot.
    pub quantity_locked: u64,
    pub quantity_sold: u64,
    pub proceeds_total: u64,
    /// Voluntary limit price, USD per whole token with 6 decimals; 0 = none.
    pub min_price_6dec: u64,
    /// Voluntary expiry; 0 = none. A forced lot never expires.
    pub expiry_ts: i64,
    pub fills: u32,
    /// Receives the rent when the lot closes.
    pub rent_payer: Pubkey,
    /// The collateral mint's decimals, copied from the market at opening,
    /// so a fill prices without the mint account.
    pub collateral_decimals: u8,
    pub reserved: [u8; 31],
}

impl CollateralLot {
    /// Collateral atoms not yet sold.
    pub fn remaining(&self) -> Result<u64> {
        self.quantity_locked
            .checked_sub(self.quantity_sold)
            .ok_or_else(|| error!(LiquidityError::AccountingInvariant))
    }

    /// Whether the lot sells toward a USDaf target (both forced kinds) rather
    /// than a fixed quantity (voluntary).
    pub fn has_target(&self) -> bool {
        self.target_proceeds > 0
    }

    /// Adds one fill to the lot's totals. Every total is checked: a total
    /// that would wrap refuses the fill.
    pub fn record_fill(&mut self, quantity: u64, payment: u64) -> Result<()> {
        let overflow = || error!(LiquidityError::MathOverflow);
        self.quantity_sold = self
            .quantity_sold
            .checked_add(quantity)
            .ok_or_else(overflow)?;
        self.proceeds_total = self
            .proceeds_total
            .checked_add(payment)
            .ok_or_else(overflow)?;
        self.fills = self.fills.checked_add(1).ok_or_else(overflow)?;
        Ok(())
    }

    pub const LEN: usize = 8 + Self::INIT_SPACE;
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod proptests;
