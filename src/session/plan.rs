//! What the session will send, from the user's mode and the tablet's answer.

use super::rate;
use super::Mode;
use crate::capture::sizes::{self, Size};
use crate::capture::video;
use crate::error::Result;
use serde_json::Value;

/// The codecs this PC encodes in hardware, the one the user chose first.
pub fn offered_codecs(mode: &Mode) -> Vec<String> {
    let mut offered = video::codecs(mode.priority == "clarity");
    if mode.codec != "auto" && offered.contains(&mode.codec) {
        offered.sort_by_key(|c| *c != mode.codec);
    }

    offered
}

/// The tablet's `display-ready`.
pub struct Display {
    pub codec: String,
    pub screen: Size,
    pub refresh: Option<f64>,
    pub decoder: Option<u32>, // the frames a second its decoder keeps up with, for that codec
    pub port: u16,
}

impl Display {
    pub fn from_reply(reply: &Value, offered: &[String], tablet: &str) -> Result<Display> {
        if reply["type"] == "refused" {
            return Err(format!("{tablet} refused: {}", reply["reason"].as_str().unwrap_or("?")).into());
        }
        if reply["type"] != "display-ready" {
            return Err(format!("the app answered {}", reply["type"]).into());
        }

        let codec = reply["codec"].as_str().filter(|c| offered.iter().any(|o| o == c))
            .ok_or_else(|| format!("the app chose {}, not one of {offered:?}", reply["codec"]))?.to_string();
        let screen = (reply["width"].as_i64().unwrap_or(1920) as i32, reply["height"].as_i64().unwrap_or(1200) as i32);
        let decoder = reply["decoders"][&codec].as_u64().map(|f| f as u32);

        eprintln!("app display: {tablet} shows {}x{} at {} Hz, decodes {}", screen.0, screen.1, reply["refresh"], reply["decoders"]);

        Ok(Display {
            codec,
            screen,
            refresh: reply["refresh"].as_f64(),
            decoder,
            port: reply["port"].as_u64().unwrap_or(0) as u16,
        })
    }
}

pub struct Plan {
    pub size: Size,
    pub fps: u32,
    pub target_kbps: u32,
    pub vbv_frames: f64,
    pub keyframe_seconds: u32,
}

impl Plan {
    /// `mirrored`: the size of the monitor to mirror, or none for a new display.
    pub fn new(mode: &Mode, display: &Display, mirrored: Option<Size>, wifi: bool) -> Plan {
        let screen = display.screen;
        let mut size = match mirrored {
            Some(monitor) => sizes::fit(monitor, screen),
            None => sizes::choose(&mode.resolution, screen, wifi),
        };
        let fps = if mode.fps > 0 { mode.fps } else { sizes::fps(display.refresh, display.decoder) };

        // Automatic: no more pixels a second than the tablet's decoder takes.
        if mirrored.is_none() && mode.resolution == "auto" {
            if let Some(d) = display.decoder.filter(|&d| d < fps) {
                let most = screen.0 as i64 * screen.1 as i64 * d as i64;
                size = sizes::all(screen).into_iter().find(|s| s.0 as i64 * s.1 as i64 * fps as i64 <= most).unwrap_or(size);
            }
        }

        let (preset_kbps, preset_vbv) = rate::priority(&mode.priority);

        Plan {
            size,
            fps,
            target_kbps: if mode.kbps > 0 { mode.kbps } else { rate::bitrate(preset_kbps, size) },
            vbv_frames: if mode.vbv_frames > 0.0 { mode.vbv_frames } else { preset_vbv },
            keyframe_seconds: if mode.keyframe_seconds > 0 { mode.keyframe_seconds } else { video::KEYFRAME_SECONDS },
        }
    }
}
