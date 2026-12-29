//! pyzed: how long each phase of the event loop takes, measured inside the application.
//!
//! It is off until [`enable`] is called; a phase then costs two clock reads. Nothing is sent
//! anywhere: [`take`] hands the samples to the application.
use crate::core::time::Duration;

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

/// A phase of the event loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Handling a message.
    Update,
    /// Building the widgets of a window.
    View,
    /// Comparing the widgets with the last ones and placing them.
    Layout,
    /// Delivering events to the widgets.
    Interact,
    /// Recording what a window draws.
    Draw,
    /// Painting what was recorded and showing it on the screen.
    Present,
}

impl Phase {
    /// Every [`Phase`], in the order a frame goes through them.
    pub const ALL: [Self; 6] = [
        Self::Interact,
        Self::Update,
        Self::View,
        Self::Layout,
        Self::Draw,
        Self::Present,
    ];

    /// The name of the [`Phase`].
    pub fn name(self) -> &'static str {
        match self {
            Self::Update => "update",
            Self::View => "view",
            Self::Layout => "layout",
            Self::Interact => "interact",
            Self::Draw => "draw",
            Self::Present => "present",
        }
    }
}

/// The samples kept until they are taken; the oldest half is dropped past it.
const LIMIT: usize = 1 << 18;

static ENABLED: AtomicBool = AtomicBool::new(false);
static SAMPLES: Mutex<Vec<(Phase, Duration)>> = Mutex::new(Vec::new());

/// Starts timing the phases.
pub fn enable() {
    ENABLED.store(true, Ordering::Relaxed);
}

/// Stops timing the phases.
pub fn disable() {
    ENABLED.store(false, Ordering::Relaxed);
}

/// Whether the phases are being timed.
pub fn is_enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// Adds a sample.
pub fn record(phase: Phase, time: Duration) {
    let mut samples = SAMPLES.lock().expect("Lock the profile");

    if samples.len() >= LIMIT {
        drop(samples.drain(..LIMIT / 2));
    }

    samples.push((phase, time));
}

/// Takes the samples recorded so far, in order.
pub fn take() -> Vec<(Phase, Duration)> {
    std::mem::take(&mut *SAMPLES.lock().expect("Lock the profile"))
}
