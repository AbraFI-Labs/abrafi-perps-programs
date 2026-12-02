//! Shared host-test fixtures for the publisher, funding-cap and debt-domain
//! control tests.
//! `publisher_fixture.json` has no committed producer: it is a hex dump of the
//! account images that the fixture builder deleted by the liquidation cleanup
//! produced just before it. If a kept account layout changes, re-dump it by hand.
use anchor_lang::prelude::*;

// Syscall stubs are process-global. Hold one lock across install/use/restore so
// parallel native tests cannot remove each other's Rent/Clock/SPL dispatcher.
static SYSCALL_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
pub(crate) fn syscall_lock() -> std::sync::MutexGuard<'static, ()> {
    SYSCALL_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn info(k: Pubkey, o: Pubkey, b: Vec<u8>) -> AccountInfo<'static> {
    AccountInfo::new(
        Box::leak(Box::new(k)),
        false,
        false,
        Box::leak(Box::new(100_000_000)),
        Box::leak(b.into_boxed_slice()),
        Box::leak(Box::new(o)),
        false,
        0,
    )
}
fn enc<T: AccountSerialize>(v: &T) -> Vec<u8> {
    let mut b = vec![];
    v.try_serialize(&mut b).unwrap();
    b
}
pub(crate) fn read<T: AccountDeserialize>(a: &AccountInfo) -> T {
    T::try_deserialize(&mut a.try_borrow_data().unwrap().as_ref()).unwrap()
}
pub(crate) fn edit<T: AccountDeserialize + AccountSerialize>(
    a: &AccountInfo,
    f: impl FnOnce(&mut T),
) {
    let mut v: T = read(a);
    f(&mut v);
    let b = enc(&v);
    a.try_borrow_mut_data().unwrap()[..b.len()].copy_from_slice(&b);
}
pub(crate) fn envelope(
    a: &[AccountInfo],
) -> Vec<(Pubkey, Pubkey, u64, bool, bool, bool, u64, Vec<u8>)> {
    a.iter()
        .map(|v| {
            (
                v.key(),
                *v.owner,
                **v.try_borrow_lamports().unwrap(),
                v.is_signer,
                v.is_writable,
                v.executable,
                v.rent_epoch,
                v.try_borrow_data().unwrap().to_vec(),
            )
        })
        .collect()
}
/// Makes `adl` the root's ADL key through the real two-step rotation: the
/// root's config authority signs `propose_role(Adl, adl)` and `adl` signs
/// `accept_role(Adl)`, both through the program entry, on a synthetic
/// ProtocolConfig at its canonical PDA. An unset ADL key has no fallback to
/// the config authority, so a fixture that signs an ADL-gated route needs one.
pub(crate) fn accept_adl_key(root: &AccountInfo<'static>, adl: Pubkey) {
    use crate::state::config::{
        ProtocolConfig, Role, INITIAL_TRADER_ACCOUNT_CAP, PROTOCOL_CONFIG_SEED,
        PROTOCOL_CONFIG_VERSION,
    };
    let authority = read::<crate::state::VegaState>(root).authority;
    let (key, bump) =
        Pubkey::find_program_address(&[PROTOCOL_CONFIG_SEED, root.key.as_ref()], &crate::ID);
    let none = Pubkey::default();
    let c = ProtocolConfig {
        version: PROTOCOL_CONFIG_VERSION,
        settler: Pubkey::new_unique(),
        pending_settler: none,
        proposer: none,
        bump,
        collateral_margin: false,
        copy_paused: false,
        pending_authority: none,
        collateral_recognition: 0,
        reassess_health_bps: 0,
        sale_for_uncovered_loss: true,
        trader_account_cap: INITIAL_TRADER_ACCOUNT_CAP,
        pause_authority: none,
        pending_pause: none,
        pause_proposer: none,
        pending_adl: none,
        adl_proposer: none,
        fee_wallet: none,
        maintenance_raise_step_bps: 0,
        maintenance_raise_window_secs: 86_400,
        min_restricted_secs: 3_600,
        unthresholded_assets: 0,
        loan_health_pools: 0,
        liquidation_authority: none,
        pending_liquidation: none,
        liquidation_proposer: none,
        risk_epoch: 0,
        trader_account_cap_peak: INITIAL_TRADER_ACCOUNT_CAP,
        compliance_attester: Pubkey::default(),
        pending_compliance_attester: Pubkey::default(),
        compliance_attester_proposer: Pubkey::default(),
    };
    let mut config = info(key, crate::ID, enc(&c));
    config.is_writable = true;
    let signed = |k: Pubkey| {
        let mut a = info(k, anchor_lang::system_program::ID, vec![]);
        a.is_signer = true;
        a
    };
    let call = |name: &str, a: Vec<AccountInfo<'static>>, payload: Vec<u8>| {
        let mut data = solana_sha256_hasher::hashv(&[format!("global:{name}").as_bytes()])
            .to_bytes()[..8]
            .to_vec();
        data.extend(payload);
        crate::entry(&crate::ID, Box::leak(a.into_boxed_slice()), &data)
    };
    let mut readonly = root.clone();
    readonly.is_writable = false;
    let mut writable = root.clone();
    writable.is_writable = true;
    call(
        "propose_role",
        vec![readonly, config.clone(), signed(authority)],
        (Role::Adl, adl).try_to_vec().unwrap(),
    )
    .expect("propose_role(Adl)");
    call(
        "accept_role",
        vec![writable, config, signed(adl)],
        Role::Adl.try_to_vec().unwrap(),
    )
    .expect("accept_role(Adl)");
    assert_eq!(read::<crate::state::VegaState>(root).adl_authority, adl);
}
pub(crate) fn set_cash(a: &AccountInfo, n: i128) {
    edit::<crate::state::funding::FundingCash>(a, |v| {
        // Stored split, as the program stores it. The recorded pool's
        // aggregates are not edited: these fixtures never read them for this
        // account.
        let split = crate::math::share_ledger::split_par(n / 1_000_000);
        v.usd_cash = split.usd;
        v.shares = split.shares;
        v.carry = n % 1_000_000;
    });
}

/// The publisher/control fixture: root, pool and market/collateral accounts as
/// the deleted debt-snapshot fixture left them (after its funding-market
/// occupancy edit and `oracle_max_conf_bps = 200`), injected byte for byte from
/// `publisher_fixture.json`. `g` holds root and pool first, `h` the trader
/// cash/portfolio/companion, the market triple and the legacy collateral
/// config with its mint and oracle, in the original order.
pub(crate) struct T {
    pub(crate) g: Vec<AccountInfo<'static>>,
    pub(crate) s: AccountInfo<'static>,
    pub(crate) pages: Vec<AccountInfo<'static>>,
    pub(crate) h: Vec<AccountInfo<'static>>,
}
impl T {
    pub(crate) fn all(&self) -> Vec<AccountInfo<'static>> {
        self.g
            .iter()
            .chain(std::iter::once(&self.s))
            .chain(&self.pages)
            .chain(&self.h)
            .cloned()
            .collect()
    }
}
// Accounts that share a key in the original fixture share one data/lamport
// cell here too, so an edit through one role is seen through the other.
fn injected(v: &serde_json::Value, seen: &mut Vec<AccountInfo<'static>>) -> AccountInfo<'static> {
    let key: Pubkey = v["key"].as_str().unwrap().parse().unwrap();
    let (signer, writable) = (
        v["signer"].as_bool().unwrap(),
        v["writable"].as_bool().unwrap(),
    );
    if let Some(a) = seen.iter().find(|a| *a.key == key) {
        let mut a = a.clone();
        a.is_signer = signer;
        a.is_writable = writable;
        return a;
    }
    let owner: Pubkey = v["owner"].as_str().unwrap().parse().unwrap();
    let mut data = hex::decode(v["data"].as_str().unwrap()).unwrap();
    upgrade_recorded_layouts_and_domain(&owner, &mut data);
    let a = AccountInfo::new(
        Box::leak(Box::new(key)),
        signer,
        writable,
        Box::leak(Box::new(v["lamports"].as_u64().unwrap())),
        Box::leak(data.into_boxed_slice()),
        Box::leak(Box::new(owner)),
        v["executable"].as_bool().unwrap(),
        v["rent_epoch"].as_u64().unwrap(),
    );
    seen.push(a.clone());
    a
}
// Brings the recorded accounts to the current layouts: the pool and cash
// accounts predate the liquidation fields appended to both, so they are
// extended with those fields at zero (no carried budget is u64::MAX on a new
// account, but the fixture never reads it); the pool takes the current
// version; the root, recorded with the retired fields since removed, keeps
// only its current fields; and the root's domain byte, recorded as the
// retired debt domain (3), is rewritten to the funding domain (2).
fn upgrade_recorded_layouts_and_domain(owner: &Pubkey, data: &mut Vec<u8>) {
    use crate::state::funding::{CashPool, FundingCash};
    use anchor_lang::Discriminator;
    if *owner != crate::ID {
        return;
    }
    // The recorded root is the 468-byte layout: copy its current fields from
    // their old offsets (discriminator 0..8, authority 8, settlement mint
    // 104, OI 204..220, fee reserve 228, pauses and bump 236..238, caps
    // 338..354, soft pause 386, ADL key 403, unpause time 435, domain 467).
    if data.len() == 468 && data.starts_with(crate::state::VegaState::DISCRIMINATOR) {
        let old = data.clone();
        let mut new = Vec::with_capacity(crate::accounting_version::EXTENDED_ROOT_LEN);
        for (at, len) in [
            (0, 8),
            (8, 32),
            (104, 32),
            (204, 16),
            (228, 8),
            (236, 2),
            (338, 16),
            (386, 1),
            (403, 32),
            (435, 8),
            (467, 1),
        ] {
            new.extend_from_slice(&old[at..at + len]);
        }
        assert_eq!(new.len(), crate::accounting_version::EXTENDED_ROOT_LEN);
        *data = new;
    }
    for (disc, old, new) in [
        (CashPool::DISCRIMINATOR, 179usize, CashPool::LEN),
        (FundingCash::DISCRIMINATOR, 115, FundingCash::LEN),
    ] {
        if data.len() == old && data.starts_with(disc) {
            data.resize(new, 0);
        }
    }
    // The recorded pool is version 2, the layout before the current one.
    if data.len() == CashPool::LEN && data.starts_with(CashPool::DISCRIMINATOR) {
        data[8] = crate::state::CASH_POOL_VERSION;
    }
    // The recorded cash accounts predate the share split: their balance is
    // in `usd_cash` (read at par) and `shares` is the zero tail.
    if data.len() == FundingCash::LEN && data.starts_with(FundingCash::DISCRIMINATOR) {
        data[8] = crate::state::funding::FUNDING_CASH_VERSION;
    }
    // The recorded root is in the retired debt domain (3); the program now
    // admits only the funding domain (2), the one `initialize_vega` writes.
    let tail = crate::accounting_version::DOMAIN_TAIL_OFFSET;
    if data.len() == crate::accounting_version::EXTENDED_ROOT_LEN
        && data.starts_with(crate::state::VegaState::DISCRIMINATOR)
        && data[tail] == 3
    {
        data[tail] = 2;
    }
}
pub(crate) fn publisher_fixture() -> T {
    let v: serde_json::Value =
        serde_json::from_str(include_str!("publisher_fixture.json")).unwrap();
    let mut seen = Vec::new();
    let g = v["g"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| injected(x, &mut seen))
        .collect();
    let s = injected(&v["s"], &mut seen);
    let pages = v["pages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| injected(x, &mut seen))
        .collect();
    let h = v["h"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| injected(x, &mut seen))
        .collect();
    // The fixture's account keys, and keys stored inside its account data (the
    // root's config authority among them), include `Pubkey::new_unique` values
    // of the producing process, whose first 4 bytes are a small big-endian u32
    // counter. Move this process's counter past every such value so a key a test
    // creates later never aliases a fixture key. Any 4-byte window under 2^16
    // counts, so a few unrelated small numbers only skip a few more keys.
    const SMALL: u32 = 1 << 16;
    let counter = |b: &[u8]| u32::from_be_bytes(b[..4].try_into().unwrap());
    let highest = seen
        .iter()
        .flat_map(|a| {
            let mut c = vec![counter(a.key.as_ref())];
            let d = a.try_borrow_data().unwrap();
            c.extend(d.windows(4).map(counter));
            c
        })
        .filter(|c| *c < SMALL)
        .max()
        .unwrap_or(0);
    while counter(Pubkey::new_unique().as_ref()) <= highest {}
    T { g, s, pages, h }
}
