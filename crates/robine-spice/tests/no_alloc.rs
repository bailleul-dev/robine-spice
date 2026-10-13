//! The real-time contract: once a processor is built, processing, moving a
//! control and resetting never touch the allocator. Enforced with a
//! counting global allocator. The count is per thread, because the test
//! harness runs the tests of this file concurrently.

use robine_spice::{Circuit, Processor};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::path::PathBuf;

struct Counting;

thread_local! {
    static ALLOCS: Cell<usize> = const { Cell::new(0) };
}

fn count() {
    // `try_with`: the allocator is also called while a thread is torn down.
    let _ = ALLOCS.try_with(|n| n.set(n.get() + 1));
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        System.alloc(layout)
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        System.dealloc(ptr, layout)
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        count();
        System.realloc(ptr, layout, new_size)
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

fn allocations<R>(f: impl FnOnce() -> R) -> (usize, R) {
    let before = ALLOCS.with(Cell::get);
    let r = f();
    (ALLOCS.with(Cell::get) - before, r)
}

fn circuit(name: &str) -> Circuit {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../circuits")
        .join(name);
    Circuit::read(path).unwrap()
}

#[test]
fn the_audio_path_never_allocates() {
    for name in [
        "mxr-distortion-plus.cir",
        "big-muff-pi.cir",
        "pro-co-rat.cir",
        "marshall-jcm800-2203-preamp.cir",
        "fender-5e3.cir",
        "robine-analog-delay.cir",
        "robine-plate-reverb.cir",
        "robine-tremolo.cir",
        "robine-chorus.cir",
        "robine-mosfet-overdrive.cir",
        "robine-treble-booster.cir",
    ] {
        let mut p: Processor = circuit(name).build(48_000.0).unwrap();
        let input: Vec<f32> = (0..1_000).map(|i| (i as f32 * 0.01).sin() * 0.5).collect();
        let mut output = vec![0.0f32; input.len()];
        let mut in_place = input.clone();
        let controls = p.controls().len();

        let (n, _) = allocations(|| {
            p.process(&input[..64], &mut output[..64]);
            p.process(&input[..17], &mut output[..17]);
            p.process(&input, &mut output);
            p.process_in_place(&mut in_place);
            for index in 0..controls {
                p.set_control(index, 0.9);
                p.process(&input[..64], &mut output[..64]);
            }
            for &x in &input[..100] {
                p.process_sample(x);
            }
            // Controls moved, so this recomputes the operating point.
            p.reset();
            p.process(&input, &mut output);
            p.control_index("volume");
            p.solver_stats();
        });
        assert_eq!(n, 0, "{name}: {n} allocation(s) on the audio path");
        assert!(output.iter().all(|v| v.is_finite()), "{name}");
        assert_eq!(p.solver_stats().failures, 0, "{name}");
    }
}

#[test]
fn building_does_allocate_so_keep_it_off_the_audio_thread() {
    let c = circuit("big-muff-pi.cir");
    let (n, p) = allocations(|| c.build(48_000.0).unwrap());
    assert!(n > 0);
    let (n, _clone) = allocations(|| p.clone());
    assert!(n > 0, "clone allocates: do it off the audio thread");
}
