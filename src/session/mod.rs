//! A display session (PROTOCOL.md §3): the link held open, the screen
//! captured and encoded, the packets sealed and sent, the app's input and
//! reports taken in, until the tablet hangs up or the user stops it.

mod datagrams;
mod feedback;
mod plan;
mod rate;
mod sender;

use crate::capture::mutter;
use crate::capture::sizes::{self, Size};
use crate::capture::video::{self, Source, Video};
use crate::error::Result;
use crate::input::{pen::Pen, Input};
use crate::net::cable::Cable;
use crate::net::link::{Ask, Link, Stream};
use crate::protocol::{self, Opener, Sealer, FROM_APP, FROM_PC, LARGE_PAYLOAD, PAYLOAD};
use datagrams::Datagrams;
use feedback::Feedback;
use plan::{Display, Plan};
use rate::Rate;
use sender::{Frame, Timings};
use serde_json::json;
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct Mode {
    pub resolution: String,     // "auto", "tablet" (native) or "WxH"
    pub mirror: Option<String>, // a monitor's connector, or a new display
    pub priority: String,       // "latency", "balanced", "clarity"
    pub fps: u32,               // 0: the tablet's refresh rate
    pub codec: String,          // "auto", "avc", "hevc"
    pub kbps: u32,              // 0: the preset's
    pub vbv_frames: f64,        // 0: the preset's
    pub packets: String,        // "auto", "large", "small"
    pub keyframe_seconds: u32,  // 0: every 10 s
}

impl Default for Mode {
    fn default() -> Mode {
        Mode {
            resolution: "auto".into(),
            mirror: None,
            priority: "balanced".into(),
            fps: 0,
            codec: "auto".into(),
            kbps: 0,
            vbv_frames: 0.0,
            packets: "auto".into(),
            keyframe_seconds: 0,
        }
    }
}

#[derive(Clone)]
pub enum Path {
    /// Wi-Fi or Wi-Fi Direct, and the id the tablet announced (its certificate must match).
    Network(SocketAddr, Option<String>),
    Cable(Arc<Cable>),
}

impl Path {
    pub fn stream(&self) -> Result<Box<dyn Stream>> {
        Ok(match self {
            Path::Network(address, _) => {
                let tcp = TcpStream::connect_timeout(address, Duration::from_secs(5))?;
                tcp.set_nodelay(true)?; // pings and pairing at once, not after a delayed ACK
                tcp.set_read_timeout(Some(Duration::from_secs(1)))?;
                Box::new(tcp)
            }
            Path::Cable(cable) => Box::new(cable.connect()?) as Box<dyn Stream>,
        })
    }

    fn expect(&self) -> Option<&str> {
        match self {
            Path::Network(_, id) => id.as_deref(),
            Path::Cable(_) => None, // any paired tablet: TLS proves which
        }
    }
}

/// Pairs and hangs up: the tablet's name.
pub fn pair(path: &Path, ask: Ask) -> Result<String> {
    let mut link = Link::open(path.stream()?, None, Some(ask))?;
    let _ = link.send(&json!({"type": "bye"}));

    Ok(link.name)
}

/// The tablet's latency report with this PC's side added, for the window and the log.
#[derive(Clone, Debug, Default)]
pub struct Report {
    pub fps: u32,
    pub lost: u32,
    pub latency: f64,
    pub latency90: f64,
    pub encoded: Option<f64>,
    pub sending: Option<f64>,
    pub decoding: f64,
    pub stages: [Option<f64>; protocol::STAGES],
    pub kbps: u32,
    pub cap: u32,
    pub skipped: u32,
}

#[derive(Default)]
pub struct Status {
    pub state: String,
    pub started: Option<(Size, u32, String)>, // size, fps, encoder
    pub screen: Option<Size>,                 // the tablet's panel, for the window's resolutions
    pub report: Option<Report>,
    pub paused: bool,
    pub ended: Option<Option<String>>,        // Some once over: the error, or None if it ended well
}

pub struct Session {
    stop: Arc<AtomicBool>,
    pub status: Arc<Mutex<Status>>,
}

pub static STATS_EVERY: AtomicU32 = AtomicU32::new(30); // log one report in this many, and any with losses

/// Asks the user to compare the code, from the session's thread.
pub type Asker = Box<dyn Fn(&str, &str) -> bool + Send>;

impl Session {
    /// Runs on a thread of its own; `status` says how it goes.
    pub fn start(path: Path, mode: Mode, pattern: bool, ask: Option<Asker>) -> Session {
        let stop = Arc::new(AtomicBool::new(false));
        let status = Arc::new(Mutex::new(Status { state: "Connecting…".into(), ..Default::default() }));

        let (s, st) = (stop.clone(), status.clone());
        std::thread::Builder::new().name("screenlet-session".into()).spawn(move || {
            let result = run(&path, mode, pattern, ask, &s, &st);
            s.store(true, Ordering::Relaxed);
            st.lock().unwrap().ended = Some(result.err().map(|e| e.to_string()));
        }).expect("a thread");

        Session { stop, status }
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    pub fn ended(&self) -> bool {
        self.status.lock().unwrap().ended.is_some()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop();
    }
}

/// What the session's threads share.
pub struct Shared {
    stop: Arc<AtomicBool>,
    datagrams: Datagrams,
    sealer: Mutex<Sealer>,
    payload: AtomicUsize,    // video bytes per packet: large, or small once the network drops fragments
    kbps: AtomicU32,         // the encoder's bitrate now
    waiting: AtomicUsize,    // frames encoded, not sent yet
    timings: Mutex<Timings>, // since the last report
}

impl Shared {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    /// Before a frame goes into the encoder: with the network behind (more
    /// than 60 ms of the bitrate waiting to leave, or frames waiting for the
    /// cable), it is left out.
    fn behind(&self) -> bool {
        match self.datagrams.queued() {
            Some(bytes) => bytes > (64 << 10).max(self.kbps.load(Ordering::Relaxed) as usize * 60 / 8),
            None => self.waiting.load(Ordering::Relaxed) >= 2,
        }
    }
}

fn run(path: &Path, mut mode: Mode, pattern: bool, ask: Option<Asker>, stop: &Arc<AtomicBool>, status: &Arc<Mutex<Status>>) -> Result<()> {
    let asking: Option<Ask> = match &ask {
        Some(a) => Some(&**a),
        None => None,
    };
    let mut link = Link::open(path.stream()?, path.expect(), asking)?;
    let tablet = link.name.clone();
    status.lock().unwrap().state = format!("Connecting to {tablet}…");

    let mut key = [0u8; 32];
    openssl::rand::rand_bytes(&mut key)?;

    let wifi = matches!(path, Path::Network(..));
    let udp = if wifi { Some(datagrams::udp_socket()?) } else { None };
    let port = udp.as_ref().map_or(9, |s| s.local_addr().map_or(9, |a| a.port()));

    let offered = plan::offered_codecs(&mode);
    let reply = link.request(&json!({"type": "display", "key": protocol::hex(&key), "port": port, "codecs": offered}))?;
    let display = Display::from_reply(&reply, &offered, &tablet)?;
    status.lock().unwrap().screen = Some(display.screen);

    let mirrored = match &mode.mirror {
        Some(connector) => mutter::monitors()?.1.into_iter().find(|m| &m.connector == connector),
        None => None,
    };
    if mirrored.is_none() {
        mode.mirror = None; // that monitor is gone: a new display instead
    }
    let plan = Plan::new(&mode, &display, mirrored.as_ref().map(|m| m.size), wifi);
    let rate = Rate::new(plan.target_kbps, wifi);

    let datagrams = match (path, udp) {
        (Path::Network(address, _), Some(socket)) => Datagrams::Udp(socket, SocketAddr::new(address.ip(), display.port)),
        (Path::Cable(cable), _) => Datagrams::Cable(cable.clone()),
        _ => unreachable!(),
    };
    let shared = Arc::new(Shared {
        stop: stop.clone(),
        datagrams,
        sealer: Mutex::new(Sealer::new(&key, FROM_PC)),
        payload: AtomicUsize::new(if mode.packets == "small" { PAYLOAD } else { LARGE_PAYLOAD }),
        kbps: AtomicU32::new(rate.kbps),
        waiting: AtomicUsize::new(0),
        timings: Mutex::default(),
    });

    // The screen: a new monitor (Mutter takes the size from the stream), or one mirrored.
    let screencast = if pattern { None } else { Some(Arc::new(mutter::Session::start(mode.mirror.as_deref())?)) };
    let source = match &screencast {
        Some(s) => Source::PipeWire(s.node, mode.mirror.is_none().then_some(plan.size)),
        None => Source::Pattern,
    };

    // Frames from the encoder's thread to the sender, which seals and sends them.
    let (frames_tx, frames_rx) = mpsc::sync_channel(8);
    let video = Arc::new(encode(&shared, source, &display.codec, &plan, rate.kbps, frames_tx)?);
    eprintln!("app display: {}x{}@{} {} ({}) {} kbit/s{}", plan.size.0, plan.size.1, plan.fps, display.codec, video.name,
              rate.kbps, if wifi { " over Wi-Fi" } else { " over the cable" });
    video.start()?;

    let sender = sender::spawn(shared.clone(), frames_rx)?;
    let from_app = shared.datagrams.listen(stop.clone())?;

    let pen: Arc<OnceLock<Pen>> = Arc::default();
    if screencast.is_some() {
        map_pen(pen.clone(), mirrored.as_ref().map(|m| m.edid.clone()), plan.size, stop.clone());
    }

    {
        let mut s = status.lock().unwrap();
        s.started = Some((plan.size, plan.fps, video.name.to_string()));
        s.state = format!("On {tablet}, {}x{}", plan.size.0, plan.size.1);
    }

    let feedback = Feedback {
        shared: shared.clone(),
        video: video.clone(),
        status: status.clone(),
        input: screencast.as_ref().map(|s| Input::new(s.clone(), plan.size, pen.clone())),
        opener: Opener::new(&key, FROM_APP),
        from_app,
        rate,
        fallback: wifi && mode.packets == "auto",
        tablet,
    }.spawn()?;

    // Until the app hangs up (Back on the tablet), the pipeline fails, or stop().
    let failure: Mutex<Option<String>> = Mutex::new(None);
    let result = link.hold(|| {
        if let Some(error) = video.error() {
            *failure.lock().unwrap() = Some(error);
            return true;
        }
        stop.load(Ordering::Relaxed) || shared.datagrams.cable_lost()
    });

    stop.store(true, Ordering::Relaxed);
    let _ = feedback.join();
    let _ = sender.join();
    shared.datagrams.release();
    drop(video);
    drop(screencast);

    result?;
    match failure.into_inner().unwrap() {
        Some(error) => Err(error.into()),
        None => Ok(()),
    }
}

/// The encoder, handing each frame to the sender, and leaving frames out while the network is behind.
fn encode(shared: &Arc<Shared>, source: Source, codec: &str, plan: &Plan, kbps: u32, frames: SyncSender<Frame>) -> Result<Video> {
    let s = shared.clone();
    let skip = Box::new(move || s.behind());

    let s = shared.clone();
    let on_frame = Box::new(move |bytes: &[u8], keyframe: bool, captured: i64, _into: i64| {
        s.waiting.fetch_add(1, Ordering::Relaxed);
        let _ = frames.send(Frame { bytes: bytes.to_vec(), keyframe, captured, encoded: video::now() });
    });

    Video::new(source, codec, plan.size, plan.fps, kbps, plan.vbv_frames, plan.keyframe_seconds, skip, on_frame)
}

/// The pen, once GNOME knows the tablet's monitor: mapped onto it. A new
/// monitor takes a moment to appear; ten tries, 300 ms apart.
fn map_pen(pen: Arc<OnceLock<Pen>>, mirrored_edid: Option<[String; 3]>, size: Size, stop: Arc<AtomicBool>) {
    let extend = mirrored_edid.is_none();

    std::thread::spawn(move || {
        for _ in 0..10 {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            std::thread::sleep(Duration::from_millis(300));

            // HiDPI from 2560 wide: Mutter forgets a virtual monitor's scale, so it is set each time.
            if extend && sizes::scale(size) > 1.0 {
                let _ = mutter::set_virtual_scale(2.0);
            }

            let edid = if extend { mutter::virtual_monitor().map(|m| m.edid) } else { mirrored_edid.clone() };
            if edid.is_some() {
                if let Some(p) = Pen::open(edid.as_ref()) {
                    let _ = pen.set(p);
                }
                return;
            }
        }
    });
}
