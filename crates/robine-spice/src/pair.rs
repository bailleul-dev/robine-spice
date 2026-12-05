//! Two numbers worked on together.
//!
//! The linear algebra of a sample is the same few operations down columns of
//! the reduced system. A computer's compiler puts the plain loops on its
//! vectors by itself; for WebAssembly it leaves them one number at a time
//! (measured: not one vector instruction in the whole Newton loop). So the
//! loops are written on a [`Pair`]: `simd128` there, two plain numbers
//! elsewhere, each lane given exactly what the scalar loop gives it.
//!
//! With `relaxed-simd` the pair's multiply-add is the machine's fused one,
//! as on every other target; without, product and sum are rounded in turn
//! (see [`crate::fused`]).

#[cfg(not(target_arch = "wasm32"))]
mod lanes {
    use crate::fused::Fused;

    #[derive(Clone, Copy)]
    pub(crate) struct Pair([f64; 2]);

    impl Pair {
        #[inline(always)]
        pub(crate) fn new(v: [f64; 2]) -> Pair {
            Pair(v)
        }
        #[inline(always)]
        pub(crate) fn splat(x: f64) -> Pair {
            Pair([x; 2])
        }
        #[inline(always)]
        pub(crate) fn get(self) -> [f64; 2] {
            self.0
        }
        /// `self * b`.
        #[inline(always)]
        pub(crate) fn times(self, b: Pair) -> Pair {
            Pair([self.0[0] * b.0[0], self.0[1] * b.0[1]])
        }
        /// `-self`.
        #[inline(always)]
        pub(crate) fn negated(self) -> Pair {
            Pair([-self.0[0], -self.0[1]])
        }
        /// `self * b + c`.
        #[inline(always)]
        pub(crate) fn fused(self, b: Pair, c: Pair) -> Pair {
            Pair([
                self.0[0].fused(b.0[0], c.0[0]),
                self.0[1].fused(b.0[1], c.0[1]),
            ])
        }
        /// `-self * b + c`.
        #[inline(always)]
        pub(crate) fn taken_from(self, b: Pair, c: Pair) -> Pair {
            self.negated().fused(b, c)
        }
    }
}

#[cfg(target_arch = "wasm32")]
mod lanes {
    use core::arch::wasm32::*;

    #[derive(Clone, Copy)]
    pub(crate) struct Pair(v128);

    impl Pair {
        #[inline(always)]
        pub(crate) fn new(v: [f64; 2]) -> Pair {
            Pair(f64x2(v[0], v[1]))
        }
        #[inline(always)]
        pub(crate) fn splat(x: f64) -> Pair {
            Pair(f64x2_splat(x))
        }
        #[inline(always)]
        pub(crate) fn get(self) -> [f64; 2] {
            [
                f64x2_extract_lane::<0>(self.0),
                f64x2_extract_lane::<1>(self.0),
            ]
        }
        #[inline(always)]
        pub(crate) fn times(self, b: Pair) -> Pair {
            Pair(f64x2_mul(self.0, b.0))
        }
        #[inline(always)]
        pub(crate) fn negated(self) -> Pair {
            Pair(f64x2_neg(self.0))
        }
        #[inline(always)]
        pub(crate) fn fused(self, b: Pair, c: Pair) -> Pair {
            #[cfg(target_feature = "relaxed-simd")]
            {
                Pair(f64x2_relaxed_madd(self.0, b.0, c.0))
            }
            #[cfg(not(target_feature = "relaxed-simd"))]
            {
                Pair(f64x2_add(f64x2_mul(self.0, b.0), c.0))
            }
        }
        #[inline(always)]
        pub(crate) fn taken_from(self, b: Pair, c: Pair) -> Pair {
            #[cfg(target_feature = "relaxed-simd")]
            {
                Pair(f64x2_relaxed_nmadd(self.0, b.0, c.0))
            }
            #[cfg(not(target_feature = "relaxed-simd"))]
            {
                Pair(f64x2_sub(c.0, f64x2_mul(self.0, b.0)))
            }
        }
    }
}

pub(crate) use lanes::Pair;
