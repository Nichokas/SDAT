//! The OS network, watched from startup: the offline indicators and the
//! Listen Together lock read it.
use gtk::gio;
use gtk::gio::prelude::*;

use crate::global_signal;
use crate::signals::State;

global_signal!(pub fn online() -> State<bool> = State::new(true));

pub fn init() {
    let monitor = gio::NetworkMonitor::default();
    online().set(monitor.is_network_available());
    monitor.connect_network_changed(|_, available| {
        // Failures seen before the network came back say nothing about it;
        // the next failed call sets them again.
        if available {
            tonearm_core::diag::reset_service_health();
            crate::live::network_changed();
        }
        if online().get() != available {
            online().set(available);
        }
    });
}
