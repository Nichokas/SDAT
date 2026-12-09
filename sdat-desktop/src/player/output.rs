//! Where playbin's audio goes. Bit-perfect playback hands the decoded samples to the device untouched: no
//! `ReplayGain`, unity volume, and a sink that neither mixes nor resamples where the system lets it.
use gst::prelude::*;
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::signals::State;
use crate::{global_signal, settings};

/// What bit-perfect playback runs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BitPerfect {
    Off,
    /// `pipewiresink`, with the graph switched to each track's sample rate.
    #[cfg(unix)]
    PipeWire,
    /// `wasapi2sink` in exclusive mode.
    #[cfg(windows)]
    WasapiExclusive,
    /// On, but this system has no such sink: the default one plays, without normalization and at unity volume.
    Unavailable,
}

global_signal!(pub fn bit_perfect_changed() -> State<BitPerfect> = State::new(BitPerfect::Off));

/// How playbin is set up for the output.
#[derive(Debug, Clone, PartialEq)]
struct Route {
    /// `None` lets playbin pick its own sink.
    sink: Option<gst::Element>,
    /// playbin's volume element, for sinks without a volume of their own. Even at unity gain it is not neutral: it
    /// takes no 24-bit samples in 32-bit words, so a 24-bit FLAC stream gets repacked on its way through.
    soft_volume: bool,
    native_audio: bool,
}

thread_local! {
    static ROUTE: RefCell<Route> = const { RefCell::new(Route { sink: None, soft_volume: true, native_audio: false }) };
    static FALLBACK_TRIAL: RefCell<Option<(Route, BitPerfect)>> = const { RefCell::new(None) };
}

/// Element message posted when a stream's sample format differs from the one `pipewiresink` connected with.
const FORMAT_CHANGED: &str = "sdat-output-format-changed";

/// Picks the sink for the `bit-perfect` setting; [`apply`] hands it to playbin.
pub fn select(on: bool) {
    FALLBACK_TRIAL.with(|t| t.borrow_mut().take());
    let (state, sink) = if on { bit_perfect_sink() } else { (BitPerfect::Off, None) };
    if state == BitPerfect::Unavailable {
        log::warn!("bit-perfect playback has no sink on this system; playing through the default output");
    }
    #[cfg(windows)]
    let native_audio = state == BitPerfect::WasapiExclusive;
    #[cfg(not(windows))]
    let native_audio = false;
    ROUTE.with(|r| *r.borrow_mut() = Route { sink, soft_volume: !on, native_audio });
    bit_perfect_changed().set(state);
}

#[cfg(unix)]
fn bit_perfect_sink() -> (BitPerfect, Option<gst::Element>) {
    pipewire_sink().map_or((BitPerfect::Unavailable, None), |s| (BitPerfect::PipeWire, Some(s)))
}

#[cfg(windows)]
fn bit_perfect_sink() -> (BitPerfect, Option<gst::Element>) {
    wasapi_exclusive_sink().map_or((BitPerfect::Unavailable, None), |s| (BitPerfect::WasapiExclusive, Some(s)))
}

#[cfg(unix)]
fn pipewire_sink() -> Option<gst::Element> {
    // node.force-rate=0 switches the graph to the node.rate pipewiresink sets from the caps, even to a rate outside
    // default.clock.allowed-rates, so PipeWire does not resample; locked volumes keep mixers from scaling the samples.
    let props = gst::Structure::builder("props")
        .field("application.name", "SDAT")
        .field("node.force-rate", 0i32)
        .field("channelmix.lock-volumes", true)
        .build();
    let sink = gst::ElementFactory::make("pipewiresink").property("stream-properties", props).build().ok()?;
    // Older versions resample by default to follow the pipeline clock.
    if sink.has_property("slave-method") {
        sink.set_property_from_str("slave-method", "none");
    }
    // Opening connects to the PipeWire daemon: the element can exist on a system that does not run one.
    let opens = sink.set_state(gst::State::Ready).is_ok();
    let _ = sink.set_state(gst::State::Null);
    if !opens {
        return None;
    }
    guard_stream_format(&sink);
    Some(sink)
}

#[cfg(windows)]
fn wasapi_exclusive_sink() -> Option<gst::Element> {
    // wasapi2sink offers the device's native formats in exclusive mode since GStreamer 1.28.
    let sink = gst::ElementFactory::make("wasapi2sink").build().ok()?;
    if !sink.has_property("exclusive") {
        return None;
    }
    sink.set_property("exclusive", true);
    Some(sink)
}

fn route_of(playbin: &gst::Element) -> Route {
    Route {
        sink: playbin.property("audio-sink"),
        soft_volume: has_flag(playbin, "soft-volume"),
        native_audio: has_flag(playbin, "native-audio"),
    }
}

/// Sets playbin up for the selected output. Playbin only takes a new sink while it is in NULL or READY.
pub fn apply(playbin: &gst::Element) {
    let want = ROUTE.with(|r| r.borrow().clone());
    if route_of(playbin) != want {
        playbin.set_property("audio-sink", &want.sink);
        set_flag(playbin, "soft-volume", want.soft_volume);
        // Exclusive mode bypasses the Windows mixer; native-audio bypasses playbin's converters.
        set_flag(playbin, "native-audio", want.native_audio);
    }
}

/// Whether playbin is still set up for another output than the selected one.
pub fn pending(playbin: &gst::Element) -> bool {
    ROUTE.with(|r| *r.borrow() != route_of(playbin))
}

fn has_flag(playbin: &gst::Element, nick: &str) -> bool {
    let flags = playbin.property_value("flags");
    glib::FlagsClass::with_type(flags.type_()).is_some_and(|c| c.is_set_by_nick(&flags, nick))
}

fn set_flag(playbin: &gst::Element, nick: &str, on: bool) {
    let flags = playbin.property_value("flags");
    let Some(class) = glib::FlagsClass::with_type(flags.type_()) else { return };
    let Some(builder) = class.builder_with_value(flags) else { return };
    let builder = if on { builder.set_by_nick(nick) } else { builder.unset_by_nick(nick) };
    if let Some(flags) = builder.build() {
        playbin.set_property_from_value("flags", &flags);
    }
}

pub fn exclusive_failed(playbin: &gst::Element, error: &gst::message::Error) -> bool {
    let route = route_of(playbin);
    let Some(sink) = route.sink.as_ref() else { return false };
    route.native_audio
        && (error.src().is_some_and(|src| src == sink.upcast_ref::<gst::Object>() || src.has_as_ancestor(sink))
            || error.debug().is_some_and(|debug| debug.contains("reason not-negotiated")))
}

/// Retries once on the selected replacement, or on the default output if exclusive is still selected.
pub fn fallback(playbin: &gst::Element) -> bool {
    let route = route_of(playbin);
    if !route.native_audio {
        return false;
    }
    if !pending(playbin) {
        FALLBACK_TRIAL.with(|t| *t.borrow_mut() = Some((route, bit_perfect_changed().get())));
        ROUTE.with(|r| *r.borrow_mut() = Route { sink: None, soft_volume: false, native_audio: false });
        bit_perfect_changed().set(BitPerfect::Unavailable);
        log::warn!("exclusive audio is unavailable; trying the default output");
    }
    true
}

pub fn fallback_prerolled(playbin: &gst::Element) {
    if !route_of(playbin).native_audio && !pending(playbin) {
        FALLBACK_TRIAL.with(|t| t.borrow_mut().take());
    }
}

/// A failure that reproduces on the default output is not evidence against the exclusive sink.
pub fn restore_failed_fallback(playbin: &gst::Element) {
    if route_of(playbin).native_audio || pending(playbin) {
        return;
    }
    if let Some((route, state)) = FALLBACK_TRIAL.with(|t| t.borrow_mut().take()) {
        ROUTE.with(|r| *r.borrow_mut() = route);
        bit_perfect_changed().set(state);
    }
}

/// pipewiresink keeps its stream, and the format and rate it connected with, until it goes to NULL; READY is not
/// enough between tracks.
pub fn needs_null_between_streams(playbin: &gst::Element) -> bool {
    playbin
        .property::<Option<gst::Element>>("audio-sink")
        .and_then(|s| s.factory())
        .is_some_and(|f| f.name() == "pipewiresink")
}

/// Playbin's volume: the saved one, or unity gain while bit-perfect playback is on.
pub fn volume() -> f64 {
    volume_for(settings::bit_perfect(), settings::volume())
}

fn volume_for(bit_perfect: bool, saved: f64) -> f64 {
    if bit_perfect { 1.0 } else { saved }
}

/// Whether two caps carry the same raw audio format (sample format, rate, channels and their layout).
pub fn same_format(a: &gst::CapsRef, b: &gst::CapsRef) -> bool {
    match (gst_audio::AudioInfo::from_caps(a), gst_audio::AudioInfo::from_caps(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// pipewiresink never renegotiates a connected stream: a gapless track in another format would play at the old
/// rate, or as noise. Such a stream's caps and buffers are dropped, and a [`FORMAT_CHANGED`] message asks for a
/// restart through NULL, which connects a new stream in the new format.
pub fn guard_stream_format(sink: &gst::Element) {
    let Some(pad) = sink.static_pad("sink") else { return };
    let stale = AtomicBool::new(false);
    pad.add_probe(
        gst::PadProbeType::EVENT_DOWNSTREAM | gst::PadProbeType::BUFFER | gst::PadProbeType::BUFFER_LIST,
        // Handled, not Drop, to discard: gstreamer-rs releases the data either way, and after a Drop the core unrefs it
        // again.
        move |pad, info| match &info.data {
            Some(gst::PadProbeData::Event(ev)) => {
                let gst::EventView::Caps(caps) = ev.view() else { return gst::PadProbeReturn::Ok };
                let changed = pad.current_caps().is_some_and(|cur| !same_format(&cur, caps.caps()));
                stale.store(changed, Ordering::Relaxed);
                if !changed {
                    return gst::PadProbeReturn::Ok;
                }
                if let Some(sink) = pad.parent_element() {
                    log::info!("the next stream has another sample format: {:?}", caps.caps());
                    let msg = gst::message::Element::builder(gst::Structure::new_empty(FORMAT_CHANGED)).src(&sink).build();
                    let _ = sink.post_message(msg);
                }
                gst::PadProbeReturn::Handled
            }
            Some(gst::PadProbeData::Buffer(_) | gst::PadProbeData::BufferList(_)) if stale.load(Ordering::Relaxed) => {
                gst::PadProbeReturn::Handled
            }
            _ => gst::PadProbeReturn::Ok,
        },
    );
}

pub fn is_format_change(msg: &gst::message::Element) -> bool {
    msg.structure().is_some_and(|s| s.name() == FORMAT_CHANGED)
}

#[cfg(test)]
#[path = "output_tests.rs"]
mod tests;
