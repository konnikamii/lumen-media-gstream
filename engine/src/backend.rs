//! The GStreamer backend: `playbin` with `d3d12videosink` (rendering into the preview window
//! through `VideoOverlay`) and `wasapi2sink`, `scaletempo` for rates other than 1; `Discoverer`
//! for `probe`. Seeks, steps, rate changes and loads finish on the pipeline's `ASYNC_DONE`: one is
//! in flight at a time and only the newest waiting one is kept (`protocol.md`).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_pbutils as pbutils;
use gstreamer_pbutils::prelude::*;
use gstreamer_video as gst_video;
use gstreamer_video::prelude::*;
use serde_json::{Value, json};

use crate::Msg;
use crate::preview::Preview;
use crate::protocol::{
    self, Error, ErrorKind, Out, Reply, Request, SeekMode, arg_f64, arg_i64, arg_path, arg_rect,
    arg_seek_mode,
};

pub const NAME: &str = "gstreamer";
const VIDEO_SINK: &str = "d3d12videosink";

pub enum Event {
    Bus(gst::Message),
    Tick,
}

/// Work that ends on `ASYNC_DONE`.
#[derive(Debug, Clone)]
enum Op {
    Load(std::path::PathBuf),
    Seek { time: i64, mode: SeekMode },
    Step(i64),
    Rate(f64),
}

pub struct Engine {
    out: Out,
    tx: Sender<Msg<Event>>,
    preview: Preview,
    discoverer: Option<pbutils::Discoverer>,
    playbin: Option<gst::Element>,
    sink: Option<gst::Element>,
    in_flight: Option<(u64, Op, Instant)>,
    queued: Option<(u64, Op)>,
    want_playing: bool,
    reported: &'static str,
    ended: bool,
    rate: f64,
    /// One frame, in µs (from the negotiated caps).
    frame: i64,
    ticking: Arc<AtomicBool>,
}

/// In a release (`scripts/bundle-runtime.ps1`), plugins are in `lib\gstreamer-1.0` beside the exe:
/// load only those, never an installed GStreamer's, and keep the plugin registry per version in
/// %LOCALAPPDATA%. In a development build (no such folder) GStreamer finds the SDK as usual.
fn use_bundled_plugins() {
    let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Into::into))
    else {
        return;
    };
    let dir: std::path::PathBuf = dir;
    let plugins = dir.join("lib").join("gstreamer-1.0");
    if !plugins.is_dir() {
        return;
    }
    let registry = std::env::var_os("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("lumen-media")
        .join(format!(
            "gstreamer-registry-{}.bin",
            env!("CARGO_PKG_VERSION")
        ));
    if let Some(parent) = registry.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    // SAFETY: called before GStreamer starts; no other thread reads the environment.
    unsafe {
        std::env::set_var("GST_PLUGIN_SYSTEM_PATH_1_0", &plugins);
        std::env::set_var("GST_PLUGIN_PATH_1_0", "");
        std::env::remove_var("GST_PLUGIN_PATH");
        std::env::set_var("GST_REGISTRY_1_0", &registry);
        // Scan plugins in-process: the release has no gst-plugin-scanner.exe.
        std::env::set_var("GST_REGISTRY_FORK", "no");
    }
}

fn internal(error: impl std::fmt::Display) -> Error {
    Error::new(ErrorKind::Internal, error.to_string())
}

fn no_media() -> Error {
    Error::bad_request("No media: send project.set first.")
}

fn us(time: gst::ClockTime) -> i64 {
    (time.nseconds() / 1000) as i64
}

impl Engine {
    pub fn new(out: Out, tx: Sender<Msg<Event>>) -> Result<Self, Error> {
        use_bundled_plugins();
        gst::init().map_err(internal)?;
        let preview = Preview::new()?;
        let ticking = Arc::new(AtomicBool::new(false));
        let tick_flag = ticking.clone();
        let tick_tx = tx.clone();
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(Duration::from_millis(50));
                if tick_flag.load(Ordering::Relaxed)
                    && tick_tx.send(Msg::Backend(Event::Tick)).is_err()
                {
                    return;
                }
            }
        });
        Ok(Self {
            out,
            tx,
            preview,
            discoverer: None,
            playbin: None,
            sink: None,
            in_flight: None,
            queued: None,
            want_playing: false,
            reported: "",
            ended: false,
            rate: 1.0,
            frame: 33_333,
            ticking,
        })
    }

    pub fn hello(&self) -> Value {
        let has = |names: &[&str]| names.iter().any(|n| gst::ElementFactory::find(n).is_some());
        let decoders: Vec<&str> = [
            ("h264", &["d3d12h264dec", "d3d11h264dec", "avdec_h264"][..]),
            ("hevc", &["d3d12h265dec", "d3d11h265dec", "avdec_h265"]),
            ("av1", &["d3d12av1dec", "d3d11av1dec", "dav1ddec", "av1dec"]),
            (
                "vp9",
                &["d3d12vp9dec", "d3d11vp9dec", "vp9dec", "avdec_vp9"],
            ),
            ("prores", &["avdec_prores"]),
            ("dnxhd", &["avdec_dnxhd"]),
            ("aac", &["avdec_aac", "faad"]),
            ("opus", &["opusdec"]),
            ("mp3", &["mpg123audiodec", "avdec_mp3"]),
            // Not a52dec: it is GPL and never shipped.
            ("ac3", &["avdec_ac3"]),
            ("flac", &["flacdec"]),
        ]
        .into_iter()
        .filter(|(_, names)| has(names))
        .map(|(codec, _)| codec)
        .collect();
        let encoders: Vec<&str> = [
            ("h264_nvenc", "nvh264enc"),
            ("hevc_nvenc", "nvh265enc"),
            ("h264_amf", "amfh264enc"),
            ("hevc_amf", "amfh265enc"),
            ("h264_qsv", "qsvh264enc"),
            ("hevc_qsv", "qsvh265enc"),
            ("h264_mf", "mfh264enc"),
            ("hevc_mf", "mfh265enc"),
        ]
        .into_iter()
        .filter(|(_, element)| has(&[element]))
        .map(|(name, _)| name)
        .collect();
        json!({
            "engine": env!("CARGO_PKG_VERSION"),
            "protocol": protocol::PROTOCOL,
            "backend": NAME,
            "backendVersion": gst::version_string().to_string(),
            "encoders": encoders,
            "decoders": decoders,
        })
    }

    pub fn shutdown(&mut self) {
        self.ticking.store(false, Ordering::Relaxed);
        if let Some(playbin) = self.playbin.take() {
            let _ = playbin.set_state(gst::State::Null);
        }
    }

    pub fn on_request(&mut self, request: Request) {
        let id = request.id;
        let args = &request.args;
        let result: Option<Reply> = match request.cmd.as_str() {
            "probe" => Some(arg_path(args, "path").and_then(|path| self.probe(&path))),
            "project.set" => match protocol::first_source(args) {
                Ok(path) => self.start_or_queue(id, Op::Load(path)),
                Err(error) => Some(Err(error)),
            },
            "preview.attach" => Some(self.attach(args)),
            "preview.rect" => Some(arg_rect(args).and_then(|rect| {
                self.preview.set_rect(rect)?;
                self.expose();
                Ok(json!({}))
            })),
            "preview.detach" => {
                self.preview.detach();
                Some(Ok(json!({})))
            }
            "play" => Some(self.play()),
            "pause" => Some(self.pause()),
            "seek" => match (arg_i64(args, "time"), arg_seek_mode(args)) {
                (Ok(time), Ok(mode)) => self.start_or_queue(
                    id,
                    Op::Seek {
                        time: time.max(0),
                        mode,
                    },
                ),
                (Err(error), _) | (_, Err(error)) => Some(Err(error)),
            },
            "step" => match arg_i64(args, "frames") {
                Ok(frames) => self.start_or_queue(id, Op::Step(frames)),
                Err(error) => Some(Err(error)),
            },
            "rate" => match arg_f64(args, "rate") {
                Ok(rate) if (0.25..=4.0).contains(&rate) => self.start_or_queue(id, Op::Rate(rate)),
                Ok(_) => Some(Err(Error::bad_request("`rate` must be 0.25 to 4."))),
                Err(error) => Some(Err(error)),
            },
            "volume" => Some(self.volume(args)),
            "stats" => Some(self.stats()),
            other => Some(Err(Error::new(
                ErrorKind::Unsupported,
                format!("{other} is not built yet."),
            ))),
        };
        if let Some(result) = result {
            self.out.reply(id, result);
        }
    }

    pub fn on_event(&mut self, event: Event) {
        match event {
            Event::Tick => {
                if let Some((id, _, started)) = &self.in_flight
                    && started.elapsed() > Duration::from_secs(20)
                {
                    let id = *id;
                    self.in_flight = None;
                    self.out
                        .reply(id, Err(internal("Timed out waiting for the pipeline.")));
                    self.next_op();
                }
                if self.want_playing && !self.ended {
                    self.position_event(None);
                }
                self.update_ticking();
            }
            Event::Bus(message) => self.on_message(&message),
        }
    }

    fn update_ticking(&self) {
        self.ticking.store(
            self.in_flight.is_some() || (self.want_playing && !self.ended),
            Ordering::Relaxed,
        );
    }

    fn playbin(&self) -> Result<&gst::Element, Error> {
        self.playbin.as_ref().ok_or_else(no_media)
    }

    fn attach(&mut self, args: &Value) -> Reply {
        let parent = args["parentHwnd"]
            .as_i64()
            .ok_or_else(|| Error::bad_request("`parentHwnd` must be an integer."))?;
        self.preview.attach(parent as isize, arg_rect(args)?)?;
        self.expose();
        Ok(json!({}))
    }

    fn expose(&self) {
        if let Some(overlay) = self
            .sink
            .as_ref()
            .and_then(|sink| sink.dynamic_cast_ref::<gst_video::VideoOverlay>())
        {
            overlay.expose();
        }
    }

    // Loading.

    fn build(&mut self) -> Result<gst::Element, Error> {
        let make = |name: &str| {
            gst::ElementFactory::make(name)
                .build()
                .map_err(|_| internal(format!("GStreamer has no {name} element.")))
        };
        let sink = make(VIDEO_SINK)?;
        sink.set_property("force-aspect-ratio", true);
        sink.set_property_from_str("rotate-method", "auto");
        if let Some(pad) = sink.static_pad("sink") {
            pad.add_probe(gst::PadProbeType::EVENT_DOWNSTREAM, |_, info| {
                if let Some(gst::PadProbeData::Event(event)) = &info.data
                    && let gst::EventView::Caps(caps) = event.view()
                    && let Some(fixed) = fill_in_colorimetry(caps.caps())
                {
                    info.data = Some(gst::PadProbeData::Event(gst::event::Caps::new(&fixed)));
                }
                gst::PadProbeReturn::Ok
            });
        }
        let overlay = sink
            .dynamic_cast_ref::<gst_video::VideoOverlay>()
            .ok_or_else(|| internal("The video sink has no VideoOverlay."))?;
        unsafe { overlay.set_window_handle(self.preview.hwnd() as usize) };
        let playbin = gst::ElementFactory::make("playbin")
            .property("video-sink", &sink)
            .property("audio-sink", make("wasapi2sink")?)
            .property("audio-filter", make("scaletempo")?)
            .build()
            .map_err(internal)?;
        playbin.set_property_from_str("flags", "video+audio+soft-volume+deinterlace");
        let bus = playbin
            .bus()
            .ok_or_else(|| internal("playbin has no bus"))?;
        let tx = self.tx.clone();
        bus.set_sync_handler(move |_, message| {
            use gst::MessageView as M;
            if matches!(
                message.view(),
                M::AsyncDone(_) | M::Eos(_) | M::Error(_) | M::Warning(_) | M::StateChanged(_)
            ) {
                let _ = tx.send(Msg::Backend(Event::Bus(message.clone())));
            }
            gst::BusSyncReply::Drop
        });
        self.sink = Some(sink);
        self.playbin = Some(playbin.clone());
        Ok(playbin)
    }

    fn load(&mut self, path: &std::path::Path) -> Result<(), Error> {
        let playbin = match self.playbin.clone() {
            Some(playbin) => playbin,
            None => self.build()?,
        };
        let uri = gst::glib::filename_to_uri(path, None).map_err(internal)?;
        playbin.set_state(gst::State::Null).map_err(internal)?;
        playbin.set_property("uri", uri.as_str());
        self.want_playing = false;
        self.ended = false;
        self.rate = 1.0;
        playbin.set_state(gst::State::Paused).map_err(|_| {
            Error::new(ErrorKind::Io, format!("Could not open {}.", path.display()))
        })?;
        Ok(())
    }

    fn loaded(&mut self) -> Reply {
        let playbin = self.playbin()?;
        let duration = playbin
            .query_duration::<gst::ClockTime>()
            .map(us)
            .unwrap_or(0);
        if let Some(caps) = self
            .sink
            .as_ref()
            .and_then(|sink| sink.static_pad("sink"))
            .and_then(|pad| pad.current_caps())
            && let Ok(info) = gst_video::VideoInfo::from_caps(&caps)
            && info.fps().numer() > 0
        {
            self.frame = 1_000_000 * i64::from(info.fps().denom()) / i64::from(info.fps().numer());
        }
        Ok(json!({ "duration": duration, "time": self.frame_time().unwrap_or(0) }))
    }

    // Seeks, steps and rate changes.

    fn start_or_queue(&mut self, id: u64, op: Op) -> Option<Reply> {
        if !matches!(op, Op::Load(_)) && self.playbin.is_none() {
            return Some(Err(no_media()));
        }
        if self.in_flight.is_none() {
            return self.start(id, op);
        }
        // Only the newest waits; steps add up.
        let op = match (&self.queued, op) {
            (Some((_, Op::Step(a))), Op::Step(b)) => Op::Step(a + b),
            (_, op) => op,
        };
        if let Some((old, _)) = self.queued.replace((id, op)) {
            self.out.reply(old, protocol::superseded());
        }
        None
    }

    fn start(&mut self, id: u64, op: Op) -> Option<Reply> {
        let started = match &op {
            Op::Load(path) => self.load(&path.clone()),
            Op::Seek { time, mode } => self.seek(*time, *mode),
            // Forward while paused: GStreamer's own step decodes on from the current frame.
            Op::Step(frames) if *frames > 0 && !self.want_playing && !self.ended => {
                let step = gst::event::Step::new(
                    gst::format::Buffers::from_u64(*frames as u64),
                    1.0,
                    true,
                    false,
                );
                match self.playbin() {
                    Ok(playbin) if playbin.send_event(step) => Ok(()),
                    Ok(_) => Err(Error::new(ErrorKind::Io, "The step failed.")),
                    Err(error) => Err(error),
                }
            }
            Op::Step(frames) => {
                let base = self.frame_time().unwrap_or(0);
                // The middle of the target frame, so rounding never lands on its neighbour.
                let target = (base + frames * self.frame + self.frame / 2).max(0);
                self.seek(target, SeekMode::Exact)
            }
            Op::Rate(rate) => {
                self.rate = *rate;
                let now = self.frame_time().unwrap_or(0);
                self.seek(now + self.frame / 2, SeekMode::Exact)
            }
        };
        match started {
            Ok(()) => {
                self.in_flight = Some((id, op, Instant::now()));
                self.update_ticking();
                None
            }
            Err(error) => Some(Err(error)),
        }
    }

    fn seek(&mut self, time: i64, mode: SeekMode) -> Result<(), Error> {
        let playbin = self.playbin()?.clone();
        let flags = match mode {
            SeekMode::Exact => gst::SeekFlags::FLUSH | gst::SeekFlags::ACCURATE,
            SeekMode::Keyframe => {
                gst::SeekFlags::FLUSH | gst::SeekFlags::KEY_UNIT | gst::SeekFlags::SNAP_NEAREST
            }
        };
        self.ended = false;
        playbin
            .seek(
                self.rate,
                flags,
                gst::SeekType::Set,
                gst::ClockTime::from_useconds(time as u64),
                gst::SeekType::None,
                gst::ClockTime::NONE,
            )
            .map_err(|_| Error::new(ErrorKind::Io, "The seek failed."))
    }

    fn next_op(&mut self) {
        if let Some((id, op)) = self.queued.take()
            && let Some(result) = self.start(id, op)
        {
            self.out.reply(id, result);
            self.next_op();
        }
        self.update_ticking();
    }

    /// The stream time of the frame on screen (from the sink's last sample). After an accurate
    /// seek the decoder clips that frame's start to the seek target, but not its end, so the start
    /// is the end minus one frame.
    fn frame_time(&self) -> Option<i64> {
        let sample = self
            .sink
            .as_ref()?
            .property::<Option<gst::Sample>>("last-sample")?;
        let buffer = sample.buffer()?;
        let pts = buffer.pts()?;
        let segment = sample.segment()?.downcast_ref::<gst::ClockTime>()?;
        match buffer.duration() {
            Some(duration) => segment
                .to_stream_time(pts + duration)
                .map(|end| (us(end) - self.frame).max(0)),
            None => segment.to_stream_time(pts).map(us),
        }
    }

    fn position_event(&self, time: Option<i64>) {
        let time = time.or_else(|| {
            self.playbin
                .as_ref()?
                .query_position::<gst::ClockTime>()
                .map(us)
        });
        if let Some(time) = time {
            self.out.event("position", json!({ "time": time }));
        }
    }

    // Playback.

    fn play(&mut self) -> Reply {
        let playbin = self.playbin()?.clone();
        if self.ended {
            self.seek(0, SeekMode::Exact)?;
        }
        self.want_playing = true;
        playbin.set_state(gst::State::Playing).map_err(internal)?;
        self.update_ticking();
        Ok(json!({}))
    }

    fn pause(&mut self) -> Reply {
        let playbin = self.playbin()?.clone();
        self.want_playing = false;
        playbin.set_state(gst::State::Paused).map_err(internal)?;
        self.update_ticking();
        Ok(json!({}))
    }

    fn volume(&self, args: &Value) -> Reply {
        let playbin = self.playbin()?;
        if let Some(volume) = args["volume"].as_f64() {
            playbin.set_property("volume", volume.clamp(0.0, 1.0));
        }
        if let Some(mute) = args["mute"].as_bool() {
            playbin.set_property("mute", mute);
        }
        Ok(json!({}))
    }

    fn stats(&self) -> Reply {
        let sink = self.sink.as_ref().ok_or_else(no_media)?;
        let stats = sink.property::<gst::Structure>("stats");
        Ok(json!({
            "rendered": stats.get::<u64>("rendered").unwrap_or(0),
            "dropped": stats.get::<u64>("dropped").unwrap_or(0),
        }))
    }

    fn report(&mut self, state: &'static str) {
        if self.reported != state {
            self.reported = state;
            self.out.event("state", json!({ "state": state }));
        }
    }

    fn on_message(&mut self, message: &gst::Message) {
        use gst::MessageView as M;
        let from_playbin = self.playbin.as_ref().is_some_and(|playbin| {
            message
                .src()
                .is_some_and(|src| src == playbin.upcast_ref::<gst::Object>())
        });
        match message.view() {
            M::AsyncDone(_) if from_playbin => {
                let Some((id, op, _)) = self.in_flight.take() else {
                    return;
                };
                let result = match op {
                    Op::Load(_) => self.loaded(),
                    Op::Seek { time: target, .. } => {
                        let time = self.frame_time();
                        self.position_event(time);
                        if time.is_none() {
                            self.out.error_event(&Error::new(
                                ErrorKind::Io,
                                format!(
                                    "Nothing to show at {:.1} s: the file ends early.",
                                    target as f64 / 1e6
                                ),
                            ));
                        }
                        Ok(json!({ "time": time }))
                    }
                    _ => {
                        let time = self.frame_time();
                        self.position_event(time);
                        Ok(json!({ "time": time }))
                    }
                };
                self.out.reply(id, result);
                self.next_op();
            }
            M::StateChanged(change) if from_playbin => match change.current() {
                gst::State::Playing if self.want_playing => self.report("playing"),
                gst::State::Paused if !self.want_playing && self.in_flight.is_none() => {
                    self.report("paused")
                }
                _ => {}
            },
            M::Eos(_) => {
                self.ended = true;
                self.position_event(None);
                // qtdemux and others end quietly where a file is cut off: say so.
                if let Some(playbin) = &self.playbin
                    && let (Some(position), Some(duration)) = (
                        self.frame_time(),
                        playbin.query_duration::<gst::ClockTime>().map(us),
                    )
                    && position + 2_000_000 < duration
                {
                    self.out.error_event(&Error::new(
                        ErrorKind::Io,
                        format!(
                            "The file ends early: its frames stop at {:.1} s of {:.1} s.",
                            position as f64 / 1e6,
                            duration as f64 / 1e6
                        ),
                    ));
                }
                self.report("ended");
                self.update_ticking();
            }
            M::Error(error) => {
                let error = Error::new(
                    ErrorKind::Io,
                    format!(
                        "{} ({})",
                        error.error(),
                        error.debug().map(|d| d.to_string()).unwrap_or_default()
                    ),
                );
                if let Some((id, _, _)) = self.in_flight.take() {
                    self.out.reply(id, Err(error));
                    self.next_op();
                } else {
                    self.out.error_event(&error);
                }
            }
            M::Warning(warning) => {
                eprintln!("gstreamer warning: {}", warning.error());
            }
            _ => {}
        }
    }

    // Probe.

    fn probe(&mut self, path: &std::path::Path) -> Reply {
        if self.discoverer.is_none() {
            self.discoverer =
                Some(pbutils::Discoverer::new(gst::ClockTime::from_seconds(10)).map_err(internal)?);
        }
        let discoverer = self
            .discoverer
            .as_ref()
            .ok_or_else(|| internal("no discoverer"))?;
        let uri = gst::glib::filename_to_uri(path, None).map_err(internal)?;
        let info = discoverer.discover_uri(&uri).map_err(|error| {
            Error::new(
                ErrorKind::Io,
                format!("Could not read {}: {error}", path.display()),
            )
        })?;
        let container = info
            .stream_info()
            .filter(|stream| stream.is::<pbutils::DiscovererContainerInfo>())
            .and_then(|stream| stream.caps())
            .map(|caps| container_name(&caps))
            .unwrap_or_default();
        let mut streams = Vec::new();
        for (index, stream) in info.stream_list().iter().enumerate() {
            let caps = stream.caps();
            let codec = caps
                .as_ref()
                .map(|caps| codec_name(caps))
                .unwrap_or_default();
            let tags = stream.tags();
            let tag = |name: &str| -> Option<String> {
                tags.as_ref()?.generic(name)?.get::<String>().ok()
            };
            let language = tag("language-code");
            let title = tag("title");
            let mut entry = if let Some(video) =
                stream.downcast_ref::<pbutils::DiscovererVideoInfo>()
            {
                let rotation = match tag("image-orientation").as_deref() {
                    Some("rotate-90") => 270,
                    Some("rotate-180") => 180,
                    Some("rotate-270") => 90,
                    _ => 0,
                };
                json!({
                    "kind": "video",
                    "width": video.width(),
                    "height": video.height(),
                    "fps": { "num": video.framerate().numer(), "den": video.framerate().denom() },
                    "bitDepth": video.depth(),
                    "rotation": rotation,
                })
            } else if let Some(audio) = stream.downcast_ref::<pbutils::DiscovererAudioInfo>() {
                json!({
                    "kind": "audio",
                    "sampleRate": audio.sample_rate(),
                    "channels": audio.channels(),
                })
            } else if stream.is::<pbutils::DiscovererSubtitleInfo>() {
                json!({ "kind": "subtitle" })
            } else {
                continue;
            };
            entry["index"] = json!(index);
            entry["codec"] = json!(codec);
            entry["language"] = json!(language);
            entry["title"] = json!(title);
            streams.push(entry);
        }
        Ok(json!({
            "duration": info.duration().map(us).unwrap_or(0),
            "container": container,
            "streams": streams,
        }))
    }
}

/// Fills in what the stream leaves unknown, the same way as the FFmpeg engine: YUV is limited range,
/// and an unknown matrix is BT.709 for HD and BT.601 for SD. (The D3D12 converter takes an unknown
/// range as full range, which washes out every file whose decoder doesn't report it.)
fn fill_in_colorimetry(caps: &gst::CapsRef) -> Option<gst::Caps> {
    use gst_video::{VideoColorMatrix, VideoColorRange, VideoColorimetry};
    let info = gst_video::VideoInfo::from_caps(caps).ok()?;
    if !info.format_info().is_yuv() {
        return None;
    }
    let c = info.colorimetry();
    let range = match c.range() {
        VideoColorRange::Unknown => VideoColorRange::Range16_235,
        range => range,
    };
    let matrix = match c.matrix() {
        VideoColorMatrix::Unknown if info.height() >= 720 => VideoColorMatrix::Bt709,
        VideoColorMatrix::Unknown => VideoColorMatrix::Bt601,
        matrix => matrix,
    };
    if (range, matrix) == (c.range(), c.matrix()) {
        return None;
    }
    let fixed = VideoColorimetry::new(range, matrix, c.transfer(), c.primaries());
    let mut caps = caps.to_owned();
    caps.make_mut()
        .structure_mut(0)?
        .set("colorimetry", fixed.to_string());
    Some(caps)
}

fn container_name(caps: &gst::CapsRef) -> String {
    let Some(s) = caps.structure(0) else {
        return String::new();
    };
    match s.name().as_str() {
        // qtdemux marks ISO MP4 with variant=iso; plain QuickTime has none.
        "video/quicktime" => match s.get::<&str>("variant") {
            Ok("iso") => "mp4".into(),
            _ => "mov".into(),
        },
        "video/x-matroska" => "matroska".into(),
        "video/webm" => "webm".into(),
        "video/mpegts" => "mpegts".into(),
        "video/x-msvideo" => "avi".into(),
        other => other.into(),
    }
}

fn codec_name(caps: &gst::CapsRef) -> String {
    let Some(s) = caps.structure(0) else {
        return String::new();
    };
    match s.name().as_str() {
        "video/x-h264" => "h264".into(),
        "video/x-h265" => "hevc".into(),
        "video/x-av1" => "av1".into(),
        "video/x-vp9" => "vp9".into(),
        "video/x-vp8" => "vp8".into(),
        "video/x-prores" => "prores".into(),
        "video/x-dnxhd" => "dnxhd".into(),
        "audio/mpeg" => match s.get::<i32>("mpegversion") {
            Ok(1) => "mp3".into(),
            _ => "aac".into(),
        },
        "audio/x-opus" => "opus".into(),
        "audio/x-ac3" => "ac3".into(),
        "audio/x-eac3" => "eac3".into(),
        "audio/x-flac" => "flac".into(),
        "audio/x-raw" => "pcm".into(),
        "application/x-subtitle" | "text/x-raw" => "subrip".into(),
        other => other.into(),
    }
}
