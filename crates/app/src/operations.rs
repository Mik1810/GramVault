//! Durable acceptance and bounded progress flushing. Actual copying, transport,
//! commit/reducer and reconciliation are owned by their later milestones.
use gramvault_catalog::{
    CatalogError, CatalogHandle,
    outbox::{DataPlan, Intention, OperationSnapshot, ProgressUpdate},
};
use gramvault_domain::{
    OperationId, VaultId,
    commands::{Action, Command},
};
use gramvault_protocol::scalars::Timestamp;
use std::time::{Duration, Instant, SystemTime};

#[derive(Clone)]
pub struct OperationService {
    catalog: CatalogHandle,
}
impl OperationService {
    pub fn new(catalog: CatalogHandle) -> Self {
        Self { catalog }
    }
    /// Prepare before submitting. Keep this ID if acknowledgement is lost;
    /// changing an intention creates a fresh draft/operation ID.
    pub fn draft(&self, vault_id: VaultId, action: Action, data: DataPlan) -> Intention {
        Intention::new(
            Command {
                operation_id: OperationId::new_random(),
                vault_id,
                action,
            },
            data,
        )
    }
    /// Success is returned only after the catalog transaction commits.
    pub async fn submit(&self, draft: Intention) -> Result<OperationSnapshot, CatalogError> {
        let now =
            Timestamp::from_system_time(SystemTime::now()).ok_or(CatalogError::InvalidOptions)?;
        self.catalog.enqueue(draft, now).await
    }
    /// UI can update every packet; disk persistence is gated independently.
    pub async fn flush_progress(
        &self,
        gate: &mut ProgressGate,
        update: ProgressUpdate,
        now: Instant,
        force: bool,
    ) -> Result<bool, CatalogError> {
        if !gate.should_flush(now, update.bytes_done, force) {
            return Ok(false);
        }
        let bytes = update.bytes_done;
        self.catalog.update_progress(update).await?;
        gate.acknowledge(now, bytes);
        Ok(true)
    }
}
/// Coalesces UI progress per operation: at most one emission per interval
/// (100 ms by default), plus forced emissions for phase changes. Independent
/// of persistence, which `ProgressGate` throttles separately.
pub struct ProgressCoalescer {
    interval: Duration,
    last: std::collections::HashMap<OperationId, (Instant, u64)>,
}
impl Default for ProgressCoalescer {
    fn default() -> Self {
        Self::new(Duration::from_millis(100))
    }
}
impl ProgressCoalescer {
    pub fn new(interval: Duration) -> Self {
        Self {
            interval,
            last: std::collections::HashMap::new(),
        }
    }
    /// Returns the value to show now, or None if it is coalesced away.
    pub fn offer(&mut self, id: OperationId, bytes: u64, now: Instant, force: bool) -> Option<u64> {
        let emit = self.last.get(&id).is_none_or(|(time, previous)| {
            force || (bytes != *previous && now.saturating_duration_since(*time) >= self.interval)
        });
        emit.then(|| {
            self.last.insert(id, (now, bytes));
            bytes
        })
    }
    pub fn finish(&mut self, id: OperationId) {
        self.last.remove(&id);
    }
}
/// One gate per transfer task. A failed persistence never advances the gate.
pub struct ProgressGate {
    last: Option<(Instant, u64)>,
}
impl Default for ProgressGate {
    fn default() -> Self {
        Self::new()
    }
}
impl ProgressGate {
    pub fn new() -> Self {
        Self { last: None }
    }
    pub fn should_flush(&self, now: Instant, bytes: u64, force: bool) -> bool {
        self.last.is_none_or(|(time, previous)| {
            bytes > previous
                && (force || now.saturating_duration_since(time) >= Duration::from_millis(500))
        })
    }
    pub fn acknowledge(&mut self, now: Instant, bytes: u64) {
        self.last = Some((now, bytes));
    }
}

#[cfg(test)]
mod tests;
