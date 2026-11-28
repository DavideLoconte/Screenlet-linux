//! The pen helper: a root service on the system bus, started on demand, that
//! makes pen tablets on `/dev/uhid` for the session in front of this PC
//! (polkit decides who that is). `Open` returns one end of a socket pair;
//! each 10-byte report written there goes to the tablet, which is gone when
//! the socket closes.

#[path = "../input/uhid.rs"]
mod uhid;

use gio::prelude::*;
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixDatagram;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const NAME: &str = "io.github.davideloconte.Screenlet.Pen";
const PATH: &str = "/io/github/davideloconte/Screenlet/Pen";
const ACTION: &str = "io.github.davideloconte.screenlet.pen";
const XML: &str = r#"<node><interface name="io.github.davideloconte.Screenlet.Pen">
  <method name="Open"><arg name="reports" type="h" direction="out"/></method>
</interface></node>"#;

const MAX_PENS: usize = 4;                      // at once, all callers together
const IDLE: Duration = Duration::from_secs(60); // without a pen before the helper exits (activated again on demand)

fn main() {
    // --session: on the session bus and without polkit, for trying it out.
    let session = std::env::args().any(|a| a == "--session");
    let bus_type = if session { gio::BusType::Session } else { gio::BusType::System };
    let bus = gio::bus_get_sync(bus_type, gio::Cancellable::NONE).expect("the bus");

    let pens = Arc::new(AtomicUsize::new(0));
    let used = Arc::new(Mutex::new(Instant::now()));
    let interface = gio::DBusNodeInfo::for_xml(XML).expect("the interface").lookup_interface(NAME).expect("the interface");

    let (p, u, b) = (pens.clone(), used.clone(), bus.clone());
    let _object = bus.register_object(PATH, &interface).method_call(move |_, sender, _, _, method, _, invocation| {
        *u.lock().unwrap() = Instant::now();

        if method != "Open" {
            return invocation.return_dbus_error("org.freedesktop.DBus.Error.UnknownMethod", method);
        }
        if !session && !sender.is_some_and(|s| authorized(&b, s)) {
            return invocation.return_dbus_error("org.freedesktop.DBus.Error.AccessDenied", "not the session in front of this PC");
        }
        if p.load(Ordering::SeqCst) >= MAX_PENS {
            return invocation.return_dbus_error("org.freedesktop.DBus.Error.LimitsExceeded", "too many pens");
        }

        match open(p.clone()) {
            Ok(theirs) => {
                let fds = gio::UnixFDList::new();
                let fd: OwnedFd = theirs.into();
                if fds.append(fd).is_err() {
                    return invocation.return_dbus_error("org.freedesktop.DBus.Error.Failed", "no descriptor");
                }
                invocation.return_value_with_unix_fd_list(Some(&(glib::variant::Handle(0),).to_variant()), Some(&fds));
            }
            Err(e) => invocation.return_dbus_error("org.freedesktop.DBus.Error.Failed", &e.to_string()),
        }
    }).build().expect("the object");

    let _owner = gio::bus_own_name_on_connection(&bus, NAME, gio::BusNameOwnerFlags::NONE, |_, _| {}, |_, _| std::process::exit(1));

    let main = glib::MainLoop::new(None, false);
    let m = main.clone();
    glib::timeout_add_seconds_local(10, move || {
        if pens.load(Ordering::SeqCst) == 0 && used.lock().unwrap().elapsed() > IDLE {
            m.quit();
        }
        glib::ControlFlow::Continue
    });
    main.run();
}

fn authorized(bus: &gio::DBusConnection, sender: &str) -> bool {
    let dict = glib::VariantDict::new(None);
    dict.insert_value("name", &sender.to_variant());

    let subject = glib::Variant::tuple_from_iter(["system-bus-name".to_variant(), dict.end()]);
    let details = glib::Variant::array_from_iter_with_type(glib::VariantTy::new("{ss}").unwrap(), Vec::<glib::Variant>::new());
    let args = glib::Variant::tuple_from_iter([subject, ACTION.to_variant(), details, 0u32.to_variant(), "".to_variant()]);

    bus.call_sync(Some("org.freedesktop.PolicyKit1"), "/org/freedesktop/PolicyKit1/Authority",
                  "org.freedesktop.PolicyKit1.Authority", "CheckAuthorization", Some(&args), None,
                  gio::DBusCallFlags::NONE, 10000, gio::Cancellable::NONE)
        .ok().and_then(|r| r.child_value(0).child_value(0).get::<bool>()).unwrap_or(false)
}

/// A new pen tablet, and the caller's end of the socket that feeds it.
fn open(pens: Arc<AtomicUsize>) -> std::io::Result<UnixDatagram> {
    let mut device = std::fs::OpenOptions::new().read(true).write(true).open("/dev/uhid")?;
    device.write_all(&uhid::create_event())?;

    let (ours, theirs) = UnixDatagram::pair()?;
    pens.fetch_add(1, Ordering::SeqCst);

    // The kernel's start and open notifications, read so its queue never fills.
    let mut drain = device.try_clone()?;
    std::thread::spawn(move || {
        let mut buffer = [0u8; 4380];
        while drain.read(&mut buffer).map(|n| n > 0).unwrap_or(false) {}
    });

    std::thread::spawn(move || {
        let mut report = [0u8; 64];
        let mut event = Vec::with_capacity(16);

        while let Ok(n) = ours.recv(&mut report) {
            if n == 0 {
                break;
            }
            // The pen's report, and only that.
            if n == 10 && report[0] == uhid::REPORT_ID {
                uhid::input_event(&report[..n], &mut event);
                let _ = device.write_all(&event);
            }
        }

        let _ = device.write_all(&uhid::destroy_event());
        pens.fetch_sub(1, Ordering::SeqCst);
    });

    Ok(theirs)
}
