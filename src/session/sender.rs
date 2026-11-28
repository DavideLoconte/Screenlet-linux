//! The sending thread: each encoded frame cut into packets, sealed and sent,
//! off the encoder's thread.

use super::Shared;
use crate::capture::video;
use crate::protocol::{self, LARGE_PAYLOAD, NONCE, TAG, VIDEO_HEADER};
use std::sync::atomic::Ordering;
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

pub struct Frame {
    pub bytes: Vec<u8>,
    pub keyframe: bool,
    pub captured: i64,
    pub encoded: i64,
}

/// Measured here for each report: capture -> encoded, capture -> sent, and the bytes sent.
#[derive(Default)]
pub struct Timings {
    pub encoded: Vec<f64>,
    pub sent: Vec<f64>,
    pub bytes: usize,
}

pub fn spawn(shared: Arc<Shared>, frames: Receiver<Frame>) -> std::io::Result<JoinHandle<()>> {
    std::thread::Builder::new().name("screenlet-send".into()).spawn(move || {
        let mut number = 0u32;
        let mut body = vec![0u8; VIDEO_HEADER + LARGE_PAYLOAD];
        let mut sealed: Vec<u8> = Vec::new();
        let mut batch = Vec::new();

        while !shared.stopped() {
            let Ok(frame) = frames.recv_timeout(Duration::from_millis(200)) else {
                continue;
            };
            shared.waiting.fetch_sub(1, Ordering::Relaxed);
            number = number.wrapping_add(1);

            let ends = seal(&shared, &frame, number, &mut body, &mut sealed);
            let packets: Vec<&[u8]> = ends.iter().map(|&(a, b)| &sealed[a..b]).collect();
            shared.datagrams.send(&packets, &mut batch);

            let now = video::now();
            let mut t = shared.timings.lock().unwrap();
            t.encoded.push((frame.encoded - frame.captured) as f64 / 1e6);
            t.sent.push((now - frame.captured) as f64 / 1e6);
            t.bytes += frame.bytes.len();
        }
    })
}

/// The frame's packets, sealed one after the other into `sealed`: where each starts and ends.
fn seal(shared: &Shared, frame: &Frame, number: u32, body: &mut [u8], sealed: &mut Vec<u8>) -> Vec<(usize, usize)> {
    let unit = shared.payload.load(Ordering::Relaxed);
    let count = frame.bytes.len().div_ceil(unit).max(1);

    sealed.clear();
    sealed.resize(count * (NONCE + VIDEO_HEADER + unit + TAG), 0);

    let mut ends = Vec::with_capacity(count);
    let mut at = 0;
    let mut sealer = shared.sealer.lock().unwrap();

    for (index, chunk) in frame.bytes.chunks(unit).enumerate() {
        let header = protocol::video_header(frame.keyframe, number, index as u16, count as u16, frame.captured);
        body[..VIDEO_HEADER].copy_from_slice(&header);
        body[VIDEO_HEADER..VIDEO_HEADER + chunk.len()].copy_from_slice(chunk);

        let n = sealer.seal(&body[..VIDEO_HEADER + chunk.len()], &mut sealed[at..]);
        ends.push((at, at + n));
        at += n;
    }

    ends
}
