//! Runs a blocking API call on a worker thread and hands the result back to the UI thread.

use std::sync::mpsc::{Receiver, TryRecvError, channel};

/// A request in flight. Poll it every frame with [`Task::poll`].
pub struct Task<T> {
    rx: Receiver<Result<T, String>>,
}

impl<T: Send + 'static> Task<T> {
    /// Starts `job` on a new thread and asks egui to repaint when it finishes.
    ///
    /// **Inputs:** `ctx` – egui context to wake; `job` – the blocking call.
    /// **Output:** the [`Task`] handle.
    pub fn spawn(
        ctx: &eframe::egui::Context,
        job: impl FnOnce() -> Result<T, String> + Send + 'static,
    ) -> Task<T> {
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(job());
            ctx.request_repaint();
        });
        Task { rx }
    }

    /// Checks whether the result has arrived.
    ///
    /// **Inputs:** `self`. **Output:** `Some(result)` once (then the task is finished),
    /// `None` while still running.
    pub fn poll(&self) -> Option<Result<T, String>> {
        match self.rx.try_recv() {
            Ok(r) => Some(r),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err("worker thread stopped".into())),
        }
    }
}

/// Polls an optional task slot: returns the result once and empties the slot.
///
/// **Inputs:** `slot` – where the task is kept. **Output:** the result when it has arrived.
pub fn take<T: Send + 'static>(slot: &mut Option<Task<T>>) -> Option<Result<T, String>> {
    let r = slot.as_ref()?.poll()?;
    *slot = None;
    Some(r)
}
