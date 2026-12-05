//! Dense LU with partial pivoting on row-major `n x n` slices. The matrices
//! here are small (a few dozen unknowns at build time, a handful of
//! nonlinear ports per sample), so nothing sparse is warranted.

// Index loops read like the algebra they implement.
#![allow(clippy::needless_range_loop)]

use crate::fused::Fused;
use crate::pair::Pair;
use std::cmp::Ordering;

/// A pivot smaller than this fraction of its row's largest original entry is
/// treated as zero: the row was a combination of the others.
const SINGULAR: f64 = 1e-13;

/// Factor `a` in place. `scale` is scratch of length `n`. On a singular
/// matrix returns the column at which elimination broke down.
pub(crate) fn lu_factor(
    a: &mut [f64],
    n: usize,
    piv: &mut [usize],
    scale: &mut [f64],
) -> Result<(), usize> {
    for r in 0..n {
        scale[r] = a[r * n..(r + 1) * n]
            .iter()
            .fold(0.0f64, |m, v| m.max(v.abs()));
    }
    for k in 0..n {
        let mut best = k;
        let mut best_abs = a[k * n + k].abs();
        for r in k + 1..n {
            let v = a[r * n + k].abs();
            if v > best_abs {
                best = r;
                best_abs = v;
            }
        }
        // Anything but "greater", so that NaN counts as singular too.
        if best_abs.partial_cmp(&(SINGULAR * scale[best])) != Some(Ordering::Greater) {
            return Err(k);
        }
        piv[k] = best;
        if best != k {
            for c in 0..n {
                a.swap(k * n + c, best * n + c);
            }
            scale.swap(k, best);
        }
        let inv = 1.0 / a[k * n + k];
        for r in k + 1..n {
            let f = a[r * n + k] * inv;
            if f != 0.0 {
                a[r * n + k] = f;
                for c in k + 1..n {
                    a[r * n + c] -= f * a[k * n + c];
                }
            }
        }
    }
    Ok(())
}

/// Solve `A X = B` for `cols` right-hand sides stored row-major in `b`
/// (`n x cols`), overwriting `b` with the solution.
pub(crate) fn lu_solve(a: &[f64], n: usize, piv: &[usize], b: &mut [f64], cols: usize) {
    // Row exchanges first: the stored multipliers were exchanged along with
    // their rows during the factorisation.
    for k in 0..n {
        let p = piv[k];
        if p != k {
            for c in 0..cols {
                b.swap(k * cols + c, p * cols + c);
            }
        }
    }
    for k in 0..n {
        for r in k + 1..n {
            let f = a[r * n + k];
            if f != 0.0 {
                for c in 0..cols {
                    b[r * cols + c] -= f * b[k * cols + c];
                }
            }
        }
    }
    for k in (0..n).rev() {
        for j in k + 1..n {
            let f = a[k * n + j];
            if f != 0.0 {
                for c in 0..cols {
                    b[k * cols + c] -= f * b[j * cols + c];
                }
            }
        }
        let inv = 1.0 / a[k * n + k];
        for c in 0..cols {
            b[k * cols + c] *= inv;
        }
    }
}

/// Solve one small system by Gaussian elimination with partial pivoting:
/// what the per-sample path was before [`factor_columns`], kept as the
/// reference the tests hold it to.
///
/// `a` is the augmented matrix, row-major `n x (n + 1)` with the right-hand
/// side in the last column; it is destroyed. Returns `false` when a pivot
/// vanishes.
#[cfg(test)]
fn solve_augmented(a: &mut [f64], n: usize, x: &mut [f64]) -> bool {
    let w = n + 1;
    let (a, x) = (&mut a[..n * w], &mut x[..n]);
    for k in 0..n {
        let mut best = k;
        let mut best_abs = a[k * w + k].abs();
        for r in k + 1..n {
            let v = a[r * w + k].abs();
            if v > best_abs {
                best = r;
                best_abs = v;
            }
        }
        if best_abs.partial_cmp(&f64::MIN_POSITIVE) != Some(Ordering::Greater) {
            return false;
        }
        let (top, rest) = a.split_at_mut((k + 1) * w);
        if best != k {
            let other = (best - k - 1) * w;
            top[k * w + k..].swap_with_slice(&mut rest[other + k..other + w]);
        }
        let pivot = &top[k * w + k..];
        let inv = 1.0 / pivot[0];
        for row in rest.chunks_exact_mut(w) {
            let f = row[k] * inv;
            for (v, p) in row[k + 1..].iter_mut().zip(&pivot[1..]) {
                *v -= f * p;
            }
        }
    }
    for k in (0..n).rev() {
        let row = &a[k * w..(k + 1) * w];
        let mut sum = row[n];
        for (c, v) in row[k + 1..n].iter().zip(&x[k + 1..]) {
            sum -= c * v;
        }
        x[k] = sum / row[k];
    }
    true
}

#[inline(always)]
fn pairs_of(v: [f64; 4]) -> [Pair; 2] {
    [Pair::new([v[0], v[1]]), Pair::new([v[2], v[3]])]
}

#[inline(always)]
fn numbers_of(v: [Pair; 2]) -> [f64; 4] {
    let ([a, b], [c, d]) = (v[0].get(), v[1].get());
    [a, b, c, d]
}

/// `v[r] -= f[r] * x` down a column, one fused multiply-add each.
#[inline(always)]
fn take_scaled(v: &mut [f64], f: &[f64], x: f64) {
    let f = &f[..v.len()];
    let (pairs, last) = v.as_chunks_mut::<2>();
    let (with, with_last) = f.as_chunks::<2>();
    let splat = Pair::splat(x);
    for (v, f) in pairs.iter_mut().zip(with) {
        *v = Pair::new(*f).taken_from(splat, Pair::new(*v)).get();
    }
    for (v, f) in last.iter_mut().zip(with_last) {
        *v = (-f).fused(x, *v);
    }
}

/// `v[r] -= f[k][r] * x[k]` down a column, for the four `k` in their order,
/// each entry kept in a register between them.
#[inline(always)]
fn take_four(v: &mut [f64], f: [&[f64]; PANEL], x: [f64; PANEL]) {
    let rows = v.len();
    let f = f.map(|f| &f[..rows]);
    let (groups, rest) = v.as_chunks_mut::<4>();
    let with = f.map(|f| f.as_chunks::<4>().0);
    for (at, group) in groups.iter_mut().enumerate() {
        let mut y = pairs_of(*group);
        for k in 0..PANEL {
            let f = pairs_of(with[k][at]);
            let splat = Pair::splat(x[k]);
            for i in 0..2 {
                y[i] = f[i].taken_from(splat, y[i]);
            }
        }
        *group = numbers_of(y);
    }
    let done = rows - rest.len();
    for (r, v) in rest.iter_mut().enumerate() {
        let mut y = *v;
        for k in 0..PANEL {
            y = (-f[k][done + r]).fused(x[k], y);
        }
        *v = y;
    }
}

/// The columns [`factor_columns`] takes together.
const PANEL: usize = 4;

/// Factor the `n x n` matrix `a`, stored column by column, in place, with
/// partial pivoting: the per-sample path. What [`solve_augmented`] does to
/// a matrix, with the same pivots and, entry for entry, the same fused
/// multiply-adds in the same order, but keeping the factors, so that
/// [`solve_factored`] can then be given any right-hand side.
///
/// The columns are taken a panel of [`PANEL`] at a time. Within a panel
/// each step is elimination's own: the pivot, the row exchange, the
/// multipliers, the panel's columns right of the pivot updated. The
/// columns right of the panel are only exchanged meanwhile; the panel's
/// updates of them come after, all four at once (see
/// [`update_right_of_panel`]): an entry is given the same four in the
/// same order, but kept in a register between them rather than loaded and
/// stored four times. The multipliers are left below the diagonal and the
/// row exchanges in `piv`. An exchange is applied to the multipliers of
/// its own panel, which then are in the order the delayed updates find the
/// rows in, not to those of the panels before (they have been used by
/// then; [`solve_factored`] exchanges a panel's rows before it uses its
/// multipliers). Returns `false` when a pivot vanishes.
pub(crate) fn factor_columns(a: &mut [f64], n: usize, piv: &mut [usize]) -> bool {
    let a = &mut a[..n * n];
    let mut first = 0;
    while first < n {
        let end = (first + PANEL).min(n);
        for k in first..end {
            let column = &a[k * n..(k + 1) * n];
            let mut best = k;
            let mut best_abs = column[k].abs();
            for (r, v) in column.iter().enumerate().skip(k + 1) {
                if v.abs() > best_abs {
                    best = r;
                    best_abs = v.abs();
                }
            }
            // Anything but "greater", so that NaN counts as singular too.
            if best_abs.partial_cmp(&f64::MIN_POSITIVE) != Some(Ordering::Greater) {
                return false;
            }
            piv[k] = best;
            if best != k {
                for column in a[first * n..].chunks_exact_mut(n) {
                    column.swap(k, best);
                }
            }
            let (done, rest) = a.split_at_mut((k + 1) * n);
            let pivot_column = &mut done[k * n..];
            let inv = 1.0 / pivot_column[k];
            for f in &mut pivot_column[k + 1..] {
                *f *= inv;
            }
            let multipliers = &pivot_column[k + 1..];
            for column in rest[..(end - k - 1) * n].chunks_exact_mut(n) {
                let p = column[k];
                take_scaled(&mut column[k + 1..], multipliers, p);
            }
        }
        if end < n {
            let (done, rest) = a.split_at_mut(end * n);
            update_right_of_panel(&done[first * n..], rest, n, first);
        }
        first = end;
    }
    true
}

/// Give the columns `rest` right of a full panel (its [`PANEL`] columns
/// `panel`, from row and column `first`) the panel's steps of elimination:
/// the panel's rows by its unit lower triangle, then every row below with
/// the four multiplier columns, four rows of two columns at a time. Each
/// entry takes the four steps in their order, one fused multiply-add each,
/// as [`factor_columns_one_at_a_time`] gives them.
#[inline(always)]
fn update_right_of_panel(panel: &[f64], rest: &mut [f64], n: usize, first: usize) {
    let l: [&[f64]; PANEL] = std::array::from_fn(|k| &panel[k * n..(k + 1) * n]);
    let below = first + PANEL;
    // `triangle[r][k]`: the multiplier of the panel's row `r` by its step `k`.
    let triangle: [[f64; PANEL]; PANEL] =
        std::array::from_fn(|r| std::array::from_fn(|k| l[k][first + r]));
    let lower = l.map(|l| &l[below..]);
    let mut pairs = rest.chunks_exact_mut(2 * n);
    for pair in &mut pairs {
        let (c0, c1) = pair.split_at_mut(n);
        let u = panel_rows(&triangle, &mut c0[first..below]);
        let w = panel_rows(&triangle, &mut c1[first..below]);
        let (t0, t1) = (&mut c0[below..], &mut c1[below..]);
        let mut at = 0;
        let (g0, g1) = (t0.as_chunks_mut::<4>().0, t1.as_chunks_mut::<4>().0);
        for (xs, ys) in g0.iter_mut().zip(g1) {
            let (mut x, mut y) = (pairs_of(*xs), pairs_of(*ys));
            for k in 0..PANEL {
                let f: [f64; 4] = lower[k][at..at + 4].try_into().unwrap();
                let f = pairs_of(f);
                let (u, w) = (Pair::splat(u[k]), Pair::splat(w[k]));
                for i in 0..2 {
                    x[i] = f[i].taken_from(u, x[i]);
                }
                for i in 0..2 {
                    y[i] = f[i].taken_from(w, y[i]);
                }
            }
            (*xs, *ys) = (numbers_of(x), numbers_of(y));
            at += 4;
        }
        for r in at..n - below {
            let (mut x, mut y) = (t0[r], t1[r]);
            for k in 0..PANEL {
                x = (-lower[k][r]).fused(u[k], x);
                y = (-lower[k][r]).fused(w[k], y);
            }
            t0[r] = x;
            t1[r] = y;
        }
    }
    for column in pairs.into_remainder().chunks_exact_mut(n) {
        let u = panel_rows(&triangle, &mut column[first..below]);
        take_four(&mut column[below..], lower, u);
    }
}

/// A column's rows in a panel, `rows`, solved with the panel's unit lower
/// `triangle`: what elimination leaves in them, the column's entries of
/// `U`, which are returned.
#[inline(always)]
fn panel_rows(triangle: &[[f64; PANEL]; PANEL], rows: &mut [f64]) -> [f64; PANEL] {
    let mut x: [f64; PANEL] = (*rows).try_into().unwrap();
    for k in 0..PANEL {
        for r in k + 1..PANEL {
            x[r] = (-triangle[r][k]).fused(x[k], x[r]);
        }
    }
    rows.copy_from_slice(&x);
    x
}

/// Solve `A x = b` with the factors [`factor_columns`] left in `a` and
/// `piv`, overwriting `b` with `x`. Each entry of `b` is given the same
/// fused multiply-adds in the same order as by
/// [`solve_one_column_at_a_time`] with the factors of
/// [`factor_columns_one_at_a_time`], four at a time.
pub(crate) fn solve_factored(a: &[f64], n: usize, piv: &[usize], b: &mut [f64]) {
    let (a, b) = (&a[..n * n], &mut b[..n]);
    // Forward, a panel at a time: its exchanges, its rows, the rows below.
    let mut first = 0;
    while first < n {
        let end = (first + PANEL).min(n);
        for k in first..end {
            b.swap(k, piv[k]);
        }
        let mut x = [0.0; PANEL];
        for k in first..end {
            x[k - first] = b[k];
            for r in k + 1..end {
                b[r] = (-a[k * n + r]).fused(b[k], b[r]);
            }
        }
        if end - first == PANEL {
            let l: [&[f64]; PANEL] =
                std::array::from_fn(|k| &a[(first + k) * n + end..(first + k + 1) * n]);
            take_four(&mut b[end..], l, x);
        }
        first = end;
    }
    // Back, four columns at a time from the last: their rows, a column
    // after the other, then every row above them.
    let mut end = n;
    while end > 0 {
        let first = end.saturating_sub(PANEL);
        let mut x = [0.0; PANEL];
        for k in (first..end).rev() {
            let column = &a[k * n..(k + 1) * n];
            let v = b[k] / column[k];
            b[k] = v;
            x[k - first] = v;
            for r in first..k {
                b[r] = (-column[r]).fused(v, b[r]);
            }
        }
        if end - first == PANEL {
            let u: [&[f64]; PANEL] =
                std::array::from_fn(|k| &a[(first + k) * n..(first + k) * n + first]);
            // The last column first, as back substitution takes them.
            take_four(
                &mut b[..first],
                [u[3], u[2], u[1], u[0]],
                [x[3], x[2], x[1], x[0]],
            );
        }
        end = first;
    }
}

/// [`factor_columns`] as elimination writes it, one column after the
/// other: what the factors are held to.
#[cfg(test)]
fn factor_columns_one_at_a_time(a: &mut [f64], n: usize, piv: &mut [usize]) -> bool {
    let a = &mut a[..n * n];
    for k in 0..n {
        let column = &a[k * n..(k + 1) * n];
        let mut best = k;
        let mut best_abs = column[k].abs();
        for (r, v) in column.iter().enumerate().skip(k + 1) {
            if v.abs() > best_abs {
                best = r;
                best_abs = v.abs();
            }
        }
        if best_abs.partial_cmp(&f64::MIN_POSITIVE) != Some(Ordering::Greater) {
            return false;
        }
        piv[k] = best;
        let (done, rest) = a.split_at_mut((k + 1) * n);
        let pivot_column = &mut done[k * n..];
        if best != k {
            pivot_column.swap(k, best);
            for column in rest.chunks_exact_mut(n) {
                column.swap(k, best);
            }
        }
        let inv = 1.0 / pivot_column[k];
        for f in &mut pivot_column[k + 1..] {
            *f *= inv;
        }
        let multipliers = &pivot_column[k + 1..];
        for column in rest.chunks_exact_mut(n) {
            let p = column[k];
            for (v, f) in column[k + 1..].iter_mut().zip(multipliers) {
                *v = (-f).fused(p, *v);
            }
        }
    }
    true
}

/// Solve `A x = b` with the factors [`factor_columns_one_at_a_time`] left
/// in `a` and `piv`, overwriting `b` with `x`: what [`solve_factored`] is
/// held to.
#[cfg(test)]
fn solve_one_column_at_a_time(a: &[f64], n: usize, piv: &[usize], b: &mut [f64]) {
    let (a, b) = (&a[..n * n], &mut b[..n]);
    for k in 0..n {
        b.swap(k, piv[k]);
        let p = b[k];
        for (v, f) in b[k + 1..].iter_mut().zip(&a[k * n + k + 1..(k + 1) * n]) {
            *v = (-f).fused(p, *v);
        }
    }
    // Back substitution a column at a time: once `x[k]` is known, it is
    // taken out of every row above.
    for k in (0..n).rev() {
        let column = &a[k * n..(k + 1) * n];
        let (above, rest) = b.split_at_mut(k);
        let x = rest[0] / column[k];
        rest[0] = x;
        for (v, u) in above.iter_mut().zip(column) {
            *v = (-u).fused(x, *v);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn factored_columns_solve_as_the_augmented_system_does() {
        // Systems that need row exchanges at several steps, of sizes with
        // and without a remainder in the two-column update, each solved
        // both ways, then the same factors given a second right-hand side.
        // The pivots are the same; the sums are fused, so the answers agree
        // to rounding.
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 11) as f64 / (1u64 << 53) as f64 - 0.5
        };
        for n in [1, 2, 3, 6, 7, 24] {
            for _ in 0..20 {
                let rows: Vec<f64> = (0..n * (n + 1)).map(|_| next()).collect();
                let mut columns = vec![0.0; n * n];
                let mut b = vec![0.0; n];
                for r in 0..n {
                    for c in 0..n {
                        columns[c * n + r] = rows[r * (n + 1) + c];
                    }
                    b[r] = rows[r * (n + 1) + n];
                }
                let mut piv = vec![0; n];
                assert!(factor_columns(&mut columns, n, &mut piv));
                for second in [false, true] {
                    let mut augmented = rows.clone();
                    if second {
                        for r in 0..n {
                            b[r] = r as f64 - 1.5;
                            augmented[r * (n + 1) + n] = b[r];
                        }
                    }
                    let mut want = vec![0.0; n];
                    assert!(solve_augmented(&mut augmented, n, &mut want));
                    solve_factored(&columns, n, &piv, &mut b);
                    let scale = want.iter().fold(1.0f64, |m, v| m.max(v.abs()));
                    for (got, want) in b.iter().zip(&want) {
                        assert!((got - want).abs() <= 1e-10 * scale, "n {n}: {b:?} {want:?}");
                    }
                }
            }
        }
        let mut singular = vec![1.0, 2.0, 2.0, 4.0];
        assert!(!factor_columns(&mut singular, 2, &mut [0; 2]));
    }

    #[test]
    fn a_panel_at_a_time_factors_and_solves_bit_for_bit_as_a_column_at_a_time() {
        // Every size from one to past two dozen, with and without a part
        // panel at the end, rows exchanged at most steps: the same pivots,
        // the same `U` and the same solutions to the last bit, for two
        // right-hand sides each.
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 11) as f64 / (1u64 << 53) as f64 - 0.5
        };
        for n in 1..=30 {
            for _ in 0..20 {
                let a: Vec<f64> = (0..n * n).map(|_| next()).collect();
                let (mut want, mut got) = (a.clone(), a);
                let (mut want_piv, mut got_piv) = (vec![0; n], vec![0; n]);
                assert!(factor_columns_one_at_a_time(&mut want, n, &mut want_piv));
                assert!(factor_columns(&mut got, n, &mut got_piv));
                assert_eq!(got_piv, want_piv, "n {n}");
                for c in 0..n {
                    for r in 0..=c {
                        let (g, w) = (got[c * n + r], want[c * n + r]);
                        assert_eq!(g.to_bits(), w.to_bits(), "n {n}: U[{r}][{c}]");
                    }
                }
                for _ in 0..2 {
                    let b: Vec<f64> = (0..n).map(|_| next()).collect();
                    let (mut x, mut y) = (b.clone(), b);
                    solve_one_column_at_a_time(&want, n, &want_piv, &mut x);
                    solve_factored(&got, n, &got_piv, &mut y);
                    let bits = |v: &[f64]| v.iter().map(|v| v.to_bits()).collect::<Vec<_>>();
                    assert_eq!(bits(&y), bits(&x), "n {n}");
                }
            }
        }
    }

    #[test]
    fn solves_a_system_that_needs_pivoting() {
        // First pivot is zero, so rows must be exchanged.
        let mut a = vec![0.0, 2.0, 1.0, 1.0, 1.0, 0.0, 2.0, 0.0, 3.0];
        let (mut piv, mut scale) = (vec![0; 3], vec![0.0; 3]);
        lu_factor(&mut a, 3, &mut piv, &mut scale).unwrap();
        // Two right-hand sides: A*[1,2,3] and A*[0,1,0].
        let mut b = vec![7.0, 2.0, 3.0, 1.0, 11.0, 0.0];
        lu_solve(&a, 3, &piv, &mut b, 2);
        let want = [1.0, 0.0, 2.0, 1.0, 3.0, 0.0];
        for (got, want) in b.iter().zip(want) {
            assert!((got - want).abs() < 1e-12, "{b:?}");
        }
    }

    #[test]
    fn augmented_solve_agrees_with_lu() {
        // Same pivoting case as above, plus a 1x1 and a singular system.
        let mut a = vec![0.0, 2.0, 1.0, 7.0, 1.0, 1.0, 0.0, 3.0, 2.0, 0.0, 3.0, 11.0];
        let mut x = vec![0.0; 3];
        assert!(solve_augmented(&mut a, 3, &mut x));
        for (got, want) in x.iter().zip([1.0, 2.0, 3.0]) {
            assert!((got - want).abs() < 1e-12, "{x:?}");
        }
        let mut one = vec![4.0, 2.0];
        assert!(solve_augmented(&mut one, 1, &mut x));
        assert_eq!(x[0], 0.5);
        let mut singular = vec![1.0, 2.0, 1.0, 2.0, 4.0, 1.0];
        assert!(!solve_augmented(&mut singular, 2, &mut x));
        let mut nan = vec![f64::NAN, 1.0];
        assert!(!solve_augmented(&mut nan, 1, &mut x));
    }

    #[test]
    fn reports_a_singular_matrix() {
        let mut a = vec![1.0, 2.0, 2.0, 4.0];
        let (mut piv, mut scale) = (vec![0; 2], vec![0.0; 2]);
        assert_eq!(lu_factor(&mut a, 2, &mut piv, &mut scale), Err(1));
    }
}

#[cfg(test)]
mod probe {
    use crate::fused::Fused;
    /// `factor_columns_one_at_a_time`, transliterated to `f32`: only a
    /// probe, to price a single-precision factorisation against the same
    /// algorithm in double (`the_price_of_a_factorisation_in_single`).
    fn factor_f32(a: &mut [f32], n: usize, piv: &mut [usize]) -> bool {
        let a = &mut a[..n * n];
        for k in 0..n {
            let column = &a[k * n..(k + 1) * n];
            let mut best = k;
            let mut best_abs = column[k].abs();
            for (r, v) in column.iter().enumerate().skip(k + 1) {
                if v.abs() > best_abs {
                    best = r;
                    best_abs = v.abs();
                }
            }
            if best_abs.partial_cmp(&f32::MIN_POSITIVE) != Some(std::cmp::Ordering::Greater) {
                return false;
            }
            piv[k] = best;
            let (done, rest) = a.split_at_mut((k + 1) * n);
            let pivot_column = &mut done[k * n..];
            if best != k {
                pivot_column.swap(k, best);
                for column in rest.chunks_exact_mut(n) {
                    column.swap(k, best);
                }
            }
            let inv = 1.0 / pivot_column[k];
            for f in &mut pivot_column[k + 1..] {
                *f *= inv;
            }
            let multipliers = &pivot_column[k + 1..];
            for column in rest.chunks_exact_mut(n) {
                let p = column[k];
                for (v, f) in column[k + 1..].iter_mut().zip(multipliers) {
                    *v = (-f).fused(p, *v);
                }
            }
        }
        true
    }

    #[test]
    #[ignore = "priced in a release build"]
    fn the_price_of_a_factorisation_in_single() {
        use std::time::Instant;
        let n = 21;
        let template64: Vec<f64> = (0..n * n)
            .map(|k| f64::from(u8::from(k % (n + 1) == 0)) + 0.03 * (k as f64).sin())
            .collect();
        let template32: Vec<f32> = template64.iter().map(|&v| v as f32).collect();
        let mut piv = vec![0usize; n];
        let batch = 50_000;
        let (mut t64, mut t32) = (f64::MAX, f64::MAX);
        let mut a64 = vec![0.0f64; n * n];
        let mut a32 = vec![0.0f32; n * n];
        for _ in 0..5 {
            let t = Instant::now();
            for _ in 0..batch {
                a64.copy_from_slice(&template64);
                assert!(super::factor_columns_one_at_a_time(&mut a64, n, &mut piv));
            }
            t64 = t64.min(t.elapsed().as_secs_f64() * 1e9 / f64::from(batch));
            let t = Instant::now();
            for _ in 0..batch {
                a32.copy_from_slice(&template32);
                assert!(factor_f32(&mut a32, n, &mut piv));
            }
            t32 = t32.min(t.elapsed().as_secs_f64() * 1e9 / f64::from(batch));
        }
        println!(
            "one-at-a-time factor at {n}: f64 {t64:.0} ns, f32 {t32:.0} ns, ratio {:.2}",
            t32 / t64
        );
    }
}
