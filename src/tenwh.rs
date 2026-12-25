use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicU64, Ordering};

static BYTES: AtomicU64 = AtomicU64::new(0);

pub(crate) fn allocated_bytes() -> u64 {
    BYTES.load(Ordering::Relaxed)
}

fn note(size: usize) {
    #[cfg(tenwh_r2)]
    sidenote::core::file_reads::r2::count(1, size as u64);
    LOCAL.with(|v| v.set(v.get() + size as u64));
    BYTES.fetch_add(size as u64, Ordering::Relaxed);
}

pub(crate) struct Counting;

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            note(layout.size());
        }
        p
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let p = unsafe { System.alloc_zeroed(layout) };
        if !p.is_null() {
            note(layout.size());
        }
        p
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, old: Layout, new_size: usize) -> *mut u8 {
        let p = unsafe { System.realloc(ptr, old, new_size) };
        if !p.is_null() {
            note(new_size);
        }
        p
    }
}

#[global_allocator]
static BENCH_ALLOCATOR: Counting = Counting;

thread_local! { static LOCAL: std::cell::Cell<u64> = const {std::cell::Cell::new(0)}; }

#[derive(Default)]
pub(crate) struct Samples(Vec<(f64, u64)>);
impl Samples {
    pub(crate) fn time<T>(&mut self, f: impl FnOnce() -> T) -> T {
        let before = LOCAL.with(|v| v.get());
        let t = std::time::Instant::now();
        let value = std::hint::black_box(f());
        self.0.push((
            t.elapsed().as_secs_f64() * 1000.,
            LOCAL.with(|v| v.get()) - before,
        ));
        value
    }
    pub(crate) fn report(mut self, id: &str, case: &str) {
        self.0.sort_by(|a, b| a.0.total_cmp(&b.0));
        let n = self.0.len();
        assert!(n >= 5);
        let median = self.0[n / 2].0;
        let max = self.0[n - 1].0;
        self.0.sort_by_key(|x| x.1);
        println!(
            "TENWH {id} {case} n={n} p50_ms={median:.4} max_ms={max:.4} alloc_mb={:.4}",
            self.0[n / 2].1 as f64 / 1e6
        );
    }
}
pub(crate) fn measure<T>(id: &str, case: &str, mut f: impl FnMut() -> T) {
    let mut samples = Samples::default();
    for _ in 0..5 {
        samples.time(&mut f);
    }
    samples.report(id, case);
}
