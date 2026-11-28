//! The app's packets during a session: input, keyframe requests, pings
//! (answered with the time here, and saying whether the tablet shows the
//! display) and the latency reports, which steer the bitrate.

use super::rate::Rate;
use super::{Report, Shared, Status, STATS_EVERY};
use crate::capture::mutter;
use crate::capture::video::{self, Video};
use crate::input::Input;
use crate::protocol::{self, Opener, Stats, PAYLOAD};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub struct Feedback {
    pub shared: Arc<Shared>,
    pub video: Arc<Video>,
    pub status: Arc<Mutex<Status>>,
    pub input: Option<Input<Arc<mutter::Session>>>,
    pub opener: Opener,
    pub from_app: Receiver<Vec<u8>>,
    pub rate: Rate,
    pub fallback: bool, // large packets until none arrives, then small ones
    pub tablet: String,
}

struct State {
    last_keyframe: Instant,
    shown: bool,
    reports: u32,
    reported_at: Instant,
    batch: Vec<u8>,
}

impl Feedback {
    pub fn spawn(self) -> std::io::Result<JoinHandle<()>> {
        std::thread::Builder::new().name("screenlet-feedback".into()).spawn(move || self.run())
    }

    fn run(mut self) {
        let mut state = State {
            last_keyframe: Instant::now() - Duration::from_secs(1),
            shown: true,
            reports: 0,
            reported_at: Instant::now(),
            batch: Vec::new(),
        };
        let mut plain = [0u8; 2048];

        while !self.shared.stopped() {
            // Input checked every 5 ms while something touches, rarely otherwise.
            let busy = self.input.as_ref().is_some_and(|i| i.busy());
            let packet = match self.from_app.recv_timeout(Duration::from_millis(if busy { 5 } else { 250 })) {
                Ok(p) => Some(p),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => break,
            };

            if let Some(input) = self.input.as_mut() {
                input.check();
            }

            let Some(packet) = packet else {
                continue;
            };
            let Some(body) = self.opener.open(&packet, &mut plain) else {
                continue;
            };

            match body[0] {
                protocol::INPUT => {
                    if let Some(input) = self.input.as_mut() {
                        if !input.packet(body) {
                            eprintln!("app display: a malformed input packet");
                        }
                    }
                }
                protocol::KEYFRAME => self.keyframe(&mut state),
                protocol::PING if body.len() == 9 || body.len() == 10 => self.ping(body, &mut state),
                protocol::STATS => {
                    if let Some(stats) = Stats::parse(body) {
                        self.stats(&stats, &mut state);
                    }
                }
                _ => {}
            }
        }

        if let Some(input) = self.input.as_mut() {
            input.close();
        }
    }

    /// At most one every 250 ms: a burst of requests for the same loss gets one.
    fn keyframe(&self, state: &mut State) {
        if state.last_keyframe.elapsed() >= Duration::from_millis(250) {
            state.last_keyframe = Instant::now();
            self.video.keyframe();
        }
    }

    fn ping(&mut self, body: &[u8], state: &mut State) {
        let mut pong = [0u8; 17];
        pong[0] = protocol::PONG;
        pong[1..9].copy_from_slice(&body[1..9]);
        pong[9..17].copy_from_slice(&video::now().to_be_bytes());

        let mut out = [0u8; 64];
        let n = self.shared.sealer.lock().unwrap().seal(&pong, &mut out);
        self.shared.datagrams.send(&[&out[..n]], &mut state.batch);

        // Not on the tablet's screen: nothing is captured nor encoded meanwhile.
        if body.len() == 10 && (body[9] != 0) != state.shown {
            state.shown = body[9] != 0;
            self.video.pause(!state.shown);

            if state.shown {
                self.keyframe(state);
            } else if let Some(input) = self.input.as_mut() {
                input.close();
            }

            self.status.lock().unwrap().paused = !state.shown;
        }
    }

    fn stats(&mut self, stats: &Stats, state: &mut State) {
        let timings = std::mem::take(&mut *self.shared.timings.lock().unwrap());
        let (mut encoded, mut sent) = (timings.encoded, timings.sent);
        encoded.sort_by(f64::total_cmp);
        sent.sort_by(f64::total_cmp);

        let kbps = (timings.bytes as f64 * 8.0 / state.reported_at.elapsed().as_secs_f64() / 1000.0) as u32;
        state.reported_at = Instant::now();
        let whole = stats.stages[0].unwrap_or_default();

        // Frames went and none came out: a network that drops IP fragments. Small packets from now on.
        if self.fallback && stats.shown == 0 && !sent.is_empty() && self.shared.payload.load(Ordering::Relaxed) != PAYLOAD {
            self.shared.payload.store(PAYLOAD, Ordering::Relaxed);
            eprintln!("app display: no frame arrives in large packets: small ones");
            self.keyframe(state);
        }

        if stats.shown > 0 {
            if let Some(next) = self.rate.report(whole[0], stats.lost) {
                self.video.rate(next);
                self.shared.kbps.store(next, Ordering::Relaxed);
                eprintln!("app display: frames late ({:.0} ms): {next} kbit/s", whole[0]);
            }
        }

        let median = |v: &[f64]| v.get(v.len() / 2).copied();
        let report = Report {
            fps: stats.shown,
            lost: stats.lost,
            latency: whole[0],
            latency90: whole[1],
            encoded: median(&encoded),
            sending: median(&sent),
            decoding: stats.decoding,
            stages: stats.stages.map(|s| s.map(|s| s[0])),
            kbps,
            cap: self.rate.kbps,
            skipped: self.video.skipped.swap(0, Ordering::Relaxed),
        };

        state.reports += 1;
        if stats.lost > 0 || state.reports % STATS_EVERY.load(Ordering::Relaxed) == 1 {
            log(&report, whole);
        }

        let mut s = self.status.lock().unwrap();
        s.report = Some(report);
        s.state = format!("On {}", self.tablet);
    }
}

fn log(report: &Report, whole: [f64; 3]) {
    let f = |v: Option<f64>| v.map_or("?".into(), |v| format!("{v:.1}"));
    let skipped = if report.skipped > 0 {
        format!("; {} not encoded (the network behind)", report.skipped)
    } else {
        String::new()
    };

    eprintln!("app display: {} fps, lost {}; capture to decoded {:.1} ms (90%: {:.1}, max {:.1}); \
               stages: encoded {}, sent {}, first packet {}, spread {}, decoder wait {}, decode {}; \
               {} kbit/s (at most {}){skipped}", report.fps, report.lost, whole[0], whole[1], whole[2],
              f(report.encoded), f(report.sending), f(report.stages[1]), f(report.stages[2]),
              f(report.stages[3]), f(report.stages[4]), report.kbps, report.cap);
}
