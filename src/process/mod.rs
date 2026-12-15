//! 移植自 clash-verge-rev `src-tauri/src/process/async_handler.rs`，运行时由 Tauri 换成 tokio。

use std::future::Future;
use tokio::task::JoinHandle;

pub struct AsyncHandler;

impl AsyncHandler {
    pub(crate) fn start_driver<H>((handle, driver): (H, impl Future<Output = ()> + Send + 'static)) -> H {
        Self::spawn(move || driver);
        handle
    }

    #[inline]
    #[track_caller]
    pub fn spawn<F, Fut>(f: F) -> JoinHandle<()>
    where
        F: FnOnce() -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        tokio::spawn(f())
    }

    #[inline]
    #[track_caller]
    pub fn spawn_blocking<T, F>(f: F) -> JoinHandle<T>
    where
        F: FnOnce() -> T + Send + 'static,
        T: Send + 'static,
    {
        tokio::task::spawn_blocking(f)
    }
}
