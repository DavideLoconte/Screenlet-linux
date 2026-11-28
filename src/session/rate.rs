//! The bitrate: the preset's, scaled with the pixels, then followed down
//! when frames arrive late and back up when the network is free.

use crate::capture::sizes::Size;

pub const MIN_KBPS: u32 = 2000;

const REFERENCE: i64 = 1920 * 1200; // the size the presets' bitrates are set for
const LATE: f64 = 90.0;             // a median above this many ms is late, whatever the link's best

/// (kbit/s at 1920x1200, the largest frame in average frames)
pub fn priority(name: &str) -> (u32, f64) {
    match name {
        "latency" => (12000, 2.0),
        "clarity" => (40000, 8.0),
        _ => (20000, 4.0),
    }
}

/// More pixels than 1920x1200 get more bitrate; fewer keep it.
pub fn bitrate(kbps: u32, size: Size) -> u32 {
    (kbps as f64 * 1f64.max(size.0 as f64 * size.1 as f64 / REFERENCE as f64)) as u32
}

pub struct Rate {
    pub target: u32,
    pub kbps: u32,
    medians: Vec<f64>, // the last 20 reports' latency
    calm: u32,
    holding: u32,
}

impl Rate {
    /// Wi-Fi starts at half the target and climbs from there.
    pub fn new(target: u32, wifi: bool) -> Rate {
        let kbps = if wifi { MIN_KBPS.max(target / 2) } else { target };
        Rate { target, kbps, medians: Vec::new(), calm: 0, holding: 0 }
    }

    /// One report from the tablet: the bitrate to change to, if any. Down by a
    /// third when the latency climbs well above the best seen; up by a tenth
    /// after two calm reports. Two reports are let pass after a cut, while
    /// the queues drain.
    pub fn report(&mut self, median: f64, lost: u32) -> Option<u32> {
        self.medians.push(median);
        if self.medians.len() > 20 {
            self.medians.remove(0);
        }
        let best = self.medians.iter().cloned().fold(f64::MAX, f64::min);

        if self.holding > 0 {
            self.holding -= 1;
        } else if median > best + 60.0 || median > LATE || (lost > 0 && median > best + 25.0) {
            self.calm = 0;
            self.holding = 2;

            let next = MIN_KBPS.max(self.kbps * 2 / 3);
            if next < self.kbps {
                self.kbps = next;
                return Some(next);
            }
        } else if median < best + 30.0 {
            self.calm += 1;

            if self.calm >= 2 && self.kbps < self.target {
                self.calm = 0;
                self.kbps = self.target.min(self.kbps * 11 / 10);
                return Some(self.kbps);
            }
        } else {
            self.calm = 0;
        }

        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bitrate_down_when_late_up_when_calm() {
        let mut rate = Rate::new(20000, true);
        assert_eq!(rate.kbps, 10000);

        assert_eq!(rate.report(20.0, 0), None);
        assert_eq!(rate.report(20.0, 0), Some(11000));
        assert_eq!(rate.report(100.0, 0), Some(7333));
        assert_eq!(rate.report(20.0, 0), None); // holding while the queues drain
    }
}
