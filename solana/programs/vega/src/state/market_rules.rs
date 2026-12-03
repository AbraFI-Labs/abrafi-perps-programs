//! A market's trading rules, stored in a fixed region at the end of the
//! `PerpMarket` allocation, after the funding-cap region.
//!
//! The rules sit in the market account rather than in an account of their own
//! because every fill and copy path already loads the market: a separate
//! account would cost each of those transactions one more account lock, and
//! the copy chunk is already at the lock limit. The typed `PerpMarket` prefix
//! is unchanged, so Anchor's exit, which rewrites only the prefix, never
//! touches this region; only listing and the rules setters write it.
//!
//! Layout (little-endian):
//!
//! | Bytes   | Field                                  |
//! |---------|----------------------------------------|
//! | 0       | version (1)                            |
//! | 1       | status                                 |
//! | 2-9     | status_changed_ts (i64)                |
//! | 10-17   | tick (u64, price atoms)                |
//! | 18-25   | min_notional (u64, USDaf atoms)        |
//! | 26-27   | customer_cap_bps (u16)                 |
//! | 28-29   | max_fill_deviation_bps (u16)           |
//! | 30-33   | max_ioc_lifetime_secs (u32)            |
//! | 34-35   | dmm_maker_fee_ppm (i16)                |
//! | 36-43   | revision (u64)                         |
//! | 44-51   | fee_revision (u64)                     |
//! | 52      | designated_count                       |
//! | 53-212  | designated: 4 x (Pubkey, u64)          |
//! | 213-214 | mm_window_base_bps (u16)               |
//! | 215-222 | mm_window_start_ts (i64)               |
//! | 223-255 | reserved, zero                         |
//!
//! An all-zero region means the rules were never written. It is accepted
//! structurally, so a market still decodes, but `read_rules` refuses it.
use crate::{errors::MarketRulesError, state::PerpMarket};
use anchor_lang::{prelude::*, Discriminator};

/// Length of the rules region.
pub const RULES_LEN: usize = 256;
/// Byte offset of the rules region in a full-length `PerpMarket` account.
pub const RULES_OFFSET: usize = PerpMarket::LEN - RULES_LEN;
pub const RULES_VERSION: u8 = 1;
pub const MAX_DESIGNATED_MAKERS: usize = 4;

const DESIGNATED_AT: usize = 53;
const DESIGNATED_ENTRY_LEN: usize = 40;
const MM_WINDOW_AT: usize = DESIGNATED_AT + MAX_DESIGNATED_MAKERS * DESIGNATED_ENTRY_LEN;
const RESERVED_AT: usize = MM_WINDOW_AT + 2 + 8;

/// Largest accepted bound on a signed IOC's lifetime, in seconds.
pub const MAX_IOC_LIFETIME_SECS: u32 = 3_600;
/// Largest accepted tick, $1,000 in price atoms. A sanity bound against a
/// mistyped setting that would leave no tradable price, not a risk value.
pub const MAX_TICK: u64 = 1_000_000_000;
/// Largest accepted minimum notional, $10,000 in USDaf atoms; a sanity bound
/// like `MAX_TICK`.
pub const MAX_MIN_NOTIONAL: u64 = 10_000_000_000;
const BPS_DENOMINATOR: u16 = 10_000;

/// A market's trading status. Append-only: the declaration order is the byte
/// stored in the rules region, and later variants are stricter.
#[derive(
    AnchorSerialize, AnchorDeserialize, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug,
)]
#[repr(u8)]
pub enum MarketStatus {
    Active = 0,
    ReduceOnly = 1,
    Halted = 2,
}

impl MarketStatus {
    pub fn from_u8(b: u8) -> Option<Self> {
        match b {
            0 => Some(Self::Active),
            1 => Some(Self::ReduceOnly),
            2 => Some(Self::Halted),
            _ => None,
        }
    }
}

/// A maker whose fills in this market earn the designated maker rate, with the
/// position notional it may hold beyond the ordinary customer cap.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct DesignatedMaker {
    pub trader_account: Pubkey,
    pub allocation_notional: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct MarketRules {
    pub status: MarketStatus,
    pub status_changed_ts: i64,
    /// Price grid step in price atoms; a 1, 2 or 5 times a power of ten.
    pub tick: u64,
    /// Smallest order notional in USDaf atoms.
    pub min_notional: u64,
    /// One account's position cap as a share of `max_oi_per_side`; 0 = off.
    pub customer_cap_bps: u16,
    /// Largest distance of a fill price from the index, in bps.
    pub max_fill_deviation_bps: u16,
    /// Longest an IOC may stay fillable after it is signed.
    pub max_ioc_lifetime_secs: u32,
    /// Maker fee of a designated maker, in millionths; negative is a rebate.
    pub dmm_maker_fee_ppm: i16,
    /// Increments on every `update_market_risk`, which must name the current
    /// value. Status and designated-maker changes leave it alone: they are not
    /// part of that update, so they cannot make a queued update stale.
    pub revision: u64,
    /// Increments whenever any fee rate or the designated-maker list changes.
    pub fee_revision: u64,
    pub designated_count: u8,
    pub designated: [DesignatedMaker; MAX_DESIGNATED_MAKERS],
    /// The maintenance margin when the current live-raise window opened.
    /// Within the window an active market's margin may rise at most the
    /// config's step above it, however many updates are sent. Both window
    /// fields are 0 until the first `update_market_risk`.
    pub mm_window_base_bps: u16,
    /// When the current live-raise window opened (unix seconds).
    pub mm_window_start_ts: i64,
}

/// True for 1, 2 or 5 times a power of ten.
pub fn is_tick_series(tick: u64) -> bool {
    if tick == 0 {
        return false;
    }
    let mut t = tick;
    while t % 10 == 0 {
        t /= 10;
    }
    matches!(t, 1 | 2 | 5)
}

impl MarketRules {
    /// Every bound a stored rules region must meet. Relations with the
    /// market's own fee rates are checked where those rates are set.
    pub fn is_valid(&self) -> bool {
        let count = usize::from(self.designated_count);
        let listed = &self.designated[..count.min(MAX_DESIGNATED_MAKERS)];
        is_tick_series(self.tick)
            && self.tick <= MAX_TICK
            && (1..=MAX_MIN_NOTIONAL).contains(&self.min_notional)
            && self.customer_cap_bps <= BPS_DENOMINATOR
            && (1..=BPS_DENOMINATOR).contains(&self.max_fill_deviation_bps)
            && (1..=MAX_IOC_LIFETIME_SECS).contains(&self.max_ioc_lifetime_secs)
            && count <= MAX_DESIGNATED_MAKERS
            // Unused slots stay zero so a region has exactly one encoding.
            && self.designated[count.min(MAX_DESIGNATED_MAKERS)..]
                .iter()
                .all(|d| *d == DesignatedMaker::default())
            && listed
                .iter()
                .all(|d| d.trader_account != Pubkey::default())
            && listed.iter().enumerate().all(|(i, d)| {
                listed[..i]
                    .iter()
                    .all(|e| e.trader_account != d.trader_account)
            })
    }

    pub fn encode(&self) -> Result<[u8; RULES_LEN]> {
        require!(self.is_valid(), MarketRulesError::InvalidMarketRules);
        let mut r = [0u8; RULES_LEN];
        r[0] = RULES_VERSION;
        r[1] = self.status as u8;
        r[2..10].copy_from_slice(&self.status_changed_ts.to_le_bytes());
        r[10..18].copy_from_slice(&self.tick.to_le_bytes());
        r[18..26].copy_from_slice(&self.min_notional.to_le_bytes());
        r[26..28].copy_from_slice(&self.customer_cap_bps.to_le_bytes());
        r[28..30].copy_from_slice(&self.max_fill_deviation_bps.to_le_bytes());
        r[30..34].copy_from_slice(&self.max_ioc_lifetime_secs.to_le_bytes());
        r[34..36].copy_from_slice(&self.dmm_maker_fee_ppm.to_le_bytes());
        r[36..44].copy_from_slice(&self.revision.to_le_bytes());
        r[44..52].copy_from_slice(&self.fee_revision.to_le_bytes());
        r[52] = self.designated_count;
        for (i, d) in self.designated.iter().enumerate() {
            let at = DESIGNATED_AT + i * DESIGNATED_ENTRY_LEN;
            r[at..at + 32].copy_from_slice(d.trader_account.as_ref());
            r[at + 32..at + 40].copy_from_slice(&d.allocation_notional.to_le_bytes());
        }
        r[MM_WINDOW_AT..MM_WINDOW_AT + 2].copy_from_slice(&self.mm_window_base_bps.to_le_bytes());
        r[MM_WINDOW_AT + 2..RESERVED_AT].copy_from_slice(&self.mm_window_start_ts.to_le_bytes());
        Ok(r)
    }

    /// Strict decode of a written region: version 1, every field in bounds and
    /// the reserved bytes zero. An all-zero region is not rules (see `region_ok`).
    pub fn decode(r: &[u8]) -> Option<Self> {
        if r.len() != RULES_LEN || r[0] != RULES_VERSION || r[RESERVED_AT..].iter().any(|b| *b != 0)
        {
            return None;
        }
        let u16_at = |at: usize| u16::from_le_bytes([r[at], r[at + 1]]);
        let u64_at = |at: usize| {
            let mut b = [0u8; 8];
            b.copy_from_slice(&r[at..at + 8]);
            u64::from_le_bytes(b)
        };
        let mut designated = [DesignatedMaker::default(); MAX_DESIGNATED_MAKERS];
        for (i, d) in designated.iter_mut().enumerate() {
            let at = DESIGNATED_AT + i * DESIGNATED_ENTRY_LEN;
            let mut key = [0u8; 32];
            key.copy_from_slice(&r[at..at + 32]);
            *d = DesignatedMaker {
                trader_account: Pubkey::new_from_array(key),
                allocation_notional: u64_at(at + 32),
            };
        }
        let rules = Self {
            status: MarketStatus::from_u8(r[1])?,
            status_changed_ts: u64_at(2) as i64,
            tick: u64_at(10),
            min_notional: u64_at(18),
            customer_cap_bps: u16_at(26),
            max_fill_deviation_bps: u16_at(28),
            max_ioc_lifetime_secs: u32::from_le_bytes([r[30], r[31], r[32], r[33]]),
            dmm_maker_fee_ppm: i16::from_le_bytes([r[34], r[35]]),
            revision: u64_at(36),
            fee_revision: u64_at(44),
            designated_count: r[52],
            designated,
            mm_window_base_bps: u16_at(MM_WINDOW_AT),
            mm_window_start_ts: u64_at(MM_WINDOW_AT + 2) as i64,
        };
        rules.is_valid().then_some(rules)
    }

    /// The designated-maker entry of `trader_account`, if it has one.
    pub fn designated_maker(&self, trader_account: &Pubkey) -> Option<&DesignatedMaker> {
        self.designated[..usize::from(self.designated_count)]
            .iter()
            .find(|d| d.trader_account == *trader_account)
    }
}

/// One party's signed order in a fill, as the grid and minimum checks see it.
#[derive(Clone, Copy, Debug)]
pub struct PartyOrder {
    pub side: u8,
    /// The signed size, not this fill's.
    pub size: u64,
    pub limit_price: u64,
    /// A limit-style order rests at its limit price, which must be on the
    /// grid; a market-type order's worst price is only a bound and need not be.
    pub limit_execution: bool,
    pub reduce_only: bool,
    /// The party's signed position in this market before the fill.
    pub position: i128,
}

impl PartyOrder {
    /// A dust close: a reduce-only order whose fill leaves the party exactly
    /// flat. Only such a fill may be off the lot or below the minimum, so a
    /// remainder left by a lot change, or a follower's last fraction, can
    /// always be closed. A partial reduction never qualifies.
    pub fn dust_close(&self, fill_size: u64) -> bool {
        self.reduce_only && self.closing() == i128::from(fill_size)
    }

    /// The position this order's side would close; not positive when it
    /// would open or add.
    fn closing(&self) -> i128 {
        match self.side {
            crate::instructions::settlement::auth::order::SIDE_BUY => -self.position,
            _ => self.position,
        }
    }

    /// The size the minimum notional is measured on. A reduce-only order can
    /// never fill more than the position it closes, so an oversized signature
    /// must not lift a small position over the minimum and let it be reduced
    /// in sub-minimum pieces; only its exact full close is exempt.
    fn minimum_size(&self) -> u64 {
        if !self.reduce_only {
            return self.size;
        }
        let closing = u64::try_from(self.closing().max(0)).unwrap_or(u64::MAX);
        self.size.min(closing)
    }
}

impl MarketRules {
    /// The tick, lot and minimum-notional checks of one fill between two
    /// signed orders, `lot` being the market's `min_order_size`.
    ///
    /// The fill price is on the tick, and so is each limit-style order's
    /// limit. The fill size is a multiple of the lot unless either party
    /// closes dust, and each order that is not reduce-only signs a lot
    /// multiple. Each party's signed size at the fill price is at least the
    /// minimum notional unless that party closes dust: the minimum binds the
    /// order, so an admitted order may then fill in smaller lots. A
    /// reduce-only order's size counts only up to the position it closes.
    pub fn admit_fill(
        &self,
        lot: u64,
        fill_price: u64,
        fill_size: u64,
        parties: [&PartyOrder; 2],
    ) -> Result<()> {
        require!(
            lot > 0 && self.tick > 0,
            MarketRulesError::InvalidMarketRules
        );
        require!(fill_price % self.tick == 0, MarketRulesError::OffTickPrice);
        for p in parties {
            require!(
                !p.limit_execution || p.limit_price % self.tick == 0,
                MarketRulesError::OffTickPrice
            );
        }
        let dust = parties.map(|p| p.dust_close(fill_size));
        require!(
            fill_size % lot == 0 || dust[0] || dust[1],
            MarketRulesError::OffLotSize
        );
        for p in parties {
            require!(
                p.reduce_only || p.size % lot == 0,
                MarketRulesError::OffLotSize
            );
        }
        // size × price is in price-atom units times 10^6; compared unscaled so
        // nothing is rounded.
        let minimum = u128::from(self.min_notional) * 1_000_000;
        for (p, dust) in parties.iter().zip(dust) {
            require!(
                dust || u128::from(p.minimum_size()) * u128::from(fill_price) >= minimum,
                MarketRulesError::BelowMinimumNotional
            );
        }
        Ok(())
    }

    /// The most entry notional (USDaf atoms) `trader_account` may hold in a
    /// market whose side cap is `max_oi_per_side`: its allocation if it is a
    /// designated maker with one, else the customer share of the side cap
    /// (rounded down), or no cap when that share is off.
    pub fn account_cap(&self, max_oi_per_side: u64, trader_account: &Pubkey) -> Option<u64> {
        match self.designated_maker(trader_account) {
            Some(d) if d.allocation_notional > 0 => Some(d.allocation_notional),
            _ if self.customer_cap_bps == 0 => None,
            // At most `max_oi_per_side`, since the share is at most 100%.
            _ => Some(
                u64::try_from(
                    u128::from(max_oi_per_side) * u128::from(self.customer_cap_bps)
                        / u128::from(BPS_DENOMINATOR),
                )
                .unwrap_or(max_oi_per_side),
            ),
        }
    }
}

/// Whether a stored rules region is acceptable in a full-length market: never
/// written (all zero) or a valid version-1 region.
pub(crate) fn region_ok(r: &[u8]) -> bool {
    r.len() == RULES_LEN && (r.iter().all(|b| *b == 0) || MarketRules::decode(r).is_some())
}

/// The written rules of a full-length market account's data. A compact market
/// (prefix only) or one whose rules were never written has no rules.
pub fn read_rules(data: &[u8]) -> Result<MarketRules> {
    require!(
        data.len() == PerpMarket::LEN && data.starts_with(PerpMarket::DISCRIMINATOR),
        MarketRulesError::InvalidMarketRules
    );
    MarketRules::decode(&data[RULES_OFFSET..])
        .ok_or_else(|| error!(MarketRulesError::InvalidMarketRules))
}

/// Overwrite the rules region of a full-length market account's data, and
/// nothing else. The caller has bound the account as a `PerpMarket`; the
/// discriminator is not checked here because a market being listed gets it
/// only when Anchor's exit serializes the prefix.
pub(crate) fn write_rules(data: &mut [u8], rules: &MarketRules) -> Result<()> {
    require!(
        data.len() == PerpMarket::LEN,
        MarketRulesError::InvalidMarketRules
    );
    let encoded = rules.encode()?;
    data[RULES_OFFSET..].copy_from_slice(&encoded);
    Ok(())
}

#[cfg(test)]
mod tests;
