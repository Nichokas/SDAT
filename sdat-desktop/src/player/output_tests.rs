use super::*;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

fn raw(format: &str, rate: i32) -> gst::Caps {
    gst::Caps::builder("audio/x-raw")
        .field("format", format)
        .field("layout", "interleaved")
        .field("rate", rate)
        .field("channels", 2i32)
        .field("channel-mask", gst::Bitmask::new(0x3))
        .build()
}

#[test]
fn same_format_compares_sample_format_rate_and_channels() {
    gst::init().unwrap();
    assert!(same_format(&raw("S24_32LE", 96_000), &raw("S24_32LE", 96_000)));
    assert!(!same_format(&raw("S24_32LE", 96_000), &raw("S24_32LE", 44_100)));
    assert!(!same_format(&raw("S16LE", 44_100), &raw("S24_32LE", 44_100)));
    let mono = gst::Caps::builder("audio/x-raw")
        .field("format", "S16LE")
        .field("layout", "interleaved")
        .field("rate", 44_100i32)
        .field("channels", 1i32)
        .build();
    assert!(!same_format(&raw("S16LE", 44_100), &mono));
}

/// FLAC fixtures need gst-plugins-good, which the Fedora CI container does not install.
fn flac_plugins() -> bool {
    gst::init().unwrap();
    let found = ["flacenc", "flacdec"].iter().all(|e| gst::ElementFactory::find(e).is_some());
    if !found {
        eprintln!("no flacenc/flacdec; skipping");
    }
    found
}

/// A 24-bit stereo FLAC file of white noise, so every bit of every sample matters.
fn flac(name: &str, rate: i32) -> PathBuf {
    let path = std::env::temp_dir().join(format!("sdat-output-{}-{name}.flac", std::process::id()));
    let desc = format!(
        "audiotestsrc wave=white-noise num-buffers=10 samplesperbuffer=4410 ! audio/x-raw,format=S32LE,rate={rate},channels=2 \
         ! audioconvert dithering=none ! audio/x-raw,format=S24_32LE ! flacenc ! filesink name=out"
    );
    let pipeline = gst::parse::launch(&desc).unwrap().downcast::<gst::Bin>().unwrap();
    pipeline.by_name("out").unwrap().set_property("location", path.to_str().unwrap());
    run(pipeline.upcast_ref());
    path
}

/// Runs `pipeline` to its end and returns whether its sink was told the next stream has another format.
fn run(pipeline: &gst::Element) -> bool {
    pipeline.set_state(gst::State::Playing).unwrap();
    let bus = pipeline.bus().unwrap();
    let mut format_changed = false;
    loop {
        let msg = bus.timed_pop(gst::ClockTime::from_seconds(30)).expect("the pipeline neither ended nor failed in 30 s");
        match msg.view() {
            gst::MessageView::Eos(_) => break,
            gst::MessageView::Error(e) => panic!("{} ({:?})", e.error(), e.debug()),
            gst::MessageView::Element(e) if is_format_change(e) => format_changed = true,
            _ => {}
        }
    }
    pipeline.set_state(gst::State::Null).unwrap();
    format_changed
}

#[derive(Debug, Default)]
struct Received {
    caps: Vec<gst::Caps>,
    bytes: Vec<u8>,
}

fn appsink() -> (gst::Element, Arc<Mutex<Received>>) {
    let sink = gst::ElementFactory::make("appsink").property("sync", false).property("emit-signals", true).build().unwrap();
    let received = Arc::new(Mutex::new(Received::default()));
    let r = Arc::clone(&received);
    sink.connect("new-sample", false, move |args| {
        let sink = args[0].get::<gst::Element>().unwrap();
        let sample = sink.emit_by_name::<Option<gst::Sample>>("pull-sample", &[]).unwrap();
        let mut r = r.lock().unwrap();
        let caps = sample.caps().unwrap().to_owned();
        if r.caps.last() != Some(&caps) {
            r.caps.push(caps);
        }
        r.bytes.extend_from_slice(&sample.buffer().unwrap().map_readable().unwrap());
        Some(gst::FlowReturn::Ok.to_value())
    });
    (sink, received)
}

fn decode(path: &std::path::Path) -> Received {
    let pipeline = gst::Pipeline::new();
    let src = gst::ElementFactory::make("filesrc").property("location", path.to_str().unwrap()).build().unwrap();
    let parse = gst::ElementFactory::make("flacparse").build().unwrap();
    let dec = gst::ElementFactory::make("flacdec").build().unwrap();
    let (sink, received) = appsink();
    pipeline.add_many([&src, &parse, &dec, &sink]).unwrap();
    gst::Element::link_many([&src, &parse, &dec, &sink]).unwrap();
    run(pipeline.upcast_ref());
    std::mem::take(&mut *received.lock().unwrap())
}

/// playbin3 set up by [`AppliedRoute::apply`] as the player does with bit-perfect playback on or off, with an appsink as the
/// device, and what reaches it.
fn player(bit_perfect: bool) -> (gst::Element, Arc<Mutex<Received>>, AppliedRoute) {
    let playbin = gst::ElementFactory::make("playbin3").build().unwrap();
    let (sink, received) = appsink();
    guard_stream_format(&sink);
    ROUTE.with(|r| *r.borrow_mut() = Route { sink: Some(sink), soft_volume: !bit_perfect, native_audio: false });
    let applied = AppliedRoute::default();
    applied.apply(&playbin);
    assert!(!applied.pending());
    playbin.set_property("audio-filter", super::super::replaygain::passthrough().unwrap());
    playbin.set_property("volume", volume_for(bit_perfect, 0.99));
    (playbin, received, applied)
}

fn uri(path: &std::path::Path) -> String {
    glib::filename_to_uri(path, None).unwrap().to_string()
}

/// Plays the files gaplessly through [`player`]. Returns what reached the sink and whether the format guard fired.
fn play(paths: &[&std::path::Path], bit_perfect: bool) -> (Received, bool) {
    let (playbin, received, _) = player(bit_perfect);
    playbin.set_property("uri", uri(paths[0]));
    let next = Mutex::new(paths[1..].iter().map(|p| uri(p)).collect::<Vec<_>>().into_iter());
    playbin.connect("about-to-finish", false, move |args| {
        if let Some(uri) = next.lock().unwrap().next() {
            args[0].get::<gst::Element>().unwrap().set_property("uri", uri);
        }
        None
    });
    let changed = run(&playbin);
    let r = std::mem::take(&mut *received.lock().unwrap());
    (r, changed)
}

#[test]
fn bit_perfect_chain_is_bit_transparent() {
    if !flac_plugins() {
        return;
    }
    let file = flac("transparent", 96_000);
    let reference = decode(&file);
    let format = reference.caps[0].structure(0).unwrap().get::<String>("format").unwrap();
    assert_eq!(super::super::quality::bit_depth_for_format(&format), 24, "the fixture must decode as 24-bit");
    assert_eq!(reference.bytes.len(), 10 * 4410 * 2 * 4);

    let (played, _) = play(&[&file], true);
    assert_eq!(played.caps.len(), 1);
    assert!(same_format(&played.caps[0], &reference.caps[0]), "{:?} != {:?}", played.caps[0], reference.caps[0]);
    assert!(played.bytes == reference.bytes, "the samples were changed on the way to the sink");

    // The comparison does see a change: the same chain with bit-perfect playback off applies the saved volume.
    let (attenuated, _) = play(&[&file], false);
    assert!(attenuated.bytes != reference.bytes);
    let _ = std::fs::remove_file(file);
}

#[test]
fn gapless_stream_in_the_same_format_plays_on() {
    if !flac_plugins() {
        return;
    }
    let (a, b) = (flac("same-a", 44_100), flac("same-b", 44_100));
    let expected = [decode(&a).bytes, decode(&b).bytes].concat();
    let (played, changed) = play(&[&a, &b], true);
    assert!(!changed);
    assert!(played.bytes == expected, "both tracks must reach the sink untouched");
    let _ = (std::fs::remove_file(a), std::fs::remove_file(b));
}

#[test]
fn gapless_stream_in_another_format_is_held_back_for_a_restart() {
    if !flac_plugins() {
        return;
    }
    let (a, b) = (flac("other-a", 44_100), flac("other-b", 96_000));
    let first = decode(&a);
    let (played, changed) = play(&[&a, &b], true);
    assert!(changed, "the sink must ask for a restart");
    assert_eq!(played.caps.len(), 1, "no buffer in the new format may reach the sink");
    assert!(played.bytes == first.bytes);
    let _ = (std::fs::remove_file(a), std::fs::remove_file(b));
}

/// The restart the guard asks for: through NULL, the same sink takes the new format.
#[test]
fn restart_through_null_takes_the_new_format() {
    if !flac_plugins() {
        return;
    }
    let (a, b) = (flac("restart-a", 44_100), flac("restart-b", 96_000));
    let (playbin, received, _) = player(true);
    playbin.set_property("uri", uri(&a));
    assert!(!run(&playbin));
    received.lock().unwrap().bytes.clear();
    playbin.set_property("uri", uri(&b));
    assert!(!run(&playbin), "a stream after NULL is a new connection, not a format change");
    let played = std::mem::take(&mut *received.lock().unwrap());
    let second = decode(&b);
    assert!(same_format(played.caps.last().unwrap(), &second.caps[0]));
    assert!(played.bytes == second.bytes);
    let _ = (std::fs::remove_file(a), std::fs::remove_file(b));
}

#[test]
fn exclusive_output_rejects_an_unsupported_sample_rate() {
    if !flac_plugins() {
        return;
    }
    let path = flac("exclusive-rate", 96_000);
    let (playbin, received, applied) = player(true);
    let sink: gst::Element = playbin.property("audio-sink");
    sink.set_property("caps", raw("S24_32LE", 44_100));
    ROUTE.with(|r| r.borrow_mut().native_audio = true);
    applied.apply(&playbin);
    playbin.set_property("uri", glib::filename_to_uri(&path, None).unwrap());
    playbin.set_state(gst::State::Playing).unwrap();

    let message = playbin.bus().unwrap().timed_pop_filtered(
        gst::ClockTime::from_seconds(10),
        &[gst::MessageType::Error, gst::MessageType::Eos],
    );
    playbin.set_state(gst::State::Null).unwrap();
    let message = message.expect("the pipeline should reject an unsupported rate");
    let gst::MessageView::Error(error) = message.view() else { panic!("the pipeline resampled to 44.1 kHz") };
    assert!(received.lock().unwrap().bytes.is_empty());
    assert!(applied.exclusive_failed(error));
    assert!(applied.fallback());
    applied.apply(&playbin);
    assert!(!applied.fallback());
    applied.restore_failed_fallback();
    applied.apply(&playbin);
    assert!(applied.exclusive_failed(error));

    assert!(applied.fallback());
    applied.apply(&playbin);
    // Model the non-null sink playbin exposes after automatic selection without opening the runner's audio device.
    let default_sink = gst::ElementFactory::make("fakesink").build().unwrap();
    playbin.set_property("audio-sink", &default_sink);
    playbin.set_property("uri", uri(&path));
    playbin.set_state(gst::State::Paused).unwrap();
    let preroll = playbin.bus().unwrap().timed_pop_filtered(
        gst::ClockTime::from_seconds(10),
        &[gst::MessageType::AsyncDone, gst::MessageType::Error],
    );
    let preroll = preroll.expect("the default output should preroll");
    if let gst::MessageView::Error(error) = preroll.view() {
        playbin.set_state(gst::State::Null).unwrap();
        panic!("the default output could not preroll: {} ({:?})", error.error(), error.debug());
    }
    assert_eq!(playbin.property::<gst::Element>("audio-sink"), default_sink);
    assert!(!applied.pending());

    applied.fallback_prerolled();
    playbin.set_state(gst::State::Null).unwrap();
    std::fs::remove_file(path).unwrap();
    applied.restore_failed_fallback();
    applied.apply(&playbin);
    assert!(!applied.exclusive_failed(error), "a later error must keep the working default output");
}
