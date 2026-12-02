//! Protocol configuration that sits beside the `VegaState` root: the settlement
//! role key and its pending rotation, the pending config-authority rotation,
//! whether non-USDaf collateral counts for margin, the copy-trading pause, the
//! credit-line settings, how many trader accounts a wallet may hold, the
//! pause key with its pending rotation, the
//! pending rotation of the ADL key (the active ADL key stays on `VegaState`,
//! which every check of it already loads), the external fee wallet and the
//! step a market's maintenance margin may rise while it trades, with the
//! window those raises add up in and the time a market must stay restricted
//! before a larger change, and the compliance attester whose signed approval
//! a funding deposit or withdrawal needs, with its pending rotation.
//!
//! It lives in its own PDA rather than on `VegaState` so the root layout, and
//! the domain byte that follows it, stay unchanged.
use anchor_lang::prelude::*;

pub use crate::constants::PROTOCOL_CONFIG_SEED;
pub const PROTOCOL_CONFIG_VERSION: u8 = 13;

/// `collateral_recognition`: non-USDaf collateral is not capped by the line.
pub const COLLATERAL_RECOGNITION_OFF: u8 = 0;
/// `collateral_recognition`: recognized collateral is `min(H, P + R)`, the
/// haircut value capped by the trader's drawn principal plus reservation.
pub const COLLATERAL_RECOGNITION_LINE_CAPPED: u8 = 1;
/// Upper bound of `reassess_health_bps` (initial margin).
pub const MAX_REASSESS_HEALTH_BPS: u16 = 10_000;
/// `trader_account_cap` of a new root.
pub const INITIAL_TRADER_ACCOUNT_CAP: u16 = 10;
/// Highest `trader_account_cap` the config authority can set. A compiled
/// bound, so a governance key alone can never open an unbounded number of
/// accounts per wallet; going beyond it is a program upgrade.
pub const MAX_TRADER_ACCOUNT_CAP: u16 = 20;
/// `maintenance_raise_step_bps` of a new root: no live raise, so any raise
/// of a market's maintenance margin needs the market reduce-only or halted
/// until Risk sets a step.
pub const INITIAL_MAINTENANCE_RAISE_STEP_BPS: u16 = 0;
/// Highest `maintenance_raise_step_bps` the config authority can set: a
/// structural bound (a maintenance margin is at most 10,000 bps), not a
/// risk value.
pub const MAX_MAINTENANCE_RAISE_STEP_BPS: u16 = 10_000;
/// `maintenance_raise_window_secs` of a new root: the live raises of one
/// market add up within a day. Our default until Risk gives a value.
pub const INITIAL_MAINTENANCE_RAISE_WINDOW_SECS: u32 = 86_400;
/// `min_restricted_secs` of a new root: a market must have been reduce-only
/// or halted for an hour before a larger raise, and halted for an hour
/// before a tick or lot change. Our default until Risk gives a value.
pub const INITIAL_MIN_RESTRICTED_SECS: u32 = 3_600;
/// Bounds of `maintenance_raise_window_secs`: at least an hour, so the
/// cumulative cap cannot be bypassed by a window of seconds, and at most 30
/// days. Sanity bounds, not risk values.
pub const MIN_MAINTENANCE_RAISE_WINDOW_SECS: u32 = 3_600;
pub const MAX_MAINTENANCE_RAISE_WINDOW_SECS: u32 = 2_592_000;
/// Bounds of `min_restricted_secs`: at least a minute, so a restriction can
/// never be set and used inside one transaction, and at most 7 days. Sanity
/// bounds, not risk values. A minute does not keep a status change and a
/// larger change out of one multisig batch, whose transactions can execute
/// minutes apart; the default (`INITIAL_MIN_RESTRICTED_SECS`, an hour) does,
/// and Risk should not set the minimum below the time a batch takes.
pub const MIN_MIN_RESTRICTED_SECS: u32 = 60;
pub const MAX_MIN_RESTRICTED_SECS: u32 = 604_800;

#[account]
pub struct ProtocolConfig {
    pub version: u8,
    /// The only key that may submit settlement fills.
    pub settler: Pubkey,
    /// Key proposed by the config authority; it becomes `settler` only when it
    /// signs `accept_role`, so a mistyped key can never take the role.
    /// `Pubkey::default()` means no proposal.
    pub pending_settler: Pubkey,
    /// The config authority that made the pending proposal. `accept_role`
    /// refuses it once `vega_state.authority` has changed, so a proposal made
    /// by a rotated-out authority cannot complete. Default when no proposal.
    pub proposer: Pubkey,
    pub bump: u8,
    /// Non-USDaf registry collateral counts toward cross margin only while
    /// this is set (`set_collateral_margin`); off on a new root. While off,
    /// collateral counts 0 and fills and withdrawals take no collateral
    /// accounts.
    pub collateral_margin: bool,
    /// While set, copy slices open or add to no follower position (entries and
    /// the entry leg of a flip are skipped); follower exits still mirror the
    /// leader, so a pause never strands a copied position. Manual trading is
    /// untouched (`set_copy_paused`); off on a new root.
    pub copy_paused: bool,
    /// Config authority proposed by the current one (`set_config_authority`);
    /// it replaces `vega_state.authority` only when it signs
    /// `accept_config_authority`, so a mistyped key can never take the root.
    /// `Pubkey::default()` means no proposal. Kept here, not on `VegaState`,
    /// so the root layout stays unchanged.
    pub pending_authority: Pubkey,
    /// How non-USDaf collateral is recognized for health once the credit
    /// line counts: `COLLATERAL_RECOGNITION_OFF` (0, a new root) or
    /// `COLLATERAL_RECOGNITION_LINE_CAPPED` (1). Off until the formula is
    /// validated for activation (`set_credit_line_settings`).
    pub collateral_recognition: u8,
    /// Health a settlement reassessment needs before it reserves and draws
    /// more of the line: 0 is maintenance margin, 10,000 initial margin,
    /// linear between. 0 on a new root.
    pub reassess_health_bps: u16,
    /// Whether a loss still uncovered after the line is reported as needing a
    /// collateral sale. While off, such a loss on an account at or above
    /// maintenance margin stays a pending liability; a margin breach or the
    /// trader's own choice still starts a sale. On for a new root.
    pub sale_for_uncovered_loss: bool,
    /// Trader accounts per wallet: `create_trader_account` accepts indices
    /// below this. `set_trader_account_cap` may raise or lower it; accounts
    /// created under a higher cap keep working, so an existing account may
    /// sit at or above it (but always below `trader_account_cap_peak`).
    pub trader_account_cap: u16,
    /// May set the global, soft and copy pauses but never clear them
    /// (`pause`), so an emergency stop need not wait for the config
    /// authority's time lock while lifting one still does. The default key
    /// (none) until the config authority proposes one and it accepts
    /// (`Role::Pause`); while none, only the config authority pauses.
    pub pause_authority: Pubkey,
    /// Pause key proposed by the config authority; default when none.
    pub pending_pause: Pubkey,
    /// The config authority that proposed `pending_pause`; the proposal is
    /// stale once the config authority rotates. Default when none.
    pub pause_proposer: Pubkey,
    /// ADL key proposed by the config authority; it becomes
    /// `VegaState.adl_authority` only when it signs `accept_role`
    /// (`Role::Adl`). Default when none.
    pub pending_adl: Pubkey,
    /// The config authority that proposed `pending_adl`; the proposal is stale
    /// once the config authority rotates. Default when none.
    pub adl_proposer: Pubkey,
    /// The external fee wallet: a classic SPL Token account of the
    /// settlement mint that every protocol fee is sent to when it is booked.
    /// Set at `initialize_vega` and changed only by the config authority
    /// (`set_fee_wallet`), whose multisig time lock is the notice. While the
    /// account cannot receive (frozen, closed, re-owned), fees are held in
    /// the pool's fee reserve and sent later (`send_held_fees`).
    pub fee_wallet: Pubkey,
    /// How far, in bps, `update_market_risk` may raise a market's
    /// maintenance margin while the market is active; a larger raise needs
    /// the market reduce-only or halted first. 0 on a new root (every raise
    /// needs a restricted market) until Risk sets a value.
    pub maintenance_raise_step_bps: u16,
    /// The window over which a market's live maintenance-margin raises add
    /// up: within it, the margin may rise at most `maintenance_raise_step_bps`
    /// above its value when the window opened, however many updates are sent.
    pub maintenance_raise_window_secs: u32,
    /// How long a market must have held its restricted status before a raise
    /// above the step (reduce-only or halted) or a tick or lot change
    /// (halted). Restricting and changing in one transaction, or one
    /// multisig batch, is therefore refused.
    pub min_restricted_secs: u32,
    /// Registry entries that count toward the borrow limit (not the
    /// settlement entry, status `Active` or `WithdrawOnly`, haircut below
    /// 10,000) with no liquidation threshold set. Kept exact by every
    /// registry setter (add, update, status and remove, through
    /// `track_unthresholded`), from the first entry added. Nothing reads it
    /// yet: the loan-health switch that is to refuse to turn on while it is
    /// above 0 is not built.
    pub unthresholded_assets: u16,
    /// Cash pools whose liquidation policy has loan-health liquidation on.
    /// Nothing writes or reads it yet, so it stays 0: the loan-health switch
    /// that will write it is not built, and the registry setters do not yet
    /// refuse a counted entry without a threshold while it is above 0.
    pub loan_health_pools: u8,
    /// The only key that signs liquidation steps (`Role::Liquidation`). The
    /// default key (none) authorizes nothing and there is no fallback, so
    /// liquidation stays off until one has accepted.
    pub liquidation_authority: Pubkey,
    /// Liquidation key proposed by the config authority; default when none.
    pub pending_liquidation: Pubkey,
    /// The config authority that proposed `pending_liquidation`; the proposal
    /// is stale once the config authority rotates. Default when none.
    pub liquidation_proposer: Pubkey,
    /// Counts every change to a risk setting that a health snapshot read
    /// (market risk, risk caps, the collateral registry and switches, the
    /// credit-line settings, the liquidation policy). A snapshot taken under
    /// another value is refused, so a setting change can never leave a
    /// liquidation decided on numbers that no longer hold.
    pub risk_epoch: u64,
    /// The highest trader-account cap ever set (the launch cap at creation).
    /// A cap may be lowered, but accounts already created at indices up to
    /// this peak keep working, so every index below it may hold one of a
    /// wallet's trader accounts.
    pub trader_account_cap_peak: u16,
    /// The key whose Ed25519 signature approves a wallet's funding deposit
    /// or withdrawal (`Role::ComplianceAttester`). The compliance service
    /// signs with it off chain; it never signs a Solana transaction for an
    /// approval. The default key (none) approves nothing, so every
    /// approval-checked instruction is refused until one has accepted.
    pub compliance_attester: Pubkey,
    /// Attester key proposed by the config authority; default when none.
    pub pending_compliance_attester: Pubkey,
    /// The config authority that proposed `pending_compliance_attester`; the
    /// proposal is stale once the config authority rotates. Default when none.
    pub compliance_attester_proposer: Pubkey,
}

impl ProtocolConfig {
    pub const LEN: usize = 8 // discriminator
        + 1  // version
        + 32 // settler
        + 32 // pending_settler
        + 32 // proposer
        + 1  // bump
        + 1  // collateral_margin
        + 1  // copy_paused
        + 32 // pending_authority
        + 1  // collateral_recognition
        + 2  // reassess_health_bps
        + 1  // sale_for_uncovered_loss
        + 2  // trader_account_cap
        + 32 // pause_authority
        + 32 // pending_pause
        + 32 // pause_proposer
        + 32 // pending_adl
        + 32 // adl_proposer
        + 32 // fee_wallet
        + 2  // maintenance_raise_step_bps
        + 4  // maintenance_raise_window_secs
        + 4  // min_restricted_secs
        + 2  // unthresholded_assets
        + 1  // loan_health_pools
        + 32 // liquidation_authority
        + 32 // pending_liquidation
        + 32 // liquidation_proposer
        + 8 // risk_epoch
        + 2  // trader_account_cap_peak
        + 32 // compliance_attester
        + 32 // pending_compliance_attester
        + 32; // compliance_attester_proposer

    /// Whether `key` may hold `role` beside the other role keys: all six
    /// keys (the config authority, the settler, the pause key, the ADL key,
    /// the liquidation key and the compliance attester)
    /// stay distinct, so `key` must differ from the config authority and from
    /// every role other than `role`.
    /// The current holder of `role` itself is not compared, so a key can be
    /// rotated to a fresh one. An unset role is the default key, which no real
    /// key equals.
    pub fn role_key_is_distinct(
        &self,
        role: Role,
        key: &Pubkey,
        authority: &Pubkey,
        adl: &Pubkey,
    ) -> bool {
        let holders = [
            (Role::Settler, &self.settler),
            (Role::Pause, &self.pause_authority),
            (Role::Adl, adl),
            (Role::Liquidation, &self.liquidation_authority),
            (Role::ComplianceAttester, &self.compliance_attester),
        ];
        key != authority
            && holders
                .iter()
                .all(|(holder_role, holder)| *holder_role == role || key != *holder)
    }

    /// Whether `key` holds a protocol role or is proposed for one: the config
    /// authority and its proposed successor, the settler, pause, ADL and
    /// liquidation keys, the compliance attester, and every pending
    /// role proposal. Such a key
    /// may not be a trader's agent (`authorize_agent`). The default key, which
    /// an unset role holds, is never a role key here.
    pub fn is_role_or_pending_key(&self, key: &Pubkey, authority: &Pubkey, adl: &Pubkey) -> bool {
        *key != Pubkey::default()
            && [
                authority,
                adl,
                &self.settler,
                &self.pause_authority,
                &self.liquidation_authority,
                &self.compliance_attester,
                &self.pending_authority,
                &self.pending_settler,
                &self.pending_pause,
                &self.pending_adl,
                &self.pending_liquidation,
                &self.pending_compliance_attester,
            ]
            .iter()
            .any(|role_key| *role_key == key)
    }

    /// The pending key and its proposer for `role`.
    pub fn pending_role(&self, role: Role) -> (Pubkey, Pubkey) {
        match role {
            Role::Settler => (self.pending_settler, self.proposer),
            Role::Pause => (self.pending_pause, self.pause_proposer),
            Role::Adl => (self.pending_adl, self.adl_proposer),
            Role::Liquidation => (self.pending_liquidation, self.liquidation_proposer),
            Role::ComplianceAttester => (
                self.pending_compliance_attester,
                self.compliance_attester_proposer,
            ),
        }
    }

    /// Records (or, with the default key, cancels) the proposal for `role`.
    pub fn set_pending_role(&mut self, role: Role, key: Pubkey, proposer: Pubkey) {
        let (pending, by) = match role {
            Role::Settler => (&mut self.pending_settler, &mut self.proposer),
            Role::Pause => (&mut self.pending_pause, &mut self.pause_proposer),
            Role::Adl => (&mut self.pending_adl, &mut self.adl_proposer),
            Role::Liquidation => (
                &mut self.pending_liquidation,
                &mut self.liquidation_proposer,
            ),
            Role::ComplianceAttester => (
                &mut self.pending_compliance_attester,
                &mut self.compliance_attester_proposer,
            ),
        };
        *pending = key;
        *by = proposer;
    }

    /// Clears every pending role proposal. Run when the config authority
    /// rotates: a proposal of the outgoing authority is already stale, but kept
    /// it would become live again if the root rotated back to that authority.
    pub fn clear_role_proposals(&mut self) {
        for role in [
            Role::Settler,
            Role::Pause,
            Role::Adl,
            Role::Liquidation,
            Role::ComplianceAttester,
        ] {
            self.set_pending_role(role, Pubkey::default(), Pubkey::default());
        }
    }

    /// The stored liquidation key, the default key while unset. No fallback:
    /// compare a signer through `is_liquidation_signer`.
    #[inline]
    pub fn liquidation_key(&self) -> Pubkey {
        self.liquidation_authority
    }

    /// Whether `signer` is the liquidation key. Refuses explicitly while the
    /// key is unset, so liquidation stays off until one has accepted rather
    /// than passing to any other key.
    #[inline]
    pub fn is_liquidation_signer(&self, signer: &Pubkey) -> bool {
        self.liquidation_authority != Pubkey::default() && *signer == self.liquidation_authority
    }

    /// Keeps `unthresholded_assets` exact across one registry change: the
    /// entry was counted (`before`) and is counted (`after`) per
    /// `CollateralAsset::lacks_threshold`. A count below 0 is a bug and
    /// fails (`MathOverflow`), never clamped.
    pub fn track_unthresholded(&mut self, before: bool, after: bool) -> Result<()> {
        let overflow = || error!(crate::errors::VegaError::MathOverflow);
        let count = self.unthresholded_assets;
        self.unthresholded_assets = match (before, after) {
            (false, true) => count.checked_add(1).ok_or_else(overflow)?,
            (true, false) => count.checked_sub(1).ok_or_else(overflow)?,
            _ => count,
        };
        Ok(())
    }

    /// Advances `risk_epoch` after a risk setting changed. Checked: a
    /// wrapped counter could make an old snapshot match again.
    pub fn bump_risk_epoch(&mut self) -> Result<()> {
        self.risk_epoch = self
            .risk_epoch
            .checked_add(1)
            .ok_or_else(|| error!(crate::errors::VegaError::MathOverflow))?;
        Ok(())
    }

    /// Whether `step_bps` may be stored as `maintenance_raise_step_bps`.
    pub fn maintenance_raise_step_valid(step_bps: u16) -> bool {
        step_bps <= MAX_MAINTENANCE_RAISE_STEP_BPS
    }

    /// Whether the live-change window and the restricted minimum are within
    /// their bounds.
    pub fn market_change_timing_valid(window_secs: u32, min_restricted_secs: u32) -> bool {
        (MIN_MAINTENANCE_RAISE_WINDOW_SECS..=MAX_MAINTENANCE_RAISE_WINDOW_SECS).contains(&window_secs)
            && (MIN_MIN_RESTRICTED_SECS..=MAX_MIN_RESTRICTED_SECS).contains(&min_restricted_secs)
    }

    /// Whether the credit-line settings are within their bounds.
    pub fn credit_line_settings_valid(
        collateral_recognition: u8,
        reassess_health_bps: u16,
    ) -> bool {
        collateral_recognition <= COLLATERAL_RECOGNITION_LINE_CAPPED
            && reassess_health_bps <= MAX_REASSESS_HEALTH_BPS
    }
}

/// Role keys held in `ProtocolConfig`. The Borsh tag is the variant index, so
/// once deployed the variants are append-only. The never-deployed
/// `Compliance` variant was removed before the fresh deployment (owner, 24
/// Nov 2026), renumbering the later tags to 0-4. Wallet restrictions are written in the Vega
/// compliance program by its compliance authority, not by a Vega role.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum Role {
    Settler,
    Pause,
    /// `VegaState.adl_authority`: the funding crank
    /// (`publish_funding_interval`). Forced sales, liquidation and ADL are
    /// the liquidation key's (`Liquidation`). There is no fallback to the
    /// config authority, so the crank stops until an ADL key has accepted.
    Adl,
    /// `ProtocolConfig.liquidation_authority`: every liquidation step. No
    /// fallback: liquidation stays off until a liquidation key has accepted.
    Liquidation,
    /// `ProtocolConfig.compliance_attester`: the key whose Ed25519 approval a
    /// funding deposit or withdrawal needs. No fallback: those instructions
    /// are refused until an attester has accepted.
    ComplianceAttester,
}

/// Which flag one `pause` call sets: `Global` is `VegaState.global_pause`,
/// `Soft` is `VegaState.paused`, `Copy` is `ProtocolConfig.copy_paused`.
/// Append-only: the Borsh tag is the variant index.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum ProtocolPauseScope {
    Global,
    Soft,
    Copy,
}

#[cfg(test)]
mod tests;
