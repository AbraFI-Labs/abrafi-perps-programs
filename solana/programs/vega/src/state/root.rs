//! Protocol root accounts: global state, collateral and market configuration,
//! trader accounts, vault and reserve ledgers, attestations and agent
//! authorizations.
use anchor_lang::prelude::*;

#[account]
pub struct VegaState {
    /// The config authority.
    pub authority: Pubkey,
    pub settlement_mint: Pubkey,
    pub max_total_oi: u64,
    pub current_total_oi: u64,
    /// The fee reserve: fees booked and not yet sent to the fee wallet, in
    /// USDaf atoms (6 decimals). Inside the vault ledger's deposits and
    /// outside every trader's cash.
    pub total_fees_collected: u64,
    pub global_pause: bool,
    pub bump: u8,
    /// Global open-interest cap: max total notional summed across all
    /// markets, enforced when a fill raises open interest. 0 = unlimited.
    /// Set by `set_protocol_risk_caps`.
    pub global_oi_cap: u64,
    /// Per-trader notional cap across all markets, enforced when a fill
    /// raises the trader's notional. 0 = unlimited. Set by
    /// `set_protocol_risk_caps`.
    pub per_user_notional_cap: u64,
    /// The soft pause (distinct from the hard `global_pause`). It refuses
    /// position increases, deposits and withdrawals; risk-reducing fills,
    /// liquidation and funding publication are not stopped by it.
    pub paused: bool,
    /// The ADL key. It signs only the funding crank
    /// (`publish_funding_interval`); forced collateral sales and liquidation
    /// use the liquidation key (`ProtocolConfig::liquidation_authority`).
    /// The key changes only through `propose_role` and `accept_role`
    /// (`Role::Adl`). Pubkey::default() means unset, and an unset key
    /// authorizes nothing: there is no fallback to the config authority.
    pub adl_authority: Pubkey,
    /// When the global pause was last lifted (unix seconds; 0 = never), by
    /// `set_funding_pauses`. A collateral sale's discount curve restarts
    /// there (`auction_math::curve_start`): the pause blocks every buyer, so
    /// its time never deepens a lot's discount.
    pub global_unpaused_ts: i64,
}

impl VegaState {
    pub const LEN: usize = 8  // discriminator
        + 32  // authority
        + 32  // settlement_mint
        + 8   // max_total_oi
        + 8   // current_total_oi
        + 8   // total_fees_collected
        + 1   // global_pause
        + 1   // bump
        + 8   // global_oi_cap
        + 8   // per_user_notional_cap
        + 1   // paused
        + 32  // adl_authority
        + 8; // global_unpaused_ts

    /// Byte offset of `global_unpaused_ts` in the account (discriminator
    /// included): read at this fixed offset by the SDK
    /// (`VEGA_STATE_GLOBAL_UNPAUSED_TS_OFFSET`), so it is pinned by a test.
    pub const GLOBAL_UNPAUSED_TS_OFFSET: usize = Self::LEN - 8;

    /// Config / governance authority (always `self.authority`).
    #[inline]
    pub fn effective_config_authority(&self) -> Pubkey {
        self.authority
    }

    /// The stored ADL key, the default key while unset. No fallback: compare
    /// a signer with it through `is_adl_signer`, or directly where the signer
    /// is a `Signer` (no transaction can be signed by the default key).
    #[inline]
    pub fn adl_key(&self) -> Pubkey {
        self.adl_authority
    }

    /// Whether `signer` is the ADL key. Refuses explicitly while the key is
    /// unset, so the funding crank (its only caller) stops until an ADL key
    /// has accepted rather than passing to any other key.
    #[inline]
    pub fn is_adl_signer(&self, signer: &Pubkey) -> bool {
        self.adl_authority != Pubkey::default() && *signer == self.adl_authority
    }
}

/// Kind of collateral asset in the retired `CollateralConfig`.
///
/// Retired: no instruction reads or writes these kinds. The alt-*AF kinds were
/// SOL-native tokens minted 1:1 against a deposited alt (XRP->XRPAF,
/// HYPE->HYPEAF, TRX->TRXAF, DOGE->DOGEAF), designed with a steep haircut
/// and a hard concentration cap as strictly inferior collateral to
/// BTCAF/USDAF. Adding variants is byte-additive (the kind is a single u8
/// discriminant) and does not change any existing layout.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, PartialEq, Default)]
pub enum CollateralKind {
    #[default]
    None,
    /// Staked USDAF — near-par stable, low haircut.
    SUsdaf,
    /// Staked BTCAF — priced off BTC oracle, basis haircut.
    SBtcaf,
    /// XRPAF — SOL-native *AF minted 1:1 vs deposited XRP, priced off XRP oracle.
    SXrpaf,
    /// HYPEAF — SOL-native *AF minted 1:1 vs deposited HYPE, priced off HYPE oracle.
    SHypeaf,
    /// TRXAF — SOL-native *AF minted 1:1 vs deposited TRX, priced off TRX oracle.
    STrxaf,
    /// DOGEAF — SOL-native *AF minted 1:1 vs deposited DOGE, priced off DOGE oracle.
    SDogeaf,
}

/// Minimum haircut (bps) enforced on every alt-*AF kind (XRPAF/HYPEAF/TRXAF/
/// DOGEAF). Retired with the alt-*AF kinds: nothing outside this file
/// reads it.
pub const MIN_ALT_AF_HAIRCUT_BPS: u16 = 2500;

impl CollateralKind {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(CollateralKind::None),
            1 => Some(CollateralKind::SUsdaf),
            2 => Some(CollateralKind::SBtcaf),
            3 => Some(CollateralKind::SXrpaf),
            4 => Some(CollateralKind::SHypeaf),
            5 => Some(CollateralKind::STrxaf),
            6 => Some(CollateralKind::SDogeaf),
            _ => None,
        }
    }

    /// True for the tier-2-native alt-*AF kinds (XRPAF/HYPEAF/TRXAF/DOGEAF).
    /// These mint 1:1 like BTCAF but the reserve holds the volatile alt, so they
    /// MUST carry the steep haircut + concentration cap.
    pub fn is_alt_af(&self) -> bool {
        matches!(
            self,
            CollateralKind::SXrpaf
                | CollateralKind::SHypeaf
                | CollateralKind::STrxaf
                | CollateralKind::SDogeaf
        )
    }
}

/// Retired collateral risk tier: no instruction reads or writes it. The tier
/// was to govern how an asset may enter the
/// system. Tier drives the mint-gateway routing:
///   - Tier1Major: BTC/ETH/SOL/USDC/USDT — may mint reserve-backed *AF 1:1.
///   - Tier2Alt:   XRP/HYPE/TRX/DOGE — MUST atomic-swap to a tier-1 asset at
///     deposit before any *AF mint. The reserve never holds the alt.
///   - AfNative:   existing Solana *AF (sUSDAF/sBTCAF, etc.) — used directly as
///     cross-margin collateral (cross-margin path), no mint step.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, PartialEq, Default)]
pub enum CollateralTier {
    #[default]
    /// Unset / Legacy config (treated as AfNative for routing).
    Unset,
    Tier1Major,
    Tier2Alt,
    AfNative,
}

impl CollateralTier {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(CollateralTier::Unset),
            1 => Some(CollateralTier::Tier1Major),
            2 => Some(CollateralTier::Tier2Alt),
            3 => Some(CollateralTier::AfNative),
            _ => None,
        }
    }
}

/// Fixed-point base for the yield index / exchange rate (6 decimals).
/// effective_value = amount * yield_index / INDEX_PRECISION.
pub const INDEX_PRECISION: u128 = 1_000_000;

/// Retired per-mint collateral configuration of the old margin model. No
/// instruction creates or reads it; collateral is configured by
/// `CollateralAsset`. The type stays declared so its layout and
/// discriminator are never reused.
#[account]
pub struct CollateralConfig {
    pub vega_state: Pubkey,
    pub mint: Pubkey,
    /// Oracle priced in USD, 6 decimals (sBTCAF -> BTC oracle, sUSDAF -> $1).
    pub oracle: Pubkey,
    pub kind: CollateralKind,
    /// Haircut applied to valuation, in bps (sUSDAF ~0-50, sBTCAF ~500-1500).
    pub haircut_bps: u16,
    /// Yield-bearing exchange rate, 6-dec fixed point. Starts at INDEX_PRECISION
    /// (= 1.0) and grows as the underlying accrues yield.
    pub yield_index: u128,
    pub last_index_update: i64,
    pub enabled: bool,
    pub bump: u8,
    // ── Retired tiered whitelist registry (carved from the 32-byte pad, so LEN is
    //        unchanged; the fields read as 0/default from zero padding).
    //        Not read by the current instructions. ──
    /// Risk tier (see CollateralTier). Legacy configs deserialize as `Unset`.
    pub tier: CollateralTier,
    /// For Tier2Alt only: the DEX-aggregator swap route / pool the deposit must
    /// atomically swap through (alt -> tier-1) before minting. Pubkey::default()
    /// for non-tier-2.
    pub swap_route: Pubkey,
    /// For Tier2Alt swaps: max tolerated slippage (bps) vs the oracle-implied
    /// quote. Deposit rejected if the realized swap deviates beyond this.
    pub max_slippage_bps: u16,
    /// Unix timestamp at/after which a pending whitelist change for this config
    /// may be committed (governance timelock). 0 = no pending change.
    pub pending_commit_ts: i64,
    /// Pending `enabled` value staged behind the timelock (applied on commit).
    pub pending_enabled: bool,
    /// Pending `tier` value staged behind the timelock (applied on commit).
    pub pending_tier: CollateralTier,
    // ── Retired tier-2 concentration cap (carved from the 16-byte
    //        pad); not read by any instruction. Designed for tier-2-native
    //        alt-*AF, so a single alt-*AF must never dominate an account. Both
    //        caps default to 0 = unlimited so legacy/tier-1 configs are
    //        unaffected. ──
    /// Max % (bps) of a trader's TOTAL collateral value this collateral kind may
    /// contribute to margin/health. 0 = no cap (tier-1 / legacy). For alt-*AF a
    /// non-zero cap (e.g. 2000 = 20%) is enforced: the kind's contribution is
    /// CLAMPED to this fraction of total portfolio value in health valuation,
    /// and deposits that would breach it can be rejected.
    pub max_account_bps: u16,
    /// Absolute hard cap (6-dec token units) on how much of this mint a single
    /// trader may hold. 0 = no absolute cap. Enforced at deposit time for
    /// alt-*AF (a deposit pushing the balance above this is rejected).
    pub max_deposit_amount: u64,
    // ── Retired portfolio-margin basis underlying (carved from the
    //        remaining 6-byte pad). Tags which underlying this collateral
    //        tracks so spot *AF collateral can net against a same-underlying
    //        perp position. 0 = none (no netting; legacy configs read 0).
    //        Defined tags: 1 = BTC (sBTCAF/BTCAF). ──
    /// Basis-netting underlying tag. 0=none, 1=BTC. Not read by the current
    /// instructions: Vega has no basis netting.
    pub basis_underlying: u8,
    /// Basis margin (bps) charged on the netted (hedged) offset for this
    /// underlying (retired: never read). 0 = netting disabled for this config
    /// (the hedge would be free — never enable with 0). Set non-zero (e.g. 150)
    /// to turn portfolio-margin netting ON for this collateral's underlying.
    pub basis_margin_bps: u16,
}

impl CollateralConfig {
    pub const LEN: usize = 8   // discriminator
        + 32  // vega_state
        + 32  // mint
        + 32  // oracle
        + 1   // kind
        + 2   // haircut_bps
        + 16  // yield_index
        + 8   // last_index_update
        + 1   // enabled
        + 1   // bump
        + 1   // tier
        + 32  // swap_route
        + 2   // max_slippage_bps
        + 8   // pending_commit_ts
        + 1   // pending_enabled
        + 1   // pending_tier
        + 2   // max_account_bps
        + 8   // max_deposit_amount
        + 1   // basis_underlying
        + 2   // basis_margin_bps
        + 3; // padding (was 6; 3 bytes reallocated to the basis fields)
}

#[account]
pub struct PerpMarket {
    pub vega_state: Pubkey,
    pub market_index: u16,
    pub name: [u8; 32],
    pub oracle: Pubkey,
    // vAMM state
    pub base_reserves: u128,
    pub quote_reserves: u128,
    pub sqrt_k: u128,
    pub last_mark_price: u64,
    // Open interest
    pub oi_long: u64,
    pub oi_short: u64,
    pub max_oi_per_side: u64,
    // Funding
    pub last_funding_rate: i64,
    pub cumulative_funding_long: i128,
    pub cumulative_funding_short: i128,
    pub last_funding_update: i64,
    pub funding_period_secs: u32,
    // Fee rates in millionths of notional (ppm), at most 10,000 (1%); a
    // negative maker fee is a rebate no larger than the taker fee.
    pub taker_fee_ppm: u16,
    pub maker_fee_ppm: i16,
    pub liquidation_fee_bps: u16,
    // Risk
    pub max_leverage: u32,
    pub initial_margin_bps: u16,
    pub maintenance_margin_bps: u16,
    pub min_order_size: u64,
    // Status
    pub active: bool,
    pub bump: u8,
    /// Widest oracle confidence (bps of price) a liquidation read accepts;
    /// 0 = the program default (`oracle::effective_max_conf_bps`).
    pub oracle_max_conf_bps: u64,
    /// Oldest oracle price (seconds) a read accepts; 0 = the program default
    /// (`oracle::effective_max_staleness_secs`).
    pub oracle_max_staleness_secs: i64,
    /// Reserved; always zero.
    pub published_twap_6dec: u64,
    /// Reserved; always zero.
    pub published_twap_ts: i64,
}

impl PerpMarket {
    pub const LEN: usize = 8   // discriminator
        + 32   // vega_state
        + 2    // market_index
        + 32   // name
        + 32   // oracle
        + 16   // base_reserves
        + 16   // quote_reserves
        + 16   // sqrt_k
        + 8    // last_mark_price
        + 8    // oi_long
        + 8    // oi_short
        + 8    // max_oi_per_side
        + 8    // last_funding_rate
        + 16   // cumulative_funding_long
        + 16   // cumulative_funding_short
        + 8    // last_funding_update
        + 4    // funding_period_secs
        + 2    // taker_fee_ppm
        + 2    // maker_fee_ppm (i16)
        + 2    // liquidation_fee_bps
        + 4    // max_leverage
        + 2    // initial_margin_bps
        + 2    // maintenance_margin_bps
        + 8    // min_order_size
        + 1    // active
        + 1    // bump
        + 8    // oracle_max_conf_bps
        + 8    // oracle_max_staleness_secs
        + 8    // published_twap_6dec (traded mark)
        + 8    // published_twap_ts (traded mark)
        + 32   // funding-cap region (was padding; see clearing_funding_rate_cap)
        + super::market_rules::RULES_LEN; // trading-rules region (market_rules)
}

pub use crate::constants::MARKET_NAME_SEED;

/// One per listed market name on a root, created by `list_funding_market`.
/// Signed orders name their market by symbol, so two markets with the same
/// symbol would accept each other's orders; the reservation's `init` makes a
/// second listing of the same symbol fail.
#[account]
#[derive(Debug, PartialEq, Eq)]
pub struct MarketNameReservation {
    pub vega_state: Pubkey,
    /// The `PerpMarket` listed under this name.
    pub perp_market: Pubkey,
    pub bump: u8,
}

impl MarketNameReservation {
    pub const LEN: usize = 8 + 32 + 32 + 1;

    /// The seed hash of a zero-padded market name: SHA-256 of its bytes up to
    /// the first zero.
    pub fn name_hash(name: &[u8; 32]) -> [u8; 32] {
        let end = name.iter().position(|b| *b == 0).unwrap_or(name.len());
        solana_sha256_hasher::hashv(&[&name[..end]]).to_bytes()
    }
}

/// A trader's account: the wallet, its index and its copy binding. Positions
/// and cash live in the funding accounts (`FundingPortfolio`, `FundingCash`).
#[account]
pub struct TraderAccount {
    pub owner: Pubkey,
    pub vega_state: Pubkey,
    pub bump: u8,
    /// The index in the address `["trader", owner, account_index u16 LE]`.
    /// Written once at creation; every seed check re-derives the address from
    /// it, and signed orders carry it.
    pub account_index: u16,
    /// The copy mandate this account follows under, or the default key for an
    /// account that is not a follower. Set by `create_copy_mandate` or a
    /// resuming `replace_copy_mandate`; cleared only by the owner's
    /// `release_follower_account`. While set, the account is copy-only and
    /// cannot lead.
    pub copy_mandate: Pubkey,
}

impl TraderAccount {
    pub const LEN: usize = 8 // discriminator
        + 32 // owner
        + 32 // vega_state
        + 1  // bump
        + 2  // account_index
        + 32; // copy_mandate

    /// Byte offset of `account_index` (discriminator included), read at this
    /// fixed offset by the SDK and off-chain filters; pinned by a test.
    pub const ACCOUNT_INDEX_OFFSET: usize = 8 + 32 + 32 + 1;
    /// Byte offset of `copy_mandate` (discriminator included); pinned by a
    /// test.
    pub const COPY_MANDATE_OFFSET: usize = Self::ACCOUNT_INDEX_OFFSET + 2;
}

// ══════════════════════════════════════════════════════════════════
//  Vega-owned collateral vault
// ══════════════════════════════════════════════════════════════════

/// Per-mint vault ledger. Vega's program is the custody authority;
/// the actual SPL token account for each accepted mint is owned by the vault
/// authority PDA `[b"vault_authority"]`, and this ledger (one PDA per mint,
/// seeds `[b"vault", mint]`) tracks the protocol-level accounting of that
/// custody:
///
///   total_deposited = sum of all traders' collateral of this mint in the vault
///   total_locked    = portion currently locked as position margin
///   free            = total_deposited - total_locked
///
/// Locking and releasing margin moves value between deposited and locked
/// within Vega. No external lending program is involved. The ledger is
/// created per mint.
#[account]
pub struct VaultLedger {
    pub vega_state: Pubkey,
    /// Collateral mint this vault ledger tracks.
    pub mint: Pubkey,
    /// Vault authority PDA that owns the per-mint SPL token account.
    pub vault_authority: Pubkey,
    /// Total collateral of this mint custodied in the Vega vault (6-dec units).
    pub total_deposited: u64,
    /// Portion of total_deposited currently locked as position margin.
    pub total_locked: u64,
    pub bump: u8,
    /// ── Custody mirror ──────────────────────────────────────────────────────
    /// The program's own running total of the value it owes out of THIS
    /// vault (trader claims and the fee reserve), maintained incrementally.
    ///
    /// It is never reconstructed from caller-passed accounts: a sum over
    /// accounts the caller chooses could leave claims out. Every instruction
    /// that changes the total custody (a deposit, a withdrawal, a repayment,
    /// a fee send or sale proceeds) moves `total_claimed` and
    /// `total_deposited` together in the same instruction; settlement fills
    /// move claims between traders and leave both unchanged.
    ///
    /// The checks read only state the program itself wrote: instructions
    /// that move cash-pool funds (for example claiming a pending gain,
    /// sending held fees, a funding deposit or withdrawal, a cover or a
    /// collateral purchase) first require
    ///
    ///     total_locked == 0 && total_claimed == total_deposited
    ///
    /// on the cash pool's ledger, so an unbalanced ledger is refused rather
    /// than used.
    ///
    /// LAYOUT: uses 8 of the 64 padding bytes reserved in `LEN`. A new ledger
    /// starts with `total_claimed = 0` and `total_deposited = 0`.
    ///
    pub total_claimed: u64,
}

impl VaultLedger {
    pub const LEN: usize = 8   // discriminator
        + 32  // vega_state
        + 32  // mint
        + 32  // vault_authority
        + 8   // total_deposited
        + 8   // total_locked
        + 1   // bump
        + 8   // total_claimed (from padding, no realloc)
        + 56; // padding (was 64)
}

/// Delegated agent authorization. One PDA per (trader, agent) pair, seeds
/// `[b"agent", trader, agent]`. Additive account — created fresh, never alters
/// any existing layout.
#[account]
pub struct AgentAuth {
    /// The real wallet owner that delegated authority (must match the order's
    /// `trader` field and the TraderAccount.owner being settled).
    pub trader: Pubkey,
    /// The delegated agent ed25519 pubkey that signs orders.
    pub agent: Pubkey,
    /// Permission bitmask. For a valid agent this is `PERM_TRADE` only — the
    /// `PERM_WITHDRAW` bit is rejected at authorization time.
    pub permissions: u32,
    /// Unix seconds at/after which this authorization is expired. Always set:
    /// `authorize_agent` requires it in the future and at most
    /// `MAX_AGENT_SESSION_SECS` ahead, so every session ends; settlement
    /// rejects an expired one. Re-authorising renews it.
    pub expiry_ts: i64,
    /// Formerly the order-nonce floor, which nothing advanced. The replay and
    /// cancel floor is the agent's `AgentNonce.cancel_watermark`, which
    /// `authorize_agent` raises and `revoke_agent` sets to `u64::MAX`.
    /// Always zero; kept so the fields after it stay at their offsets.
    pub reserved: [u8; 8],
    /// When false the authorization is disabled (revoked) and rejects all
    /// trades even before the PDA account is closed.
    pub active: bool,
    pub bump: u8,
}

impl AgentAuth {
    pub const LEN: usize = 8   // discriminator
        + 32  // trader
        + 32  // agent
        + 4   // permissions
        + 8   // expiry_ts
        + 8   // reserved (formerly nonce_floor)
        + 1   // active
        + 1   // bump
        + 32; // padding
}


#[cfg(test)]
mod tests;
