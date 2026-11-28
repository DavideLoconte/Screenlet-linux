//! Mutter's private D-Bus interfaces: screen casting with remote-desktop input,
//! and the monitors. Unlike the xdg-desktop-portal they ask the user nothing,
//! so a session starts at once. Extend records a virtual monitor of the
//! stream's size, gone when the session ends; Mirror records a real one.

use crate::error::Result;
use gtk::gio::{self, prelude::*};
use gtk::glib::{self, Variant, VariantDict, VariantTy};
use std::time::{Duration, Instant};

const RD: &str = "org.gnome.Mutter.RemoteDesktop";
const SC: &str = "org.gnome.Mutter.ScreenCast";
const DC: &str = "org.gnome.Mutter.DisplayConfig";

pub const BTN_LEFT: i32 = 0x110;
pub const BTN_RIGHT: i32 = 0x111;

fn bus() -> Result<gio::DBusConnection> {
    Ok(gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)?)
}

fn call(bus: &gio::DBusConnection, name: &str, path: &str, iface: &str, method: &str, args: Option<&Variant>,
        reply: Option<&VariantTy>) -> Result<Variant> {
    Ok(bus.call_sync(Some(name), path, iface, method, args, reply, gio::DBusCallFlags::NONE, 5000, gio::Cancellable::NONE)?)
}

fn options(entries: &[(&str, Variant)]) -> Variant {
    let dict = VariantDict::new(None);
    for (key, value) in entries {
        dict.insert_value(key, value);
    }

    Variant::tuple_from_iter([dict.end()])
}

fn object_path(reply: Variant, what: &str) -> Result<String> {
    Ok(reply.child_value(0).str().ok_or(format!("no {what}"))?.to_string())
}

/// A screen cast with its remote-desktop session, for the touches and the pen.
pub struct Session {
    bus: gio::DBusConnection,
    rd: String,
    stream: String,
    pub node: u32, // the PipeWire node to read the frames from
}

impl Session {
    /// A new virtual monitor, or the monitor on `mirror`, once PipeWire has its stream.
    pub fn start(mirror: Option<&str>) -> Result<Session> {
        let bus = bus()?;
        // Its own main context: the stream's signal comes to this thread, not the window's.
        let context = glib::MainContext::new();
        let node = std::rc::Rc::new(std::cell::Cell::new(None));

        let session = context.with_thread_default(|| -> Result<Session> {
            let reply = call(&bus, RD, "/org/gnome/Mutter/RemoteDesktop", RD, "CreateSession", None, Some(VariantTy::new("(o)")?))?;
            let rd = object_path(reply, "remote desktop session")?;

            let id = call(&bus, RD, &rd, "org.freedesktop.DBus.Properties", "Get",
                          Some(&(format!("{RD}.Session"), "SessionId").to_variant()), Some(VariantTy::new("(v)")?))?
                .child_value(0).as_variant().and_then(|v| v.str().map(String::from)).ok_or("no session id")?;

            let reply = call(&bus, SC, "/org/gnome/Mutter/ScreenCast", SC, "CreateSession",
                             Some(&options(&[("remote-desktop-session-id", id.to_variant())])), Some(VariantTy::new("(o)")?))?;
            let sc = object_path(reply, "screen cast session")?;

            // cursor-mode 1, embedded: the tablet has no cursor of its own.
            let reply = match mirror {
                Some(connector) => {
                    let args = Variant::tuple_from_iter([connector.to_variant(),
                                                         options(&[("cursor-mode", 1u32.to_variant())]).child_value(0)]);
                    call(&bus, SC, &sc, &format!("{SC}.Session"), "RecordMonitor", Some(&args), Some(VariantTy::new("(o)")?))?
                }
                None => {
                    let args = options(&[("cursor-mode", 1u32.to_variant()), ("is-platform", true.to_variant())]);
                    call(&bus, SC, &sc, &format!("{SC}.Session"), "RecordVirtual", Some(&args), Some(VariantTy::new("(o)")?))?
                }
            };
            let stream = object_path(reply, "stream")?;

            let found = node.clone();
            #[allow(deprecated)]
            let subscription = bus.signal_subscribe(Some(SC), Some(&format!("{SC}.Stream")), Some("PipeWireStreamAdded"),
                Some(&stream), None, gio::DBusSignalFlags::NONE,
                move |_, _, _, _, _, params| found.set(params.child_value(0).get::<u32>()));

            call(&bus, RD, &rd, &format!("{RD}.Session"), "Start", None, None)?;

            let deadline = Instant::now() + Duration::from_secs(5);
            while node.get().is_none() && Instant::now() < deadline {
                context.iteration(false);
                std::thread::sleep(Duration::from_millis(2));
            }
            #[allow(deprecated)]
            bus.signal_unsubscribe(subscription);

            let node = node.get().ok_or("Mutter gave no PipeWire stream")?;
            Ok(Session { bus: bus.clone(), rd, stream, node })
        })??;

        Ok(session)
    }

    /// No reply awaited: input goes out as it comes.
    fn notify(&self, method: &str, args: Variant) {
        let message = gio::DBusMessage::new_method_call(Some(RD), &self.rd, Some(&format!("{RD}.Session")), method);
        message.set_body(&args);
        message.set_flags(gio::DBusMessageFlags::NO_REPLY_EXPECTED);

        let _ = self.bus.send_message(&message, gio::DBusSendMessageFlags::NONE);
    }

    pub fn touch_down(&self, slot: u32, x: f64, y: f64) {
        self.notify("NotifyTouchDown", (self.stream.as_str(), slot, x, y).to_variant());
    }

    pub fn touch_motion(&self, slot: u32, x: f64, y: f64) {
        self.notify("NotifyTouchMotion", (self.stream.as_str(), slot, x, y).to_variant());
    }

    pub fn touch_up(&self, slot: u32) {
        self.notify("NotifyTouchUp", (slot,).to_variant());
    }

    pub fn pointer_move(&self, x: f64, y: f64) {
        self.notify("NotifyPointerMotionAbsolute", (self.stream.as_str(), x, y).to_variant());
    }

    pub fn pointer_button(&self, button: i32, pressed: bool) {
        self.notify("NotifyPointerButton", (button, pressed).to_variant());
    }

    pub fn stop(&self) {
        let _ = call(&self.bus, RD, &self.rd, &format!("{RD}.Session"), "Stop", None, None);
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop();
    }
}

pub struct Monitor {
    pub connector: String,
    pub edid: [String; 3], // vendor, product, serial: how GNOME maps a tablet onto a monitor
    pub name: String,
    pub size: (i32, i32),
    pub current_mode: String,
    pub scales: Vec<f64>,
}

impl Monitor {
    fn is_virtual(&self) -> bool {
        self.connector.starts_with("Meta-")
    }
}

/// (the configuration's serial, the monitors, the logical monitors as Mutter gave them)
pub fn monitors() -> Result<(u32, Vec<Monitor>, Variant)> {
    let state = call(&bus()?, DC, "/org/gnome/Mutter/DisplayConfig", DC, "GetCurrentState", None, None)?;
    let serial = state.child_value(0).get::<u32>().unwrap_or(0);

    let mut out = Vec::new();
    for monitor in state.child_value(1).iter() {
        let spec = monitor.child_value(0);
        let text = |i| spec.child_value(i).str().unwrap_or_default().to_string();
        let props = VariantDict::new(Some(&monitor.child_value(2)));
        let name = props.lookup::<String>("display-name").ok().flatten().unwrap_or_else(|| text(0));

        let mut size = (0, 0);
        let mut current_mode = String::new();
        let mut scales = Vec::new();
        for mode in monitor.child_value(1).iter() {
            let mode_props = VariantDict::new(Some(&mode.child_value(6)));
            if mode_props.lookup::<bool>("is-current").ok().flatten() == Some(true) {
                size = (mode.child_value(1).get().unwrap_or(0), mode.child_value(2).get().unwrap_or(0));
                current_mode = mode.child_value(0).str().unwrap_or_default().to_string();
                scales = mode.child_value(5).get::<Vec<f64>>().unwrap_or_default();
            }
        }

        out.push(Monitor { connector: text(0), edid: [text(1), text(2), text(3)], name, size, current_mode, scales });
    }

    Ok((serial, out, state.child_value(2)))
}

/// The real monitors, for Mirror.
pub fn real_monitors() -> Vec<Monitor> {
    monitors().map(|(_, m, _)| m).unwrap_or_default().into_iter().filter(|m| !m.is_virtual()).collect()
}

pub fn first_monitor() -> Result<Option<Monitor>> {
    Ok(monitors()?.1.into_iter().find(|m| !m.is_virtual()))
}

/// The tablet's monitor is the newest virtual one, with the highest EDID serial.
fn edid_serial(m: &&Monitor) -> u64 {
    u64::from_str_radix(&m.edid[2], 16).unwrap_or(0)
}

fn newest_virtual(monitors: &[Monitor]) -> Option<&Monitor> {
    monitors.iter().filter(|m| m.is_virtual()).max_by_key(edid_serial)
}

pub fn virtual_monitor() -> Option<Monitor> {
    let monitors = monitors().ok()?.1;
    let connector = newest_virtual(&monitors)?.connector.clone();

    monitors.into_iter().find(|m| m.connector == connector)
}

/// The tablet's monitor at this scale (2.0 for HiDPI), the others as they
/// are. False when Mutter offers no such scale for it.
pub fn set_virtual_scale(scale: f64) -> Result<bool> {
    let (serial, monitors, logical) = monitors()?;
    let Some(target) = newest_virtual(&monitors) else {
        return Ok(false);
    };
    if !target.scales.iter().any(|s| (s - scale).abs() < 0.01) {
        return Ok(false);
    }

    let mut config = Vec::new();
    for l in logical.iter() {
        let connectors: Vec<String> = l.child_value(5).iter()
            .map(|s| s.child_value(0).str().unwrap_or_default().to_string()).collect();

        let mut specs = Vec::new();
        for c in &connectors {
            let Some(m) = monitors.iter().find(|m| &m.connector == c) else {
                return Ok(false);
            };
            specs.push((c.clone(), m.current_mode.clone(), VariantDict::new(None).end()).to_variant());
        }

        let lscale = if connectors.contains(&target.connector) { scale } else { l.child_value(2).get::<f64>().unwrap_or(1.0) };
        config.push(Variant::tuple_from_iter([
            l.child_value(0), l.child_value(1), lscale.to_variant(), l.child_value(3), l.child_value(4),
            Variant::array_from_iter_with_type(VariantTy::new("(ssa{sv})")?, specs),
        ]));
    }

    let args = Variant::tuple_from_iter([
        serial.to_variant(), 1u32.to_variant(),
        Variant::array_from_iter_with_type(VariantTy::new("(iiduba(ssa{sv}))")?, config),
        VariantDict::new(None).end(),
    ]);
    call(&bus()?, DC, "/org/gnome/Mutter/DisplayConfig", DC, "ApplyMonitorsConfig", Some(&args), None)?;

    Ok(true)
}
