use std::sync::OnceLock;

use tokio::runtime::Handle;

#[cfg(not(target_family = "wasm"))]
use tokio::runtime::Runtime;

/// Process-owned scheduler for work that outlives the host's current task or runtime.
#[cfg(not(target_family = "wasm"))]
pub(crate) fn background_runtime() -> Result<Handle, &'static std::io::Error> {
    static RUNTIME: OnceLock<std::io::Result<Runtime>> = OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .thread_name("apcore-background")
                .enable_all()
                .build()
        })
        .as_ref()
        .map(|runtime| runtime.handle().clone())
}

/// WASI hosts drive background work on their current single-threaded runtime.
#[cfg(target_family = "wasm")]
pub(crate) fn background_runtime() -> Result<Handle, &'static std::io::Error> {
    static NO_RUNTIME: OnceLock<std::io::Error> = OnceLock::new();
    Handle::try_current().map_err(|_| {
        NO_RUNTIME.get_or_init(|| {
            std::io::Error::other("APCore requires an active Tokio runtime on WASM")
        })
    })
}

/// Dispatch synchronous hooks on a worker thread where the host supports it.
/// WASI executes such callbacks cooperatively on the current runtime.
pub(crate) fn spawn_blocking<F, T>(task: F) -> tokio::task::JoinHandle<T>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    #[cfg(not(target_family = "wasm"))]
    {
        tokio::task::spawn_blocking(task)
    }
    #[cfg(target_family = "wasm")]
    {
        tokio::spawn(async move { task() })
    }
}
