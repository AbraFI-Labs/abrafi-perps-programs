use super::*;
use crate::clearing_core::{ClearingPortfolio, CLEARING_PORTFOLIO_LEN};
use crate::state::FundingCollateralBalance;
use anchor_lang::{AccountDeserialize, Discriminator};

fn leaked(key: Pubkey) -> AccountInfo<'static> {
    AccountInfo::new(
        Box::leak(Box::new(key)),
        false,
        false,
        Box::leak(Box::new(0u64)),
        Box::leak(Vec::new().into_boxed_slice()),
        Box::leak(Box::new(Pubkey::default())),
        false,
        0,
    )
}

fn accounts(keys: &[Pubkey]) -> &'static [AccountInfo<'static>] {
    Box::leak(
        keys.iter()
            .map(|k| leaked(*k))
            .collect::<Vec<_>>()
            .into_boxed_slice(),
    )
}

/// A portfolio holding a position in each of `markets`.
fn holding(markets: &[Pubkey]) -> ClearingPortfolio {
    let mut data = vec![0u8; CLEARING_PORTFOLIO_LEN];
    data[..8].copy_from_slice(ClearingPortfolio::DISCRIMINATOR);
    let mut p = ClearingPortfolio::try_deserialize(&mut data.as_slice()).unwrap();
    for (i, m) in markets.iter().enumerate() {
        p.positions[i].market = *m;
        p.positions[i].quantity = 1;
    }
    p.position_count = markets.len() as u8;
    p
}

fn list(mints: &[Pubkey]) -> FundingCollateral {
    FundingCollateral {
        version: crate::state::FUNDING_COLLATERAL_VERSION,
        epoch: 0,
        pool: Pubkey::new_unique(),
        trader_account: Pubkey::new_unique(),
        bump: 0,
        has_debt: false,
        balances: mints
            .iter()
            .map(|m| FundingCollateralBalance {
                mint: *m,
                amount: 1,
                ..Default::default()
            })
            .collect(),
    }
}

fn wrong_length() -> Error {
    error!(ClearingError::Unsupported)
}

fn code(e: Option<Error>) -> u32 {
    match e {
        Some(Error::AnchorError(a)) => a.error_code_number,
        other => panic!("expected an Anchor error, got {other:?}"),
    }
}

/// Two parties holding markets `x` and `y` beside the traded one and one
/// mint each, collateral margin on: three triples (sorted) and two pairs.
struct Case {
    current: Pubkey,
    markets: Vec<Pubkey>,
    mints: Vec<Pubkey>,
    a: (Pubkey, ClearingPortfolio, FundingCollateral),
    b: (Pubkey, ClearingPortfolio, FundingCollateral),
}

fn case() -> Case {
    let current = Pubkey::new_unique();
    let mut markets = vec![Pubkey::new_unique(), Pubkey::new_unique()];
    markets.sort();
    let mut mints = vec![Pubkey::new_unique(), Pubkey::new_unique()];
    mints.sort();
    Case {
        current,
        a: (
            Pubkey::new_unique(),
            holding(&[current, markets[0]]),
            list(&[mints[0]]),
        ),
        b: (
            Pubkey::new_unique(),
            holding(&[markets[1]]),
            list(&[mints[1]]),
        ),
        markets,
        mints,
    }
}

/// The tail `c`'s parties need: each other market's triple, then each
/// mint's pair.
fn tail_of(c: &Case) -> Vec<Pubkey> {
    let mut keys = vec![];
    for m in &c.markets {
        keys.extend([*m, Pubkey::new_unique(), Pubkey::new_unique()]);
    }
    for m in &c.mints {
        keys.extend([*m, Pubkey::new_unique()]);
    }
    keys
}

/// A tail one account short or long fails with the caller's error, and a
/// triple out of sort order (its market not at its place) with
/// `Dependencies`; the exact tail splits.
#[test]
fn a_tail_of_any_other_length_or_order_is_refused() {
    let c = case();
    let parties: Vec<TailParty> = vec![(c.a.0, &c.a.1, &c.a.2), (c.b.0, &c.b.1, &c.b.2)];
    let keys = tail_of(&c);
    let unsupported = u32::from(ClearingError::Unsupported);
    let short = accounts(&keys[..keys.len() - 1]);
    assert_eq!(
        code(shared_tail_with(short, c.current, (true, 0), &parties, wrong_length).err()),
        unsupported
    );
    let mut long = keys.clone();
    long.push(Pubkey::new_unique());
    assert_eq!(
        code(
            shared_tail_with(
                accounts(&long),
                c.current,
                (true, 0),
                &parties,
                wrong_length
            )
            .err()
        ),
        unsupported
    );
    // Collateral margin off: the pairs are not part of the tail.
    assert_eq!(
        code(
            shared_tail_with(
                accounts(&keys),
                c.current,
                (false, 0),
                &parties,
                wrong_length
            )
            .err()
        ),
        unsupported
    );
    shared_tail_with(
        accounts(&keys[..6]),
        c.current,
        (false, 0),
        &parties,
        wrong_length,
    )
    .expect("triples only");
    let mut swapped = keys.clone();
    swapped[..6].rotate_left(3);
    assert_eq!(
        code(
            shared_tail_with(
                accounts(&swapped),
                c.current,
                (true, 0),
                &parties,
                wrong_length
            )
            .err()
        ),
        u32::from(ClearingError::Dependencies)
    );
    shared_tail_with(
        accounts(&keys),
        c.current,
        (true, 0),
        &parties,
        wrong_length,
    )
    .expect("the exact tail");
}

/// A leg reads only markets and mints its tail holds: one asking for a
/// market or mint no party with a leg holds is `Dependencies`.
#[test]
fn a_leg_missing_a_market_or_mint_is_refused() {
    let c = case();
    let parties: Vec<TailParty> = vec![(c.a.0, &c.a.1, &c.a.2), (c.b.0, &c.b.1, &c.b.2)];
    let keys = tail_of(&c);
    let t = shared_tail_with(
        accounts(&keys),
        c.current,
        (true, 0),
        &parties,
        wrong_length,
    )
    .unwrap();
    let (triples, margin) = t
        .leg(&c.markets, (c.a.0, &c.a.2), (c.b.0, &c.b.2), (true, 0))
        .unwrap();
    assert_eq!(
        triples.iter().map(|x| x.key()).collect::<Vec<_>>(),
        keys[..6].to_vec()
    );
    assert_eq!(
        margin.iter().map(|x| x.key()).collect::<Vec<_>>(),
        keys[6..].to_vec()
    );
    let dependencies = u32::from(ClearingError::Dependencies);
    let unknown = [c.markets[0], Pubkey::new_unique()];
    assert_eq!(
        code(
            t.leg(&unknown, (c.a.0, &c.a.2), (c.b.0, &c.b.2), (true, 0))
                .err()
        ),
        dependencies
    );
    let stranger = list(&[Pubkey::new_unique()]);
    assert_eq!(
        code(
            t.leg(&[], (c.a.0, &c.a.2), (c.b.0, &stranger), (true, 0))
                .err()
        ),
        dependencies
    );
}
