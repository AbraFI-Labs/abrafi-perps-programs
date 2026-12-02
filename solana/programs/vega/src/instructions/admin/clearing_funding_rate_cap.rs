//! Governed funding-interval cap in the first region of PerpMarket's
//! allocation suffix; the market's trading rules follow it
//! (`state::market_rules`). No Borsh field, root byte, legacy funding formula
//! or role moves. The numeric ceiling is representational only; governance
//! selects operating limits.
use crate::constants::{PERP_MARKET_SEED, VEGA_STATE_SEED};
use crate::{
    errors::VegaError,
    instructions::admin::clearing_funding_state::FundingAdmissionError,
    state::{market_rules, PerpMarket, VegaState},
};
use anchor_lang::{prelude::*, Discriminator};

pub(crate) const PAD_LEN: usize = 32;
/// The canonical Borsh prefix (discriminator included), the compact form.
pub(crate) const PREFIX_LEN: usize = market_rules::RULES_OFFSET - PAD_LEN;
/// The funding-cap region; the rules region follows it to the end.
pub(crate) const CAP_REGION: std::ops::Range<usize> = PREFIX_LEN..market_rules::RULES_OFFSET;
const VERSION: u8 = 1;
const DEFAULT_BPS: u64 = 10;
const MILLIONTHS_PER_BPS: u64 = 100;

#[derive(Clone, Copy)]
pub(crate) struct FundingRateCap {
    cap_bps: u64,
    revision: u64,
    pub(crate) millionths: i64,
}

/// Both inclusive signed endpoints must be representable; never cast a u64
/// input to i64 before checking it. Zero is an explicit zero-rate-only policy.
fn millionths(cap_bps: u64) -> Option<i64> {
    let cap = i64::try_from(cap_bps.checked_mul(MILLIONTHS_PER_BPS)?).ok()?;
    cap.checked_neg()?;
    Some(cap)
}

/// Suffix interpretation only. Callers authenticate the canonical typed prefix
/// and account identity separately, retaining their original financial checks.
fn decode_pad(pad: &[u8]) -> Option<FundingRateCap> {
    if pad.is_empty() || (pad.len() == PAD_LEN && pad.iter().all(|b| *b == 0)) {
        return Some(FundingRateCap {
            cap_bps: DEFAULT_BPS,
            revision: 0,
            millionths: millionths(DEFAULT_BPS)?,
        });
    }
    if pad.len() != PAD_LEN || pad[0] != VERSION || !pad[17..].iter().all(|b| *b == 0) {
        return None;
    }
    let cap_bps = u64::from_le_bytes(pad[1..9].try_into().ok()?);
    let revision = u64::from_le_bytes(pad[9..17].try_into().ok()?);
    if revision == 0 {
        return None;
    }
    Some(FundingRateCap {
        cap_bps,
        revision,
        millionths: millionths(cap_bps)?,
    })
}

/// Exact market wire envelope, including the discriminator. This is NOT a
/// standalone identity/canonical-prefix verifier and grants no financial rights.
/// The only compact form is the unchanged legacy prefix; no partial suffix is
/// accepted. A full-length market is accepted only when both suffix regions
/// decode: the cap region here and the rules region (`market_rules::region_ok`).
pub(crate) fn market_wire(data: &[u8]) -> Option<FundingRateCap> {
    if (data.len() != PREFIX_LEN && data.len() != PerpMarket::LEN)
        || !data.starts_with(PerpMarket::DISCRIMINATOR)
    {
        return None;
    }
    if data.len() == PREFIX_LEN {
        return decode_pad(&[]);
    }
    if !market_rules::region_ok(&data[market_rules::RULES_OFFSET..]) {
        return None;
    }
    decode_pad(&data[CAP_REGION])
}

/// Read an already PDA/root-bound market without trusting Anchor's permissive
/// trailing-byte decoder. Re-encoding also rejects noncanonical prefix bytes.
#[inline(never)]
pub(crate) fn read(ai: &AccountInfo, market: &PerpMarket) -> Result<FundingRateCap> {
    require!(
        *ai.owner == crate::ID && !ai.executable,
        FundingAdmissionError::Binding
    );
    let mut encoded = Vec::with_capacity(PREFIX_LEN);
    market.try_serialize(&mut encoded)?;
    let data = ai.try_borrow_data()?;
    require!(
        encoded.len() == PREFIX_LEN && data.starts_with(&encoded),
        FundingAdmissionError::Binding
    );
    market_wire(&data).ok_or_else(|| error!(FundingAdmissionError::Binding))
}

#[derive(Accounts)]
pub struct SetFundingRateCap<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    #[account(
        mut,
        seeds = [PERP_MARKET_SEED, &perp_market.market_index.to_le_bytes()],
        bump,
    )]
    pub perp_market: Box<Account<'info, PerpMarket>>,
    pub authority: Signer<'info>,
}

/// Config-only compare-and-increment governance. This never publishes a rate,
/// unpauses a market, activates a domain, reallocates, or alters active history.
/// Governance remains available while paused; the publisher's pause/freshness
/// and financial guards remain independent and unchanged.
pub fn set_funding_rate_cap(
    ctx: Context<SetFundingRateCap>,
    expected_revision: u64,
    cap_bps: u64,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    crate::instructions::admin::clearing_funding_debt_domain_controls::g_roles(
        &ctx.accounts.to_account_infos(),
        Some(1),
    )?;
    require!(
        ctx.remaining_accounts.is_empty(),
        FundingAdmissionError::Binding
    );
    let a = ctx.accounts;
    require_keys_eq!(
        a.authority.key(),
        a.vega_state.effective_config_authority(),
        VegaError::Unauthorized
    );
    require!(
        a.vega_state.bump == ctx.bumps.vega_state
            && a.perp_market.bump == ctx.bumps.perp_market
            && a.perp_market.vega_state == a.vega_state.key(),
        FundingAdmissionError::Binding
    );
    let market_info = a.perp_market.to_account_info();
    // Compact readers keep default behavior, but governance cannot write there.
    require!(
        market_info.try_borrow_data()?.len() == PerpMarket::LEN,
        FundingAdmissionError::Binding
    );
    let current = read(&market_info, &a.perp_market)?;
    require!(
        expected_revision == current.revision,
        FundingAdmissionError::Binding
    );
    let _cap = millionths(cap_bps).ok_or_else(|| error!(VegaError::MathOverflow))?;
    let revision = current
        .revision
        .checked_add(1)
        .ok_or_else(|| error!(VegaError::MathOverflow))?;
    let mut next = [0u8; PAD_LEN];
    next[0] = VERSION;
    next[1..9].copy_from_slice(&cap_bps.to_le_bytes());
    next[9..17].copy_from_slice(&revision.to_le_bytes());
    // Acquire every required borrow and authenticate the complete preimage before
    // the sole exact-pad write. No CPI or callback intervenes. The typed market
    // is unchanged, so generated Anchor exit rewrites the identical prefix only.
    let _lamports = market_info.try_borrow_mut_lamports()?;
    let mut data = market_info.try_borrow_mut_data()?;
    let retained = market_wire(&data).ok_or_else(|| error!(FundingAdmissionError::Binding))?;
    require!(
        data.len() == PerpMarket::LEN
            && retained.revision == current.revision
            && retained.cap_bps == current.cap_bps,
        FundingAdmissionError::Binding
    );
    write_cap_region(&mut data, &next);
    Ok(())
}

/// The cap setter's only write: the cap region, never the rules region after it.
pub(crate) fn write_cap_region(data: &mut [u8], next: &[u8; PAD_LEN]) {
    data[CAP_REGION].copy_from_slice(next);
}

#[cfg(test)]
impl FundingRateCap {
    /// The stored revision (the market-rules layout tests read it).
    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }
}
