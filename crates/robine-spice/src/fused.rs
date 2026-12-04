//! `self * b + c`, as [`f64::mul_add`] on every target but WebAssembly,
//! which has no scalar fused multiply-add: `mul_add` is there computed in
//! software to keep its single rounding, ten times and more the cost of the
//! whole solver. The product and the sum are rounded in turn instead, which
//! the compiler also puts on the machine's vectors (`simd128`). With
//! `relaxed-simd` a fused instruction can be had, one scalar at a time
//! through a vector and back: it measured no faster.

/// A multiply-add the target does at full speed.
pub(crate) trait Fused {
    fn fused(self, b: Self, c: Self) -> Self;
}

macro_rules! fused {
    ($t:ty) => {
        impl Fused for $t {
            #[inline(always)]
            fn fused(self, b: $t, c: $t) -> $t {
                #[cfg(not(target_arch = "wasm32"))]
                {
                    self.mul_add(b, c)
                }
                #[cfg(target_arch = "wasm32")]
                {
                    self * b + c
                }
            }
        }
    };
}

fused!(f64);
fused!(f32);
