//! Bounded signed-order execution evidence. Entries leave the history only when
//! their order can never fill again: its signed expiry has passed, or (for an
//! entry outside an OCO group) a cancel tombstone covers its nonce.
use crate::{
    clearing_core::{ClearingError, ClearingPortfolio},
    instructions::settlement::auth::order::SignedOrder,
};
use anchor_lang::prelude::*;

/// Layout version of the execution history: entries carry their order's
/// expiry, and the portfolio an expiry floor instead of id watermarks.
pub const HISTORY_VERSION: u8 = 2;
/// Fixed number of history entries per portfolio.
pub const HISTORY_SLOTS: usize = 32;
/// Borsh length of one `ExecutionHistory` entry.
pub const HISTORY_ENTRY_LEN: usize = 32 + 8 + 32 + 32 + 8 + 8 + 8 + 1 + 8 + 8;
/// The longest a signed order may live at the time it fills: its expiry must
/// be at most this many seconds after the fill. It bounds how long an entry
/// (and an order slot) can occupy a portfolio, so a full history frees itself
/// within this time whoever filled it.
pub const MAX_ORDER_LIFETIME_SECS: i64 = 7 * 24 * 60 * 60;
/// An OCO group id carries its members' common signed expiry in its bits
/// above this shift (`oco_group_id >> OCO_EXPIRY_SHIFT == expiry`), so every
/// member of a group expires at the same second.
pub const OCO_EXPIRY_SHIFT: u32 = 21;
/// OCO expiries must stay below 2^32 so a group id stays below 2^53 and is
/// exact in JavaScript.
pub const OCO_EXPIRY_LIMIT: i64 = 1 << 32;

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct ExecutionHistory {
    pub agent: Pubkey,
    pub nonce: u64,
    pub digest: [u8; 32],
    pub market: Pubkey,
    pub client_order_id: u64,
    pub parent_order_id: u64,
    pub oco_group_id: u64,
    pub side: u8,
    pub filled_size: u64,
    /// The order's signed expiry.
    pub expiry: i64,
}

/// Whether `group` binds `expiry` as an OCO group id must: no group, or the
/// group's high bits equal to an expiry in `[0, 2^32)`.
pub fn oco_expiry_bound(group: u64, expiry: i64) -> bool {
    group == 0
        || (expiry < OCO_EXPIRY_LIMIT
            && u64::try_from(expiry).is_ok_and(|e| group >> OCO_EXPIRY_SHIFT == e))
}

#[derive(Clone)]
pub struct HistorySlots(Vec<ExecutionHistory>);
#[cfg(feature = "idl-build")]
impl anchor_lang::IdlBuild for HistorySlots {
    fn create_type() -> Option<anchor_lang::idl::types::IdlTypeDef> {
        use anchor_lang::idl::types::*;
        // Preserve the manual fixed-array wire encoding, not the heap Vec representation.
        Some(IdlTypeDef {
            name: Self::get_full_path(),
            docs: vec![],
            serialization: IdlSerialization::Borsh,
            repr: None,
            generics: vec![],
            ty: IdlTypeDefTy::Type {
                alias: IdlType::Array(
                    Box::new(IdlType::Defined {
                        name: <ExecutionHistory as anchor_lang::IdlBuild>::get_full_path(),
                        generics: vec![],
                    }),
                    IdlArrayLen::Value(HISTORY_SLOTS),
                ),
            },
        })
    }

    fn insert_types(
        types: &mut std::collections::BTreeMap<String, anchor_lang::idl::types::IdlTypeDef>,
    ) {
        if let Some(ty) = <ExecutionHistory as anchor_lang::IdlBuild>::create_type() {
            types.insert(
                <ExecutionHistory as anchor_lang::IdlBuild>::get_full_path(),
                ty,
            );
            <ExecutionHistory as anchor_lang::IdlBuild>::insert_types(types);
        }
    }

    fn get_full_path() -> String {
        format!("{}::{}", module_path!(), stringify!(HistorySlots))
    }
}

#[cfg(all(test, feature = "idl-build"))]
mod history_slots_idl_tests {
    use super::*;
    use anchor_lang::{idl::types::*, IdlBuild};
    use std::collections::BTreeMap;

    // Pins the IDL to a 32-element fixed array of ExecutionHistory with complete nested fields, so
    // clients decode exactly the bytes the manual Borsh impl writes.
    #[test]
    fn history_slots_is_fixed_array_alias_with_complete_nested_metadata() {
        assert_eq!(
            HistorySlots::get_full_path(),
            std::any::type_name::<HistorySlots>()
        );
        assert_eq!(
            HistorySlots::create_type().expect("fixed-wire alias must be emitted"),
            IdlTypeDef {
                name: HistorySlots::get_full_path(),
                docs: vec![],
                serialization: IdlSerialization::Borsh,
                repr: None,
                generics: vec![],
                ty: IdlTypeDefTy::Type {
                    alias: IdlType::Array(
                        Box::new(IdlType::Defined {
                            name: ExecutionHistory::get_full_path(),
                            generics: vec![]
                        }),
                        IdlArrayLen::Value(32),
                    ),
                },
            }
        );
        let mut types = BTreeMap::new();
        HistorySlots::insert_types(&mut types);
        assert_eq!(types.len(), 1);
        let nested = &types[&ExecutionHistory::get_full_path()];
        assert_eq!(nested, &ExecutionHistory::create_type().unwrap());
        assert_eq!(nested.serialization, IdlSerialization::Borsh);
        let fields: Vec<_> = match &nested.ty {
            IdlTypeDefTy::Struct {
                fields: Some(IdlDefinedFields::Named(fields)),
            } => fields
                .iter()
                .map(|f| (f.name.as_str(), f.ty.clone()))
                .collect(),
            _ => panic!("expected named execution history fields"),
        };
        assert_eq!(
            fields,
            vec![
                ("agent", IdlType::Pubkey),
                ("nonce", IdlType::U64),
                (
                    "digest",
                    IdlType::Array(Box::new(IdlType::U8), IdlArrayLen::Value(32))
                ),
                ("market", IdlType::Pubkey),
                ("client_order_id", IdlType::U64),
                ("parent_order_id", IdlType::U64),
                ("oco_group_id", IdlType::U64),
                ("side", IdlType::U8),
                ("filled_size", IdlType::U64),
                ("expiry", IdlType::I64),
            ]
        );
        let once = types.clone();
        HistorySlots::insert_types(&mut types);
        assert_eq!(types, once);
    }
}

impl Default for HistorySlots {
    fn default() -> Self {
        Self(vec![ExecutionHistory::default(); HISTORY_SLOTS])
    }
}

impl AnchorSerialize for HistorySlots {
    // Writes exactly 32 entries with no length prefix, matching the fixed-array IDL alias;
    // any other length is refused so a malformed value cannot change the account layout.
    fn serialize<W: std::io::Write>(&self, w: &mut W) -> std::io::Result<()> {
        if self.0.len() != HISTORY_SLOTS {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "history slots",
            ));
        }
        for e in &self.0 {
            e.serialize(w)?;
        }
        Ok(())
    }
}

impl AnchorDeserialize for HistorySlots {
    fn deserialize_reader<R: std::io::Read>(r: &mut R) -> std::io::Result<Self> {
        let mut v = Vec::with_capacity(HISTORY_SLOTS);
        for _ in 0..HISTORY_SLOTS {
            v.push(ExecutionHistory::deserialize_reader(r)?);
        }
        Ok(Self(v))
    }
}

impl std::ops::Deref for HistorySlots {
    type Target = [ExecutionHistory];
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for HistorySlots {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

pub fn validate(p: &ClearingPortfolio) -> Result<()> {
    require!(
        p.history_version == HISTORY_VERSION
            && p.history_reserved == [0; 8]
            && usize::from(p.history_count) <= HISTORY_SLOTS
            && p.history.len() == HISTORY_SLOTS,
        ClearingError::Binding
    );
    for (i, e) in p.history.iter().enumerate() {
        if i >= usize::from(p.history_count) {
            require!(*e == ExecutionHistory::default(), ClearingError::Binding);
            continue;
        }
        require!(
            e.agent != Pubkey::default()
                && e.market != Pubkey::default()
                && e.nonce > 0
                && e.client_order_id > 0
                && e.side <= 1
                && e.filled_size > 0
                && e.parent_order_id != e.client_order_id
                && e.expiry > p.history_expiry_floor
                && oco_expiry_bound(e.oco_group_id, e.expiry),
            ClearingError::Binding
        );
        // Either table may drop a dead order before the other does; only
        // their surviving intersection must agree exactly.
        if let Some(order) = p
            .orders
            .iter()
            .take(usize::from(p.order_count))
            .find(|order| order.agent == e.agent && order.nonce == e.nonce)
        {
            require!(
                order.digest == e.digest
                    && order.filled_size == e.filled_size
                    && order.expiry == e.expiry,
                ClearingError::Binding
            );
        }
        require!(
            !p.history[..i]
                .iter()
                .any(|x| x.client_order_id == e.client_order_id
                    || (x.agent == e.agent && x.nonce == e.nonce)
                    || (e.oco_group_id != 0 && x.oco_group_id == e.oco_group_id)),
            ClearingError::Binding
        );
    }
    Ok(())
}

/// Keeps, in order, the live entries for which `keep` holds and clears the
/// rest; returns the largest expiry removed (`i64::MIN` when none).
fn compact(p: &mut ClearingPortfolio, mut keep: impl FnMut(&ExecutionHistory) -> bool) -> i64 {
    let count = usize::from(p.history_count);
    let mut retained = 0;
    let mut removed = i64::MIN;
    for i in 0..count {
        let e = p.history[i];
        if keep(&e) {
            p.history[retained] = e;
            retained += 1;
        } else {
            removed = removed.max(e.expiry);
        }
    }
    if retained != count {
        for e in &mut p.history[retained..count] {
            *e = ExecutionHistory::default();
        }
        p.history_count = retained as u8;
    }
    removed
}

/// Removes every entry whose order has expired (`expiry <= now`) and raises
/// the expiry floor to the largest expiry removed. Each removed expiry is at
/// most `now`, so the floor never passes a live order's expiry; an order at
/// or below it is refused for good, even if the clock were to go back.
pub fn prune_expired(p: &mut ClearingPortfolio, now: i64) {
    let removed = compact(p, |e| e.expiry > now);
    p.history_expiry_floor = p.history_expiry_floor.max(removed);
}

/// Removes the entries outside an OCO group whose nonce a cancel tombstone
/// covers: at or below `cancel_through`, or at or below its agent's cancel
/// watermark (one of `watermarks`). Those tombstones refuse the order for
/// good, so the floor does not move: an order cancelled long before its
/// expiry must not end other live orders. OCO entries stay until they
/// expire, because a sibling may hold a nonce above the tombstone.
pub fn drop_cancelled(
    p: &mut ClearingPortfolio,
    cancel_through: u64,
    watermarks: &[(Pubkey, u64)],
) {
    compact(p, |e| {
        e.oco_group_id != 0
            || !(e.nonce <= cancel_through
                || watermarks
                    .iter()
                    .any(|(agent, mark)| *agent == e.agent && e.nonce <= *mark))
    });
}

/// The order's expiry is at most `MAX_ORDER_LIFETIME_SECS` after `now`
/// (`OrderLifetimeTooLong`), and an OCO group id carries that expiry
/// (`OcoExpiryMismatch`). `record` applies it to every fill; a slice applies
/// it when it reserves a maker, so a maker it could never fill is refused
/// up front.
pub fn admit_lifetime(o: &SignedOrder, now: i64) -> Result<()> {
    let latest = now
        .checked_add(MAX_ORDER_LIFETIME_SECS)
        .ok_or_else(|| error!(ClearingError::OrderLifetimeTooLong))?;
    require!(o.expiry <= latest, ClearingError::OrderLifetimeTooLong);
    require!(
        oco_expiry_bound(o.oco_group_id, o.expiry),
        ClearingError::OcoExpiryMismatch
    );
    Ok(())
}

// Called only after prior Ed25519/domain, authority, shape and live-position
// checks. Account exit is atomic with shared economics; errors never persist.
#[inline(never)]
pub fn record(
    p: &mut ClearingPortfolio,
    o: &SignedOrder,
    market: Pubkey,
    digest: [u8; 32],
    filled: u64,
    now: i64,
) -> Result<()> {
    require!(
        o.expiry > now && o.expiry > p.history_expiry_floor,
        ClearingError::HistoryRetired
    );
    admit_lifetime(o, now)?;
    // Expired entries count as absent for every check below, whoever last
    // pruned; this also frees their space.
    prune_expired(p, now);
    let entries = &p.history[..usize::from(p.history_count)];
    if o.parent_order_id != 0 {
        require!(
            o.reduce_only && o.parent_order_id != o.client_order_id,
            ClearingError::Parent
        );
        let parent = entries
            .iter()
            .find(|e| e.client_order_id == o.parent_order_id)
            .ok_or(error!(ClearingError::Parent))?;
        require!(
            parent.market == market && parent.side != o.side && parent.filled_size > 0,
            ClearingError::Parent
        );
    }
    let identity =
        |e: &ExecutionHistory| e.agent == o.agent && e.nonce == o.nonce && e.digest == digest;
    if o.oco_group_id != 0 {
        if let Some(w) = entries.iter().find(|e| e.oco_group_id == o.oco_group_id) {
            require!(identity(w), ClearingError::OcoConsumed);
        }
    }
    let index = entries
        .iter()
        .position(|e| e.client_order_id == o.client_order_id);
    if let Some(i) = index {
        let e = &entries[i];
        require!(
            identity(e)
                && e.market == market
                && e.parent_order_id == o.parent_order_id
                && e.oco_group_id == o.oco_group_id
                && e.side == o.side
                && filled > e.filled_size,
            ClearingError::ClientIdentity
        );
    } else {
        require!(
            !entries
                .iter()
                .any(|e| e.agent == o.agent && e.nonce == o.nonce),
            ClearingError::ClientIdentity
        );
    }
    require!(filled > 0 && filled <= o.size, ClearingError::Replay);
    // A reduce-only order outside an OCO group needs no entry: its order slot
    // refuses replay and overfill, and no child can name it (a parent must
    // be in the history). Leaving it out means a full history never stops a
    // trader closing positions.
    if index.is_none() && o.reduce_only && o.oco_group_id == 0 {
        return Ok(());
    }
    let i = match index {
        Some(i) => i,
        None => {
            require!(
                usize::from(p.history_count) < HISTORY_SLOTS,
                ClearingError::Capacity
            );
            usize::from(p.history_count)
        }
    };
    p.history[i] = ExecutionHistory {
        agent: o.agent,
        nonce: o.nonce,
        digest,
        market,
        client_order_id: o.client_order_id,
        parent_order_id: o.parent_order_id,
        oco_group_id: o.oco_group_id,
        side: o.side,
        filled_size: filled,
        expiry: o.expiry,
    };
    p.history_count = p.history_count.max((i + 1) as u8);
    Ok(())
}

#[cfg(test)]
mod tests;
