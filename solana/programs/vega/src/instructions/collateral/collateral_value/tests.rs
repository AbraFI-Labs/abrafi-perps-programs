use super::*;
use crate::clearing::BASE_SCALE;
use crate::oracle_feed::{fixture, FEED_LEN, OFF_CONF, OFF_PRICE, OFF_SOURCE_COUNT};
use crate::state::config::COLLATERAL_RECOGNITION_LINE_CAPPED;
use crate::state::{CollateralStatus, COLLATERAL_ASSET_VERSION, MAX_BPS};
use anchor_lang::AccountSerialize;

const NOW: i64 = 1_000_000;
const PRICE: u64 = 50_000 * 1_000_000;

fn key(b: u8) -> Pubkey {
    Pubkey::new_from_array([b; 32])
}

fn code(e: Error) -> u32 {
    match e {
        Error::AnchorError(a) => a.error_code_number,
        Error::ProgramError(p) => panic!("unexpected program error {p:?}"),
    }
}

fn bal(b: u8, amount: u64) -> FundingCollateralBalance {
    FundingCollateralBalance {
        mint: key(b),
        amount,
        ..Default::default()
    }
}

fn asset(root: Pubkey, mint: Pubkey, oracle: Pubkey) -> CollateralAsset {
    CollateralAsset {
        version: COLLATERAL_ASSET_VERSION,
        vega_state: root,
        mint,
        token_program: key(3),
        decimals: 9,
        status: CollateralStatus::Active,
        haircut_bps: 2_000,
        max_account_share_bps: MAX_BPS,
        oracle,
        oracle_owner: FEED,
        max_staleness_secs: 60,
        max_conf_bps: 200,
        deposit_cap: u64::MAX,
        max_per_account: u64::MAX,
        vault: key(5),
        total_deposited: 0,
        freeze_authority: None,
        bump: Pubkey::find_program_address(
            &[COLLATERAL_ASSET_SEED, root.as_ref(), mint.as_ref()],
            &crate::ID,
        )
        .1,
        liquidation_threshold_bps: 0,
        price_source: 0,
        rate_anchor: 0,
        rate_anchor_ts: 0,
        max_rate_growth_bps_per_year: 0,
        max_rate_step_bps: 0,
        min_refresh_secs: 0,
        max_rate_drop_bps: 0,
        reserved: [0; 35],
    }
}

/// The owner of every price feed.
const FEED: Pubkey = vega_oracle::ID;

fn price_data(price: u64, publish_time: i64) -> Vec<u8> {
    fixture::feed_bytes(price, publish_time, price, publish_time)
}

/// One account's storage for an `AccountInfo`.
struct Raw {
    key: Pubkey,
    owner: Pubkey,
    lamports: u64,
    data: Vec<u8>,
    writable: bool,
    executable: bool,
}

impl Raw {
    fn new(key: Pubkey, owner: Pubkey, data: Vec<u8>) -> Self {
        Self {
            key,
            owner,
            lamports: 1,
            data,
            writable: false,
            executable: false,
        }
    }

    fn info(&mut self) -> AccountInfo<'_> {
        AccountInfo::new(
            &self.key,
            false,
            self.writable,
            &mut self.lamports,
            &mut self.data,
            &self.owner,
            self.executable,
            0,
        )
    }
}

fn price(a: &CollateralAsset, oracle: &mut Raw) -> Result<Option<u64>> {
    read_collateral_price(a, &oracle.info(), NOW)
}

#[test]
fn a_fresh_price_is_read_and_unusable_prices_count_nothing() {
    let o = key(9);
    let a = asset(key(1), key(2), o);
    assert_eq!(
        price(&a, &mut Raw::new(o, FEED, price_data(PRICE, NOW))).unwrap(),
        Some(PRICE)
    );
    // Staleness at the bound and one second past it.
    assert_eq!(
        price(&a, &mut Raw::new(o, FEED, price_data(PRICE, NOW - 60))).unwrap(),
        Some(PRICE)
    );
    assert_eq!(
        price(&a, &mut Raw::new(o, FEED, price_data(PRICE, NOW - 61))).unwrap(),
        None
    );
    // A feed with no sources and a zero price.
    let mut sourceless = price_data(PRICE, NOW);
    sourceless[OFF_SOURCE_COUNT] = 0;
    assert_eq!(price(&a, &mut Raw::new(o, FEED, sourceless)).unwrap(), None);
    let mut zero = price_data(PRICE, NOW);
    zero[OFF_PRICE..OFF_PRICE + 8].copy_from_slice(&0u64.to_le_bytes());
    assert_eq!(price(&a, &mut Raw::new(o, FEED, zero)).unwrap(), None);
    // Confidence beyond the entry's bound.
    let mut wide = price_data(PRICE, NOW);
    wide[OFF_CONF..OFF_CONF + 8].copy_from_slice(&(PRICE / 10_000 * 200 + 1).to_le_bytes());
    assert_eq!(
        price(&a, &mut Raw::new(o, FEED, wide.clone())).unwrap(),
        None
    );
    wide[OFF_CONF..OFF_CONF + 8].copy_from_slice(&(PRICE / 10_000 * 200).to_le_bytes());
    assert_eq!(
        price(&a, &mut Raw::new(o, FEED, wide)).unwrap(),
        Some(PRICE)
    );
    // At the published bound and above it.
    let max = crate::oracle::MAX_PUBLISHED_PRICE_6DEC;
    let mut at = price_data(PRICE, NOW);
    at[OFF_PRICE..OFF_PRICE + 8].copy_from_slice(&max.to_le_bytes());
    at[OFF_CONF..OFF_CONF + 8].copy_from_slice(&0u64.to_le_bytes());
    assert_eq!(
        price(&a, &mut Raw::new(o, FEED, at.clone())).unwrap(),
        Some(max)
    );
    at[OFF_PRICE..OFF_PRICE + 8].copy_from_slice(&(max + 1).to_le_bytes());
    assert_eq!(price(&a, &mut Raw::new(o, FEED, at)).unwrap(), None);
}

#[test]
fn a_collateral_index_stamped_ahead_of_the_clock_counts_nothing() {
    let o = key(9);
    let a = asset(key(1), key(2), o);
    // Stamped now: read. One second and five seconds ahead: counts 0, not refused.
    assert_eq!(
        price(&a, &mut Raw::new(o, FEED, price_data(PRICE, NOW))).unwrap(),
        Some(PRICE)
    );
    for ahead in [1, 5] {
        assert_eq!(
            price(&a, &mut Raw::new(o, FEED, price_data(PRICE, NOW + ahead))).unwrap(),
            None,
            "{ahead}s ahead"
        );
    }
    // A future stamp never excuses a bad account: binding and layout still refuse.
    assert_eq!(
        code(price(&a, &mut Raw::new(key(8), FEED, price_data(PRICE, NOW + 1))).unwrap_err()),
        u32::from(CollateralError::OracleBinding)
    );
    let mut expo = price_data(PRICE, NOW + 1);
    expo[crate::oracle_feed::OFF_EXPO] = (-8i8) as u8;
    assert_eq!(
        code(price(&a, &mut Raw::new(o, FEED, expo)).unwrap_err()),
        u32::from(VegaError::InvalidOracle)
    );
    // The same bytes read as a market feed are still refused.
    assert_eq!(
        code(
            crate::oracle_feed::read_market(&price_data(PRICE, NOW + 1), NOW, 60, 200).unwrap_err()
        ),
        u32::from(VegaError::InvalidOracle)
    );
    assert_eq!(
        code(
            crate::oracle_feed::read_index(&price_data(PRICE, NOW + 1), NOW, 60, 200).unwrap_err()
        ),
        u32::from(VegaError::InvalidOracle)
    );
}

#[test]
fn a_wrong_price_account_is_refused() {
    let o = key(9);
    let a = asset(key(1), key(2), o);
    let good = || price_data(PRICE, NOW);
    assert_eq!(
        code(price(&a, &mut Raw::new(key(8), FEED, good())).unwrap_err()),
        u32::from(CollateralError::OracleBinding)
    );
    assert_eq!(
        code(price(&a, &mut Raw::new(o, key(7), good())).unwrap_err()),
        u32::from(CollateralError::OracleBinding)
    );
    let mut exec = Raw::new(o, FEED, good());
    exec.executable = true;
    assert_eq!(
        code(price(&a, &mut exec).unwrap_err()),
        u32::from(CollateralError::OracleBinding)
    );
    let mut foreign = a.clone();
    foreign.oracle_owner = key(7);
    assert_eq!(
        code(price(&foreign, &mut Raw::new(o, key(7), good())).unwrap_err()),
        u32::from(CollateralError::OracleOwnerNotAllowed)
    );
    // Not a price feed at all, and a feed in another exponent.
    assert_eq!(
        code(price(&a, &mut Raw::new(o, FEED, vec![0; FEED_LEN])).unwrap_err()),
        u32::from(VegaError::InvalidOracle)
    );
    let mut expo = good();
    expo[crate::oracle_feed::OFF_EXPO] = (-8i8) as u8;
    assert_eq!(
        code(price(&a, &mut Raw::new(o, FEED, expo)).unwrap_err()),
        u32::from(VegaError::InvalidOracle)
    );
    // Vega's own accounts are no longer allowed price owners.
    let mut own = a.clone();
    own.oracle_owner = crate::ID;
    assert_eq!(
        code(price(&own, &mut Raw::new(o, crate::ID, good())).unwrap_err()),
        u32::from(CollateralError::OracleOwnerNotAllowed)
    );
    assert_eq!(
        code(price(&a, &mut Raw::new(o, FEED, vec![])).unwrap_err()),
        u32::from(VegaError::InvalidOracle)
    );
}

#[test]
fn disabled_and_full_haircut_entries_count_nothing_without_reading_the_price() {
    let o = key(9);
    let mut a = asset(key(1), key(2), o);
    a.status = CollateralStatus::Disabled;
    assert_eq!(price(&a, &mut Raw::new(o, key(7), vec![])).unwrap(), None);
    assert_eq!(
        code(price(&a, &mut Raw::new(key(8), FEED, vec![])).unwrap_err()),
        u32::from(CollateralError::OracleBinding)
    );
    let mut b = asset(key(1), key(2), o);
    b.haircut_bps = MAX_BPS;
    assert_eq!(price(&b, &mut Raw::new(o, key(7), vec![])).unwrap(), None);
    // WithdrawOnly still counts.
    let mut w = asset(key(1), key(2), o);
    w.status = CollateralStatus::WithdrawOnly;
    assert_eq!(
        price(&w, &mut Raw::new(o, FEED, price_data(PRICE, NOW))).unwrap(),
        Some(PRICE)
    );
}

#[test]
fn union_is_sorted_without_repeats() {
    assert_eq!(union_mints(&[], &[]), Vec::<Pubkey>::new());
    assert_eq!(
        union_mints(&[bal(1, 1), bal(4, 1)], &[]),
        vec![key(1), key(4)]
    );
    assert_eq!(union_mints(&[], &[bal(2, 1)]), vec![key(2)]);
    assert_eq!(
        union_mints(
            &[bal(1, 1), bal(3, 1), bal(5, 1)],
            &[bal(2, 1), bal(3, 9), bal(6, 1)]
        ),
        vec![key(1), key(2), key(3), key(5), key(6)]
    );
}

fn quote(b: u8, price: Option<u64>, share_bps: u16) -> CollateralQuote {
    CollateralQuote {
        mint: key(b),
        decimals: 9,
        haircut_bps: 2_000,
        share_bps,
        price,
    }
}

#[test]
fn balances_are_valued_at_their_quotes() {
    let quotes = [quote(1, Some(PRICE), MAX_BPS), quote(2, None, 5_000)];
    let one = 1_000_000_000u64;
    let v = balance_values(&quotes, &[bal(1, one), bal(2, one)], None).unwrap();
    assert_eq!(
        v,
        vec![
            CollateralValue {
                value: 40_000 * 1_000_000_000_000,
                share_bps: MAX_BPS
            },
            CollateralValue {
                value: 0,
                share_bps: 5_000
            },
        ]
    );
    // A withdrawal is valued as already taken out.
    let v = balance_values(&quotes, &[bal(1, one)], Some((key(1), one / 4))).unwrap();
    assert_eq!(v[0].value, 30_000 * 1_000_000_000_000);
    assert_eq!(
        code(balance_values(&quotes, &[bal(1, 1)], Some((key(1), 2))).unwrap_err()),
        u32::from(CollateralError::InsufficientCollateral)
    );
    assert_eq!(
        code(balance_values(&quotes, &[bal(3, 1)], None).unwrap_err()),
        u32::from(CollateralError::CollateralSetIncomplete)
    );
}

/// Collateral an auction lot holds is still the trader's until sold: it is
/// valued in full, and locked proceeds change nothing.
#[test]
fn locked_collateral_is_valued_in_full() {
    let quotes = [quote(1, Some(PRICE), MAX_BPS)];
    let one = 1_000_000_000u64;
    let free = balance_values(&quotes, &[bal(1, one)], None).unwrap();
    let locked = FundingCollateralBalance {
        locked_in_lot: one,
        proceeds_locked: 5,
        ..bal(1, one)
    };
    assert_eq!(balance_values(&quotes, &[locked], None).unwrap(), free);
    assert_eq!(free[0].value, 40_000 * 1_000_000_000_000);
}

#[test]
fn the_credit_raises_only_the_health_copy_of_cross_cash() {
    let cross = FundingCashState {
        cash_numerator: -5,
        remainder: -1,
    };
    let off = LineMargin::none(0);
    assert_eq!(cross_equity(cross, &[], &off).unwrap(), cross);
    let values = [CollateralValue {
        value: 100,
        share_bps: MAX_BPS,
    }];
    assert_eq!(
        cross_equity(cross, &values, &off).unwrap(),
        FundingCashState {
            cash_numerator: 95,
            remainder: -1
        }
    );
    // The concentration base counts positive cross cash only.
    let capped = [CollateralValue {
        value: 100,
        share_bps: 5_000,
    }];
    assert_eq!(cross_credit(cross, &capped, 0).unwrap(), 50);
    let cash_100 = FundingCashState {
        cash_numerator: 100,
        remainder: 0,
    };
    assert_eq!(cross_credit(cash_100, &capped, 0).unwrap(), 100);
    // ...and only the cash above the line's debt: borrowed cash never
    // widens it (own cash 100 − 100 = 0, then 100 − 60 = 40).
    assert_eq!(cross_credit(cash_100, &capped, 100).unwrap(), 50);
    assert_eq!(cross_credit(cash_100, &capped, 60).unwrap(), 70);
    assert_eq!(cross_credit(cash_100, &capped, u128::MAX).unwrap(), 50);
}

/// `cross_equity` takes the debt it charges from the share base too: a
/// draw of `d` (cash and debt both +d) leaves the counted collateral, and
/// so equity, unchanged when collateral is capped by its share.
#[test]
fn cross_equity_share_base_ignores_borrowed_cash() {
    let capped = [CollateralValue {
        value: 100 * UNIT,
        share_bps: 5_000,
    }];
    let before = cross_equity(cash_of(0), &capped, &line(0, 0, 0, 0)).unwrap();
    let after = cross_equity(cash_of(50), &capped, &line(50, 50, 0, 0)).unwrap();
    assert_eq!(before, after);
    assert_eq!(before.cash_numerator, 50 * UNIT as i128);
}

const UNIT: u128 = BASE_SCALE as u128;

fn line(debt_atoms: u64, principal: u64, reserved: u64, recognition: u8) -> LineMargin {
    LineMargin {
        debt: u128::from(debt_atoms) * UNIT,
        principal,
        reserved,
        recognition,
    }
}

fn cash_of(atoms: i128) -> FundingCashState {
    FundingCashState {
        cash_numerator: atoms * BASE_SCALE,
        remainder: 0,
    }
}

fn worth(atoms: u128) -> [CollateralValue; 1] {
    [CollateralValue {
        value: atoms * UNIT,
        share_bps: MAX_BPS,
    }]
}

/// The worked example (H 800, A 800): cash 200, P 0, R 800; then a realized
/// loss of 600 paid by cash 200 and a draw of 400; then a release of 100.
/// The fixture's unrealized loss is outside cross cash, so the equity here
/// is the cash-plus-collateral-less-debt part only.
#[test]
fn recognition_follows_the_partial_close_and_release_example() {
    let on = COLLATERAL_RECOGNITION_LINE_CAPPED;
    let h = worth(800);
    let before = cross_equity(cash_of(200), &h, &line(0, 0, 800, on)).unwrap();
    assert_eq!(before, cash_of(1_000));
    let drawn = cross_equity(cash_of(0), &h, &line(400, 400, 400, on)).unwrap();
    assert_eq!(drawn, cash_of(400));
    let released = cross_equity(cash_of(0), &h, &line(400, 400, 300, on)).unwrap();
    assert_eq!(released, cash_of(300));
}

#[test]
fn a_draw_leaves_cross_equity_unchanged() {
    for recognition in [0, COLLATERAL_RECOGNITION_LINE_CAPPED] {
        for h in [0, 100, 450, 2_000] {
            for d in [1, 200, 300] {
                // Cash +d and P +d (owed +d), R −d.
                let before =
                    cross_equity(cash_of(-50), &worth(h), &line(100, 100, 300, recognition))
                        .unwrap();
                let after = cross_equity(
                    cash_of(-50 + d),
                    &worth(h),
                    &line(100 + d as u64, 100 + d as u64, 300 - d as u64, recognition),
                )
                .unwrap();
                assert_eq!(before, after, "recognition {recognition}, h {h}, d {d}");
            }
        }
    }
}

#[test]
fn recognition_off_matches_the_whole_credit_less_debt() {
    let cross = cash_of(-30);
    let values = worth(500);
    for (p, r) in [(0, 0), (100, 0), (100, 900), (u64::MAX, u64::MAX)] {
        assert_eq!(
            cross_equity(cross, &values, &line(70, p, r, 0)).unwrap(),
            cash_of(-30 + 500 - 70),
            "p {p}, r {r}"
        );
    }
}

#[test]
fn recognized_collateral_below_principal_makes_equity_negative() {
    // H 300 against P 900: the collateral's net is −600, not floored at 0.
    let on = COLLATERAL_RECOGNITION_LINE_CAPPED;
    let equity = cross_equity(cash_of(900), &worth(300), &line(900, 900, 0, on)).unwrap();
    assert_eq!(equity, cash_of(300));
    let equity = cross_equity(cash_of(0), &worth(300), &line(900, 900, 0, on)).unwrap();
    assert_eq!(equity, cash_of(-600));
}

#[test]
fn a_fill_reads_a_side_s_line_when_it_has_debt_or_capped_collateral() {
    let held = |has_debt: bool, mints: &[u8]| FundingCollateral {
        version: FUNDING_COLLATERAL_VERSION,
        epoch: 0,
        pool: key(90),
        trader_account: key(91),
        bump: 0,
        has_debt,
        balances: mints.iter().map(|m| bal(*m, 1)).collect(),
    };
    let (none, coll, debt) = (held(false, &[]), held(false, &[1]), held(true, &[]));
    let on = COLLATERAL_RECOGNITION_LINE_CAPPED;
    // Recognition off: only the debt marker reads the record, as before.
    assert_eq!(
        FillCollateral::new(true, 0, &coll, &debt).line_read,
        [false, true]
    );
    // On: collateral that counts reads it too.
    assert_eq!(
        FillCollateral::new(true, on, &coll, &none).line_read,
        [true, false]
    );
    assert_eq!(
        FillCollateral::new(true, on, &none, &debt).line_read,
        [false, true]
    );
    // Collateral that does not count (switch off) needs no line.
    assert_eq!(
        FillCollateral::new(false, on, &coll, &none).line_read,
        [false, false]
    );
    let f = FillCollateral::new(false, on, &coll, &debt);
    assert_eq!(f.line_read, [false, true]);
    assert_eq!(f.line, [LineMargin::none(on); 2]);
}

/// Accounts for `read_quotes`: an entry and a fresh price account per mint.
fn pairs_for(root: Pubkey, mints: &[Pubkey]) -> Vec<Raw> {
    let mut out = vec![];
    for (i, m) in mints.iter().enumerate() {
        let oracle = key(200 + i as u8);
        let mut data = Vec::new();
        asset(root, *m, oracle).try_serialize(&mut data).unwrap();
        data.resize(CollateralAsset::LEN, 0);
        let entry = Pubkey::find_program_address(
            &[COLLATERAL_ASSET_SEED, root.as_ref(), m.as_ref()],
            &crate::ID,
        )
        .0;
        out.push(Raw::new(entry, crate::ID, data));
        out.push(Raw::new(oracle, FEED, price_data(PRICE, NOW)));
    }
    out
}

fn quotes(root: Pubkey, mints: &[Pubkey], raws: &mut [Raw]) -> Result<Vec<CollateralQuote>> {
    let infos: Vec<AccountInfo> = raws.iter_mut().map(|r| r.info()).collect();
    read_quotes(root, mints, &infos, NOW)
}

#[test]
fn the_pairs_must_be_exactly_the_held_mints() {
    let root = key(1);
    let mints = [key(10), key(11)];
    let mut raws = pairs_for(root, &mints);
    let q = quotes(root, &mints, &mut raws).unwrap();
    assert_eq!(
        (q.len(), q[0].mint, q[1].mint, q[0].price, q[1].price),
        (2, key(10), key(11), Some(PRICE), Some(PRICE))
    );
    assert!(quotes(root, &[], &mut []).unwrap().is_empty());
    let incomplete = u32::from(CollateralError::CollateralSetIncomplete);
    // Omitted, extra, reordered and duplicated pairs.
    assert_eq!(
        code(quotes(root, &mints, &mut pairs_for(root, &mints[..1])).unwrap_err()),
        incomplete
    );
    assert_eq!(
        code(quotes(root, &mints[..1], &mut pairs_for(root, &mints)).unwrap_err()),
        incomplete
    );
    let mut swapped = pairs_for(root, &mints);
    swapped.swap(0, 2);
    swapped.swap(1, 3);
    assert_eq!(
        code(quotes(root, &mints, &mut swapped).unwrap_err()),
        incomplete
    );
    let mut doubled = pairs_for(root, &[key(10), key(10)]);
    assert_eq!(
        code(quotes(root, &mints, &mut doubled).unwrap_err()),
        incomplete
    );
    // An entry of another root.
    assert_eq!(
        code(quotes(root, &mints, &mut pairs_for(key(2), &mints)).unwrap_err()),
        incomplete
    );
}

#[test]
fn pair_accounts_are_checked() {
    let root = key(1);
    let mints = [key(10)];
    let deps = u32::from(ClearingError::Dependencies);
    for i in 0..2 {
        let mut w = pairs_for(root, &mints);
        w[i].writable = true;
        assert_eq!(code(quotes(root, &mints, &mut w).unwrap_err()), deps);
        let mut x = pairs_for(root, &mints);
        x[i].executable = true;
        assert_eq!(code(quotes(root, &mints, &mut x).unwrap_err()), deps);
    }
    let binding = u32::from(CollateralError::CollateralBinding);
    let mut owner = pairs_for(root, &mints);
    owner[0].owner = key(7);
    assert_eq!(code(quotes(root, &mints, &mut owner).unwrap_err()), binding);
    let mut short = pairs_for(root, &mints);
    short[0].data.pop();
    assert_eq!(code(quotes(root, &mints, &mut short).unwrap_err()), binding);
    let mut version = pairs_for(root, &mints);
    version[0].data[8] = 2;
    assert_eq!(
        code(quotes(root, &mints, &mut version).unwrap_err()),
        binding
    );
    let mut oracle = pairs_for(root, &mints);
    oracle[1].key = key(99);
    assert_eq!(
        code(quotes(root, &mints, &mut oracle).unwrap_err()),
        u32::from(CollateralError::OracleBinding)
    );
    let mut stale = pairs_for(root, &mints);
    stale[1].data = price_data(PRICE, NOW - 61);
    assert_eq!(quotes(root, &mints, &mut stale).unwrap()[0].price, None);
}

/// The release's reader reports a token that would count but has no usable
/// price, which the ordinary reader counts as 0; a Disabled entry or a 100%
/// haircut counts 0 and is not reported.
#[test]
fn priced_quotes_report_an_unusable_price_of_a_counting_token() {
    let root = key(1);
    let mints = [key(10)];
    let priced = |raws: &mut [Raw]| {
        let infos: Vec<AccountInfo> = raws.iter_mut().map(|r| r.info()).collect();
        read_quotes_priced(root, &mints, &infos, NOW).unwrap()
    };
    let (q, all) = priced(&mut pairs_for(root, &mints));
    assert_eq!((q[0].price, all), (Some(PRICE), true));
    let stale = |raws: &mut Vec<Raw>| raws[1].data = price_data(PRICE, NOW - 61);
    let mut raws = pairs_for(root, &mints);
    stale(&mut raws);
    assert_eq!(quotes(root, &mints, &mut raws).unwrap()[0].price, None);
    let (q, all) = priced(&mut raws);
    assert_eq!((q[0].price, all), (None, false));
    // Entries that count 0 whatever the price.
    for edit in [
        (|a: &mut CollateralAsset| a.status = CollateralStatus::Disabled)
            as fn(&mut CollateralAsset),
        |a: &mut CollateralAsset| a.haircut_bps = MAX_BPS,
    ] {
        let mut raws = pairs_for(root, &mints);
        stale(&mut raws);
        let mut a = CollateralAsset::try_deserialize(&mut raws[0].data.as_slice()).unwrap();
        edit(&mut a);
        let mut data = Vec::new();
        a.try_serialize(&mut data).unwrap();
        data.resize(CollateralAsset::LEN, 0);
        raws[0].data = data;
        let (q, all) = priced(&mut raws);
        assert_eq!((q[0].price, all), (None, true));
    }
}
