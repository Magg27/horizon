use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct FirstPresentation {
    opened: Option<Instant>,
    resolved: bool,
}

impl FirstPresentation {
    pub(super) fn open(&mut self, now: Instant) {
        if self.opened.is_none() {
            self.opened = Some(now);
            self.resolved = false;
        }
    }

    pub(super) fn opened_at(&self) -> Option<Instant> {
        self.opened
    }

    pub(super) fn resolve(&mut self) {
        self.resolved = true;
    }

    pub(super) fn hide(&mut self) {
        *self = Self::default();
    }

    pub(super) fn defer_native(&self, now: Instant, pending: bool) -> bool {
        !self.resolved
            && pending
            && self.opened.is_some_and(|start| {
                now.saturating_duration_since(start) < Duration::from_millis(750)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_is_deferred_only_for_an_open_pending_hook() {
        let now = Instant::now();
        let mut state = FirstPresentation::default();
        assert!(!state.defer_native(now, true));
        state.open(now);
        assert!(!state.defer_native(now, false));
        assert!(state.defer_native(now, true));
        assert!(state.defer_native(now + Duration::from_millis(749), true));
        assert!(!state.defer_native(now + Duration::from_millis(750), true));
        state.open(now + Duration::from_millis(750));
        assert!(!state.defer_native(now + Duration::from_millis(751), true));
    }

    #[test]
    fn completed_or_failed_hook_restores_native_without_waiting_again() {
        let now = Instant::now();
        let mut state = FirstPresentation::default();
        state.open(now);
        state.resolve();
        assert!(!state.defer_native(now, false));
        assert!(!state.defer_native(now, true));
        state.open(now + Duration::from_millis(1));
        assert!(!state.defer_native(now + Duration::from_millis(1), true));
    }

    #[test]
    fn reopening_starts_a_fresh_deadline() {
        let now = Instant::now();
        let mut state = FirstPresentation::default();
        state.open(now);
        state.resolve();
        state.hide();
        assert!(!state.defer_native(now, true));
        let next = now + Duration::from_secs(2);
        state.open(next);
        assert_eq!(state.opened_at(), Some(next));
        assert!(state.defer_native(next, true));
    }
}
