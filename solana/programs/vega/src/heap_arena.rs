//! The program heap arena
//! behind the `heap` global allocator in lib.rs, as pure functions over an arena base so
//! the host tests (the `tests` module below) exercise exactly the code the SBF program runs.
//!
//! Bump allocator with two additions, so dropped large temporaries stop counting against the
//! heap frame while every identity-keyed address keeps bump semantics:
//! 1. `dealloc` moves the cursor back only when the freed block is the topmost block AND larger
//!    than `RECLAIM_MIN` (64 B). Every identity-keyed allocation in the program is an `AccountInfo`
//!    `Rc` cell of <= 64 B (pinned by the census test in the `tests` module below), so the cursor never
//!    falls below the end of one and its address is never reissued during the invocation.
//! 2. `realloc` of the topmost live block resizes it in place (same address, bytes kept).
//!
//! Everything else (alignment, frame bound, null on exhaustion, cursor at the arena base) is the
//! original lib.rs bump allocator.
#![cfg_attr(
    any(not(target_os = "solana"), feature = "no-entrypoint"),
    allow(dead_code)
)]

/// Width of the cursor stored at the arena base.
pub(crate) const CURSOR_SIZE: u64 = core::mem::size_of::<u64>() as u64;
/// A dead block is reclaimed only when it is the topmost block and larger than this.
pub(crate) const RECLAIM_MIN: u64 = 64;

/// POINTER CONSTRUCTION IS THE LOAD-BEARING PART (kept from the original lib.rs allocator, fixed
/// 2026-07-30, 2nd pass). A `u64 as *mut _` cast TRUNCATES to the target pointer width. Typing the
/// constant as u64 does NOT prevent that -- the truncation happens AT THE CAST. Go through usize
/// (the target pointer width) explicitly so the value that becomes a pointer is never silently
/// narrowed by an implicit cast; null when it does not fit.
#[inline]
fn to_ptr<T>(addr: u64) -> *mut T {
    usize::try_from(addr)
        .map(|a| a as *mut T)
        .unwrap_or(core::ptr::null_mut())
}

#[inline]
fn cursor(base: u64) -> *mut u64 {
    to_ptr(base)
}

/// # Safety
/// `base..base + frame` is a zero-initialised, 8-aligned arena exclusively owned by the caller.
#[inline]
pub(crate) unsafe fn alloc(base: u64, frame: u64, size: usize, align: usize) -> *mut u8 {
    let pos_ptr = cursor(base);
    if pos_ptr.is_null() {
        return core::ptr::null_mut();
    }
    let mut pos: u64 = *pos_ptr;
    if pos == 0 {
        pos = base + CURSOR_SIZE;
    }
    // No wrap, so this equals the original's two `checked_add`s: pos <= base + frame (< 2^35 on SBF, the arena
    // address on host), `Layout` guarantees align <= 2^62 and size <= isize::MAX, hence pos + mask < 2^63
    // and start + size < 2^64. Pinned by heap_arena_boundary_layouts_match_the_original.
    let mask = (align as u64).max(CURSOR_SIZE) - 1;
    let start = pos.wrapping_add(mask) & !mask;
    let end = start.wrapping_add(size as u64);
    if end > base + frame {
        return core::ptr::null_mut();
    }
    *pos_ptr = end;
    to_ptr(start)
}

/// # Safety
/// `ptr`/`size` describe a live block previously returned by `alloc`/`realloc` on this arena
/// (so `ptr + size <= base + frame`: no wrap).
#[inline]
pub(crate) unsafe fn dealloc(base: u64, ptr: *mut u8, size: usize) {
    if size as u64 > RECLAIM_MIN {
        let pos_ptr = cursor(base);
        if !pos_ptr.is_null() && (ptr as u64).wrapping_add(size as u64) == *pos_ptr {
            *pos_ptr = ptr as u64;
        }
    }
}

/// # Safety
/// As `dealloc`, `align` is the block's alignment, and `new_size <= isize::MAX` (`GlobalAlloc::realloc`).
#[inline]
pub(crate) unsafe fn realloc(
    base: u64,
    frame: u64,
    ptr: *mut u8,
    size: usize,
    align: usize,
    new_size: usize,
) -> *mut u8 {
    let pos_ptr = cursor(base);
    if pos_ptr.is_null() {
        return core::ptr::null_mut();
    }
    let start = ptr as u64;
    if start.wrapping_add(size as u64) == *pos_ptr {
        // start < 2^62 and new_size <= isize::MAX: no wrap.
        let end = start.wrapping_add(new_size as u64);
        if end > base + frame {
            return core::ptr::null_mut();
        }
        *pos_ptr = end;
        return ptr;
    }
    let n = alloc(base, frame, new_size, align);
    if !n.is_null() {
        core::ptr::copy_nonoverlapping(ptr, n, size.min(new_size));
    }
    n
}

#[cfg(test)]
mod tests {
    //! Host tests of the program heap
    //! arena (`heap_arena.rs`), the exact functions the SBF global allocator delegates to.
    //!
    //! Contract (bump semantics kept for identity; dropped large temporaries count):
    //! 1. With no frees, every address equals the original bump allocator's.
    //! 2. A dead block is reclaimed only when it is the topmost block AND larger than
    //!    `RECLAIM_MIN` (64 B). The cursor therefore never falls below the end of any block of
    //!    <= 64 B ever handed out, so such an address range is never reissued. Every
    //!    identity-keyed allocation in the program (the `Rc` cells of an `AccountInfo`, compared by
    //!    `Rc::as_ptr` / `Rc::ptr_eq` in the memos and alias checks) is <= 64 B (pinned below).
    //! 3. The topmost live block is resized in place by `realloc` (same address, same bytes).
    //! 4. Out of frame: null, arena unchanged (same as the original).
    use crate::heap_arena::{self, CURSOR_SIZE, RECLAIM_MIN};
    use std::cell::{Cell, RefCell};

    const FRAME: u64 = 256 * 1024;

    struct Arena {
        words: Vec<u64>,
    }

    impl Arena {
        fn new() -> Self {
            Self {
                words: vec![0; (FRAME / 8) as usize],
            }
        }

        fn base(&self) -> u64 {
            self.words.as_ptr() as u64
        }

        fn cursor(&self) -> u64 {
            self.words[0]
        }
    }

    #[derive(Clone, Copy)]
    struct Ops {
        alloc: unsafe fn(u64, u64, usize, usize) -> *mut u8,
        dealloc: unsafe fn(u64, *mut u8, usize),
        realloc: unsafe fn(u64, u64, *mut u8, usize, usize, usize) -> *mut u8,
    }

    const REAL: Ops = Ops {
        alloc: heap_arena::alloc,
        dealloc: heap_arena::dealloc,
        realloc: heap_arena::realloc,
    };

    /// The original lib.rs bump allocator (dealloc no-op; realloc = alloc + copy), verbatim arithmetic.
    unsafe fn bump_alloc(base: u64, frame: u64, size: usize, align: usize) -> *mut u8 {
        let p = base as usize as *mut u64;
        let mut pos = *p;
        if pos == 0 {
            pos = base + CURSOR_SIZE;
        }
        let align = (align as u64).max(CURSOR_SIZE);
        let Some(start) = pos.checked_add(align - 1) else {
            return std::ptr::null_mut();
        };
        let start = start & !(align - 1);
        let Some(end) = start.checked_add(size as u64) else {
            return std::ptr::null_mut();
        };
        if end > base + frame {
            return std::ptr::null_mut();
        }
        *p = end;
        start as usize as *mut u8
    }

    fn lcg(seed: &mut u64) -> u64 {
        *seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        *seed >> 17
    }

    /// Randomised op stream; returns Err(description) on the first contract violation.
    /// Identity blocks model the program's identity-keyed allocations (`Rc` boxes): fresh `alloc`s of
    /// <= RECLAIM_MIN bytes that are never resized. No later block may overlap one, live or dead.
    fn contract(ops: Ops, seed0: u64, steps: usize) -> Result<(), String> {
        let a = Arena::new();
        let base = a.base();
        let mut seed = seed0;
        // (start, size, align, fill, live, identity)
        let mut blocks: Vec<(u64, usize, usize, u8, bool, bool)> = vec![];
        let check_new = |blocks: &Vec<(u64, usize, usize, u8, bool, bool)>,
                         own: usize,
                         p: u64,
                         n: usize,
                         al: usize|
         -> Result<(), String> {
            if p % (al.max(8) as u64) != 0 || p < base + CURSOR_SIZE || p + n as u64 > base + FRAME
            {
                return Err(format!("bad block {p:#x}+{n}"));
            }
            for (i, (s, m, _, _, live, ident)) in blocks.iter().enumerate() {
                if i != own && (*live || *ident) && p < s + *m as u64 && *s < p + n as u64 {
                    return Err(format!(
                        "{p:#x}+{n} overlaps {} block {s:#x}+{m}",
                        if *live { "live" } else { "dead identity" }
                    ));
                }
            }
            Ok(())
        };
        for step in 0..steps {
            let r = lcg(&mut seed);
            let live: Vec<usize> = (0..blocks.len()).filter(|i| blocks[*i].4).collect();
            unsafe {
                if !live.is_empty() && r % 5 == 0 {
                    // free: mostly the topmost live block (drop order of temporaries), sometimes any
                    let i = if r % 3 == 0 {
                        live[(r as usize / 7) % live.len()]
                    } else {
                        *live.last().unwrap()
                    };
                    let (s, n, _, v, _, _) = blocks[i];
                    if !std::slice::from_raw_parts(s as *const u8, n)
                        .iter()
                        .all(|x| *x == v)
                    {
                        return Err(format!("step {step}: live bytes clobbered at {s:#x}"));
                    }
                    (ops.dealloc)(base, s as *mut u8, n);
                    blocks[i].4 = false;
                } else if !live.is_empty() && r % 5 == 1 {
                    let i = if r % 2 == 0 {
                        *live.last().unwrap()
                    } else {
                        live[(r as usize / 11) % live.len()]
                    };
                    let (s, n, al, v, _, _) = blocks[i];
                    let m = ((r >> 9) % 600 + 1) as usize;
                    let q = (ops.realloc)(base, FRAME, s as *mut u8, n, al, m);
                    if q.is_null() {
                        continue;
                    }
                    let q = q as u64;
                    // A resized block was never an identity block (`Rc` boxes are never resized).
                    blocks[i].4 = false;
                    blocks[i].5 = false;
                    check_new(&blocks, i, q, m, al)
                        .map_err(|e| format!("step {step} realloc: {e}"))?;
                    if !std::slice::from_raw_parts(q as *const u8, n.min(m))
                        .iter()
                        .all(|x| *x == v)
                    {
                        return Err(format!("step {step}: realloc lost bytes"));
                    }
                    std::ptr::write_bytes(q as *mut u8, v, m);
                    blocks.push((q, m, al, v, true, false));
                } else {
                    let n = if r % 4 == 0 {
                        ((r >> 5) % 64 + 1) as usize
                    } else {
                        ((r >> 5) % 900 + 1) as usize
                    };
                    let al = 1usize << ((r >> 13) % 5);
                    let p = (ops.alloc)(base, FRAME, n, al);
                    if p.is_null() {
                        break;
                    }
                    let p = p as u64;
                    check_new(&blocks, usize::MAX, p, n, al)
                        .map_err(|e| format!("step {step} alloc: {e}"))?;
                    let v = (step % 251) as u8;
                    std::ptr::write_bytes(p as *mut u8, v, n);
                    blocks.push((p, n, al, v, true, n as u64 <= RECLAIM_MIN));
                }
            }
        }
        Ok(())
    }

    // ---- (1) bump identity with no frees ----
    /// M2PUB24 (droppable; SUPERVISOR_REQUEST_M2PUB24_HEAP_ARENA_TESTS): both allocators run on the SAME
    /// arena from the same cursor each step, as in `heap_arena_boundary_layouts_match_the_original`.
    /// Two separate `Vec<u64>` arenas are only 8/16-aligned by the host malloc, so for align > 16 their
    /// base-relative offsets differ whenever the two bases differ mod 64 (seen on GCP: left 32 right 16).
    #[test]
    fn heap_arena_matches_original_bump_addresses_without_frees() {
        let mut a = Arena::new();
        let mut seed = 7;
        for _ in 0..3000 {
            let r = lcg(&mut seed);
            let n = ((r >> 3) % 700) as usize;
            let al = 1usize << ((r >> 11) % 7);
            unsafe {
                let c0 = a.cursor();
                let p = heap_arena::alloc(a.base(), FRAME, n, al);
                let c1 = a.cursor();
                a.words[0] = c0;
                let q = bump_alloc(a.base(), FRAME, n, al);
                assert_eq!(p.is_null(), q.is_null());
                if p.is_null() {
                    break;
                }
                assert_eq!(p as u64 - a.base(), q as u64 - a.base());
                assert_eq!(c1, a.cursor());
            }
        }
    }

    // ---- (2) reclaim rule ----
    #[test]
    fn heap_arena_reclaims_dead_top_block_larger_than_64() {
        let a = Arena::new();
        unsafe {
            let keep = heap_arena::alloc(a.base(), FRAME, 40, 8);
            let tmp = heap_arena::alloc(a.base(), FRAME, 4096, 8);
            heap_arena::dealloc(a.base(), tmp, 4096);
            assert_eq!(
                a.cursor(),
                tmp as u64,
                "a dropped 4 KiB temporary on top is released"
            );
            let next = heap_arena::alloc(a.base(), FRAME, 100, 8);
            assert_eq!(next, tmp);
            assert!(keep < next);
        }
    }

    // Pins the reclaim boundary: a 64 B block (identity-cell size) is never released, while a
    // 65 B block on top is.
    #[test]
    fn heap_arena_threshold_is_exactly_64_bytes() {
        let a = Arena::new();
        unsafe {
            let p = heap_arena::alloc(a.base(), FRAME, 64, 8);
            let end = a.cursor();
            heap_arena::dealloc(a.base(), p, 64);
            assert_eq!(a.cursor(), end, "a 64 B block is never reclaimed");
            let q = heap_arena::alloc(a.base(), FRAME, 65, 8);
            heap_arena::dealloc(a.base(), q, 65);
            assert_eq!(a.cursor(), end, "a 65 B top block is reclaimed");
        }
    }

    // Freeing a block below the top is a no-op, so no later allocation overlaps the blocks above.
    #[test]
    fn heap_arena_never_reclaims_a_non_top_block() {
        let a = Arena::new();
        unsafe {
            let x = heap_arena::alloc(a.base(), FRAME, 1000, 8);
            let y = heap_arena::alloc(a.base(), FRAME, 1000, 8);
            let end = a.cursor();
            heap_arena::dealloc(a.base(), x, 1000);
            assert_eq!(a.cursor(), end);
            let z = heap_arena::alloc(a.base(), FRAME, 8, 8);
            assert!(z as u64 >= y as u64 + 1000);
        }
    }

    #[test]
    fn heap_arena_small_dead_block_is_a_floor_for_later_reclaims() {
        let a = Arena::new();
        unsafe {
            let big = heap_arena::alloc(a.base(), FRAME, 2000, 8);
            let small = heap_arena::alloc(a.base(), FRAME, 40, 8);
            heap_arena::dealloc(a.base(), small, 40);
            heap_arena::dealloc(a.base(), big, 2000);
            // `big` is no longer the top block (the dead small block sits above it): nothing moves.
            assert_eq!(a.cursor(), small as u64 + 40);
            let again = heap_arena::alloc(a.base(), FRAME, 40, 8);
            assert_ne!(again, small, "a small block's address is never reissued");
        }
    }

    /// Every identity-keyed allocation (the `Rc` cells inside `AccountInfo`) is <= RECLAIM_MIN,
    /// so its address is never reissued while the invocation runs.
    #[test]
    fn heap_arena_account_identity_cells_are_never_reclaimable() {
        #[repr(C)]
        struct RcBox<T> {
            strong: Cell<usize>,
            weak: Cell<usize>,
            value: T,
        }
        let data = std::mem::size_of::<RcBox<RefCell<&mut [u8]>>>() as u64;
        let lamports = std::mem::size_of::<RcBox<RefCell<&mut u64>>>() as u64;
        assert!(
            data <= RECLAIM_MIN && lamports <= RECLAIM_MIN,
            "data {data} lamports {lamports}"
        );
        let fields: std::rc::Rc<RefCell<&mut u64>> =
            std::rc::Rc::new(RefCell::new(Box::leak(Box::new(0u64))));
        assert_eq!(std::mem::size_of_val(&*fields) as u64 + 16, lamports);
    }

    // ---- (3) in-place realloc of the topmost live block ----
    #[test]
    fn heap_arena_grows_and_shrinks_top_block_in_place() {
        let a = Arena::new();
        unsafe {
            let p = heap_arena::alloc(a.base(), FRAME, 16, 8);
            for i in 0..16 {
                *p.add(i) = i as u8;
            }
            let q = heap_arena::realloc(a.base(), FRAME, p, 16, 8, 4010);
            assert_eq!(q, p, "Vec regrowth on top does not copy");
            assert_eq!(a.cursor(), p as u64 + 4010);
            assert!((0..16).all(|i| *q.add(i) == i as u8));
            let r = heap_arena::realloc(a.base(), FRAME, q, 4010, 8, 32);
            assert_eq!(r, p);
            assert_eq!(a.cursor(), p as u64 + 32);
        }
    }

    #[test]
    fn heap_arena_realloc_below_top_copies_like_the_original() {
        let a = Arena::new();
        unsafe {
            let p = heap_arena::alloc(a.base(), FRAME, 100, 8);
            std::ptr::write_bytes(p, 0xAB, 100);
            let _above = heap_arena::alloc(a.base(), FRAME, 8, 8);
            let q = heap_arena::realloc(a.base(), FRAME, p, 100, 8, 300);
            assert!(q as u64 > p as u64);
            assert!((0..100).all(|i| *q.add(i) == 0xAB));
        }
    }

    /// Vec doubling on top: the peak is the final capacity, not the sum of every generation.
    #[test]
    fn heap_arena_regrowth_peak_is_final_size() {
        let a = Arena::new();
        unsafe {
            let mut cap = 8usize;
            let mut p = heap_arena::alloc(a.base(), FRAME, cap, 8);
            while cap < 4096 {
                p = heap_arena::realloc(a.base(), FRAME, p, cap, 8, cap * 2);
                cap *= 2;
            }
            assert_eq!(a.cursor() - a.base(), CURSOR_SIZE + 4096);
        }
    }

    // ---- (4) out of frame ----
    /// Every valid `Layout` (size rounded up to align <= isize::MAX) gets the original allocator's answer,
    /// including sizes and alignments at the overflow boundary: same pointer, same cursor; null leaves the
    /// arena unchanged. Both allocators run on the SAME arena from the same cursor (absolute alignment
    /// depends on the arena base, so two arenas are not comparable).
    #[test]
    fn heap_arena_boundary_layouts_match_the_original() {
        let mut a = Arena::new();
        unsafe {
            let _ = heap_arena::alloc(a.base(), FRAME, 24, 8);
            let max = isize::MAX as usize;
            for shift in [0u32, 3, 12, 20, 32, 48, 62] {
                let align = 1usize << shift;
                for size in [
                    0,
                    1,
                    FRAME as usize,
                    max - (align - 1),
                    (max - (align - 1)) & !(align - 1),
                ] {
                    if std::alloc::Layout::from_size_align(size, align).is_err() {
                        continue;
                    }
                    let c0 = a.cursor();
                    let p = heap_arena::alloc(a.base(), FRAME, size, align);
                    let c1 = a.cursor();
                    a.words[0] = c0;
                    let q = bump_alloc(a.base(), FRAME, size, align);
                    assert_eq!((p, c1), (q, a.cursor()), "size {size} align {align}");
                    if p.is_null() {
                        assert_eq!(c1, c0);
                    }
                    a.words[0] = c0;
                    let top = heap_arena::alloc(a.base(), FRAME, 128, 8);
                    if !top.is_null() {
                        let ct = a.cursor();
                        for new_size in [FRAME as usize, size.max(FRAME as usize), max & !7] {
                            assert!(heap_arena::realloc(a.base(), FRAME, top, 128, 8, new_size)
                                .is_null());
                            assert_eq!(a.cursor(), ct);
                        }
                    }
                    a.words[0] = c0;
                }
            }
        }
    }

    // Exhaustion returns null without moving the cursor, for alloc and for failed in-place
    // growth, while the exact remaining frame is still allocatable.
    #[test]
    fn heap_arena_out_of_frame_is_null_and_leaves_the_arena_unchanged() {
        let a = Arena::new();
        unsafe {
            let p = heap_arena::alloc(a.base(), FRAME, 1000, 8);
            let end = a.cursor();
            assert!(heap_arena::alloc(a.base(), FRAME, FRAME as usize, 8).is_null());
            assert_eq!(a.cursor(), end);
            assert!(heap_arena::realloc(a.base(), FRAME, p, 1000, 8, FRAME as usize).is_null());
            assert_eq!(
                a.cursor(),
                end,
                "failed in-place growth leaves the block and cursor intact"
            );
            let edge = (a.base() + FRAME - end) as usize;
            let q = heap_arena::alloc(a.base(), FRAME, edge, 8);
            assert!(!q.is_null(), "the exact remaining frame is still usable");
            assert_eq!(a.cursor(), a.base() + FRAME);
        }
    }

    // ---- randomized contract + mutants ----
    #[test]
    fn heap_arena_randomised_contract_holds() {
        for seed in 1..40u64 {
            contract(REAL, seed, 4000).unwrap_or_else(|e| panic!("seed {seed}: {e}"));
        }
    }

    unsafe fn m_reclaim_all(base: u64, ptr: *mut u8, size: usize) {
        let c = base as usize as *mut u64;
        if ptr as u64 + size as u64 == *c {
            *c = ptr as u64;
        }
    }

    unsafe fn m_reclaim_ge_32(base: u64, ptr: *mut u8, size: usize) {
        if size >= 32 {
            m_reclaim_all(base, ptr, size);
        }
    }

    // Mutant: moves a non-top block without copying its bytes; the contract checker must catch
    // the lost data.
    unsafe fn m_realloc_no_copy(
        base: u64,
        frame: u64,
        ptr: *mut u8,
        size: usize,
        align: usize,
        new_size: usize,
    ) -> *mut u8 {
        if ptr as u64 + size as u64 == *(base as usize as *const u64) {
            return heap_arena::realloc(base, frame, ptr, size, align, new_size);
        }
        heap_arena::alloc(base, frame, new_size, align)
    }

    /// The contract checker rejects allocators that would reissue identity addresses or lose bytes.
    #[test]
    fn heap_arena_contract_rejects_mutants() {
        let rejects = |m: Ops| (1..40u64).any(|s| contract(m, s, 4000).is_err());
        assert!(
            rejects(Ops {
                dealloc: m_reclaim_all,
                ..REAL
            }),
            "full LIFO (reissues small addresses)"
        );
        assert!(
            rejects(Ops {
                dealloc: m_reclaim_ge_32,
                ..REAL
            }),
            "threshold below the identity cells"
        );
        assert!(
            rejects(Ops {
                realloc: m_realloc_no_copy,
                ..REAL
            }),
            "realloc without copy"
        );
    }

    /// lib.rs's SBF global allocator is exactly a delegation to this arena over the granted frame.
    #[test]
    fn heap_arena_is_the_program_global_allocator() {
        let lib = include_str!("lib.rs");
        let start = lib.find("mod heap {").expect("heap module");
        let body = &lib[start..start + lib[start..].find("\n}\n").unwrap()];
        for needle in [
            "crate::heap_arena::alloc(HEAP_START, MAX_HEAP_FRAME, layout.size(), layout.align())",
            "crate::heap_arena::dealloc(HEAP_START, ptr, layout.size())",
            "crate::heap_arena::realloc(HEAP_START, MAX_HEAP_FRAME, ptr, layout.size(), layout.align(), new_size)",
            "const MAX_HEAP_FRAME: u64 = 256 * 1024;",
            "#[global_allocator]",
        ] {
            assert_eq!(body.matches(needle).count(), 1, "{needle}");
        }
        assert!(lib.contains("\nmod heap_arena;\n"));
    }

    // ---- STEER 06:40 (L3_ABA_AUDIT.md): identity-key census ----
    // Every production pointer-identity key must point at an AccountInfo `data`/`lamports` RcBox (<= 64 B,
    // never reclaimed: see the size pin above) or be a `Rc::ptr_eq` of two Rcs both held for the compare.
    // A new raw-address key anywhere else fails here until it is audited and added below with its proof.

    /// Lines (file, trimmed source prefix) audited in L3_ABA_AUDIT.md section 2 that are not of the plain forms.
    /// The three audited lines lived in the removed liquidation routes; none is left.
    const AUDITED_RAW: [(&str, &str); 0] = [];

    // Flags production lines that take a raw address, or an Rc pointer other than an AccountInfo
    // data/lamports cell, unless that exact line prefix is audited for that file. Skips comments,
    // cfg(test) items, files whose path contains "test", and heap_arena itself.
    fn identity_census_violations(
        files: &[(String, String)],
        audited: &[(&str, &str)],
    ) -> Vec<String> {
        let mut out = vec![];
        for (rel, text) in files {
            if rel.contains("test") || rel.starts_with("heap_arena") {
                continue;
            }
            let test_lines = cfg_test_lines(text);
            for (i, line) in text.lines().enumerate() {
                let t = line.trim_start();
                if t.starts_with("//") || test_lines.contains(&(i + 1)) {
                    continue;
                }
                let mut rest = line;
                let mut bad = false;
                while let Some(k) = rest.find("Rc::as_ptr(") {
                    let arg_start = k + "Rc::as_ptr(".len();
                    let mut depth = 1usize;
                    let mut end = arg_start;
                    for (j, c) in rest[arg_start..].char_indices() {
                        match c {
                            '(' => depth += 1,
                            ')' => {
                                depth -= 1;
                                if depth == 0 {
                                    end = arg_start + j;
                                    break;
                                }
                            }
                            _ => {}
                        }
                    }
                    let arg = rest[arg_start..end].trim();
                    if !(arg.ends_with(".data") || arg.ends_with(".lamports")) {
                        bad = true;
                    }
                    rest = &rest[end..];
                }
                let plain = line.replace(" as *const u8", "");
                let raw = ["as *const", "ptr::eq(", ".as_ptr()", "addr_of", "into_raw"]
                    .iter()
                    .any(|m| plain.contains(m));
                if (bad || raw) && !audited.iter().any(|(f, p)| f == rel && t.starts_with(p)) {
                    out.push(format!("{rel}:{}: {}", i + 1, &t[..t.len().min(120)]));
                }
            }
        }
        out
    }

    /// Line numbers inside `#[cfg(test)]` items (brace-matched), so test-only probes are not production keys.
    fn cfg_test_lines(text: &str) -> std::collections::BTreeSet<usize> {
        let mut lines = std::collections::BTreeSet::new();
        let b = text.as_bytes();
        let mut from = 0;
        while let Some(k) = text[from..].find("#[cfg(test)]") {
            let at = from + k;
            let mut j = at + "#[cfg(test)]".len();
            while j < b.len() && b[j] != b'{' && b[j] != b';' {
                j += 1;
            }
            let mut end = j;
            if j < b.len() && b[j] == b'{' {
                let mut depth = 0i64;
                while end < b.len() {
                    match b[end] {
                        b'{' => depth += 1,
                        b'}' => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                    end += 1;
                }
            }
            let first = text[..at].matches('\n').count() + 1;
            let last = text[..end.min(b.len())].matches('\n').count() + 1;
            lines.extend(first..=last);
            from = at + 1;
        }
        lines
    }

    // Every .rs file under the crate's src/, sorted, keyed by path relative to src/, so the census
    // covers new files without a list to maintain.
    fn source_files() -> Vec<(String, String)> {
        fn walk(dir: &std::path::Path, root: &std::path::Path, out: &mut Vec<(String, String)>) {
            let mut entries: Vec<_> = std::fs::read_dir(dir)
                .unwrap()
                .map(|e| e.unwrap().path())
                .collect();
            entries.sort();
            for p in entries {
                if p.is_dir() {
                    walk(&p, root, out);
                } else if p.extension().is_some_and(|e| e == "rs") {
                    out.push((
                        p.strip_prefix(root).unwrap().to_string_lossy().into_owned(),
                        std::fs::read_to_string(&p).unwrap(),
                    ));
                }
            }
        }
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = vec![];
        walk(&root, &root, &mut files);
        files
    }

    #[test]
    fn identity_keys_are_account_cells_or_audited() {
        let files = source_files();
        assert!(files.len() > 100);
        let v = identity_census_violations(&files, &AUDITED_RAW);
        assert!(
            v.is_empty(),
            "unaudited identity keys (see L3_ABA_AUDIT.md): {v:#?}"
        );
    }

    #[test]
    fn identity_census_catches_a_new_large_allocation_key() {
        let mut files = vec![(
            "clearing_funding_new_memo.rs".to_string(),
            "struct M { key: usize }\nfn k(v: &Rc<Vec<u8>>) -> usize { Rc::as_ptr(v) as usize }\n"
                .to_string(),
        )];
        assert_eq!(identity_census_violations(&files, &AUDITED_RAW).len(), 1);
        files[0].1 = "fn k(b: &[u8]) -> usize { b.as_ptr() as usize }\n".to_string();
        assert_eq!(identity_census_violations(&files, &AUDITED_RAW).len(), 1);
        files[0].1 =
            "fn k(a: &AccountInfo) -> usize { Rc::as_ptr(&a.data) as *const u8 as usize }\n"
                .to_string();
        assert!(identity_census_violations(&files, &AUDITED_RAW).is_empty());
        files[0].1 =
            "#[cfg(test)]\nmod probe { fn k(b: &[u8]) -> usize { b.as_ptr() as usize } }\n"
                .to_string();
        assert!(identity_census_violations(&files, &AUDITED_RAW).is_empty());
        // An audited line only covers its own file.
        let line = "if std::ptr::eq(self.portfolio, p) {";
        files[0].1 = format!("{line}\n");
        let elsewhere = [("other_file.rs", line)];
        assert_eq!(identity_census_violations(&files, &elsewhere).len(), 1);
        let here = [("clearing_funding_new_memo.rs", line)];
        assert!(identity_census_violations(&files, &here).is_empty());
    }

    /// A memo key's address is never reissued while the memo is live: an AccountInfo-shaped identity cell
    /// sits below a large dropped temporary (the l3 reclaim case); after the temporary is reclaimed and a new
    /// cell of the same shape is allocated, the old key never matches the new cell.
    #[test]
    fn identity_key_not_reused_after_large_drop() {
        let a = Arena::new();
        let cell = std::mem::size_of::<std::rc::Rc<()>>() + 32; // RcBox<RefCell<&mut [u8]>> = 40 B
        unsafe {
            let mut keys = vec![];
            for _ in 0..64 {
                let id = heap_arena::alloc(a.base(), FRAME, cell, 8);
                keys.push(id as u64);
                let tmp = heap_arena::alloc(a.base(), FRAME, 2048, 8); // decoded image / Vec temporary
                heap_arena::dealloc(a.base(), tmp, 2048); // reclaimed (top, > 64 B)
                heap_arena::dealloc(a.base(), id, cell); // identity cell dropped: never reclaimed
            }
            keys.sort();
            keys.dedup();
            assert_eq!(keys.len(), 64, "every identity cell got a fresh address");
        }
    }
}
