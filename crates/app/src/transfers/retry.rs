//! Retry policy for known send failures (#16). Ambiguous outcomes never come
//! here: they go to reconciliation, because the remote effect may exist.
use gramvault_catalog::outbox::FailureCode;
use gramvault_domain::OperationId;

/// How the application treats a failure whose outcome is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureClass {
    /// Parameters, permissions, hashes, preconditions: no automatic retry
    /// until the conditions change and a new attempt is requested.
    Terminal,
    /// Transient network condition: exponential backoff with jitter.
    Transient,
    /// The service named a wait: never retry before its deadline.
    ServiceWait,
}

pub fn classify(code: FailureCode) -> FailureClass {
    match code {
        FailureCode::Network => FailureClass::Transient,
        FailureCode::RateLimited => FailureClass::ServiceWait,
        FailureCode::Permissions
        | FailureCode::Precondition
        | FailureCode::SourceChanged
        | FailureCode::DiskBudget
        | FailureCode::SourceUnreadable
        | FailureCode::InvalidData => FailureClass::Terminal,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryDecision {
    Fail(FailureCode),
    RetryAt(i64),
}

/// Delays are in milliseconds. TDLib already retries its own flood waits for a
/// pending request; this policy only schedules a NEW attempt after a failure
/// TDLib reported as final, so the same send is never retried twice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryPolicy {
    pub base_ms: i64,
    pub max_ms: i64,
    /// Interval between searches for the receipt of an ambiguous send.
    pub reconcile_ms: i64,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            base_ms: 1_000,
            max_ms: 5 * 60 * 1_000,
            reconcile_ms: 15_000,
        }
    }
}

impl RetryPolicy {
    /// Equal jitter: half of the capped exponential delay is fixed, the other
    /// half is spread deterministically per operation and attempt, so a
    /// restarted queue does not retry every job in the same instant.
    pub fn backoff_ms(&self, operation: OperationId, attempts: u64) -> i64 {
        let base = self.base_ms.max(1);
        let cap = self.max_ms.max(base);
        let exponent = u32::try_from(attempts.saturating_sub(1).min(30)).unwrap_or(30);
        let delay = base.saturating_mul(1_i64 << exponent).min(cap);
        let half = delay / 2;
        let spread = u64::try_from(delay - half + 1).unwrap_or(1);
        half + i64::try_from(mix(operation, attempts) % spread).unwrap_or(0)
    }

    /// Before an event is frozen the operation may fail terminally.
    pub fn data_failure(
        &self,
        operation: OperationId,
        code: FailureCode,
        attempts: u64,
        now_ms: i64,
        service_at_ms: i64,
    ) -> RetryDecision {
        match classify(code) {
            FailureClass::Terminal => RetryDecision::Fail(code),
            _ => RetryDecision::RetryAt(self.retry_at(
                operation,
                code,
                attempts,
                now_ms,
                service_at_ms,
            )),
        }
    }

    /// A frozen event is a commitment that cannot fail locally: even a
    /// terminal code is retried with the capped backoff, and the code stays
    /// visible as the last error until the condition is fixed.
    pub fn event_failure(
        &self,
        operation: OperationId,
        code: FailureCode,
        attempts: u64,
        now_ms: i64,
        service_at_ms: i64,
    ) -> i64 {
        self.retry_at(operation, code, attempts, now_ms, service_at_ms)
    }

    pub fn reconcile_at(&self, now_ms: i64) -> i64 {
        now_ms.saturating_add(self.reconcile_ms.max(1))
    }

    fn retry_at(
        &self,
        operation: OperationId,
        code: FailureCode,
        attempts: u64,
        now_ms: i64,
        service_at_ms: i64,
    ) -> i64 {
        let service = service_at_ms.max(now_ms);
        if classify(code) == FailureClass::ServiceWait {
            return service;
        }
        service.max(now_ms.saturating_add(self.backoff_ms(operation, attempts)))
    }
}

/// SplitMix64 over the operation ID and attempt number.
fn mix(operation: OperationId, attempts: u64) -> u64 {
    let bytes = operation.as_bytes();
    let high = u64::from_le_bytes(bytes[..8].try_into().unwrap_or_default());
    let low = u64::from_le_bytes(bytes[8..].try_into().unwrap_or_default());
    let mut z = (high ^ low ^ attempts).wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u128) -> OperationId {
        OperationId::from_uuid(uuid::Uuid::from_u128(
            0x1000_0000_0000_4000_8000_0000_0000_0000 + n,
        ))
        .unwrap()
    }

    #[test]
    fn backoff_grows_is_capped_and_keeps_half_the_delay() {
        let policy = RetryPolicy::default();
        for attempt in 1..40 {
            let exact = (1_000_i64 << (attempt - 1).min(30)).min(300_000);
            let delay = policy.backoff_ms(id(1), attempt);
            assert!(delay >= exact / 2 && delay <= exact, "{attempt}: {delay}");
        }
        assert_eq!(policy.backoff_ms(id(1), 7), policy.backoff_ms(id(1), 7));
        let spread: std::collections::HashSet<_> =
            (0..32).map(|n| policy.backoff_ms(id(n), 9)).collect();
        assert!(spread.len() > 16, "jitter separates operations");
    }

    #[test]
    fn service_waits_are_exact_and_never_early() {
        let policy = RetryPolicy::default();
        let at = |code, service| policy.data_failure(id(2), code, 5, 1_000, service);
        assert_eq!(
            at(FailureCode::RateLimited, 9_000),
            RetryDecision::RetryAt(9_000)
        );
        assert_eq!(
            at(FailureCode::RateLimited, 10),
            RetryDecision::RetryAt(1_000)
        );
        let RetryDecision::RetryAt(network) = at(FailureCode::Network, 1_500) else {
            panic!("network retries");
        };
        // Fifth attempt: 16 s capped delay, at least half of it, after now.
        assert!((1_000 + 8_000..=1_000 + 16_000).contains(&network));
        let RetryDecision::RetryAt(late) = at(FailureCode::Network, 900_000) else {
            panic!("network retries");
        };
        assert_eq!(late, 900_000, "a later service deadline wins");
    }

    #[test]
    fn terminal_codes_stop_data_but_not_frozen_events() {
        let policy = RetryPolicy::default();
        for code in [
            FailureCode::Permissions,
            FailureCode::Precondition,
            FailureCode::SourceChanged,
            FailureCode::DiskBudget,
            FailureCode::InvalidData,
            FailureCode::SourceUnreadable,
        ] {
            assert_eq!(
                policy.data_failure(id(3), code, 1, 0, 0),
                RetryDecision::Fail(code)
            );
            assert!(policy.event_failure(id(3), code, 1, 0, 0) >= 500);
        }
    }
}
