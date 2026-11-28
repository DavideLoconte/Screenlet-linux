//! `--bench`: this PC's stages alone, with no tablet. The test pattern at
//! 1920x1200@60 goes through the encoder, is packetized, sealed and sent to a
//! socket here, where it is opened and put together again; each stage's median
//! is printed.

use crate::capture::{mutter, sizes, video};
use crate::error::Result;
use crate::protocol::*;
use std::net::UdpSocket;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub fn run(seconds: u64, mirror: bool) -> Result<()> {
    let socket = UdpSocket::bind("127.0.0.1:0")?;
    let to = socket.local_addr()?;
    let out = UdpSocket::bind("127.0.0.1:0")?;
    socket.set_read_timeout(Some(Duration::from_millis(100)))?;

    let key = [7u8; 32];
    let converted: Arc<Mutex<Vec<f64>>> = Arc::default();
    let encoded: Arc<Mutex<Vec<f64>>> = Arc::default();
    let sent: Arc<Mutex<Vec<f64>>> = Arc::default();

    let (screencast, source, size) = if mirror {
        let monitor = mutter::first_monitor()?.ok_or("no monitor")?;
        let screencast = mutter::Session::start(Some(&monitor.connector))?;
        let node = screencast.node;
        (Some(screencast), video::Source::PipeWire(node, None), sizes::fit(monitor.size, (1920, 1200)))
    } else {
        (None, video::Source::Pattern, (1920, 1200))
    };

    let on_frame = {
        let (c, e, s) = (converted.clone(), encoded.clone(), sent.clone());
        let mut sealer = Sealer::new(&key, FROM_PC);
        let mut number = 0u32;
        let mut body = vec![0u8; VIDEO_HEADER + LARGE_PAYLOAD];
        let mut packet = vec![0u8; MAX_PACKET];

        Box::new(move |bytes: &[u8], keyframe: bool, captured: i64, into: i64| {
            c.lock().unwrap().push((into - captured) as f64 / 1e6);
            e.lock().unwrap().push((video::now() - into) as f64 / 1e6);
            number += 1;

            let count = bytes.len().div_ceil(LARGE_PAYLOAD);
            for (i, chunk) in bytes.chunks(LARGE_PAYLOAD).enumerate() {
                body[..VIDEO_HEADER].copy_from_slice(&video_header(keyframe, number, i as u16, count as u16, captured));
                body[VIDEO_HEADER..VIDEO_HEADER + chunk.len()].copy_from_slice(chunk);
                let n = sealer.seal(&body[..VIDEO_HEADER + chunk.len()], &mut packet);
                let _ = out.send_to(&packet[..n], to);
            }

            s.lock().unwrap().push((video::now() - captured) as f64 / 1e6);
        })
    };

    let codec = video::codecs(false).remove(0);
    let video = video::Video::new(source, &codec, size, 60, 20000, 4.0, 10, Box::new(|| false), on_frame)?;
    println!("bench: {} ({codec}) at {}x{}@60 for {seconds} s{}", video.name, size.0, size.1,
             if mirror { ", the first monitor through Mutter" } else { "" });
    video.start()?;

    let mut opener = Opener::new(&key, FROM_PC);
    let (mut buffer, mut plain) = (vec![0u8; 65536], vec![0u8; 65536]);
    let mut whole = Vec::new(); // capture -> last packet opened here
    let deadline = Instant::now() + Duration::from_secs(seconds);

    while Instant::now() < deadline {
        let Ok(n) = socket.recv(&mut buffer) else {
            continue;
        };
        let Some(b) = opener.open(&buffer[..n], &mut plain) else {
            continue;
        };

        let (index, count) = (u16::from_be_bytes([b[6], b[7]]), u16::from_be_bytes([b[8], b[9]]));
        if index + 1 == count {
            let captured = i64::from_be_bytes(b[10..18].try_into()?);
            whole.push((video::now() - captured) as f64 / 1e6);
        }
    }

    drop(video);
    drop(screencast);

    let (mut converted, mut encoded, mut sent) =
        (converted.lock().unwrap().clone(), encoded.lock().unwrap().clone(), sent.lock().unwrap().clone());
    println!("frames: {}", encoded.len());
    println!("capture -> into encoder:   {}", summary(&mut converted));
    println!("encoder:                   {}", summary(&mut encoded));
    println!("capture -> sent:           {}", summary(&mut sent));
    println!("capture -> opened here:    {}", summary(&mut whole));

    Ok(())
}

fn summary(v: &mut [f64]) -> String {
    v.sort_by(f64::total_cmp);
    let at = |i: usize| v.get(i).copied().unwrap_or(f64::NAN);

    format!("{:.2} ms (90%: {:.2})", at(v.len() / 2), at(v.len() * 9 / 10))
}
