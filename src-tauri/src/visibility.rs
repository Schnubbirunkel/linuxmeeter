//! Is the mixer window on screen? Metering and drawing stop while it is not.
//!
//! Closing to the tray unmaps the window. Minimizing does not: on X11 GTK reports
//! it as ICONIFIED, but Wayland never tells a GTK 3 program that it is minimized.
//! What a Wayland compositor does do is stop asking for frames, and GTK's frame
//! clock then stands still. So ask the clock for a frame once a second, and when
//! none has come by the next time, nobody sees the window. The request stays
//! pending, so nothing runs until the compositor shows the window again, and
//! that same frame is the wake-up.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk::glib::ControlFlow;
use gtk::prelude::*;

const PROBE: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Default, Debug, PartialEq)]
struct Seen {
    mapped: bool,
    iconified: bool,
    /// A frame was requested and has not come yet.
    waiting: bool,
    /// The compositor lets us wait: minimized, or on another desktop.
    stalled: bool,
}

impl Seen {
    fn visible(&self) -> bool {
        self.mapped && !self.iconified && !self.stalled
    }

    /// Once per `PROBE`. Returns whether to request a frame.
    fn probe(&mut self) -> bool {
        if !self.mapped || self.iconified {
            return false;
        }
        if self.waiting {
            self.stalled = true;
            return false;
        }
        self.waiting = true;
        true
    }

    fn frame(&mut self) {
        self.waiting = false;
        self.stalled = false;
    }
}

struct Watch {
    seen: Cell<Seen>,
    reported: Cell<Option<bool>>,
    on_change: RefCell<Box<dyn FnMut(bool)>>,
}

impl Watch {
    fn update<R>(&self, f: impl FnOnce(&mut Seen) -> R) -> R {
        let mut seen = self.seen.get();
        let r = f(&mut seen);
        self.seen.set(seen);
        let visible = seen.visible();
        if self.reported.replace(Some(visible)) != Some(visible) {
            tracing::debug!("window visible: {visible} ({seen:?})");
            (self.on_change.borrow_mut())(visible);
        }
        r
    }
}

/// Calls `on_change` now and whenever the window appears or disappears.
/// GTK main thread only.
pub fn watch(window: &gtk::ApplicationWindow, on_change: impl FnMut(bool) + 'static) {
    let watch = Rc::new(Watch {
        seen: Cell::default(),
        reported: Cell::new(None),
        on_change: RefCell::new(Box::new(on_change)),
    });

    let w = watch.clone();
    window.connect_map(move |_| {
        w.update(|s| {
            s.mapped = true;
            s.stalled = false;
        })
    });
    let w = watch.clone();
    window.connect_unmap(move |_| w.update(|s| s.mapped = false));
    let w = watch.clone();
    window.connect_window_state_event(move |_, e| {
        let iconified = e
            .new_window_state()
            .contains(gtk::gdk::WindowState::ICONIFIED);
        w.update(|s| s.iconified = iconified);
        gtk::glib::Propagation::Proceed
    });
    let mapped = window.is_mapped();
    watch.update(|s| s.mapped = mapped);

    if !window.display().backend().is_wayland() {
        return;
    }
    let window = window.downgrade();
    gtk::glib::timeout_add_local(PROBE, move || {
        let Some(window) = window.upgrade() else {
            return ControlFlow::Break;
        };
        if watch.update(Seen::probe) {
            let w = watch.clone();
            window.add_tick_callback(move |_, _| {
                w.update(Seen::frame);
                ControlFlow::Break
            });
            // Only a painted frame is handed to the compositor; one pixel will do.
            window.queue_draw_area(0, 0, 1, 1);
        }
        ControlFlow::Continue
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown() -> Seen {
        Seen {
            mapped: true,
            ..Default::default()
        }
    }

    #[test]
    fn frames_that_keep_coming_mean_visible() {
        let mut s = shown();
        for _ in 0..3 {
            assert!(s.probe());
            assert!(s.visible());
            s.frame();
        }
        assert!(s.visible());
    }

    #[test]
    fn a_missing_frame_means_hidden_until_it_comes() {
        let mut s = shown();
        assert!(s.probe());
        // No further requests pile up while waiting.
        assert!(!s.probe());
        assert!(!s.visible());
        assert!(!s.probe());
        s.frame();
        assert!(s.visible());
        assert!(s.probe());
    }

    #[test]
    fn minimized_or_unmapped_is_hidden_and_not_probed() {
        for mut s in [
            Seen {
                iconified: true,
                ..shown()
            },
            Seen::default(),
        ] {
            assert!(!s.visible());
            assert!(!s.probe());
        }
    }
}
