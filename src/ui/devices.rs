//! The Devices group: a row for each tablet within reach, with what can be
//! done with it, and starting a session from there.

use super::{alert, Event, Shared};
use crate::config::paired;
use crate::net::cable::{self, Cable, Plug};
use crate::net::nearby::Tablet;
use crate::session::{Asker, Path, Session};
use adw::prelude::*;
use std::net::SocketAddr;
use std::sync::mpsc::channel;

/// An action on a tablet: a row's button.
struct Action {
    device: String,
    detail: &'static str,
    label: &'static str,
    primary: bool,
    run: Box<dyn Fn(&Shared)>,
}

fn connect(device: String, detail: &'static str, run: impl Fn(&Shared) + 'static) -> Action {
    Action { device, detail, label: "Connect", primary: true, run: Box::new(run) }
}

/// Over the network or the cable, as the Connection setting says; Wi-Fi
/// Direct for a paired tablet seen nowhere else.
fn actions(app: &Shared) -> Vec<Action> {
    let a = app.borrow();
    if let Some((_, name)) = &a.session {
        let disconnect = Action { device: name.clone(), detail: "Showing the desktop", label: "Disconnect",
                                  primary: false, run: Box::new(disconnect) };
        return vec![disconnect];
    }

    let paired = paired::all();
    let by_cable = !a.plugged.is_empty() && a.settings.connection != "wifi";
    let by_wifi = a.settings.connection == "wifi" || (a.settings.connection == "auto" && a.plugged.is_empty());
    let mut found = Vec::new();

    let mut tablets: Vec<Tablet> = a.nearby.lock().unwrap().values().cloned().collect();
    tablets.sort_by_key(|t| t.name.to_lowercase());
    let mut seen = Vec::new();
    for t in tablets {
        let known = paired::by_id(&t.id).is_some();
        if known {
            seen.push(t.id.clone());
        }

        if by_wifi {
            // A known tablet must show the paired certificate; a new one is paired on the way.
            let path = Path::Network(t.address, known.then(|| t.id.clone()));
            let name = t.name.clone();
            found.push(connect(t.name, "Wi-Fi", move |app| start(app, path.clone(), name.clone(), true)));
        }
    }

    if by_cable {
        for plug in a.plugged.clone() {
            found.push(connect(cable::shown(&plug, &a.plugged), "USB-C cable", move |app| over_cable(app, &plug, true)));
        }
    }

    if by_wifi {
        for (fp, entry) in &paired {
            let id: String = fp.chars().take(16).collect();
            let (Some(ssid), Some(passphrase)) = (entry["p2p"]["ssid"].as_str(), entry["p2p"]["passphrase"].as_str()) else {
                continue;
            };
            if seen.contains(&id) {
                continue;
            }

            let name = entry["name"].as_str().unwrap_or("tablet").to_string();
            let (ssid, passphrase) = (ssid.to_string(), passphrase.to_string());
            let at = entry["p2p"]["at"].as_str().unwrap_or("192.168.49.1").to_string();
            found.push(connect(name.clone(), "Wi-Fi Direct", move |app| direct(app, &ssid, &passphrase, &at, &id, &name)));
        }
    }

    found
}

/// The rows, rebuilt only when what they would show changes.
pub fn show(app: &Shared) {
    let actions = actions(app);
    let signature: String = actions.iter().map(|a| format!("{}|{}|{};", a.device, a.detail, a.label)).collect();
    if signature == app.borrow().shown {
        return;
    }

    let mut a = app.borrow_mut();
    a.shown = signature;
    let devices = a.devices.clone();
    for row in a.rows.drain(..) {
        devices.remove(&row);
    }

    let mut by_device: Vec<(String, &'static str, Vec<Action>)> = Vec::new();
    for action in actions {
        match by_device.iter_mut().find(|d| d.0 == action.device) {
            Some(d) => d.2.push(action),
            None => by_device.push((action.device.clone(), action.detail, vec![action])),
        }
    }

    for (device, detail, actions) in by_device {
        let row = adw::ActionRow::builder().title(&device).subtitle(detail).build();

        for action in actions {
            let button = gtk::Button::builder().label(action.label).valign(gtk::Align::Center).build();
            if action.primary {
                button.add_css_class("suggested-action");
            }

            let app = app.clone();
            let run = action.run;
            button.connect_clicked(move |_| run(&app));
            row.add_suffix(&button);
        }

        a.devices.add(&row);
        a.rows.push(row);
    }
}

pub fn disconnect(app: &Shared) {
    if let Some((session, _)) = app.borrow_mut().session.take() {
        session.stop();
    }
    app.borrow().status.set_label("Disconnected");
}

/// chosen: by the user, who may then be asked to pair. Never for a tablet merely plugged in.
pub fn start(app: &Shared, path: Path, name: String, chosen: bool) {
    let ask = chosen.then(|| asker(app));
    let mut a = app.borrow_mut();
    if a.session.is_some() {
        return;
    }

    let session = Session::start(path, a.settings.session_mode(), false, ask);
    a.status.set_label(&format!("Connecting to {name}…"));
    a.session = Some((session, name));
}

/// Called on the session's thread; the window asks and answers.
fn asker(app: &Shared) -> Asker {
    let tx = app.borrow().events.0.clone();

    Box::new(move |name: &str, code: &str| {
        let (answer, wait) = channel();
        let _ = tx.send(Event::Ask(name.into(), code.into(), answer));
        wait.recv().unwrap_or(false)
    })
}

/// Opening the cable can take minutes (Android asks its user), so on a
/// thread of its own; the window hears back through an event.
pub fn over_cable(app: &Shared, plug: &Plug, chosen: bool) {
    let name = cable::shown(plug, &app.borrow().plugged);

    let open = app.borrow().cable.clone().filter(|c| c.alive());
    if let Some(cable) = open {
        if cable.serial == plug.serial {
            return start(app, Path::Cable(cable), name, chosen);
        }
        cable.close(); // one tablet at a time: the other one is let go
    }

    let tx = app.borrow().events.0.clone();
    app.borrow_mut().busy = Some("Opening the link over the cable… (allow Screenlet on the tablet)".into());

    let serial = plug.serial.clone();
    std::thread::spawn(move || {
        let _ = tx.send(Event::Cable(Cable::open(Some(&serial)).map_err(|e| e.to_string()), name, chosen));
    });
}

/// Joins the tablet's own Wi-Fi Direct group as a Wi-Fi network (NetworkManager), then shows the desktop there.
fn direct(app: &Shared, ssid: &str, passphrase: &str, at: &str, id: &str, name: &str) {
    app.borrow().status.set_label(&format!("Joining {name}'s Wi-Fi Direct network…"));

    let joined = std::process::Command::new("nmcli").args(["device", "wifi", "connect", ssid, "password", passphrase])
        .status().map(|s| s.success()).unwrap_or(false);
    let address: Option<SocketAddr> = format!("{at}:{}", crate::protocol::PORT).parse().ok();

    match (joined, address) {
        (true, Some(address)) => start(app, Path::Network(address, Some(id.into())), name.into(), true),
        _ => alert(app, &format!("Could not join {name}'s Wi-Fi Direct network"), "Is Screenlet open on the tablet, with Wi-Fi on?"),
    }
}
