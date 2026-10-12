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

/// Solve one small system by Gaussian elimination with partial pivoting.
///
/// `a` is the augmented matrix, row-major `n x (n + 1)` with the right-hand
/// side in the last column; it is destroyed. This is the per-sample path:
/// rows are walked as slices so the inner loops carry no bounds checks and
/// vectorise. Returns `false` when a pivot vanishes.
pub(crate) fn solve_augmented(a: &mut [f64], n: usize, x: &mut [f64]) -> bool {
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

#[cfg(test)]
mod tests {
    use super::*;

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
