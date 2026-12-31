//! Keep the last successful submission. An explicit reveal bypasses both checks.
#[derive(Debug, Default)]
pub struct PayloadGate {
    last: Option<(u64, String)>,
}

impl PayloadGate {
    pub fn deliver(
        &mut self,
        revision: u64,
        reveal: bool,
        encode: impl FnOnce() -> String,
        send: impl FnOnce(&str) -> bool,
    ) -> bool {
        if !reveal && self.last.as_ref().is_some_and(|(r, _)| *r == revision) {
            return false;
        }
        let json = encode();
        if !reveal {
            if let Some((r, previous)) = &mut self.last {
                if json == *previous {
                    *r = revision;
                    return false;
                }
            }
        }
        if !send(&json) {
            return false;
        }
        self.last = Some((revision, json));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::PayloadGate;

    #[test]
    fn skips_encoding_and_identical_submissions_but_replays_explicit_reveals() {
        let mut gate = PayloadGate::default();
        let encode = || "same".to_owned();
        assert!(gate.deliver(1, false, encode, |_| true));
        assert!(!gate.deliver(1, false, || unreachable!(), |_| unreachable!()));
        assert!(!gate.deliver(2, false, encode, |_| unreachable!()));
        assert!(!gate.deliver(2, false, || unreachable!(), |_| unreachable!()));
        assert!(gate.deliver(2, true, encode, |_| true));
        assert!(!gate.deliver(2, false, || unreachable!(), |_| unreachable!()));
        assert!(gate.deliver(3, false, || "next".to_owned(), |_| true));
    }

    #[test]
    fn failed_delivery_can_be_retried() {
        let mut gate = PayloadGate::default();
        let encode = || "retry".to_owned();
        assert!(!gate.deliver(1, false, encode, |_| false));
        assert!(gate.deliver(1, false, encode, |_| true));
    }
}
