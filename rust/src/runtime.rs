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

#[cfg(test)]
mod boundary_tests {
    use std::path::{Path, PathBuf};

    fn collect_rs(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                collect_rs(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                out.push(path);
            }
        }
    }

    /// Artifact check for 0.35 Core Contracts §1.2 option (b): the lazy
    /// `background_runtime()` is the sole permitted runtime constructor in
    /// Core. Without this test the documented exception can silently grow a
    /// second process-global runtime helper.
    #[test]
    fn background_runtime_is_the_only_runtime_constructor() {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        collect_rs(&src, &mut files);
        let offenders: Vec<_> = files
            .into_iter()
            .filter(|path| path.file_name().is_some_and(|name| name != "runtime.rs"))
            .filter(|path| {
                let text = std::fs::read_to_string(path).unwrap_or_default();
                text.contains("new_multi_thread")
                    || text.contains("Runtime::new(")
                    || text.contains("new_current_thread")
            })
            .collect();
        assert!(
            offenders.is_empty(),
            "Core must not construct a Tokio runtime outside runtime.rs: {offenders:?}"
        );
    }
}
