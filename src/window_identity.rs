//! Shell-owned identity: never a process ID or client-selected object number.
use core::sync::atomic::{AtomicU32, Ordering};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) struct WindowId(u32);

#[derive(Default)]
pub(crate) struct IdSource(AtomicU32);
impl IdSource {
    pub(crate) const fn new() -> Self { Self(AtomicU32::new(0)) }
    pub(crate) fn allocate(&self) -> Option<WindowId> {
        // Use compare_exchange instead of a wrapping fetch_add. Works on
        // stable toolchains as well as the pinned nightly.
        let mut last = self.0.load(Ordering::Relaxed);
        loop {
            // Lua's existing numeric window capability domain uses positive i32.
            let next = last.checked_add(1).filter(|id| *id <= i32::MAX as u32)?;
            match self.0.compare_exchange_weak(last,next,Ordering::Relaxed,Ordering::Relaxed) {
                Ok(_) => return Some(WindowId(next)),
                Err(actual) => last = actual,
            }
        }
    }
}
static IDS: IdSource = IdSource::new();
impl WindowId {
    pub(crate) fn get(self) -> u32 { self.0 }
    pub(crate) fn allocate() -> Option<Self> { IDS.allocate() }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn monotonic_shell_ids_are_nonzero_and_never_wrap() {
        let local = IdSource::new();
        assert_eq!(local.allocate(), Some(WindowId(1)));
        assert_eq!(local.allocate(), Some(WindowId(2)));
        let edge = IdSource(AtomicU32::new(i32::MAX as u32 - 1));
        assert_eq!(edge.allocate(), Some(WindowId(i32::MAX as u32)));
        assert_eq!(edge.allocate(), None);
        assert_eq!(edge.allocate(), None);
    }
}
