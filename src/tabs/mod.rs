//! One page per tool. The input fields of each page are saved between runs.

pub mod curl;
pub mod fping;
pub mod iperf;
pub mod ping;
pub mod tcping;

use crate::net::Job;
use std::sync::mpsc::TryRecvError;

/// Hands every waiting event to `handle` and clears `job` once it has finished.
fn drain<E>(job: &mut Option<Job<E>>, mut handle: impl FnMut(E)) {
    while let Some(j) = job {
        match j.rx.try_recv() {
            Ok(event) => handle(event),
            Err(TryRecvError::Empty) => break,
            Err(TryRecvError::Disconnected) => *job = None,
        }
    }
}

/// Lets background threads trigger a repaint.
fn waker(ui: &eframe::egui::Ui) -> crate::net::Wake {
    let ctx = ui.ctx().clone();
    std::sync::Arc::new(move || ctx.request_repaint())
}

fn millis(ms: u32) -> std::time::Duration {
    std::time::Duration::from_millis(ms.into())
}
