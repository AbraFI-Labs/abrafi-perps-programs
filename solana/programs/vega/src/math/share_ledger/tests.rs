use super::*;
use proptest::prelude::*;

const BS: i128 = BASE_SCALE;
/// One dollar (or one share) in cash units: 10^6 atoms of `BASE_SCALE`.
const D: i128 = 1_000_000 * BS;
const R105: u64 = 1_050_000_000;
const R106: u64 = 1_060_000_000;
const R095: u64 = 950_000_000;

fn share_conversion() -> u32 {
    u32::from(SettlementRateError::ShareConversion)
}

fn unsplit() -> u32 {
    u32::from(SettlementRateError::UnsplitBalance)
}

fn overflow_code() -> u32 {
    code(error!(VegaError::MathOverflow))
}

fn code(e: Error) -> u32 {
    match e {
        Error::AnchorError(a) => a.error_code_number,
        Error::ProgramError(p) => panic!("unexpected program error {p:?}"),
    }
}

fn shares(n: i128) -> Bucket {
    Bucket { shares: n, usd: 0 }
}

/// The par split is lossless, keeps the sign rule and puts the balance in
/// exactly one field.
#[test]
fn par_split_is_lossless_and_signed() {
    for b in [i128::MIN, -1, 0, 1, 7 * BS, i128::MAX] {
        let s = split_par(b);
        assert_eq!(s.par().unwrap(), b);
        assert!(s.shares >= 0 && s.usd <= 0);
        assert!(s.shares == 0 || s.usd == 0);
    }
}

/// At par a normalise is exactly the par split of the balance.
#[test]
fn normalise_at_par_is_the_par_split() {
    for (s, u) in [(0, 0), (10, -3), (3, -10), (0, -5)] {
        let (b, _) = Bucket { shares: s, usd: u }.normalise(PAR).unwrap();
        assert_eq!(b, split_par(s + u));
    }
    // A credit passes through a positive USD part inside `apply`.
    for (s, u) in [(7, 9), (0, 9)] {
        let (b, _) = Bucket { shares: s, usd: 0 }.apply(u, PAR).unwrap();
        assert_eq!(b, split_par(s + u));
    }
}

/// Design §10 example 2: a $105 loss takes ceil(105 / 1.06) shares; the
/// USD loss is fully cleared, and nothing is left negative.
#[test]
fn loss_takes_shares_rounded_up() {
    let (b, n) = shares(1_000 * D).apply(-105 * D, R106).unwrap();
    // 105e12 × 1e9 / 1.06e9 = 99,056,603,773,584.9 -> ...585 (99.056604 shares).
    assert_eq!(n.shares_debited, 99_056_603_773_585);
    assert_eq!(b.usd, 0);
    assert_eq!(b.shares, 1_000 * D - 99_056_603_773_585);
    assert_eq!(n.usd_cleared, (105 * D) as u128);
    // Same $105 at 1.05: exactly 100 shares.
    let (b, _) = shares(1_000 * D).apply(-105 * D, R105).unwrap();
    assert_eq!(b.shares, 900 * D);
}

/// Design §10 example 3: a $105 gain pays floor(105 / 1.06) shares; the
/// winner never receives more than the loser paid at the same rate.
#[test]
fn gain_pays_shares_rounded_down() {
    let (b, n) = Bucket::default().apply(105 * D, R106).unwrap();
    assert_eq!(n.shares_credited, 99_056_603_773_584);
    assert_eq!(b, shares(99_056_603_773_584));
    assert!(n.dust_usd < 2);
}

/// E24 / design §10 example 5: 50 shares at 1.05 ($52.50) against an $80
/// loss leave exactly the negative part of the view, $27.50, as USD.
#[test]
fn normalise_loss_beyond_shares_leaves_exact_usd() {
    let start = shares(50 * D);
    let view = start.view(R105).unwrap();
    assert_eq!(view, 52 * D + D / 2);
    let (b, n) = start.apply(-80 * D, R105).unwrap();
    assert_eq!(b.shares, 0);
    assert_eq!(b.usd, view - 80 * D);
    assert_eq!(b.usd, -(27 * D + D / 2));
    assert_eq!(n.shares_debited, (50 * D) as u128);
}

/// E26 / E27: one exact unit of loss takes one share unit (up); one exact
/// unit of gain at a rate above par pays 0 (down), its value stays pooled.
#[test]
fn one_unit_conversions_round_against_the_user() {
    let (b, n) = shares(10).apply(-1, R105).unwrap();
    assert_eq!((b, n.shares_debited), (shares(9), 1));
    let (b, n) = Bucket::default().apply(1, R105).unwrap();
    assert_eq!(
        (b, n.shares_credited, n.dust_usd),
        (Bucket::default(), 0, 1)
    );
}

/// E28 and the whole-atom fee rule (owner option A): a fee below one atom
/// costs one atom and the reserve receives that atom; a larger fee costs
/// `ceil(fee / R)` rounded up to whole atoms, and the reserve receives
/// exactly those atoms; at par a whole-atom fee costs itself.
#[test]
fn fee_atoms_round_up_to_whole_atoms() {
    assert_eq!(fee_atoms(0, R105).unwrap(), 0);
    assert_eq!(fee_atoms(1, R105).unwrap(), 1);
    assert_eq!(fee_atoms((BS / 2) as u128, R105).unwrap(), 1);
    // $5 at 1.05: 4,761,904.76 share atoms -> 4,761,905 whole atoms.
    assert_eq!(fee_atoms(5_000_000 * BS as u128, R105).unwrap(), 4_761_905);
    assert_eq!(fee_atoms(5_000_000 * BS as u128, PAR).unwrap(), 5_000_000);
    // One cash unit above a whole atom at par: the next atom.
    assert_eq!(fee_atoms(BS as u128 + 1, PAR).unwrap(), 2);
}

proptest! {
    /// The atoms charged are worth at least the fee and less than the fee
    /// plus one atom's value: never below the fee (against the trader), never
    /// a whole atom more than needed.
    #[test]
    fn fee_atoms_cover_the_fee_by_less_than_one_atom(
        fee in 0u128..1_000_000_000_000_000_000,
        rate in 500_000_000u64..2_000_000_000,
    ) {
        let atoms = u128::from(fee_atoms(fee, rate).unwrap());
        let shares = atoms * BS as u128;
        let value = rate::shares_to_usd_floor(shares, rate).unwrap();
        prop_assert!(value >= fee);
        if atoms > 0 {
            let less = rate::shares_to_usd_floor(shares - BS as u128, rate).unwrap();
            prop_assert!(less < fee);
        }
    }
}

/// A fee whose share count overflows refuses with `MathOverflow` (at par
/// the conversion is exact, so the whole-atom count is what overflows).
#[test]
fn fee_atoms_overflow_at_par() {
    assert_eq!(
        code(fee_atoms(u128::MAX, PAR).unwrap_err()),
        overflow_code()
    );
}

/// A zero rate, negative shares and overflowing values refuse with an
/// error, never a panic.
#[test]
fn zero_rate_and_overflow_refuse() {
    assert_eq!(code(shares(1).view(0).unwrap_err()), share_conversion());
    assert_eq!(
        code(shares(1).apply(-1, 0).unwrap_err()),
        share_conversion()
    );
    assert_eq!(
        code(Bucket { shares: -1, usd: 0 }.view(PAR).unwrap_err()),
        unsplit()
    );
    // `shares × rate` overflows the conversion.
    assert_eq!(
        code(shares(i128::MAX).view(u64::MAX).unwrap_err()),
        share_conversion()
    );
    // The USD change itself overflows.
    let low = Bucket {
        shares: 0,
        usd: i128::MIN,
    };
    assert_eq!(code(low.apply(-1, PAR).unwrap_err()), overflow_code());
    // A credit whose share count overflows the conversion.
    assert_eq!(
        code(shares(0).apply(i128::MAX, 1).unwrap_err()),
        share_conversion()
    );
    assert_eq!(
        code(fee_atoms(u128::MAX, 1).unwrap_err()),
        share_conversion()
    );
}

fn totals(shares: i128, usd: i128) -> PoolTotals {
    PoolTotals {
        shares,
        usd,
        carry: 0,
    }
}

/// At par the custody checks give today's numbers: claims are the positive
/// balances, free is backing less claims and residual.
#[test]
fn floor_and_free_match_the_par_formula() {
    // Mirror 100 atoms, reserve 10, shares 60 atoms, a recorded loss of 5
    // atoms (usd -5, pending 5), open residual 3 atoms.
    let t = totals(60 * BS, -5 * BS);
    assert_eq!(claims(t, 5 * BS as u128, PAR).unwrap(), 60 * BS);
    assert_eq!(
        free_shares(100, 10, t, 5 * BS as u128, 3 * BS as u128, PAR).unwrap(),
        27 * BS as u128
    );
    require_floor(100, 10, t, 5 * BS as u128, PAR).unwrap();
    require_floor(70, 10, t, 5 * BS as u128, PAR).unwrap();
    assert_eq!(
        code(require_floor(69, 10, t, 5 * BS as u128, PAR).unwrap_err()),
        u32::from(SettlementError::SolvencyFloor)
    );
    // Reserve above the mirror: nothing free, the floor refuses.
    assert_eq!(free_shares(5, 10, t, 0, 0, PAR).unwrap(), 0);
    assert_eq!(
        code(require_floor(5, 10, totals(0, 0), 0, PAR).unwrap_err()),
        u32::from(SettlementError::SolvencyFloor)
    );
    // Residual: candidate 4 atoms, slack 100-10-60-pending gains 20 = 10.
    assert_eq!(
        residual_bookable(
            100,
            10,
            t,
            5 * BS as u128,
            20 * BS as u128,
            6 * BS as u128,
            0,
            4 * BS as u128,
            PAR
        )
        .unwrap(),
        4
    );
    assert_eq!(
        residual_bookable(
            100,
            10,
            t,
            5 * BS as u128,
            28 * BS as u128,
            6 * BS as u128,
            0,
            4 * BS as u128,
            PAR
        )
        .unwrap(),
        0
    );
}

/// The claims of a pool whose USD part is at `i128::MIN` are computed at par
/// exactly as before the split (the conversion is the identity), and away
/// from par refuse rather than wrap.
#[test]
fn claims_at_the_i128_boundary() {
    let t = totals(0, i128::MIN);
    assert_eq!(claims(t, 0, PAR).unwrap(), i128::MIN);
    require_floor(0, 0, t, 0, PAR).unwrap();
    assert_eq!(code(claims(t, 0, R105).unwrap_err()), share_conversion());
}

/// The bookable residual refuses when the open residual is below the
/// candidate (closed plus the slice's), and books nothing when the fee
/// reserve is above the mirror.
#[test]
fn residual_bookable_edges() {
    let t = totals(0, 0);
    assert_eq!(
        code(residual_bookable(100, 0, t, 0, 0, 3, 2, 2, PAR).unwrap_err()),
        overflow_code()
    );
    assert_eq!(
        residual_bookable(5, 10, t, 0, 0, 4 * BS as u128, 0, 4 * BS as u128, PAR).unwrap(),
        0
    );
    // At 1.05 a candidate of 4 atoms of USD is 3.8095 share atoms: 3 whole.
    assert_eq!(
        residual_bookable(100, 0, t, 0, 0, 4 * BS as u128, 0, 4 * BS as u128, R105).unwrap(),
        3
    );
}

/// Positive carry is a claim rounded up, at any rate; free value at a rate
/// above par is the free shares valued down.
#[test]
fn carry_and_rate_in_free() {
    let t = PoolTotals {
        shares: 0,
        usd: 0,
        carry: 1,
    };
    assert_eq!(claims(t, 0, PAR).unwrap(), 1);
    // 10 atoms free at 1.05 -> 10.5 atoms of USD.
    let free = free_shares(10, 0, totals(0, 0), 0, 0, R105).unwrap();
    assert_eq!(free, 10 * BS as u128);
    assert_eq!(shares_value(free, R105).unwrap(), 10_500_000);
}

/// A debt-only bucket (no shares, a USD loss) normalises without any
/// conversion, so a zero or failing rate cannot refuse it.
#[test]
fn normalise_debt_only_bucket_needs_no_rate() {
    let debt = Bucket {
        shares: 0,
        usd: -5 * D,
    };
    assert_eq!(debt.normalise(0).unwrap(), (debt, Normalised::default()));
    assert_eq!(debt.apply(-D, 0).unwrap().0.usd, -6 * D);
    let empty = Bucket::default();
    assert_eq!(empty.normalise(0).unwrap(), (empty, Normalised::default()));
}

/// Negative shares or a positive USD part are shapes no write produces:
/// view, normalise and apply refuse them (`UnsplitBalance`) rather than net
/// them silently.
#[test]
fn view_and_normalise_refuse_impossible_shapes() {
    let positive = Bucket { shares: 0, usd: 1 };
    let negative = Bucket { shares: -1, usd: 0 };
    for b in [positive, negative] {
        assert_eq!(code(b.view(R105).unwrap_err()), unsplit());
        assert_eq!(code(b.normalise(R105).unwrap_err()), unsplit());
        assert_eq!(code(b.apply(0, R105).unwrap_err()), unsplit());
        assert_eq!(code(b.credit_shares(1).unwrap_err()), unsplit());
        assert_eq!(code(b.debit_shares(0).unwrap_err()), unsplit());
    }
    // A credit inside `apply` passes through a positive USD part and is
    // normalised, as before.
    assert_eq!(shares(0).apply(D, PAR).unwrap().0, shares(D));
}

/// The bucket a deposit leaves while the rate is Broken (design E18):
/// shares credited beside a USD loss. It is valued exactly and the next
/// converting instruction normalises it.
#[test]
fn broken_deposit_bucket_is_normalised_later() {
    let b = Bucket {
        shares: 100 * D,
        usd: -105 * D,
    }
    .check()
    .unwrap();
    // view: −105 + floor(100 × 1.05) = 0.
    assert_eq!(b.view(R105).unwrap(), 0);
    let (n, out) = b.normalise(R105).unwrap();
    assert_eq!(n, Bucket::default());
    assert_eq!(out.shares_debited as i128, 100 * D);
    assert_eq!(out.usd_cleared as i128, 105 * D);
    assert_eq!(loss_view(&b, None).unwrap(), -105 * D);
    assert_eq!(loss_view(&b, Some(R105)).unwrap(), 0);
}

/// §10 examples 1 and 2 as a deposit: shares credited one for one, then a
/// USD loss absorbed at the rate, rounding up in shares.
#[test]
fn deposit_credit_then_normalise() {
    let start = Bucket {
        shares: 0,
        usd: -105 * D,
    };
    let credited = start.credit_shares(1_000 * D).unwrap();
    assert_eq!(credited.shares, 1_000 * D);
    let (b, out) = credited.normalise(R105).unwrap();
    assert_eq!((b.shares, b.usd), (900 * D, 0));
    assert_eq!(out.shares_debited as i128, 100 * D);
    let (b, out) = credited.normalise(R106).unwrap();
    // ceil(105 / 1.06) = 99.056604 shares (to the atom; exact units here).
    assert_eq!(out.shares_debited, 99_056_603_773_585);
    assert_eq!(b.usd, 0);
    // A one-atom deposit onto a one-unit loss: the loss is cleared and the
    // rest stays as shares.
    let (b, _) = Bucket { shares: 0, usd: -1 }
        .credit_shares(BS)
        .unwrap()
        .normalise(R105)
        .unwrap();
    assert_eq!((b.shares, b.usd), (BS - 1, 0));
    // Debits refuse more than the bucket holds.
    assert_eq!(
        code(shares(5).debit_shares(6).unwrap_err()),
        u32::from(crate::clearing_core::ClearingError::Health)
    );
    assert_eq!(shares(5).debit_shares(5).unwrap(), shares(0));
}

/// The value `trader_loss` reads: the view at a rate; without a rate the
/// USD part when there is a loss, else the shares (which net carry as the
/// par balance did).
#[test]
fn loss_view_without_a_rate() {
    assert_eq!(loss_view(&shares(7), None).unwrap(), 7);
    assert_eq!(loss_view(&Bucket::default(), None).unwrap(), 0);
    assert_eq!(loss_view(&Bucket { shares: 0, usd: -3 }, None).unwrap(), -3);
    assert_eq!(loss_view(&shares(D), Some(R105)).unwrap(), D * 105 / 100);
}

/// A bucket a Broken-time deposit left split (shares beside a USD loss) is
/// read without a rate at its whole loss, never netted at par: the shares
/// stay claimed until a converting instruction normalises them, and below
/// par they clear less than the loss.
#[test]
fn loss_view_keeps_the_loss_of_a_split_bucket() {
    let split = Bucket {
        shares: 100 * D,
        usd: -100 * D,
    };
    assert_eq!(split.par().unwrap(), 0, "the par read nets the loss away");
    assert_eq!(loss_view(&split, None).unwrap(), -100 * D);
    let more = Bucket {
        shares: 150 * D,
        usd: -100 * D,
    };
    assert_eq!(loss_view(&more, None).unwrap(), -100 * D);
    // With a rate the view converts: at 0.95 the 100 shares clear $95.
    assert_eq!(loss_view(&split, Some(R095)).unwrap(), -5 * D);
    // Shapes no write produces are refused with or without a rate, never
    // read as a loss or a balance.
    for b in [Bucket { shares: 0, usd: 1 }, Bucket { shares: -1, usd: -1 }] {
        assert_eq!(code(loss_view(&b, None).unwrap_err()), unsplit());
        assert_eq!(code(loss_view(&b, Some(R095)).unwrap_err()), unsplit());
    }
}

/// What a deposit must bring to clear a loss: `ceil(L / R)` less the
/// shares held (never below 0); without a rate one share per USD unit.
#[test]
fn shares_to_clear_a_loss() {
    assert_eq!(
        shares_to_clear((105 * D) as u128, 0, Some(R105)).unwrap(),
        (100 * D) as u128
    );
    assert_eq!(
        shares_to_clear((105 * D) as u128, (40 * D) as u128, Some(R105)).unwrap(),
        (60 * D) as u128
    );
    assert_eq!(
        shares_to_clear((105 * D) as u128, (200 * D) as u128, Some(R105)).unwrap(),
        0
    );
    assert_eq!(
        shares_to_clear((105 * D) as u128, (5 * D) as u128, None).unwrap(),
        (100 * D) as u128
    );
    assert_eq!(shares_to_clear(1, 0, Some(R105)).unwrap(), 1);
    assert_eq!(
        shares_value((100 * D) as u128, R105).unwrap(),
        (105 * D) as u128
    );
    assert_eq!(shares_value(1, R105).unwrap(), 1);
    assert_eq!(
        code(shares_to_clear(1, 0, Some(0)).unwrap_err()),
        share_conversion()
    );
}

proptest! {
    /// Normalise never creates value for the trader, keeps the sign rule,
    /// and the USD left is exactly the negative part of the view.
    #[test]
    fn normalise_invariants(
        s in 0i128..1_000_000_000_000_000_000,
        u in -1_000_000_000_000_000_000i128..1_000_000_000_000_000_000,
        rate in 1u64..10_000_000_000,
    ) {
        let start = Bucket { shares: s, usd: 0 };
        let before = start.view(rate).unwrap();
        let (b, n) = start.apply(u, rate).unwrap();
        prop_assert!(b.shares >= 0 && b.usd <= 0);
        prop_assert!(b.shares == 0 || b.usd == 0);
        let after = b.view(rate).unwrap();
        let expected = before + u;
        // Never more than the USD change gave; never below it by more than
        // one share unit's value (plus one for the floor of the view).
        prop_assert!(after <= expected);
        let one = i128::from(rate / PAR + 2);
        prop_assert!(expected - after <= one, "lost {} > {}", expected - after, one);
        if expected < 0 {
            prop_assert_eq!(b.usd, expected);
            prop_assert_eq!(b.shares, 0);
        }
        prop_assert!(n.shares_debited == 0 || n.shares_credited == 0);
    }

    /// E23: one fill at one rate, loser pays L and the winner is paid L:
    /// the winner's shares never exceed the loser's.
    #[test]
    fn pair_at_one_rate_never_creates_shares(
        s in 0i128..1_000_000_000_000_000,
        l in 0i128..1_000_000_000_000_000,
        rate in 1u64..10_000_000_000,
    ) {
        let (loser, n) = shares(s).apply(-l, rate).unwrap();
        let paid = i128::try_from(n.usd_cleared).unwrap();
        let (_, w) = Bucket::default().apply(paid, rate).unwrap();
        prop_assert!(w.shares_credited <= n.shares_debited);
        prop_assert_eq!(loser.shares + i128::try_from(n.shares_debited).unwrap(), s);
    }
}

/// A tiny deterministic generator for the randomized ledger.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
}

/// The funds watch in shares, on the pure model of a pool: vault balance
/// `v`, custody mirror `m`, fee reserve `f` (atoms), the traders' buckets,
/// a FIFO of USD pending gains, at a rate that moves up and down.
struct Model {
    v: u64,
    m: u64,
    f: u64,
    rate: u64,
    traders: Vec<Bucket>,
    queue: Vec<(usize, u128)>,
}

impl Model {
    fn totals(&self) -> PoolTotals {
        PoolTotals {
            shares: self.traders.iter().map(|b| b.shares).sum(),
            usd: self.traders.iter().map(|b| b.usd).sum(),
            carry: 0,
        }
    }
    fn pending_loss(&self) -> u128 {
        self.traders.iter().map(|b| b.usd.unsigned_abs()).sum()
    }
    /// I1-I5 after every step.
    fn check(&self, step: usize) {
        assert!(self.v >= self.m, "I1 at {step}");
        assert!(self.m >= self.f, "I2 at {step}");
        require_floor(
            self.m,
            self.f,
            self.totals(),
            self.pending_loss(),
            self.rate,
        )
        .unwrap_or_else(|e| panic!("I3 at {step}: {e:?}"));
        for b in &self.traders {
            assert!(b.shares >= 0 && b.usd <= 0, "I5 sign at {step}");
            assert!(b.shares == 0 || b.usd == 0, "I5 one field at {step}");
        }
        // The shares the vault holds for nobody (dust, donations) are never
        // negative: the floor above, in share units.
        let backing = i128::from(self.m - self.f) * BS;
        assert!(backing >= self.totals().shares, "free < 0 at {step}");
    }
    fn pay_head(&mut self) {
        while let Some(&(who, owed)) = self.queue.first() {
            let free = shares_value(
                free_shares(
                    self.m,
                    self.f,
                    self.totals(),
                    self.pending_loss(),
                    0,
                    self.rate,
                )
                .unwrap(),
                self.rate,
            )
            .unwrap();
            let pay = free.min(owed);
            if pay == 0 {
                return;
            }
            let (b, _) = self.traders[who]
                .apply(i128::try_from(pay).unwrap(), self.rate)
                .unwrap();
            self.traders[who] = b;
            if pay == owed {
                self.queue.remove(0);
            } else {
                self.queue[0].1 = owed - pay;
                return;
            }
        }
    }
}

/// Thousands of random deposits, fills with fees, payouts,
/// withdrawals, fee sweeps, donations and rate moves up and down: the
/// custody invariants in shares hold after every step.
#[test]
fn random_ledger_keeps_custody_in_shares() {
    for seed in 1..=8u64 {
        let mut r = Rng(0x9E37_79B9_7F4A_7C15 ^ seed);
        let mut w = Model {
            v: 0,
            m: 0,
            f: 0,
            rate: PAR,
            traders: vec![Bucket::default(); 6],
            queue: Vec::new(),
        };
        for step in 0..2_000 {
            match r.below(7) {
                0 => {
                    let t = r.below(6) as usize;
                    let a = 1 + r.below(1_000_000_000);
                    w.v += a;
                    w.m += a;
                    let b = w.traders[t];
                    let (b, _) = Bucket {
                        shares: b.shares + i128::from(a) * BS,
                        usd: b.usd,
                    }
                    .normalise(w.rate)
                    .unwrap();
                    w.traders[t] = b;
                }
                1 | 2 => {
                    let (lo, wi) = (r.below(6) as usize, r.below(6) as usize);
                    if lo == wi {
                        continue;
                    }
                    let l = i128::from(r.below(500_000_000)) * BS / 7;
                    let view = w.traders[lo].view(w.rate).unwrap();
                    let fee = if view > l {
                        (view - l).min(l / 1_000)
                    } else {
                        0
                    };
                    let (b, _) = w.traders[lo].apply(-l, w.rate).unwrap();
                    w.traders[lo] = b;
                    // The fee in whole share atoms (option A), paid from
                    // the loser's shares when it holds them.
                    let atoms = fee_atoms(fee.unsigned_abs(), w.rate).unwrap();
                    let debit = i128::from(atoms) * BS;
                    if w.traders[lo].shares >= debit {
                        w.traders[lo].shares -= debit;
                        w.f += atoms;
                    }
                    w.queue.push((wi, l.unsigned_abs()));
                    w.pay_head();
                }
                3 => {
                    let t = r.below(6) as usize;
                    let b = w.traders[t];
                    let a = r.below(u64::try_from(b.shares / BS).unwrap_or(0) + 1);
                    if a == 0 || b.usd != 0 {
                        continue;
                    }
                    let after = Bucket {
                        shares: b.shares - i128::from(a) * BS,
                        usd: 0,
                    };
                    let mut t2 = w.totals();
                    t2.shares -= i128::from(a) * BS;
                    if require_floor(w.m - a, w.f, t2, w.pending_loss(), w.rate).is_ok() {
                        w.traders[t] = after;
                        w.m -= a;
                        w.v -= a;
                    }
                }
                4 => {
                    w.v -= w.f;
                    w.m -= w.f;
                    w.f = 0;
                }
                5 => w.v += r.below(1_000),
                _ => {
                    // Up to ±3 % per move, kept between 0.5 and 2.
                    let step = w.rate / 33;
                    w.rate = if r.below(2) == 0 {
                        (w.rate + r.below(step)).min(2 * PAR)
                    } else {
                        (w.rate - r.below(step)).max(PAR / 2)
                    };
                    w.pay_head();
                }
            }
            w.check(step);
        }
    }
}

// ---- The payout and fee conversions of the fills and the claim ----

/// One dollar in cash units, unsigned.
const DU: u128 = D as u128;

/// Design §10 example 3: a queued +$105 paid at 1.06 is 99.056603 shares
/// (rounded down), the whole gain leaves the queue, and the sub-unit
/// remainder stays with the pool.
#[test]
fn worked_example_three_gain_payout() {
    let free = 1_000 * DU;
    let p = gain_shares(105 * DU, free, R106).unwrap();
    assert_eq!(p.usd, 105 * DU);
    assert_eq!(p.credit, 99_056_603_773_584);
    assert_eq!(p.cost, p.credit);
    // 99.056603 whole atoms; the loser of §10 ex. 2 paid 99.056604.
    assert_eq!(p.credit / ATOM, 99_056_603);
}

/// Design §10 example 4: a $5 taker fee at 1.05 costs 4.761905 shares to
/// the reserve; a $1 maker rebate pays 0.952380 shares out of it.
#[test]
fn worked_example_four_fees() {
    assert_eq!(fee_atoms(5 * DU, R105).unwrap(), 4_761_905);
    assert_eq!(rebate_atoms(DU, R105).unwrap(), 952_380);
    assert_eq!(
        fee_atoms(5 * DU, R105).unwrap() - rebate_atoms(DU, R105).unwrap(),
        3_809_525
    );
    // At par each is itself.
    assert_eq!(fee_atoms(5 * DU, PAR).unwrap(), 5_000_000);
    assert_eq!(rebate_atoms(DU, PAR).unwrap(), 1_000_000);
}

/// E28: a fee below one atom costs one atom (the reserve receives it); a
/// zero fee and a zero rebate move nothing.
#[test]
fn sub_atom_fee_costs_one_atom_and_zero_moves_nothing() {
    assert_eq!(fee_atoms(1, R105).unwrap(), 1);
    assert_eq!(fee_atoms(0, R105).unwrap(), 0);
    assert_eq!(rebate_atoms(0, R105).unwrap(), 0);
    // A rebate below one atom pays nothing (against the maker).
    assert_eq!(rebate_atoms(ATOM - 1, PAR).unwrap(), 0);
    assert_eq!(rebate_atoms(ATOM, R105).unwrap(), 0);
}

/// E25: a gain above the free shares pays every free share and reduces the
/// queue by their value, rounded down; the rest stays queued.
#[test]
fn partial_payout_reduces_queue_by_value_paid() {
    let free = 10 * DU;
    let p = gain_shares(105 * DU, free, R105).unwrap();
    assert_eq!(p.credit, free);
    assert_eq!(p.usd, 10_500_000_000_000);
    // At par the old budget rule: pay what is free.
    let p = gain_shares(105 * DU, free, PAR).unwrap();
    assert_eq!((p.usd, p.credit), (free, free));
}

/// E27: a one-unit gain at R > 1 is paid in full as zero shares: it
/// leaves the queue and its sub-unit value stays with the pool (kept, it
/// would hold the head of the queue forever).
#[test]
fn one_unit_gain_pays_zero_shares() {
    let p = gain_shares(1, 0, R105).unwrap();
    assert_eq!((p.usd, p.cost, p.credit), (1, 0, 0));
}

/// A partial payment worth nothing pays nothing: one free share unit at a
/// rate below par is worth 0 cash units.
#[test]
fn zero_value_partial_pays_nothing() {
    let below = 950_000_000;
    let p = gain_shares(5, 1, below).unwrap();
    assert_eq!(p, GainPaid::default());
}

/// A USD bucket (an isolated compartment) is paid the gain itself when the
/// shares backing it are free, else the free shares' value.
#[test]
fn gain_into_a_usd_bucket() {
    let p = gain_usd(105 * DU, 1_000 * DU, R105).unwrap();
    assert_eq!((p.usd, p.credit, p.cost), (105 * DU, 105 * DU, 100 * DU));
    let p = gain_usd(105 * DU, 50 * DU, R105).unwrap();
    assert_eq!(p.usd, 52_500_000_000_000);
    assert_eq!(p.credit, p.usd);
    assert!(p.cost <= 50 * DU);
    let p = gain_usd(7, 7, PAR).unwrap();
    assert_eq!((p.usd, p.cost, p.credit), (7, 7, 7));
}

/// A head fee part: paid in full when its whole atoms are free; otherwise
/// the most whole USD atoms the free whole atoms can pay, and the reserve
/// receives exactly their atoms. At par this is the old budget rule
/// (`budget - budget % atom`).
#[test]
fn fee_part_partial() {
    let fee = 5 * DU;
    let full = fee_payable(fee, 10 * DU, R105).unwrap();
    assert_eq!(
        full,
        FeePaid {
            usd: fee,
            atoms: 4_761_905
        }
    );
    // 3 free shares (3,000,000 atoms) pay floor(3 × 1.05) = 3.15 USD.
    let part = fee_payable(fee, 3 * DU + 5, R105).unwrap();
    assert_eq!(part.usd, 3_150_000 * ATOM);
    assert_eq!(part.atoms, 3_000_000);
    let par = fee_payable(fee, 3 * DU + 5, PAR).unwrap();
    assert_eq!(
        par,
        FeePaid {
            usd: 3 * DU,
            atoms: 3_000_000
        }
    );
    // Less than one free atom pays nothing.
    assert_eq!(
        fee_payable(fee, ATOM - 1, R105).unwrap(),
        FeePaid::default()
    );
}

/// The whole atoms a bucket can spend keep its value, carry included, at
/// or above zero; at par they are the old whole atoms of the balance.
#[test]
fn spendable_atoms_respect_carry_and_loss() {
    let b = shares(5 * BS);
    assert_eq!(b.spendable_atoms(0, PAR).unwrap(), 5);
    // A negative carry costs the last atom when nothing else is left.
    assert_eq!(b.spendable_atoms(-1, PAR).unwrap(), 4);
    assert_eq!(shares(5 * BS + 1).spendable_atoms(-1, PAR).unwrap(), 5);
    assert_eq!(b.spendable_atoms(1, PAR).unwrap(), 5);
    // At 1.05 one share unit is worth one cash unit, so it covers the carry.
    assert_eq!(shares(5 * BS + 1).spendable_atoms(-1, R105).unwrap(), 5);
    // Shares beside a loss keep what the loss needs.
    let mixed = Bucket {
        shares: 10 * BS,
        usd: -(2 * BS),
    };
    assert_eq!(mixed.spendable_atoms(0, PAR).unwrap(), 8);
    assert_eq!(
        Bucket { shares: 0, usd: -5 }
            .spendable_atoms(0, R105)
            .unwrap(),
        0
    );
}

proptest! {
    /// At par the spendable atoms are exactly the old whole atoms of the
    /// par balance with its carry.
    #[test]
    fn spendable_atoms_at_par_match_whole_atoms(
        held in 0i128..1_000_000_000_000_000,
        carry in -(BS - 1)..BS,
    ) {
        let old = (held * BS + carry).max(0) / (BS * BS);
        prop_assert_eq!(i128::from(shares(held).spendable_atoms(carry, PAR).unwrap()), old);
    }

    /// Paying the spendable atoms never takes the value below zero, and one
    /// atom more would.
    #[test]
    fn spendable_atoms_are_the_most_payable(
        held in 0i128..1_000_000_000_000_000,
        loss in 0i128..1_000_000_000_000,
        carry in -(BS - 1)..BS,
        rate in 500_000_000u64..2_000_000_000,
    ) {
        let b = Bucket { shares: held, usd: -loss };
        let a = i128::from(b.spendable_atoms(carry, rate).unwrap());
        let value = |left: i128| -> i128 {
            (-loss + i128::try_from(rate::shares_to_usd_floor(left as u128, rate).unwrap()).unwrap()) * BS + carry
        };
        prop_assert!(a * BS <= held);
        prop_assert!(value(held - a * BS) >= 0 || a == 0);
        if (a + 1) * BS <= held {
            prop_assert!(value(held - (a + 1) * BS) < 0);
        }
    }

    /// The USD atoms `atoms` whole share atoms can pay cost at most those
    /// atoms, and one USD atom more would cost more.
    #[test]
    fn payable_usd_is_the_most_a_payment_covers(
        atoms in 0u64..1_000_000_000_000,
        rate in 500_000_000u64..2_000_000_000,
    ) {
        let p = payable_usd(atoms, rate).unwrap();
        prop_assert_eq!(p % ATOM, 0);
        prop_assert!(fee_atoms(p, rate).unwrap() <= atoms);
        prop_assert!(fee_atoms(p + ATOM, rate).unwrap() > atoms);
    }

    /// A gain payout never costs more free shares than are free, never
    /// credits more value than it clears from the queue, and clears the
    /// whole gain only when every share it needs is free.
    #[test]
    fn gain_payouts_stay_within_free_and_value(
        gain in 0u128..1_000_000_000_000_000_000,
        free in 0u128..1_000_000_000_000_000_000,
        rate in 500_000_000u64..2_000_000_000,
    ) {
        let p = gain_shares(gain, free, rate).unwrap();
        prop_assert!(p.cost <= free && p.credit == p.cost && p.usd <= gain);
        prop_assert!(rate::shares_to_usd_floor(p.credit, rate).unwrap() <= p.usd);
        if p.usd < gain {
            prop_assert!(p.usd == 0 || p.credit == free);
        }
        let u = gain_usd(gain, free, rate).unwrap();
        prop_assert!(u.cost <= free && u.credit == u.usd && u.usd <= gain);
        // The credit is backed: the shares it claims are at most its cost.
        prop_assert!(rate::usd_to_shares_ceil(u.credit, rate).unwrap() <= u.cost);
    }

    /// A fee part never costs more whole atoms than are free, and the
    /// reserve's atoms are worth at least the USD cleared.
    #[test]
    fn fee_part_within_free(
        fee_atoms_usd in 0u128..1_000_000_000_000,
        free in 0u128..1_000_000_000_000_000_000,
        rate in 500_000_000u64..2_000_000_000,
    ) {
        let fee = fee_atoms_usd * ATOM;
        let p = fee_payable(fee, free, rate).unwrap();
        prop_assert!(u128::from(p.atoms) * ATOM <= free || p.usd == fee && p.atoms == 0);
        prop_assert!(p.usd <= fee && p.usd % ATOM == 0);
        prop_assert!(rate::shares_to_usd_floor(u128::from(p.atoms) * ATOM, rate).unwrap() >= p.usd);
    }
}

// ---- The compartment (USD) side of a fee and a rebate ----

/// Boundaries of the USD value of whole atoms and of the atoms a USD
/// balance can spend: zero, one atom, the largest atom count.
#[test]
fn atom_values_and_usd_spendable_atoms_at_the_boundaries() {
    for rate in [PAR, R105, 950_000_000] {
        assert_eq!(atoms_value_ceil(0, rate).unwrap(), 0);
        assert_eq!(atoms_value_floor(0, rate).unwrap(), 0);
        assert_eq!(usd_spendable_atoms(0, rate).unwrap(), 0);
        // One unit short of one atom's value buys nothing.
        let one = atoms_value_ceil(1, rate).unwrap();
        assert_eq!(usd_spendable_atoms(one - 1, rate).unwrap(), 0);
        assert_eq!(usd_spendable_atoms(one, rate).unwrap(), 1);
    }
    // One atom at 1.05 is worth exactly 1.05 USD atoms; at 0.95, 0.95.
    assert_eq!(atoms_value_ceil(1, R105).unwrap(), 1_050_000);
    assert_eq!(atoms_value_floor(1, R105).unwrap(), 1_050_000);
    assert_eq!(atoms_value_ceil(1, 950_000_000).unwrap(), 950_000);
    // A value that is not whole: 1 atom at 1.0000000005 rounds each way.
    let odd = 1_000_000_001;
    assert_eq!(atoms_value_ceil(1, odd).unwrap(), 1_000_001);
    assert_eq!(atoms_value_floor(1, odd).unwrap(), 1_000_000);
    // The largest atom count values without overflow at 2.0.
    let max = u128::from(u64::MAX) * ATOM;
    assert_eq!(atoms_value_floor(u64::MAX, 2_000_000_000).unwrap(), 2 * max);
    assert_eq!(atoms_value_ceil(u64::MAX, PAR).unwrap(), max);
    assert_eq!(usd_spendable_atoms(max, PAR).unwrap(), u64::MAX);
    // More atoms than a u64 holds are refused, not truncated.
    assert_eq!(
        code(usd_spendable_atoms(max + ATOM, PAR).unwrap_err()),
        overflow_code()
    );
}

proptest! {
    /// A USD balance never spends more atoms than it can pay for:
    /// `atoms_value_ceil(usd_spendable_atoms(u)) <= u`, and one atom more
    /// would cost more than it holds.
    #[test]
    fn usd_spendable_atoms_are_the_most_payable(
        units in 0u128..1_000_000_000_000_000_000_000,
        rate in 500_000_000u64..2_000_000_000,
    ) {
        let a = usd_spendable_atoms(units, rate).unwrap();
        prop_assert!(atoms_value_ceil(a, rate).unwrap() <= units);
        prop_assert!(atoms_value_ceil(a + 1, rate).unwrap() > units);
        prop_assert!(atoms_value_floor(a, rate).unwrap() <= atoms_value_ceil(a, rate).unwrap());
    }

    /// The fee a compartment pays covers the fee (the atoms are worth at
    /// least the fee), and a rebate it receives is worth at most the rebate.
    #[test]
    fn compartment_fee_and_rebate_round_against_the_trader(
        usd_atoms in 0u128..1_000_000_000_000,
        rate in 500_000_000u64..2_000_000_000,
    ) {
        let usd = usd_atoms * ATOM;
        let fee = fee_atoms(usd, rate).unwrap();
        prop_assert!(atoms_value_ceil(fee, rate).unwrap() >= usd);
        let rebate = rebate_atoms(usd, rate).unwrap();
        prop_assert!(atoms_value_floor(rebate, rate).unwrap() <= usd);
    }
}

// ── The copy residual booked at close ──

/// The USD a residual booking consumes: the atoms' value rounded down,
/// never more than the candidate; the identity at par.
#[test]
fn residual_booked_usd_rounds_down_within_the_candidate() {
    let atom = BS as u128;
    // Par: whole atoms are their own value.
    assert_eq!(residual_booked_usd(3, 4 * atom, PAR).unwrap(), 3 * atom);
    // 1.05: 3 atoms are worth 3.15 USD atoms.
    assert_eq!(
        residual_booked_usd(3, 4 * atom, R105).unwrap(),
        3 * atom + 15 * atom / 100
    );
    // 0.95 rounds down: 3 atoms are worth 2.85 USD atoms.
    assert_eq!(
        residual_booked_usd(3, 4 * atom, 950_000_000).unwrap(),
        2 * atom + 85 * atom / 100
    );
    // Never more than the candidate (a candidate just under the value).
    assert_eq!(residual_booked_usd(1, atom, R105).unwrap(), atom);
    assert_eq!(residual_booked_usd(0, 4 * atom, R105).unwrap(), 0);
    // The largest booking still converts within u128 (no wrap, no panic).
    let max = u128::from(u64::MAX) * atom;
    assert_eq!(
        residual_booked_usd(u64::MAX, u128::MAX, R105).unwrap(),
        max + max / 20
    );
}

/// The rounding shapes of a close: a candidate worth less than one atom
/// books nothing; exactly one atom's worth books one; a short slack bounds
/// the booking.
#[test]
fn residual_close_rounding_shapes() {
    let atom = BS as u128;
    let t = totals(0, 0);
    // 0.9 USD atom at 1.05 is 0.857 share atom: nothing whole to book.
    let small = 9 * atom / 10;
    assert_eq!(
        residual_bookable(100, 0, t, 0, 0, small, 0, small, R105).unwrap(),
        0
    );
    // Exactly one atom's value at 1.05 (1.05 USD atoms): one atom, and the
    // booking consumes all of it.
    let one = atom + 5 * atom / 100;
    assert_eq!(
        residual_bookable(100, 0, t, 0, 0, one, 0, one, R105).unwrap(),
        1
    );
    assert_eq!(residual_booked_usd(1, one, R105).unwrap(), one);
    // Slack of 2 atoms bounds a 10-atom candidate.
    let ten = 10 * atom;
    assert_eq!(
        residual_bookable(2, 0, t, 0, 0, ten, 0, ten, R105).unwrap(),
        2
    );
}

proptest! {
    /// A close never books more than the candidate is worth, the ledger
    /// reduction never exceeds the candidate (so `open_residual` and
    /// `closed_residual` never go below zero at any rate), and at par the
    /// reduction is the booked atoms exactly.
    #[test]
    fn close_never_books_more_than_the_candidate(
        candidate in 0u128..1_000_000_000_000_000_000_000,
        other in 0u128..1_000_000_000_000_000_000,
        mirror in 0u64..10_000_000_000_000,
        rate in 500_000_000u64..2_000_000_000,
    ) {
        let open = candidate + other;
        let t = totals(0, 0);
        let atoms = residual_bookable(mirror, 0, t, 0, 0, open, 0, candidate, rate).unwrap();
        let used = residual_booked_usd(atoms, candidate, rate).unwrap();
        prop_assert!(used <= candidate);
        prop_assert!(u128::from(atoms) * ATOM <= rate::usd_to_shares_floor(candidate, rate).unwrap());
        // The booked atoms are worth at least the USD released.
        prop_assert!(rate::shares_to_usd_floor(u128::from(atoms) * ATOM, rate).unwrap() >= used);
        let par = residual_bookable(mirror, 0, t, 0, 0, open, 0, candidate, PAR).unwrap();
        prop_assert_eq!(residual_booked_usd(par, candidate, PAR).unwrap(), u128::from(par) * ATOM);
    }
}

/// What a close keeps of a residual's remainder: the USD its shares cover
/// at the rate (rounded down) with the shares backing it (rounded up, at
/// most those left); the rest is released.
#[test]
fn residual_kept_holds_only_what_the_shares_cover() {
    let atom = ATOM;
    // Shares cover all of it: nothing released, the surplus not kept.
    assert_eq!(
        residual_kept(820_000, 809_523, R106).unwrap(),
        (820_000, 773_585, 0)
    );
    // A fall: the uncovered USD is released.
    assert_eq!(
        residual_kept(1_150_000, 809_523, 950_000_000).unwrap(),
        (769_046, 809_523, 380_954)
    );
    assert_eq!(residual_kept(0, 5 * atom, R105).unwrap(), (0, 0, 0));
    assert_eq!(residual_kept(5 * atom, 0, R105).unwrap(), (0, 0, 5 * atom));
    assert_eq!(residual_kept(3, 3, PAR).unwrap(), (3, 3, 0));
}

/// `residual_collected`: 0 for no change at any rate (0 included), a rise
/// rounded down, a fall rounded up, too large a change refused.
#[test]
fn residual_collected_rounds_against_the_reserve() {
    assert_eq!(residual_collected(0, 0).unwrap(), 0);
    assert_eq!(residual_collected(1, R105).unwrap(), 0);
    assert_eq!(residual_collected(-1, R105).unwrap(), -1);
    assert_eq!(residual_collected(105, R105).unwrap(), 100);
    assert_eq!(residual_collected(-105, R105).unwrap(), -100);
    assert_eq!(residual_collected(-106, R105).unwrap(), -101);
    assert_eq!(
        residual_collected(i128::MIN + 1, PAR).unwrap(),
        i128::MIN + 1
    );
    assert_eq!(
        code(residual_collected(1, 0).unwrap_err()),
        share_conversion()
    );
}

/// The atom pair: whole atoms to share (cash) units and back, rounding
/// down, at the `u64` edges.
#[test]
fn atom_pair_round_trips() {
    assert_eq!(atom_units(0), 0);
    assert_eq!(atom_units(1), ATOM);
    assert_eq!(atom_units(u64::MAX), u128::from(u64::MAX) * ATOM);
    for a in [0, 1, 7, u64::MAX] {
        assert_eq!(whole_atoms(atom_units(a)).unwrap(), a);
    }
    assert_eq!(whole_atoms(ATOM - 1).unwrap(), 0);
    assert_eq!(whole_atoms(2 * ATOM - 1).unwrap(), 1);
    assert_eq!(
        whole_atoms(atom_units(u64::MAX) + ATOM).unwrap_err(),
        error!(crate::errors::VegaError::MathOverflow)
    );
}

/// `atoms_value`: whole USD atoms of share atoms at a rate, rounded down.
#[test]
fn atoms_value_is_whole_usd_atoms_rounded_down() {
    const PAR: u64 = 1_000_000_000;
    assert_eq!(atoms_value(0, PAR).unwrap(), 0);
    assert_eq!(atoms_value(1_000, PAR).unwrap(), 1_000, "par");
    assert_eq!(atoms_value(1_000, 1_050_000_000).unwrap(), 1_050);
    // 3 x 0.95 = 2.85 USD atoms: 2.
    assert_eq!(atoms_value(3, 950_000_000).unwrap(), 2);
    // 7 x 1.000000001 = 7.000000007: 7.
    assert_eq!(atoms_value(7, PAR + 1).unwrap(), 7);
    assert_eq!(atoms_value(u64::MAX, PAR).unwrap(), u64::MAX);
    assert_eq!(
        atoms_value(u64::MAX, 2 * PAR).unwrap_err(),
        error!(crate::errors::VegaError::MathOverflow)
    );
}
