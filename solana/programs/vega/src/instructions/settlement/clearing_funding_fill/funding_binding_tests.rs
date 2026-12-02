use super::*;
use anchor_lang::{AccountSerialize, Discriminator};
use std::str::FromStr;
struct Fixture {
    root: Pubkey,
    owner: Pubkey,
    data: Vec<u8>,
    executable: bool,
    pool_key: Pubkey,
    pool: CashPool,
    market: Pubkey,
    order: SignedOrder,
}

impl Fixture {
    fn new(version: u8) -> Self {
        let root = Pubkey::find_program_address(&[b"vega"], &crate::ID).0;
        let mint = Pubkey::new_from_array([20; 32]);
        let mut prefix = vec![0; crate::accounting_version::LEGACY_PREFIX_LEN];
        prefix[..8].copy_from_slice(VegaState::DISCRIMINATOR);
        let mut state = VegaState::try_deserialize(&mut prefix.as_slice()).unwrap();
        state.settlement_mint = mint;
        let mut data = Vec::new();
        state.try_serialize(&mut data).unwrap();
        data.push(version);
        let (pool_key, bump) = Pubkey::find_program_address(
            &[
                CASH_POOL_SEED,
                root.as_ref(),
                mint.as_ref(),
                &7u64.to_le_bytes(),
            ],
            &crate::ID,
        );
        let pool = CashPool {
            version: crate::state::CASH_POOL_VERSION,
            units: 1,
            epoch: 7,
            vega_state: root,
            quote_mint: mint,
            vault_ledger: Pubkey::default(),
            vault_token_account: Pubkey::default(),
            aggregate_cash: 0,
            aggregate_carry: 0,
            bump,
            ..Default::default()
        };
        let market =
            Pubkey::find_program_address(&[b"perp_market", &0u16.to_le_bytes()], &crate::ID).0;
        let order = SignedOrder {
            market: "BTC-PERP".into(),
            side: 0,
            otype: 1,
            limit_price: 100000000000,
            trigger_price: 0,
            trigger_source: 0,
            trigger_direction: 0,
            trigger_max_age_secs: 0,
            size: 1000000,
            tif: 0,
            reduce_only: false,
            post_only: false,
            margin_mode: 0,
            leverage_bps: 200000,
            initial_margin_bps: 0,
            client_order_id: 1,
            parent_order_id: 0,
            oco_group_id: 0,
            trader: Pubkey::new_from_array([30; 32]),
            account_index: 0,
            agent: Pubkey::from_str("FLCbA5rPHLmgEeQSg1CiewVizRGw6Gy5MXc1m17HyxUG").unwrap(),
            nonce: 1,
            expiry: 2000000000,
        };
        Self {
            root,
            owner: crate::ID,
            data,
            executable: false,
            pool_key,
            pool,
            market,
            order,
        }
    }

    fn digest(&mut self) -> Result<[u8; 32]> {
        let mut lamports = 1;
        let raw = AccountInfo::new(
            &self.root,
            false,
            false,
            &mut lamports,
            &mut self.data,
            &self.owner,
            self.executable,
            0,
        );
        funding_domain_digest(
            &raw,
            (&self.pool_key, &self.pool),
            &self.market,
            &self.order,
        )
    }
}

#[test]
fn locked_ts_rust_domain2_domain3_and_signature_replay() {
    let vectors: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../../scripts/protocol/fixtures/funding-domain-parity-r141.json"
    ))
    .unwrap();
    for v in vectors["vectors"].as_array().unwrap() {
        let version = v["version"].as_u64().unwrap() as u8;
        let mut f = Fixture::new(version);
        let digest = f.digest().unwrap();
        assert_eq!(hex::encode(digest), v["digest"].as_str().unwrap());
        let sig = ed25519_dalek::Signature::from_bytes(
            &hex::decode(v["signature"].as_str().unwrap()).unwrap(),
        )
        .unwrap();
        let key = ed25519_dalek::PublicKey::from_bytes(f.order.agent.as_ref()).unwrap();
        key.verify_strict(&digest, &sig).unwrap();
        f.data[crate::accounting_version::DOMAIN_TAIL_OFFSET] = if version == 2 { 3 } else { 2 };
        assert!(key.verify_strict(&f.digest().unwrap(), &sig).is_err());
        f.data[crate::accounting_version::DOMAIN_TAIL_OFFSET] = version;
        f.order.nonce += 1;
        assert!(key.verify_strict(&f.digest().unwrap(), &sig).is_err());
    }
}

#[test]
fn root_identity_length_discriminator_and_unsupported_refuse() {
    for version in [0, 1, 4, 255] {
        assert!(Fixture::new(version).digest().is_err());
    }
    for len in [
        0,
        7,
        8,
        403,
        crate::accounting_version::LEGACY_PREFIX_LEN,
        469,
        512,
    ] {
        let mut f = Fixture::new(3);
        f.data.resize(len, 0);
        assert!(f.digest().is_err());
    }
    for kind in 0..4 {
        let mut f = Fixture::new(3);
        match kind {
            0 => f.root = Pubkey::new_from_array([99; 32]),
            1 => f.owner = Pubkey::new_from_array([99; 32]),
            2 => f.data[0] ^= 1,
            _ => f.executable = true,
        };
        assert!(f.digest().is_err());
    }
    let mut f = Fixture::new(3);
    let mut lamports = 1;
    let raw = AccountInfo::new(
        &f.root,
        false,
        false,
        &mut lamports,
        &mut f.data,
        &f.owner,
        false,
        0,
    );
    assert!(crate::accounting_version::require_funding(&raw).is_err());
    let borrow = raw.try_borrow_mut_data().unwrap();
    assert!(funding_domain_digest(&raw, (&f.pool_key, &f.pool), &f.market, &f.order).is_err());
    drop(borrow);
}

#[test]
fn actual_pool_units_version_epoch_identity_pda_refuse() {
    for kind in 0..8 {
        let mut f = Fixture::new(3);
        match kind {
            0 => f.pool.units = 2,
            1 => f.pool.version = 2,
            2 => f.pool.epoch = 8,
            3 => f.pool.vega_state = Pubkey::new_from_array([99; 32]),
            4 => f.pool.quote_mint = Pubkey::new_from_array([99; 32]),
            5 => f.pool_key = Pubkey::new_from_array([99; 32]),
            6 => f.pool.bump ^= 1,
            _ => f.data[40] ^= 1,
        };
        assert!(f.digest().is_err());
    }
    let mut f = Fixture::new(3);
    let old = f.digest().unwrap();
    f.pool.epoch = 8;
    let (key, bump) = Pubkey::find_program_address(
        &[
            CASH_POOL_SEED,
            f.root.as_ref(),
            f.pool.quote_mint.as_ref(),
            &8u64.to_le_bytes(),
        ],
        &crate::ID,
    );
    f.pool_key = key;
    f.pool.bump = bump;
    assert_ne!(old, f.digest().unwrap());
}

#[test]
fn canonical_inner_name_enum_and_field_binding() {
    for kind in 0..6 {
        let mut f = Fixture::new(3);
        match kind {
            0 => f.order.market = "BTC|PERP".into(),
            1 => f.order.market = "".into(),
            2 => f.order.market = "x".repeat(33),
            3 => f.order.side = 2,
            4 => f.order.tif = 3,
            _ => f.order.trigger_source = 9,
        };
        assert!(f.digest().is_err());
    }
    let mut f = Fixture::new(3);
    let old = f.digest().unwrap();
    f.market = Pubkey::new_from_array([99; 32]);
    assert_ne!(old, f.digest().unwrap());
    let mut f = Fixture::new(3);
    f.order.market = "ETH-PERP".into();
    assert_ne!(old, f.digest().unwrap());
}
