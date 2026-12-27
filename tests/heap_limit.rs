use std::{alloc::System, hint::black_box};

use fast_geocode::{
    alloc::{self, CountingAlloc},
    memory::{Budget, Reservation},
    resources::Resources,
};

#[global_allocator]
static ALLOCATOR: CountingAlloc<System> = CountingAlloc::new(System);

#[test]
fn heap_nobody_reserved_makes_the_budget_refuse_and_no_sample_lifts_that_limit() {
    let budget = Budget::new(1 << 30);
    let live = alloc::live_bytes().expect("counted");
    budget.limit_heap(live + (64 << 20));
    let mut held = Reservation::empty(&budget);
    assert!(held.try_grow(32 << 20));
    let untracked = black_box(vec![1u8; 128 << 20]);
    assert!(!held.try_grow(1 << 20), "the heap is past its limit");
    budget.sample(&Resources {
        available_memory_bytes: 64 << 30,
        ..Resources::default()
    });
    assert!(!held.try_grow(1 << 20), "the sample lifted the heap limit");
    drop(untracked);
    assert!(held.try_grow(1 << 20));
}
