//! Portfolio layout, order registry, trusted-market and health helpers shared
//! by the funding-domain instructions. The clearing-domain entrypoints that
//! first used them no longer exist; the clearing account types stay because
//! the funding portfolio and the published IDL still use them.
//! Market prices come only from the market's vega-oracle feed (`oracle_feed`).
use crate::constants::PERP_MARKET_SEED;
use crate::{clearing::BASE_SCALE, errors::VegaError, oracle, state::*};
use anchor_lang::prelude::*;
include!("clearing_isolated.rs");

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Default, PartialEq, Eq)]
pub struct PositionEntry {
    pub market: Pubkey,
    pub quantity: i128,
    pub basis_numerator: i128,
    pub funding_index: i128,
}

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Default, PartialEq, Eq)]
pub struct OrderConsumption {
    pub agent: Pubkey,
    pub nonce: u64,
    pub digest: [u8; 32],
    pub filled_size: u64,
    pub order_size: u64,
    pub expiry: i64,
}

/// Fixed 32-entry wire array, deserialized entry-by-entry onto the heap.
/// Borsh's Box<[T;32]> implementation first constructs the array on stack.
#[derive(Clone)]
pub struct OrderSlots(Vec<OrderConsumption>);
#[cfg(feature = "idl-build")]
impl anchor_lang::IdlBuild for OrderSlots {
    fn create_type() -> Option<anchor_lang::idl::types::IdlTypeDef> {
        use anchor_lang::idl::types::*;
        // The heap Vec is not the wire type: serialization emits exactly 32 entries.
        Some(IdlTypeDef {
            name: Self::get_full_path(),
            docs: vec![],
            serialization: IdlSerialization::Borsh,
            repr: None,
            generics: vec![],
            ty: IdlTypeDefTy::Type {
                alias: IdlType::Array(
                    Box::new(IdlType::Defined {
                        name: <OrderConsumption as anchor_lang::IdlBuild>::get_full_path(),
                        generics: vec![],
                    }),
                    IdlArrayLen::Value(32),
                ),
            },
        })
    }

    fn insert_types(
        types: &mut std::collections::BTreeMap<String, anchor_lang::idl::types::IdlTypeDef>,
    ) {
        if let Some(ty) = <OrderConsumption as anchor_lang::IdlBuild>::create_type() {
            types.insert(
                <OrderConsumption as anchor_lang::IdlBuild>::get_full_path(),
                ty,
            );
            <OrderConsumption as anchor_lang::IdlBuild>::insert_types(types);
        }
    }

    fn get_full_path() -> String {
        format!("{}::{}", module_path!(), stringify!(OrderSlots))
    }
}

#[cfg(all(test, feature = "idl-build"))]
mod order_slots_idl_tests {
    use super::*;
    use crate::clearing_lifecycle::{ExecutionHistory, HistorySlots};
    use anchor_lang::{idl::types::*, IdlBuild};
    use std::collections::BTreeMap;

    fn array(ty: IdlType, len: usize) -> IdlType {
        IdlType::Array(Box::new(ty), IdlArrayLen::Value(len))
    }

    fn defined<T: IdlBuild>() -> IdlType {
        IdlType::Defined {
            name: T::get_full_path(),
            generics: vec![],
        }
    }

    fn fields(ty: &IdlTypeDef) -> Vec<(&str, IdlType)> {
        match &ty.ty {
            IdlTypeDefTy::Struct {
                fields: Some(IdlDefinedFields::Named(fields)),
            } => fields
                .iter()
                .map(|f| (f.name.as_str(), f.ty.clone()))
                .collect(),
            _ => panic!("expected named fields"),
        }
    }

    // Pins the IDL to a 32-element fixed array of OrderConsumption with complete nested fields and
    // leaves unrelated types alone, so clients decode the bytes the manual Borsh impl writes.
    #[test]
    fn order_slots_is_fixed_array_alias_with_complete_nested_metadata() {
        assert_eq!(
            OrderSlots::get_full_path(),
            std::any::type_name::<OrderSlots>()
        );
        let alias = OrderSlots::create_type().expect("fixed-wire alias must be emitted");
        assert_eq!(
            alias,
            IdlTypeDef {
                name: OrderSlots::get_full_path(),
                docs: vec![],
                serialization: IdlSerialization::Borsh,
                repr: None,
                generics: vec![],
                ty: IdlTypeDefTy::Type {
                    alias: array(defined::<OrderConsumption>(), 32)
                },
            }
        );
        let mut types = BTreeMap::new();
        types.insert("unrelated".into(), alias.clone());
        OrderSlots::insert_types(&mut types);
        assert_eq!(types.len(), 2);
        assert_eq!(types["unrelated"], alias);
        let nested = &types[&OrderConsumption::get_full_path()];
        assert_eq!(nested, &OrderConsumption::create_type().unwrap());
        assert_eq!(nested.serialization, IdlSerialization::Borsh);
        assert_eq!(
            fields(nested),
            vec![
                ("agent", IdlType::Pubkey),
                ("nonce", IdlType::U64),
                ("digest", array(IdlType::U8, 32)),
                ("filled_size", IdlType::U64),
                ("order_size", IdlType::U64),
                ("expiry", IdlType::I64),
            ]
        );
        let once = types.clone();
        OrderSlots::insert_types(&mut types);
        assert_eq!(types, once);
    }

    #[test]
    fn portfolio_alias_resolution_matches_maintained_fixed_array_fields() {
        let mut types = BTreeMap::new();
        ClearingPortfolio::insert_types(&mut types);
        assert_eq!(types.len(), 5);
        assert_eq!(
            types[&OrderSlots::get_full_path()],
            OrderSlots::create_type().unwrap()
        );
        assert_eq!(
            types[&HistorySlots::get_full_path()],
            HistorySlots::create_type().unwrap()
        );
        assert_eq!(
            types[&OrderConsumption::get_full_path()],
            OrderConsumption::create_type().unwrap()
        );
        assert_eq!(
            types[&ExecutionHistory::get_full_path()],
            ExecutionHistory::create_type().unwrap()
        );
        assert_eq!(
            types[&PositionEntry::get_full_path()],
            PositionEntry::create_type().unwrap()
        );
        let portfolio = ClearingPortfolio::create_type().unwrap();
        assert_eq!(portfolio.serialization, IdlSerialization::Borsh);
        let mut actual = fields(&portfolio);
        for (field, wrapper) in [
            ("orders", OrderSlots::get_full_path()),
            ("history", HistorySlots::get_full_path()),
        ] {
            let (_, ty) = actual.iter_mut().find(|(name, _)| *name == field).unwrap();
            assert_eq!(
                *ty,
                IdlType::Defined {
                    name: wrapper.clone(),
                    generics: vec![]
                }
            );
            *ty = match &types[&wrapper].ty {
                IdlTypeDefTy::Type { alias } => alias.clone(),
                _ => panic!("wire-transparent array alias required, not tuple or Vec"),
            };
        }
        // Ordered schema from both maintained app/keeper IDLs; aliases add no wire layer.
        assert_eq!(
            actual,
            vec![
                ("version", IdlType::U8),
                ("pool", IdlType::Pubkey),
                ("trader_account", IdlType::Pubkey),
                ("position_count", IdlType::U8),
                ("positions", array(defined::<PositionEntry>(), 8)),
                ("order_count", IdlType::U8),
                ("orders", array(defined::<OrderConsumption>(), 32)),
                ("bump", IdlType::U8),
                ("cancel_through", IdlType::U64),
                ("history_version", IdlType::U8),
                ("history_expiry_floor", IdlType::I64),
                ("history_reserved", array(IdlType::U8, 8)),
                ("history_count", IdlType::U8),
                ("history", array(defined::<ExecutionHistory>(), 32)),
                ("margin_version", IdlType::U8),
                ("position_initial_margin_bps", array(IdlType::U16, 8)),
                ("isolated_version", IdlType::U8),
                ("position_margin_modes", array(IdlType::U8, 8)),
                ("isolated_cash_numerators", array(IdlType::I128, 8)),
                ("isolated_initial_margin_bps", array(IdlType::U16, 8)),
            ]
        );
        let once = types.clone();
        ClearingPortfolio::insert_types(&mut types);
        assert_eq!(types, once);
    }
}

impl AnchorSerialize for OrderSlots {
    // Writes exactly 32 entries with no length prefix, matching the fixed-array IDL alias;
    // any other length is refused so a malformed value cannot change the account layout.
    fn serialize<W: std::io::Write>(&self, w: &mut W) -> std::io::Result<()> {
        if self.0.len() != 32 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "order slots",
            ));
        }
        for entry in &self.0 {
            entry.serialize(w)?;
        }
        Ok(())
    }
}

impl AnchorDeserialize for OrderSlots {
    fn deserialize_reader<R: std::io::Read>(r: &mut R) -> std::io::Result<Self> {
        let mut entries = Vec::with_capacity(32);
        for _ in 0..32 {
            entries.push(OrderConsumption::deserialize_reader(r)?);
        }
        Ok(Self(entries))
    }
}

impl std::ops::Deref for OrderSlots {
    type Target = [OrderConsumption];
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for OrderSlots {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

#[account]
pub struct ClearingPortfolio {
    pub version: u8,
    pub pool: Pubkey,
    pub trader_account: Pubkey,
    pub position_count: u8,
    pub positions: [PositionEntry; 8],
    pub order_count: u8,
    pub orders: OrderSlots,
    pub bump: u8,
    /// Inclusive, permanent owner cancellation across ALL agents. Orders must
    /// exceed this nonce even after an agent auth PDA is closed and recreated.
    /// Appended without changing the prefix; short historical schemas refuse.
    pub cancel_through: u64,
    pub history_version: u8,
    /// Largest expiry of an entry or slot removed because it expired: an
    /// order at or below it is refused for good, whatever the clock does.
    pub history_expiry_floor: i64,
    /// Must be zero.
    pub history_reserved: [u8; 8],
    pub history_count: u8,
    pub history: crate::clearing_lifecycle::HistorySlots,
    /// Mandatory append after the exact 8454-byte prefix; never synthesize legacy policy.
    pub margin_version: u8,
    /// Conservative high-water signed CROSS IM at the current mark, not weighted lots.
    pub position_initial_margin_bps: [u16; 8],
    pub isolated_version: u8,
    pub position_margin_modes: [u8; 8],
    pub isolated_cash_numerators: [i128; 8],
    pub isolated_initial_margin_bps: [u16; 8],
}

pub const CLEARING_PORTFOLIO_PREFIX_LEN: usize = 8471;
pub const CLEARING_PORTFOLIO_LEN: usize = 8624;

#[account]
pub struct ClearingMarket {
    pub version: u8,
    pub pool: Pubkey,
    pub perp_market: Pubkey,
    pub quantity: i128,
    pub basis_numerator: i128,
    pub funding_long_index: i128,
    pub funding_short_index: i128,
    pub bump: u8,
}

#[error_code(offset = 7200)]
pub enum ClearingError {
    #[msg("Clearing identity or registry mismatch")]
    Binding,
    #[msg("Unsupported clearing domain or obligations")]
    Unsupported,
    #[msg("Clearing registry capacity exhausted")]
    Capacity,
    #[msg("Order replay or changed nonce payload")]
    Replay,
    #[msg("Incomplete or aliased market dependencies")]
    Dependencies,
    #[msg("Clearing post-state margin insufficient")]
    Health,
    #[msg("Missing or incompatible positive parent execution")]
    Parent,
    #[msg("OCO group already executed by another signed identity")]
    OcoConsumed,
    #[msg("Client ID already bound to another signed identity")]
    ClientIdentity,
    #[msg("Order expired or at or below the history expiry floor")]
    HistoryRetired,
    #[msg("Existing position margin mode differs from signed mode")]
    ModeMismatch,
    #[msg("Isolated debt cannot be released to unrestricted cash")]
    IsolatedDefault,
    #[msg("Existing isolated position required")]
    IsolatedPositionRequired,
    // Append only; preserve all existing codes.
    #[msg("Borrower exceeds the measured launch maximum")]
    LaunchMaximumExceeded,
    #[msg("Order expiry is beyond the maximum order lifetime")]
    OrderLifetimeTooLong,
    #[msg("OCO group id does not carry the order's expiry")]
    OcoExpiryMismatch,
}

pub(crate) fn checked(v: Option<i128>) -> Result<i128> {
    v.ok_or_else(|| error!(VegaError::MathOverflow))
}

fn abs(v: i128) -> Result<i128> {
    checked(v.checked_abs())
}

pub(crate) fn atoms_up(v: i128) -> Result<u64> {
    require!(v >= 0, ClearingError::Binding);
    u64::try_from(checked(v.checked_add(BASE_SCALE - 1))? / BASE_SCALE)
        .map_err(|_| error!(VegaError::MathOverflow))
}

// Structural check before a stored portfolio is trusted: live slots are well-formed and unique
// per market or (agent, nonce), unused slots are all-zero, and margin-mode fields agree.
pub fn validate_portfolio(p: &ClearingPortfolio) -> Result<()> {
    crate::clearing_lifecycle::validate(p)?;
    require!(
        p.margin_version == 1 && p.isolated_version == 1,
        ClearingError::Binding
    );
    require!(
        p.version == 1 && p.position_count <= 8 && p.order_count <= 32 && p.orders.len() == 32,
        ClearingError::Binding
    );
    for (i, x) in p.positions.iter().enumerate() {
        if i >= usize::from(p.position_count) {
            require!(*x == PositionEntry::default(), ClearingError::Binding);
            require!(
                p.position_initial_margin_bps[i] == 0
                    && p.position_margin_modes[i] == 0
                    && p.isolated_cash_numerators[i] == 0
                    && p.isolated_initial_margin_bps[i] == 0,
                ClearingError::Binding
            );
            continue;
        }
        require!(
            (p.position_margin_modes[i] == 0
                && valid_margin_floor(p.position_initial_margin_bps[i])
                && p.isolated_cash_numerators[i] == 0
                && p.isolated_initial_margin_bps[i] == 0)
                || (p.position_margin_modes[i] == 1
                    && p.position_initial_margin_bps[i] == 0
                    && (100..=10000).contains(&p.isolated_initial_margin_bps[i])),
            ClearingError::Binding
        );
        require!(
            x.market != Pubkey::default()
                && x.quantity != 0
                && x.quantity.signum() == x.basis_numerator.signum(),
            ClearingError::Binding
        );
        require!(x.funding_index == 0, ClearingError::Unsupported);
        require!(
            !p.positions[..i].iter().any(|y| y.market == x.market),
            ClearingError::Binding
        );
        abs(x.quantity)?;
        abs(x.basis_numerator)?;
    }
    for (i, x) in p.orders.iter().enumerate() {
        if i >= usize::from(p.order_count) {
            require!(*x == OrderConsumption::default(), ClearingError::Binding);
            continue;
        }
        require!(
            x.agent != Pubkey::default()
                && x.nonce > p.cancel_through
                && x.filled_size > 0
                && x.filled_size <= x.order_size,
            ClearingError::Binding
        );
        require!(
            !p.orders[..i]
                .iter()
                .any(|y| y.agent == x.agent && y.nonce == x.nonce),
            ClearingError::Binding
        );
    }
    Ok(())
}

pub(crate) fn position(p: &ClearingPortfolio, key: Pubkey) -> PositionEntry {
    p.positions[..usize::from(p.position_count)]
        .iter()
        .find(|x| x.market == key)
        .copied()
        .unwrap_or(PositionEntry {
            market: key,
            ..PositionEntry::default()
        })
}

/// An order's slot and filled size before this fill, read only: the order
/// must be newer than the cancel watermark, an existing slot must be this
/// exact order (digest, size, expiry), and a new one needs a free slot.
/// `stage_order_progress` stages a fill from it; a caller that needs the
/// order's progress before the fill reads it here, so both refuse the same
/// orders with the same errors.
pub(crate) fn order_prior(
    p: &ClearingPortfolio,
    agent: Pubkey,
    nonce: u64,
    order_size: u64,
    expiry: i64,
    digest: [u8; 32],
) -> Result<(usize, u64)> {
    require!(nonce > p.cancel_through, ClearingError::Replay);
    // An order whose slot or entry was removed after it expired is refused
    // here even if the clock went back.
    require!(
        expiry > p.history_expiry_floor,
        ClearingError::HistoryRetired
    );
    let index = p.orders[..usize::from(p.order_count)]
        .iter()
        .position(|x| x.agent == agent && x.nonce == nonce);
    if let Some(i) = index {
        let x = p.orders[i];
        require!(
            x.digest == digest && x.order_size == order_size && x.expiry == expiry,
            ClearingError::Replay
        );
        Ok((i, x.filled_size))
    } else {
        require!(p.order_count < 32, ClearingError::Capacity);
        Ok((usize::from(p.order_count), 0))
    }
}

/// Shared scalar registry admission for a signed order.
/// The authenticated version wrapper supplies its own cumulative TIF policy.
pub(crate) fn stage_order_progress<F>(
    p: &ClearingPortfolio,
    agent: Pubkey,
    nonce: u64,
    order_size: u64,
    expiry: i64,
    digest: [u8; 32],
    progress: F,
) -> Result<(usize, OrderConsumption)>
where
    F: FnOnce(u64) -> Result<u64>,
{
    let (i, prior) = order_prior(p, agent, nonce, order_size, expiry, digest)?;
    let filled_size = progress(prior)?;
    Ok((
        i,
        OrderConsumption {
            agent,
            nonce,
            digest,
            filled_size,
            order_size,
            expiry,
        },
    ))
}

#[derive(Clone, Copy)]
pub struct TrustedMarket {
    pub key: Pubkey,
    pub mark: u64,
    pub mark_publish_time: i64,
    pub index: u64,
    pub index_publish_time: i64,
    pub initial_bps: u16,
    pub maintenance_bps: u16,
}

pub(crate) fn trusted_funded_market(
    key: Pubkey,
    m: &PerpMarket,
    o: &AccountInfo,
    state: Pubkey,
    now: i64,
) -> Result<TrustedMarket> {
    trusted_market_at(key, m, o, state, now, || {
        Pubkey::find_program_address(
            &[PERP_MARKET_SEED, &m.market_index.to_le_bytes()],
            &crate::ID,
        )
    })
}

/// `canonical` derives the market's `(key, bump)`; it runs after the fee
/// policy check.
fn trusted_market_at(
    key: Pubkey,
    m: &PerpMarket,
    o: &AccountInfo,
    state: Pubkey,
    now: i64,
    canonical: impl FnOnce() -> (Pubkey, u8),
) -> Result<TrustedMarket> {
    crate::instructions::settlement::clearing_funding_fees::policy(
        &crate::instructions::settlement::clearing_funding_fees::FeeSchedule::ordinary(m),
    )?;
    let (canonical, bump) = canonical();
    require!(
        key == canonical && m.bump == bump && m.vega_state == state && m.oracle == o.key(),
        ClearingError::Binding
    );
    require!(m.active, VegaError::MarketNotActive);
    require!(
        m.liquidation_fee_bps == 0
            && m.last_funding_rate == 0
            && m.cumulative_funding_long == 0
            && m.cumulative_funding_short == 0
            && m.last_funding_update == 0,
        ClearingError::Unsupported
    );
    require!(
        m.initial_margin_bps > 0
            && m.initial_margin_bps <= 10000
            && m.maintenance_margin_bps > 0
            && m.maintenance_margin_bps <= m.initial_margin_bps,
        ClearingError::Unsupported
    );
    // The market's price is its vega-oracle feed: index and mark (the feed's
    // TWAP) from one account, each aged by its own stamp.
    require!(
        crate::oracle_feed::is_feed_account(o),
        ClearingError::Unsupported
    );
    let (index, mark) = crate::oracle_feed::read_market(
        &o.try_borrow_data()?,
        now,
        oracle::effective_max_staleness_secs(m.oracle_max_staleness_secs),
        oracle::effective_max_conf_bps(m.oracle_max_conf_bps),
    )?;
    Ok(TrustedMarket {
        key,
        mark: mark.price,
        mark_publish_time: mark.publish_ts,
        index: index.price,
        index_publish_time: index.publish_ts,
        initial_bps: m.initial_margin_bps,
        maintenance_bps: m.maintenance_margin_bps,
    })
}

/// Complete local dependency set, sorted union excluding the fixed current market.
/// Validates even dependencies of positions that this fill will close.
pub fn market_union(
    a: &ClearingPortfolio,
    b: &ClearingPortfolio,
    current: Pubkey,
) -> Result<Vec<Pubkey>> {
    validate_portfolio(a)?;
    validate_portfolio(b)?;
    let mut keys = Vec::with_capacity(16);
    for p in [a, b] {
        for x in &p.positions[..usize::from(p.position_count)] {
            if x.market != current && !keys.contains(&x.market) {
                keys.push(x.market);
            }
        }
    }
    keys.ssort();
    Ok(keys)
}

#[derive(Default, Debug)]
pub struct LocalHealth {
    pub equity: i128,
    pub initial_margin: i128,
    pub maintenance_margin: i128,
    pub entry_notional: i128,
}

/// Cash and every q*trusted mark-basis, in exact numerator units. No pool fallback.
/// Optional replacement stages one fill without copying a portfolio onto stack.
pub fn complete_local_health(
    p: &ClearingPortfolio,
    cash: i128,
    markets: &[TrustedMarket],
    replacement: Option<(PositionEntry, u16)>,
) -> Result<LocalHealth> {
    validate_portfolio(p)?;
    let mut h = LocalHealth {
        equity: cash,
        ..LocalHealth::default()
    };
    let mut replaced = false;
    for (i, old) in p.positions[..usize::from(p.position_count)]
        .iter()
        .enumerate()
    {
        let (x, floor) = if let Some((x, floor)) = replacement {
            if x.market == old.market {
                replaced = true;
                (x, floor)
            } else {
                (*old, p.position_initial_margin_bps[i])
            }
        } else {
            (*old, p.position_initial_margin_bps[i])
        };
        health_leg(&mut h, x, floor, markets)?;
    }
    if !replaced {
        if let Some((x, floor)) = replacement {
            if x.quantity != 0 {
                require!(p.position_count < 8, ClearingError::Capacity);
                health_leg(&mut h, x, floor, markets)?;
            }
        }
    }
    Ok(h)
}

// Adds one leg at its unique trusted mark, in cash-numerator units (USD / 10^12). Margins round
// up against the trader; the signed floor can raise but never lower the market's initial margin.
fn health_leg(
    h: &mut LocalHealth,
    x: PositionEntry,
    floor: u16,
    markets: &[TrustedMarket],
) -> Result<()> {
    require!(valid_margin_floor(floor), ClearingError::Binding);
    require!(x.funding_index == 0, ClearingError::Unsupported);
    require!(
        x.quantity.signum() == x.basis_numerator.signum(),
        ClearingError::Binding
    );
    let mut found = markets.iter().filter(|m| m.key == x.market);
    let m = found
        .next()
        .ok_or_else(|| error!(ClearingError::Dependencies))?;
    require!(found.next().is_none(), ClearingError::Dependencies);
    let value = checked(x.quantity.checked_mul(i128::from(m.mark)))?;
    h.equity = checked(
        h.equity
            .checked_add(checked(value.checked_sub(x.basis_numerator))?),
    )?;
    let notional = abs(value)?;
    let margin = |bps: u16| -> Result<i128> {
        Ok(checked(checked(notional.checked_mul(i128::from(bps)))?.checked_add(9999))? / 10000)
    };
    h.initial_margin = checked(
        h.initial_margin
            .checked_add(margin(m.initial_bps.max(floor))?),
    )?;
    h.maintenance_margin = checked(h.maintenance_margin.checked_add(margin(m.maintenance_bps)?))?;
    h.entry_notional = checked(h.entry_notional.checked_add(abs(x.basis_numerator)?))?;
    Ok(())
}

fn valid_margin_floor(bps: u16) -> bool {
    bps == 0 || (100..=10000).contains(&bps)
}

/// Full-width magnitudes; reductions retain policy, a true close/flip ends it.
pub(crate) fn next_im_bps(old: i128, new: i128, retained: u16, signed: u16) -> Result<u16> {
    require!(
        valid_margin_floor(retained) && valid_margin_floor(signed),
        ClearingError::Binding
    );
    Ok(if new == 0 {
        0
    } else if old == 0 || old.signum() != new.signum() {
        signed
    } else if new.unsigned_abs() > old.unsigned_abs() {
        retained.max(signed)
    } else {
        retained
    })
}

pub(crate) fn position_margin(p: &ClearingPortfolio, key: Pubkey) -> u16 {
    p.positions[..usize::from(p.position_count)]
        .iter()
        .position(|x| x.market == key)
        .map(|i| p.position_initial_margin_bps[i])
        .unwrap_or(0)
}

// Closing swap-removes the slot and every parallel per-position array so live slots stay a
// dense prefix. There is no capacity check here; callers must refuse a ninth market first.
pub(crate) fn commit_position(p: &mut ClearingPortfolio, x: PositionEntry, floor: u16) {
    let i = p.positions[..usize::from(p.position_count)]
        .iter()
        .position(|y| y.market == x.market);
    if let Some(i) = i {
        if x.quantity == 0 {
            let last = usize::from(p.position_count) - 1;
            p.positions[i] = p.positions[last];
            p.positions[last] = PositionEntry::default();
            p.position_initial_margin_bps[i] = p.position_initial_margin_bps[last];
            p.position_initial_margin_bps[last] = 0;
            p.position_margin_modes[i] = p.position_margin_modes[last];
            p.position_margin_modes[last] = 0;
            p.isolated_cash_numerators[i] = p.isolated_cash_numerators[last];
            p.isolated_cash_numerators[last] = 0;
            p.isolated_initial_margin_bps[i] = p.isolated_initial_margin_bps[last];
            p.isolated_initial_margin_bps[last] = 0;
            p.position_count -= 1;
        } else {
            p.positions[i] = x;
            p.position_initial_margin_bps[i] = floor;
        }
    } else if x.quantity != 0 {
        p.positions[usize::from(p.position_count)] = x;
        p.position_initial_margin_bps[usize::from(p.position_count)] = floor;
        p.position_count += 1;
    }
}

pub(crate) fn increases(old: i128, new: i128) -> Result<bool> {
    Ok(new != 0 && (old == 0 || new.signum() != old.signum() || abs(new)? > abs(old)?))
}

fn side_oi(p: PositionEntry, long: bool) -> Result<u64> {
    if (p.quantity > 0) == long && p.quantity != 0 {
        atoms_up(abs(p.basis_numerator)?)
    } else {
        Ok(0)
    }
}

// Swaps the two legs' old contribution to one side's open interest for their new one. OI is
// entry basis in quote atoms rounded up; underflow or overflow refuses rather than clamping.
pub(crate) fn next_oi(
    current: u64,
    old: [PositionEntry; 2],
    new: [PositionEntry; 2],
    long: bool,
) -> Result<u64> {
    let removed = side_oi(old[0], long)?
        .checked_add(side_oi(old[1], long)?)
        .ok_or_else(|| error!(VegaError::MathOverflow))?;
    let added = side_oi(new[0], long)?
        .checked_add(side_oi(new[1], long)?)
        .ok_or_else(|| error!(VegaError::MathOverflow))?;
    current
        .checked_sub(removed)
        .and_then(|v| v.checked_add(added))
        .ok_or_else(|| error!(VegaError::MathOverflow))
}

use crate::math::ssort::SSort as _; // one sort body per element type (code size)

#[cfg(test)]
mod tests;

#[cfg(test)]
mod cross_margin_tests {
    use super::*;
    // next_im_bps past u64 magnitudes: open or flip takes the signed floor, growth the
    // larger one, reduction keeps the retained floor, close clears it; bad bps are refused.
    #[test]
    fn full_width_transition_table() {
        for sign in [-1i128, 1] {
            let q = (i128::from(u64::MAX) + 10) * sign;
            assert_eq!(next_im_bps(0, q, 0, 5000).unwrap(), 5000);
            assert_eq!(next_im_bps(q, q + sign, 5000, 0).unwrap(), 5000);
            assert_eq!(next_im_bps(q, q + sign, 500, 5000).unwrap(), 5000);
            assert_eq!(next_im_bps(q, q - sign, 5000, 10000).unwrap(), 5000);
            assert_eq!(next_im_bps(q, 0, 5000, 500).unwrap(), 0);
            assert_eq!(next_im_bps(q, -q, 5000, 500).unwrap(), 500);
        }
        assert_eq!(
            next_im_bps(i128::MIN, i128::MIN + 1, 5000, 0).unwrap(),
            5000
        );
        for bps in [1, 99, 10001, u16::MAX] {
            assert!(next_im_bps(0, 1, 0, bps).is_err());
        }
    }

    // The signed floor raises initial margin only when above the market's, leaves maintenance
    // alone, and both margins round up (303 at 5% = 15.15 -> 16).
    #[test]
    fn marked_floor_keeps_maintenance_and_rounding() {
        let key = Pubkey::new_unique();
        let leg = PositionEntry {
            market: key,
            quantity: 3,
            basis_numerator: 303,
            funding_index: 0,
        };
        for (market_bps, floor, expected) in [(500, 5000, 152), (6000, 5000, 182), (500, 0, 16)] {
            let mut h = LocalHealth::default();
            health_leg(
                &mut h,
                leg,
                floor,
                &[TrustedMarket {
                    key,
                    mark: 101,
                    mark_publish_time: 1,
                    index: 101,
                    index_publish_time: 1,
                    initial_bps: market_bps,
                    maintenance_bps: 300,
                }],
            )
            .unwrap();
            assert_eq!(h.initial_margin, expected);
            assert_eq!(h.maintenance_margin, 10);
        }
        let mut h = LocalHealth::default();
        assert!(health_leg(
            &mut h,
            PositionEntry {
                quantity: i128::MAX,
                basis_numerator: i128::MAX,
                ..leg
            },
            5000,
            &[TrustedMarket {
                key,
                mark: 2,
                mark_publish_time: 1,
                index: 2,
                index_publish_time: 1,
                initial_bps: 500,
                maintenance_bps: 300
            }]
        )
        .is_err());
    }
}
