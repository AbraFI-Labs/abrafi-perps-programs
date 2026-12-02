//! The fixed-width signed-fill wire (`FillArgs`, `SignedOrderFields`,
//! `MakerLeg`) and the check of the prior Ed25519 instruction that signs it.
use crate::{clearing_core::ClearingError, instructions::settlement::auth::order::SignedOrder};
use anchor_lang::prelude::*;
use anchor_lang::solana_program::{instruction::Instruction, sysvar::instructions};

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Debug, PartialEq, Eq)]
pub struct SignedOrderFields {
    pub side: u8,
    pub otype: u8,
    pub limit_price: u64,
    pub trigger_price: u64,
    pub trigger_source: u8,
    pub trigger_direction: u8,
    pub trigger_max_age_secs: u16,
    pub size: u64,
    pub tif: u8,
    pub reduce_only: bool,
    pub post_only: bool,
    pub margin_mode: u8,
    pub leverage_bps: u32,
    pub initial_margin_bps: u32,
    pub client_order_id: u64,
    pub parent_order_id: u64,
    pub oco_group_id: u64,
    pub nonce: u64,
    pub expiry: i64,
}

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Debug, PartialEq, Eq)]
pub struct FillArgs {
    pub fill_price: u64,
    pub fill_size: u64,
    pub maker: SignedOrderFields,
    pub taker: SignedOrderFields,
    pub verify_ix: u16,
    /// The maker order's cumulative filled size on chain before this fill
    /// (0 for its first fill). Must equal the stored value, else
    /// `SignedOrderError::FillReplay`: a fill resent or rebuilt after it already
    /// settled is refused instead of settling twice. Not signed by the trader.
    pub maker_prior_filled: u64,
    /// The taker order's cumulative filled size on chain before this fill, as
    /// `maker_prior_filled`; in a group fill, before the whole group.
    pub taker_prior_filled: u64,
    /// The further makers of a group fill: the same taker order against each
    /// of these makers in turn, settled in one instruction or not at all.
    /// Empty for a pair fill. At most `MAX_GROUP_LEGS - 1`.
    pub extra_makers: Vec<MakerLeg>,
}

/// One further maker of a group fill: the leg's own price and size, the
/// maker's signed order and the maker order's filled size before this leg.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Debug, PartialEq, Eq)]
pub struct MakerLeg {
    pub fill_price: u64,
    pub fill_size: u64,
    pub maker: SignedOrderFields,
    pub maker_prior_filled: u64,
}

// Rebuilds the full signed order. Callers pass market, trader, account index and agent
// from validated accounts, not the wire, so a signature verifies only for the accounts
// the fill touches.
pub fn expand_order(
    f: &SignedOrderFields,
    market: String,
    trader: Pubkey,
    account_index: u16,
    agent: Pubkey,
) -> SignedOrder {
    SignedOrder {
        market,
        trader,
        account_index,
        agent,
        side: f.side,
        otype: f.otype,
        limit_price: f.limit_price,
        trigger_price: f.trigger_price,
        trigger_source: f.trigger_source,
        trigger_direction: f.trigger_direction,
        trigger_max_age_secs: f.trigger_max_age_secs,
        size: f.size,
        tif: f.tif,
        reduce_only: f.reduce_only,
        post_only: f.post_only,
        margin_mode: f.margin_mode,
        leverage_bps: f.leverage_bps,
        initial_margin_bps: f.initial_margin_bps,
        client_order_id: f.client_order_id,
        parent_order_id: f.parent_order_id,
        oco_group_id: f.oco_group_id,
        nonce: f.nonce,
        expiry: f.expiry,
    }
}

/// Most signed orders the parser accepts in one Ed25519 instruction: a copy
/// slice's best bid, best ask and reserved makers. A parser limit, not a
/// transaction size: with the Vega instruction and its accounts beside it, a
/// transaction fits fewer (about five or six), so callers size their batches
/// to what fits.
pub const MAX_VERIFIED_ORDERS: usize = 8;
/// Offset-record and entry sizes of the canonical inline layout.
const OFFSETS_LEN: usize = 14;
const ENTRY_LEN: usize = 128;

/// Cryptography is performed by the prior native precompile. Accept only the
/// canonical fully inline layout of exactly `pairs.len()` (1 to
/// `MAX_VERIFIED_ORDERS`) signatures, in the order given, not arbitrary SDK
/// offsets: count, padding, one offset record per entry, then each entry's
/// public key, signature and message (the 32-byte digest).
fn verify_entries(ix: &Instruction, pairs: &[(Pubkey, [u8; 32])]) -> Result<()> {
    let k = pairs.len();
    require!(
        (1..=MAX_VERIFIED_ORDERS).contains(&k),
        ClearingError::Binding
    );
    require!(
        ix.program_id == crate::utils::ed25519::ED25519_PROGRAM_ID && ix.accounts.is_empty(),
        ClearingError::Binding
    );
    let data = &ix.data;
    let header = 2 + OFFSETS_LEN * k;
    require!(
        data.len() == header + ENTRY_LEN * k && usize::from(data[0]) == k && data[1] == 0,
        ClearingError::Binding
    );
    for (i, (key, digest)) in pairs.iter().enumerate() {
        let base = header + ENTRY_LEN * i;
        require!(offsets_canonical(data, k, i), ClearingError::Binding);
        require!(
            &data[base..base + 32] == key.as_ref() && &data[base + 96..base + 128] == digest,
            ClearingError::Binding
        );
    }
    Ok(())
}

/// Whether entry `i`'s offset record in an Ed25519 instruction of `k`
/// entries is the canonical inline one: signature, public key and the
/// 32-byte message all inside this instruction, at entry `i`'s place.
/// `false` when `data` is too short to hold the record.
pub(crate) fn offsets_canonical(data: &[u8], k: usize, i: usize) -> bool {
    let base = 2 + OFFSETS_LEN * k + ENTRY_LEN * i;
    // At most 2 + 14 × 8 + 128 × 8 = 1,138 bytes, so every offset fits u16.
    let Ok(at16) = u16::try_from(base) else {
        return false;
    };
    let expected = [at16 + 32, u16::MAX, at16, u16::MAX, at16 + 96, 32, u16::MAX];
    expected.iter().enumerate().all(|(j, value)| {
        let at = 2 + i * OFFSETS_LEN + j * 2;
        data.get(at..at + 2)
            .is_some_and(|b| u16::from_le_bytes([b[0], b[1]]) == *value)
    })
}

// Requires an earlier Ed25519 precompile instruction in this transaction carrying exactly the
// (agent, digest) pairs given, in order, in the canonical inline layout, and this call to be
// top-level (no CPI, including self-CPI). The precompile itself checks the signatures.
pub fn verify_orders_prior(
    sysvar: &AccountInfo,
    verify_ix: u16,
    pairs: &[(Pubkey, [u8; 32])],
) -> Result<()> {
    require!(sysvar.key() == instructions::ID, ClearingError::Binding);
    let current = instructions::load_current_index_checked(sysvar)?;
    require!(verify_ix < current, ClearingError::Binding);
    let top = instructions::load_instruction_at_checked(usize::from(current), sysvar)?;
    require!(top.program_id == crate::ID, ClearingError::Unsupported);
    // Also deny self-CPI: the top-level program check alone cannot distinguish it.
    require!(
        anchor_lang::solana_program::instruction::get_stack_height()
            == anchor_lang::solana_program::instruction::TRANSACTION_LEVEL_STACK_HEIGHT,
        ClearingError::Unsupported
    );
    let prior = instructions::load_instruction_at_checked(usize::from(verify_ix), sysvar)?;
    verify_entries(&prior, pairs)
}

#[cfg(test)]
mod tests;
