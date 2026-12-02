//! Code-size helper (no behaviour change): one std sort body per element
//! type instead of one per (element type, comparator closure). Each method calls the std sort
//! of the same name (`sort`/`sort_by`/... -> std stable sort, `sort_unstable*` -> std unstable
//! sort) with exactly the comparison std itself builds (`T::lt`, `compare(a, b) == Less`,
//! `f(a).lt(&f(b))`), reached through one `&mut dyn FnMut` per call. Same algorithm, same
//! comparisons in the same order, same key-function calls, same allocation, same result.
use core::cmp::Ordering;

#[inline(never)]
fn stable<T>(v: &mut [T], is_less: &mut dyn FnMut(&T, &T) -> bool) {
    v.sort_by(|a, b| {
        if is_less(a, b) {
            Ordering::Less
        } else {
            Ordering::Greater
        }
    })
}

pub(crate) trait SSort<T> {
    fn ssort(&mut self)
    where
        T: Ord;
    fn ssort_by_key<K: Ord, F: FnMut(&T) -> K>(&mut self, f: F);
}

impl<T> SSort<T> for [T] {
    #[inline]
    fn ssort(&mut self)
    where
        T: Ord,
    {
        stable(self, &mut |a: &T, b: &T| a.lt(b))
    }

    #[inline]
    fn ssort_by_key<K: Ord, F: FnMut(&T) -> K>(&mut self, mut f: F) {
        stable(self, &mut |a: &T, b: &T| f(a).lt(&f(b)))
    }
}
