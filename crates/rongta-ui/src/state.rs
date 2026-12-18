//! Platform independent plumbing for the COM/CPSUI glue: panic containment,
//! non-wrapping reference counters and the table that owns property page
//! state.
//!
//! Kept out of `oemui.rs` so it can be unit tested on any host.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::ThreadId;

/// Run an FFI entry point's body, mapping a panic to `on_panic`.
///
/// Every `extern "system"` function of the DLL goes through here so a
/// panic never unwinds into the (C/C++) host process.
pub fn ffi_guard<T>(on_panic: T, body: impl FnOnce() -> T) -> T {
    catch_unwind(AssertUnwindSafe(body)).unwrap_or(on_panic)
}

/// Lock a mutex, ignoring poisoning (the protected data stays consistent:
/// every critical section is a single push/remove/lookup).
pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Atomically replace `n` with `f(n)` unless `f` returns `None`. Returns
/// `Ok(previous)` or `Err(current)`. (A compare-exchange loop, which works
/// on every supported compiler; `fetch_update` is being renamed.)
fn update(counter: &AtomicU32, f: impl Fn(u32) -> Option<u32>) -> Result<u32, u32> {
    let mut current = counter.load(Ordering::SeqCst);
    loop {
        let next = f(current).ok_or(current)?;
        match counter.compare_exchange_weak(current, next, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(previous) => return Ok(previous),
            Err(actual) => current = actual,
        }
    }
}

/// Increment a counter, saturating instead of wrapping. Returns the new
/// value.
pub fn counter_inc(counter: &AtomicU32) -> u32 {
    match update(counter, |n| n.checked_add(1)) {
        Ok(previous) => previous + 1,
        Err(current) => current,
    }
}

/// Decrement a counter, never below zero. Returns the new value, or `None`
/// when it already was zero (an over-release by the caller).
pub fn counter_dec(counter: &AtomicU32) -> Option<u32> {
    update(counter, |n| n.checked_sub(1))
        .ok()
        .map(|previous| previous - 1)
}

/// Highest page id. Ids stay positive as `i32` so they survive the round
/// trip through `LPARAM` on 32-bit Windows.
pub const MAX_PAGE_ID: u32 = i32::MAX as u32;

/// A page id carried in an `LPARAM`, if the value can be one.
pub fn id_from_lparam(value: isize) -> Option<u32> {
    u32::try_from(value)
        .ok()
        .filter(|id| (1..=MAX_PAGE_ID).contains(id))
}

struct Entry<T> {
    id: u32,
    creator: ThreadId,
    bound: bool,
    state: Arc<T>,
}

struct Inner<T> {
    next: u32,
    entries: Vec<Entry<T>>,
}

/// Owner of property page state, keyed by a small integer id.
///
/// Windows only ever sees the id (as `lParamInit`, `PROPSHEETPAGEW.lParam`
/// and a window property), never a pointer, so nothing Windows hands back
/// is dereferenced as page state. The table entry is the single owner:
/// [`PageTable::unregister`] is idempotent, so a CPSUI `DESTROY` that
/// arrives after the caller already gave up (or the other way round) can
/// never free anything twice. Code that is using a page holds an `Arc`.
pub struct PageTable<T> {
    inner: Mutex<Inner<T>>,
}

impl<T> PageTable<T> {
    pub const fn new() -> Self {
        PageTable {
            inner: Mutex::new(Inner {
                next: 1,
                entries: Vec::new(),
            }),
        }
    }

    /// Add a page created on the current thread. Returns its id: never 0,
    /// never one that is still in use.
    pub fn register(&self, state: T) -> Option<u32> {
        let mut inner = lock(&self.inner);
        for _ in 0..1024 {
            let id = inner.next;
            inner.next = if id >= MAX_PAGE_ID { 1 } else { id + 1 };
            if !inner.entries.iter().any(|e| e.id == id) {
                inner.entries.push(Entry {
                    id,
                    creator: std::thread::current().id(),
                    bound: false,
                    state: Arc::new(state),
                });
                return Some(id);
            }
        }
        None
    }

    /// Remove a page. Returns whether it was present; unknown ids are
    /// ignored.
    pub fn unregister(&self, id: u32) -> bool {
        let removed = {
            let mut inner = lock(&self.inner);
            inner
                .entries
                .iter()
                .position(|e| e.id == id)
                .map(|at| inner.entries.swap_remove(at))
        };
        // The state is dropped outside the lock.
        removed.is_some()
    }

    /// The state of a live page.
    pub fn get(&self, id: u32) -> Option<Arc<T>> {
        lock(&self.inner)
            .entries
            .iter()
            .find(|e| e.id == id)
            .map(|e| Arc::clone(&e.state))
    }

    /// True when no page is alive.
    pub fn is_empty(&self) -> bool {
        lock(&self.inner).entries.is_empty()
    }

    /// Claim a page for a dialog that receives `WM_INITDIALOG`.
    ///
    /// `candidate` is the `PROPSHEETPAGEW.lParam` Windows passed back, which
    /// normally is the id. Only an unclaimed page created on the current
    /// thread is accepted. If the candidate does not name one (a CPSUI
    /// version could substitute its own value), the only unclaimed page of
    /// this thread is used; with several candidates nothing is guessed.
    pub fn bind(&self, candidate: Option<isize>) -> Option<(u32, Arc<T>)> {
        let mut inner = lock(&self.inner);
        let me = std::thread::current().id();
        let open = |e: &Entry<T>| e.creator == me && !e.bound;
        let index = candidate
            .and_then(id_from_lparam)
            .and_then(|id| inner.entries.iter().position(|e| e.id == id && open(e)))
            .or_else(|| {
                let mut unclaimed = inner
                    .entries
                    .iter()
                    .enumerate()
                    .filter(|(_, e)| open(e))
                    .map(|(i, _)| i);
                match (unclaimed.next(), unclaimed.next()) {
                    (Some(only), None) => Some(only),
                    _ => None,
                }
            })?;
        let entry = &mut inner.entries[index];
        entry.bound = true;
        Some((entry.id, Arc::clone(&entry.state)))
    }
}

impl<T> Default for PageTable<T> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_ids_are_unique_and_removal_is_idempotent() {
        let table = PageTable::new();
        let a = table.register("a").unwrap();
        let b = table.register("b").unwrap();
        assert_ne!(a, b);
        assert_ne!(a, 0);
        assert_eq!(table.get(a).as_deref(), Some(&"a"));
        assert!(table.unregister(a));
        assert!(!table.unregister(a));
        assert!(table.get(a).is_none());
        assert_eq!(table.get(b).as_deref(), Some(&"b"));
        assert!(table.unregister(b));
        assert!(table.is_empty());
    }

    #[test]
    fn state_outlives_unregister_while_in_use() {
        let table = PageTable::new();
        let id = table.register(String::from("page")).unwrap();
        let held = table.get(id).unwrap();
        table.unregister(id);
        assert_eq!(*held, "page");
    }

    #[test]
    fn ids_wrap_without_reusing_live_ones() {
        let table = PageTable::new();
        lock(&table.inner).next = MAX_PAGE_ID;
        let last = table.register(1).unwrap();
        assert_eq!(last, MAX_PAGE_ID);
        let first = table.register(2).unwrap();
        assert_eq!(first, 1);
        lock(&table.inner).next = 1;
        assert_eq!(table.register(3), Some(2));
    }

    #[test]
    fn binding_uses_the_id_or_the_only_unclaimed_page() {
        let table = PageTable::new();
        let a = table.register('a').unwrap();
        // A pointer-like value falls back to the only unclaimed page.
        let foreign = 0x7ff6_1234_5678u64 as isize;
        assert_eq!(table.bind(Some(foreign)).unwrap().0, a);
        // Already claimed: nothing left to bind.
        assert!(table.bind(Some(a as isize)).is_none());
        let b = table.register('b').unwrap();
        let c = table.register('c').unwrap();
        // Two unclaimed pages: only an exact id binds, nothing is guessed.
        assert!(table.bind(None).is_none());
        assert!(table.bind(Some(foreign)).is_none());
        assert_eq!(table.bind(Some(c as isize)).unwrap().0, c);
        assert_eq!(table.bind(None).unwrap().0, b);
    }

    #[test]
    fn pages_of_other_threads_are_not_bound() {
        let table = std::sync::Arc::new(PageTable::new());
        let id = {
            let table = std::sync::Arc::clone(&table);
            std::thread::spawn(move || table.register(()).unwrap())
                .join()
                .unwrap()
        };
        assert!(table.bind(Some(id as isize)).is_none());
        assert!(table.bind(None).is_none());
        assert!(table.get(id).is_some());
    }

    #[test]
    fn lparam_ids() {
        assert_eq!(id_from_lparam(0), None);
        assert_eq!(id_from_lparam(-1), None);
        assert_eq!(id_from_lparam(7), Some(7));
        assert_eq!(id_from_lparam(MAX_PAGE_ID as isize), Some(MAX_PAGE_ID));
        #[cfg(target_pointer_width = "64")]
        assert_eq!(id_from_lparam(MAX_PAGE_ID as isize + 1), None);
    }

    #[test]
    fn counters_never_wrap() {
        let counter = AtomicU32::new(0);
        assert_eq!(counter_dec(&counter), None);
        assert_eq!(counter.load(Ordering::SeqCst), 0);
        assert_eq!(counter_inc(&counter), 1);
        assert_eq!(counter_dec(&counter), Some(0));
        let full = AtomicU32::new(u32::MAX);
        assert_eq!(counter_inc(&full), u32::MAX);
    }

    #[test]
    fn panics_are_contained() {
        assert_eq!(ffi_guard(-1, || panic!("boom")), -1);
        assert_eq!(ffi_guard(-1, || 5), 5);
    }
}
