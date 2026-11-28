//! The window (GTK 4 and libadwaita): the tablets to connect to, the display's
//! settings, and the latency while a session runs. It stays alive in the
//! background, where the Quick Settings toggle reaches it over D-Bus.

mod bus;
mod devices;
mod window;

use crate::config::paired;
use crate::config::settings::Settings;
use crate::net::cable::{self, Cable, Plug};
use crate::net::nearby::Tablet;
use crate::session::{Path, Session};
use adw::prelude::*;
use gtk::glib;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// From other threads to the window's.
enum Event {
    Ask(String, String, Sender<bool>),
    Cable(Result<Arc<Cable>, String>, String, bool), // its name; chosen by the user, or only plugged in
}

struct App {
    window: adw::ApplicationWindow,
    settings: Settings,
    session: Option<(Session, String)>,
    cable: Option<Arc<Cable>>,
    plugged: Vec<Plug>,
    checked: Instant,
    nearby: Arc<Mutex<HashMap<String, Tablet>>>,
    events: (Sender<Event>, Receiver<Event>),
    busy: Option<String>,
    status: gtk::Label,
    devices: adw::PreferencesGroup,
    rows: Vec<adw::ActionRow>,
    shown: String, // the device rows shown, so they are rebuilt only when they change
    stats: [adw::ActionRow; 5],
    resolution: adw::ComboRow,
    resolutions: Vec<String>,
    bus: Option<gtk::gio::DBusConnection>,
    announced: (bool, String),
}

type Shared = Rc<RefCell<App>>;

/// background: started by the Quick Settings toggle or at login, with no window until asked.
pub fn run(background: bool) -> glib::ExitCode {
    let app = adw::Application::builder().application_id("io.github.davideloconte.Screenlet").build();
    let shared: Rc<RefCell<Option<Shared>>> = Rc::default();
    let first = Rc::new(std::cell::Cell::new(true));

    let s = shared.clone();
    app.connect_activate(move |application| {
        if s.borrow().is_none() {
            let built = window::build(application);
            // Running in the background, as Screenlet for macOS in the menu bar: the window
            // hides when closed, and the Quick Settings toggle reaches the app over D-Bus.
            let _hold = std::mem::ManuallyDrop::new(application.hold());
            bus::export(application, &built);
            *s.borrow_mut() = Some(built);
        }

        if !(background && first.replace(false)) {
            s.borrow().as_ref().unwrap().borrow().window.present();
        }
    });

    app.run_with_args::<&str>(&[])
}

/// Four times a second: what the threads said, the cable, the session, the rows.
fn tick(app: &Shared) {
    take_events(app);
    look_at_the_cable(app);
    follow_the_session(app);
    devices::show(app);

    let now = (app.borrow().session.is_some(), app.borrow().status.label().to_string());
    if now != app.borrow().announced {
        app.borrow_mut().announced = now;
        bus::announce(app);
    }
}

fn take_events(app: &Shared) {
    loop {
        let event = app.borrow().events.1.try_recv();
        let Ok(event) = event else {
            break;
        };

        match event {
            Event::Ask(name, code, answer) => ask_to_pair(app, &name, &code, answer),
            Event::Cable(result, name, chosen) => {
                app.borrow_mut().busy = None;
                match result {
                    Ok(cable) => {
                        app.borrow_mut().cable = Some(cable.clone());
                        devices::start(app, Path::Cable(cable), name, chosen);
                    }
                    Err(e) => alert(app, "Screenlet could not use the cable", &e),
                }
            }
        }
    }
}

fn ask_to_pair(app: &Shared, name: &str, code: &str, answer: Sender<bool>) {
    let dialog = adw::AlertDialog::new(Some(&format!("Pair with {name}?")),
        Some(&format!("Pair only if {name} shows the same code:\n\n{} {}", &code[..3], &code[3..])));
    dialog.add_response("no", "Cancel");
    dialog.add_response("pair", "Pair");
    dialog.set_response_appearance("pair", adw::ResponseAppearance::Suggested);

    let answer = RefCell::new(Some(answer));
    dialog.connect_response(None, move |_, response| {
        if let Some(answer) = answer.borrow_mut().take() {
            let _ = answer.send(response == "pair");
        }
    });

    dialog.present(Some(&app.borrow().window));
}

/// Every second: there is no notification for USB here.
fn look_at_the_cable(app: &Shared) {
    if app.borrow().checked.elapsed() < Duration::from_secs(1) {
        return;
    }

    let now = cable::plugged();
    let was = std::mem::replace(&mut app.borrow_mut().plugged, now.clone());
    app.borrow_mut().checked = Instant::now();

    // One tablet plugged in: the desktop goes to it by itself. Two to choose from: that is the user's to say.
    let a = app.borrow();
    let start = now.len() == 1 && was.is_empty() && a.settings.auto_start && a.settings.connection != "wifi"
        && a.session.is_none() && a.busy.is_none() && !paired::all().is_empty();
    drop(a);

    if start {
        devices::over_cable(app, &now[0], false);
    }
}

fn follow_the_session(app: &Shared) {
    let (ended, report, state, screen) = {
        let a = app.borrow();
        match &a.session {
            Some((s, _)) => {
                let st = s.status.lock().unwrap();
                (st.ended.clone(), st.report.clone(), Some(st.state.clone()), st.screen)
            }
            None => (None, None, None, None),
        }
    };

    if let Some(screen) = screen.filter(|s| app.borrow().settings.tablet_screen != Some(*s)) {
        app.borrow_mut().settings.tablet_screen = Some(screen);
        app.borrow().settings.save();
        window::refresh_resolutions(app);
    }

    if let Some(ended) = ended {
        let (_, name) = app.borrow_mut().session.take().unwrap();
        match ended {
            Some(error) => {
                app.borrow().status.set_label(&format!("Could not show the desktop on {name}"));
                alert(app, &format!("The desktop on {name} ended"), &error);
            }
            None => app.borrow().status.set_label(&format!("Ended on {name}")),
        }
    } else if let Some(state) = state {
        app.borrow().status.set_label(&state);
    } else if let Some(busy) = app.borrow().busy.clone() {
        app.borrow().status.set_label(&busy);
    } else if app.borrow().status.label().starts_with("No tablet") || app.borrow().status.label() == "A tablet is ready" {
        let any = !app.borrow().nearby.lock().unwrap().is_empty() || !app.borrow().plugged.is_empty();
        app.borrow().status.set_label(if any { "A tablet is ready" } else { "No tablet with Screenlet open" });
    }

    window::show_report(app, report);
}

fn alert(app: &Shared, heading: &str, body: &str) {
    let dialog = adw::AlertDialog::new(Some(heading), Some(body));
    dialog.add_response("ok", "OK");
    dialog.present(Some(&app.borrow().window));
}
