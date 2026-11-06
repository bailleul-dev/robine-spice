//! Dense LU with partial pivoting on row-major `n x n` slices. The matrices
//! here are small (a few dozen unknowns at build time, a handful of
//! nonlinear ports per sample), so nothing sparse is warranted.

// Index loops read like the algebra they implement.
#![allow(clippy::needless_range_loop)]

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

/// Factor the `n x n` matrix `a`, stored column by column, in place, with
/// partial pivoting: the per-sample path. What [`solve_augmented`] does to
/// a matrix, with the same operations in the same order, but keeping the
/// factors, so that [`solve_factored`] can then be given any right-hand
/// side. Down a column the memory is contiguous, so the updates vectorise.
/// The multipliers are left below the diagonal and the row exchanges in
/// `piv`; the exchanges of a step are not applied to the multipliers of
/// the steps before (they have been used by then). Returns `false` when a
/// pivot vanishes.
pub(crate) fn factor_columns(a: &mut [f64], n: usize, piv: &mut [usize]) -> bool {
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
        // Two columns at a time, each multiplier loaded once for both.
        let mut pairs = rest.chunks_exact_mut(2 * n);
        for pair in &mut pairs {
            let (first, second) = pair.split_at_mut(n);
            let (p, q) = (first[k], second[k]);
            let below = first[k + 1..].iter_mut().zip(&mut second[k + 1..]);
            for ((v, w), f) in below.zip(multipliers) {
                *v = (-f).mul_add(p, *v);
                *w = (-f).mul_add(q, *w);
            }
        }
        for column in pairs.into_remainder().chunks_exact_mut(n) {
            let p = column[k];
            for (v, f) in column[k + 1..].iter_mut().zip(multipliers) {
                *v = (-f).mul_add(p, *v);
            }
        }
    }
    true
}

/// Solve `A x = b` with the factors [`factor_columns`] left in `a` and
/// `piv`, overwriting `b` with `x`.
pub(crate) fn solve_factored(a: &[f64], n: usize, piv: &[usize], b: &mut [f64]) {
    let (a, b) = (&a[..n * n], &mut b[..n]);
    for k in 0..n {
        b.swap(k, piv[k]);
        let p = b[k];
        for (v, f) in b[k + 1..].iter_mut().zip(&a[k * n + k + 1..(k + 1) * n]) {
            *v = (-f).mul_add(p, *v);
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
            *v = (-u).mul_add(x, *v);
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
