//! The command line: showing the desktop for a while and pairing, without the window.

use crate::capture::mutter;
use crate::config::paired;
use crate::error::Result;
use crate::net::{cable::Cable, nearby};
use crate::session::{self, Mode, Path, Session};
use std::time::{Duration, Instant};

pub const USAGE: &str = "screenlet [--background]           the window (or not yet: at login, from the toggle)
screenlet --show-cable SECONDS [OPTIONS]   the desktop on the tablet on the cable, for a while,
screenlet --show-wifi SECONDS [OPTIONS]    or on the first paired tablet on the network,
                                   with the latency logged stage by stage every 2 s
    options: mirror (the first monitor), h264 or hevc, latency, balanced or clarity,
             30, 60, 90 or 120 (Hz; the tablet's otherwise), native, WxH, small or large
             (packets), pattern (a test pattern instead of the desktop), serial=SERIAL
             (which tablet on the cable, as --tablets lists them; the first otherwise)
screenlet --tablets                the tablets on the cable
screenlet --pair-cable | --pair-wifi       pair, comparing the code here and on the tablet
screenlet --bench SECONDS [mirror]         this PC's part alone: the test pattern (or, with
                                   mirror, the first monitor through Mutter) encoded,
                                   sealed and sent to itself, its stages measured";

pub fn show(args: &[String]) -> Result<()> {
    let seconds: u64 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(20);
    let mut mode = Mode::default();
    let mut pattern = false;
    let mut serial = None;

    for word in args.iter().skip(3) {
        match word.as_str() {
            on if on.starts_with("serial=") => serial = Some(on["serial=".len()..].to_string()),
            "mirror" => mode.mirror = mutter::first_monitor()?.map(|m| m.connector),
            "h264" => mode.codec = "avc".into(),
            "hevc" => mode.codec = "hevc".into(),
            "latency" | "balanced" | "clarity" => mode.priority = word.clone(),
            "30" | "60" | "90" | "120" => mode.fps = word.parse()?,
            "native" => mode.resolution = "tablet".into(),
            "small" | "large" => mode.packets = word.clone(),
            "pattern" => pattern = true,
            other => mode.resolution = other.into(),
        }
    }

    session::STATS_EVERY.store(2, std::sync::atomic::Ordering::Relaxed);
    let path = if args[1] == "--show-cable" {
        Path::Cable(Cable::open(serial.as_deref())?)
    } else {
        first_paired(Duration::from_secs(10))?
    };

    let session = Session::start(path, mode, pattern, None);
    let deadline = Instant::now() + Duration::from_secs(seconds);
    while Instant::now() < deadline && !session.ended() {
        std::thread::sleep(Duration::from_millis(100));
    }

    session.stop();
    while !session.ended() {
        std::thread::sleep(Duration::from_millis(50));
    }

    let ended = session.status.lock().unwrap().ended.clone().flatten();
    match ended {
        Some(error) => Err(error.into()),
        None => Ok(()),
    }
}

pub fn pair(over_cable: bool) -> Result<()> {
    let path = if over_cable {
        Path::Cable(Cable::open(None)?)
    } else {
        let found = nearby::browse();
        std::thread::sleep(Duration::from_secs(3));
        let tablets = found.lock().unwrap();
        let t = tablets.values().next().ok_or("no tablet on the network")?;
        Path::Network(t.address, None)
    };

    let ask = |name: &str, code: &str| {
        println!("Pair with {name} only if it shows {} {}. Pair? [y/N]", &code[..3], &code[3..]);
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer).is_ok() && answer.trim().eq_ignore_ascii_case("y")
    };

    println!("Paired with {}", session::pair(&path, &ask)?);
    Ok(())
}

fn first_paired(within: Duration) -> Result<Path> {
    let found = nearby::browse();
    let deadline = Instant::now() + within;

    while Instant::now() < deadline {
        if let Some(t) = found.lock().unwrap().values().find(|t| paired::by_id(&t.id).is_some()) {
            return Ok(Path::Network(t.address, Some(t.id.clone())));
        }
        std::thread::sleep(Duration::from_millis(100));
    }

    Err("no paired tablet on the network".into())
}
