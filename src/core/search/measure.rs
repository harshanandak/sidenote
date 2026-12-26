use std::alloc::{GlobalAlloc, Layout, System};
fn note(size: usize) {
    LOCAL.with(|v| v.set(v.get() + size as u64));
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

#[test]
#[ignore]
fn finder_measure() {
    let subjects = [
        "customer onboarding",
        "network latency",
        "payment processing",
        "design feedback",
        "inventory planning",
        "support tickets",
        "regional pricing",
        "delivery schedule",
        "account setup",
        "mobile navigation",
        "shipping estimates",
        "quarterly revenue",
    ];
    let verbs = [
        "review",
        "compare",
        "discuss",
        "document",
        "confirm",
        "estimate",
        "track",
        "check",
        "prioritize",
        "explain",
        "update",
        "revisit",
        "validate",
    ];
    let times = [
        "before Friday",
        "after the launch",
        "in the afternoon",
        "with our partners",
        "at the next meeting",
        "during testing",
        "after the handover",
        "with the product team",
        "this month",
        "tomorrow morning",
        "during planning",
    ];
    let mut catalog = Vec::new();
    for i in 0..500 {
        let mut m =
            super::index_tests::meeting(&i.to_string(), "Weekly discussion", "", "", "", "");
        let mut raw = String::new();
        let mut lines = Vec::new();
        for j in 0..1200 {
            let k = i * 1200 + j;
            let text = if j == 450 + i % 300 {
                "We agreed on the project budget for next quarter".to_owned()
            } else if j == 805 {
                "Discuss the service\ncontract today".to_owned()
            } else if i == 42 && j == 900 {
                "Please confirm the lighthouse reservation".to_owned()
            } else {
                format!(
                    "Can we {} the {} {}?",
                    verbs[k % 13],
                    subjects[k % 12],
                    times[k % 11]
                )
            };
            raw.push_str(&text);
            raw.push('\n');
            lines.push(crate::core::Line {
                at: String::new(),
                seconds: Some(j as u64 * 4),
                who: format!("Speaker {}", j % 4),
                language: String::new(),
                text,
            });
        }
        m.lines = lines.into();
        m.transcript_raw = raw;
        m.rebuild_search();
        catalog.push(m);
    }
    for n in [100, 500] {
        for q in [
            "e",
            "budget",
            "budg",
            "project budget",
            "lighthouse",
            "budegt",
            "xylophone",
            "service contract",
        ] {
            let expected = super::search(&catalog[..n], q)
                .into_iter()
                .take(6)
                .collect::<Vec<_>>();
            for phase in ["before", "after"] {
                let mut ms = Vec::with_capacity(3);
                let mut mb = Vec::with_capacity(3);
                for _ in 0..3 {
                    let start = LOCAL.with(|v| v.get());
                    let t = std::time::Instant::now();
                    let rows = if phase == "after" {
                        super::search_first(&catalog[..n], q, 6)
                    } else {
                        super::search(&catalog[..n], q)
                            .into_iter()
                            .take(6)
                            .collect::<Vec<_>>()
                    };
                    std::hint::black_box(&rows);
                    ms.push(t.elapsed().as_secs_f64() * 1000.);
                    mb.push((LOCAL.with(|v| v.get()) - start) as f64 / 1e6);
                    assert_eq!(rows, expected);
                }
                ms.sort_by(f64::total_cmp);
                mb.sort_by(f64::total_cmp);
                println!(
                    "FINDER {phase} {n} {q:?} ms {:.4}/{:.4} MB {:.6}/{:.6}",
                    ms[1], ms[2], mb[1], mb[2]
                );
            }
        }
    }
}
