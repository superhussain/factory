//! Counts each thread's heap bytes, so a test can bound the memory a call holds.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

struct Counting;

#[global_allocator]
static HEAP: Counting = Counting;

thread_local! {
    static LIVE: Cell<isize> = const { Cell::new(0) };
    static PEAK: Cell<isize> = const { Cell::new(0) };
}

/// Adds bytes to this thread's count. `try_with` fails while a thread is being torn down.
fn add(bytes: isize) {
    let _ = LIVE.try_with(|live| {
        live.set(live.get() + bytes);
        let _ = PEAK.try_with(|peak| peak.set(peak.get().max(live.get())));
    });
}

// SAFETY: every call goes to System unchanged. The counting touches only const thread-locals, so it never allocates.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        add(layout.size() as isize);
        System.alloc(layout)
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        add(-(layout.size() as isize));
        System.dealloc(ptr, layout)
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        add(size as isize - layout.size() as isize);
        System.realloc(ptr, layout, size)
    }
}

/// The bytes this thread has allocated and not freed. Below zero when it frees another thread's.
pub fn live() -> isize {
    LIVE.with(Cell::get)
}

/// The most bytes `f` held at once on this thread, above what was live before it.
pub fn peak_of(f: impl FnOnce()) -> isize {
    let before = live();
    PEAK.with(|peak| peak.set(before));
    f();
    PEAK.with(Cell::get) - before
}
