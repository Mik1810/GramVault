//! Per-view search debounce and logical cancellation. A stale completion must
//! never replace the results for newer input; it does not interrupt shared SQL.
use gramvault_catalog::{
    CatalogError, CatalogHandle,
    queries::{CatalogPage, PageCursor, search::SearchQuery},
};
use gramvault_domain::OperationId;
use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

#[derive(Clone)]
pub struct SearchController {
    handle: CatalogHandle,
    generation: Arc<AtomicU64>,
    id: OperationId,
    debounce: Duration,
}
#[derive(Clone)]
pub struct SearchTicket {
    query: SearchQuery,
    generation: u64,
    controller: OperationId,
}
pub struct SearchResult {
    pub generation: u64,
    pub page: CatalogPage,
}
impl SearchController {
    pub fn new(handle: CatalogHandle) -> Self {
        Self {
            handle,
            generation: Arc::new(AtomicU64::new(0)),
            id: OperationId::new_random(),
            debounce: Duration::from_millis(250),
        }
    }
    pub fn schedule(&self, query: SearchQuery) -> Result<SearchTicket, CatalogError> {
        let generation = self.advance()?;
        Ok(SearchTicket {
            query,
            generation,
            controller: self.id,
        })
    }
    fn advance(&self) -> Result<u64, CatalogError> {
        self.generation
            .try_update(Ordering::AcqRel, Ordering::Acquire, |v| v.checked_add(1))
            .map(|old| old + 1)
            .map_err(|_| CatalogError::InvalidOptions)
    }
    pub fn cancel(&self) -> Result<(), CatalogError> {
        self.advance().map(|_| ())
    }
    pub fn is_current(&self, generation: u64) -> bool {
        self.generation.load(Ordering::Acquire) == generation
    }
    /// Clone the ticket for subsequent pages. Scheduling fresh input invalidates
    /// the entire old session, including any in-flight page.
    pub fn execute(
        &self,
        ticket: SearchTicket,
        cursor: Option<PageCursor>,
    ) -> impl std::future::Future<Output = Result<SearchResult, CatalogError>> + Send + 'static
    {
        let controller = self.clone();
        async move {
            if ticket.controller != controller.id {
                return Err(CatalogError::InvalidOptions);
            }
            if !controller.is_current(ticket.generation) {
                return Err(CatalogError::Superseded);
            }
            if cursor.is_none() {
                tokio::time::sleep(controller.debounce).await;
            }
            if !controller.is_current(ticket.generation) {
                return Err(CatalogError::Superseded);
            }
            let result = controller.handle.search(ticket.query, cursor).await;
            if !controller.is_current(ticket.generation) {
                return Err(CatalogError::Superseded);
            }
            let page = result?;
            Ok(SearchResult {
                generation: ticket.generation,
                page,
            })
        }
    }
}

#[cfg(test)]
mod tests;
