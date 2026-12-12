use apcore::{APCore, Executor, Registry};

// Explicitly opt into the legacy pipeline for tests of its contracts.
pub fn legacy_client() -> APCore {
    let executor = Executor::new_default(Registry::new());
    APCore::with_executor(executor)
}
