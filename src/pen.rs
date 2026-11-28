//! Virtual graphics tablet driver using the Linux `/dev/uhid` interface.
//!
//! Exposes the S Pen as a hardware-emulated tablet device supporting pressure, tilt,
//! and hover states. Instances are created either through the privileged `screenlet-pen-helper`
//! service or directly via `/dev/uhid` when user permissions permit, allowing GNOME
//! to map the tablet device onto the virtual display output.

use crate::link::Result;
use gtk::gio::{self, prelude::*};
use gtk::glib::VariantTy;
use std::io::Write;
use std::os::fd::{FromRawFd, OwnedFd};
use std::os::unix::net::UnixDatagram;

pub const HELPER: &str = "io.github.davideloconte.Screenlet.Pen";
pub const HELPER_PATH: &str = "/io/github/davideloconte/Screenlet/Pen";
pub use crate::uhid::*;

pub enum Pen {
    /// Connected Unix domain socket to the privileged helper daemon.
    Helper(UnixDatagram),
    Uhid(std::sync::Mutex<std::fs::File>),
}

impl Pen {
    /// Instantiates a virtual pen device mapped to the monitor matching the specified EDID.
    ///
    /// Attempts initialization via the helper service first, falling back to direct `/dev/uhid` access.
    /// Returns `None` if device creation fails (prompting mouse pointer fallback).
    pub fn open(edid: Option<&[String; 3]>) -> Option<Pen> {
        let edid = edid?;
        if let Err(e) = map_to_monitor(edid) {
            eprintln!("pen: not mapped to the tablet's monitor ({e}): the pointer instead");
            return None;
        }
        match helper() {
            Ok(pen) => return Some(pen),
            Err(e) => eprintln!("pen: no helper ({e})"),
        }
        let mut file = std::fs::OpenOptions::new().read(true).write(true).open("/dev/uhid").ok()?;
        file.write_all(&create_event()).ok()?;
        eprintln!("pen: a pen tablet on /dev/uhid");
        Some(Pen::Uhid(std::sync::Mutex::new(file)))
    }

    /// Dispatches a raw pen report sample to the underlying virtual HID device.
    pub fn report(&self, sample: &[u8]) {
        let mut report = [0u8; 10];
        report[0] = REPORT_ID;
        report[1..].copy_from_slice(&sample[..9]);
        match self {
            // Non-blocking: the helper behind, this one report goes, not the session.
            Pen::Helper(socket) => { let _ = socket.send(&report); }
            Pen::Uhid(file) => {
                let mut event = Vec::with_capacity(16);
                input_event(&report, &mut event);
                let _ = file.lock().unwrap().write_all(&event);
            }
        }
    }
}

impl Drop for Pen {
    fn drop(&mut self) {
        if let Pen::Uhid(file) = self {
            let _ = file.get_mut().unwrap().write_all(&destroy_event());
        }
    }
}

fn helper() -> Result<Pen> {
    let bus = gio::bus_get_sync(gio::BusType::System, gio::Cancellable::NONE)?;
    let (reply, fds) = bus.call_with_unix_fd_list_sync(Some(HELPER), HELPER_PATH, HELPER, "Open", None,
        Some(VariantTy::new("(h)")?), gio::DBusCallFlags::NONE, 10000, gio::UnixFDList::NONE, gio::Cancellable::NONE)?;
    let index = reply.child_value(0).get::<gtk::glib::variant::Handle>().ok_or("no handle")?.0;
    let fd = fds.ok_or("no fd")?.get(index)?;
    let socket = UnixDatagram::from(unsafe { OwnedFd::from_raw_fd(std::os::fd::IntoRawFd::into_raw_fd(fd)) });
    socket.set_nonblocking(true)?;
    eprintln!("pen: a pen tablet made by the helper (pressure and tilt)");
    Ok(Pen::Helper(socket))
}

/// Configures GNOME desktop settings to associate the tablet VID/PID with the monitor EDID.
fn map_to_monitor(edid: &[String; 3]) -> Result<()> {
    const SCHEMA: &str = "org.gnome.desktop.peripherals.tablet";
    let source = gio::SettingsSchemaSource::default().ok_or("no settings schemas")?;
    source.lookup(SCHEMA, true).ok_or("no tablet settings schema")?;
    let settings = gio::Settings::with_path(SCHEMA, &format!("/org/gnome/desktop/peripherals/tablets/{VENDOR:04x}:{PRODUCT:04x}/"));
    settings.set_strv("output", edid.iter().map(|s| s.as_str()).collect::<Vec<_>>())?;
    settings.set_boolean("keep-aspect", false)?;
    gio::Settings::sync();
    Ok(())
}

