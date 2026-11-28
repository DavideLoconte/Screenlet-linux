//! The window's widgets, each choice saved as it is made.

use super::{tick, App, Shared};
use crate::capture::{mutter, sizes};
use crate::config::settings::Settings;
use crate::net::nearby;
use crate::session::Report;
use adw::prelude::*;
use gtk::glib;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

const HELP_MODE: &str = "Extend adds a display made at the chosen resolution, with nothing scaled: the sharpest. Mirror shows one of this PC's monitors on the tablet, fitted to its proportions. The latency is the same.";
const HELP_RESOLUTION: &str = "Fewer pixels mean less work for the encoder and less data on the network: less latency, softer text. Automatic uses the native resolution over the cable and, over Wi-Fi, one that suits the tablet, at most 1920 pixels wide on the densest screens.";
const HELP_PRIORITY: &str = "Lowest latency sends light frames that arrive sooner. Sharpest allows more bandwidth and larger frames, for a more faithful picture that takes longer to arrive. The bandwidth goes down by itself when the network falls behind, and back up when it is free.";
const HELP_CONNECTION: &str = "Automatic uses the cable when the tablet is on it, Wi-Fi otherwise. The cable gives the lowest and steadiest latency, and charges the tablet.";
const HELP_STATS: &str = "Measured by the tablet with the clocks of both matched: from this PC capturing a frame to the tablet having it decoded, and its stages. The screen adds one or two refreshes.";

pub fn build(application: &adw::Application) -> Shared {
    let settings = Settings::load();
    let window = adw::ApplicationWindow::builder().application(application).title("Screenlet")
        .default_width(520).default_height(760).hide_on_close(true).build();

    let status = gtk::Label::builder().label("No tablet yet").wrap(true).xalign(0.0).css_classes(["title-4"]).build();
    let devices = adw::PreferencesGroup::builder().title("Devices")
        .description("Open Screenlet on the tablet, on the same Wi-Fi as this PC or on the USB cable.").build();
    let resolution = combo("Resolution", HELP_RESOLUTION, &["Automatic"], 0);
    resolution.set_visible(!settings.mirroring);
    let stats = ["Capture to decoded", "Encoding and sending", "Receiving and decoding", "Frames", "Bitrate"]
        .map(|title| adw::ActionRow::builder().title(title).subtitle("–").subtitle_selectable(true).build());

    let app: Shared = Rc::new(RefCell::new(App {
        window: window.clone(),
        settings,
        session: None,
        cable: None,
        plugged: Vec::new(),
        checked: Instant::now() - Duration::from_secs(9),
        nearby: nearby::browse(),
        events: channel(),
        busy: None,
        status: status.clone(),
        devices: devices.clone(),
        rows: Vec::new(),
        shown: String::new(),
        stats: stats.clone(),
        resolution: resolution.clone(),
        resolutions: Vec::new(),
        bus: None,
        announced: (false, String::new()),
    }));
    // Before its handler is connected, which would save what this selects.
    refresh_resolutions(&app);

    let head = adw::PreferencesGroup::new();
    head.add(&status);

    let page = adw::PreferencesPage::new();
    page.add(&head);
    page.add(&devices_group(&app, &devices));
    page.add(&display_group(&app, &resolution));
    page.add(&general_group(&app));
    page.add(&advanced_group(&app));
    page.add(&statistics_group(&stats));

    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    toolbar.set_content(Some(&page));
    window.set_content(Some(&toolbar));

    let a = app.clone();
    glib::timeout_add_local(Duration::from_millis(250), move || {
        tick(&a);
        glib::ControlFlow::Continue
    });

    app
}

fn combo(title: &str, help: &str, items: &[&str], selected: usize) -> adw::ComboRow {
    let row = adw::ComboRow::builder().title(title).model(&gtk::StringList::new(items)).build();
    row.set_selected(selected as u32);
    if !help.is_empty() {
        row.set_tooltip_text(Some(help));
    }

    row
}

fn index<T: PartialEq>(values: &[T], value: &T) -> usize {
    values.iter().position(|v| v == value).unwrap_or(0)
}

/// A combo's handler: the choice into the settings, saved.
fn saving(app: &Shared, f: impl Fn(&mut Settings, usize) + 'static) -> impl Fn(&adw::ComboRow) + 'static {
    let app = app.clone();

    move |row: &adw::ComboRow| {
        let mut a = app.borrow_mut();
        f(&mut a.settings, row.selected() as usize);
        a.settings.save();
    }
}

fn devices_group(app: &Shared, devices: &adw::PreferencesGroup) -> adw::PreferencesGroup {
    let settings = app.borrow().settings.clone();

    let connections = ["auto", "wifi", "cable"];
    let connection = combo("Connection", HELP_CONNECTION, &["Automatic", "Wi-Fi", "Cable"],
                           index(&connections, &settings.connection.as_str()));
    connection.connect_selected_notify(saving(app, move |s, i| s.connection = connections[i].into()));
    devices.add(&connection);

    devices.clone()
}

fn display_group(app: &Shared, resolution: &adw::ComboRow) -> adw::PreferencesGroup {
    let settings = app.borrow().settings.clone();

    let mirroring = combo("Show the desktop", HELP_MODE, &["Extend", "Mirror"], settings.mirroring as usize);
    let monitors: Vec<(String, String)> = mutter::real_monitors().into_iter().map(|m| (m.connector, m.name)).collect();
    let names: Vec<&str> = monitors.iter().map(|m| m.1.as_str()).collect();
    let mirror = combo("Monitor", "", &names, monitors.iter().position(|m| m.0 == settings.mirror).unwrap_or(0));
    mirror.set_visible(settings.mirroring);

    let priorities = ["latency", "balanced", "clarity"];
    let priority = combo("Optimize for", HELP_PRIORITY, &["Lowest latency", "Balanced", "Sharpest"],
                         index(&priorities, &settings.mode.priority.as_str()));

    let save = saving(app, |s, i| s.mirroring = i == 1);
    let (mirror_row, resolution_row) = (mirror.clone(), resolution.clone());
    mirroring.connect_selected_notify(move |row| {
        save(row);
        mirror_row.set_visible(row.selected() == 1);
        resolution_row.set_visible(row.selected() == 0);
    });

    let connectors: Vec<String> = monitors.iter().map(|m| m.0.clone()).collect();
    mirror.connect_selected_notify(saving(app, move |s, i| s.mirror = connectors.get(i).cloned().unwrap_or_default()));

    let a = app.clone();
    resolution.connect_selected_notify(move |row| {
        let mut a = a.borrow_mut();
        if let Some(r) = a.resolutions.get(row.selected() as usize).cloned() {
            a.settings.mode.resolution = r;
            a.settings.save();
        }
    });

    priority.connect_selected_notify(saving(app, move |s, i| s.mode.priority = priorities[i].into()));

    let display = adw::PreferencesGroup::builder().title("Display").build();
    display.add(&mirroring);
    display.add(&mirror);
    display.add(resolution);
    display.add(&priority);

    display
}

fn general_group(app: &Shared) -> adw::PreferencesGroup {
    let auto_start = adw::SwitchRow::builder().title("Show the desktop when the tablet is plugged in")
        .active(app.borrow().settings.auto_start).build();

    let a = app.clone();
    auto_start.connect_active_notify(move |row| {
        let mut a = a.borrow_mut();
        a.settings.auto_start = row.is_active();
        a.settings.save();
    });

    let general = adw::PreferencesGroup::builder().title("Settings").build();
    general.add(&auto_start);

    general
}

/// Each overrides the preset and the tablet, from the next session.
fn advanced_group(app: &Shared) -> adw::PreferencesGroup {
    let settings = app.borrow().settings.clone();
    let mode = &settings.mode;

    let fpses = [0u32, 120, 90, 60, 30];
    let fps = combo("Refresh rate", "The tablet's: as fast as its panel refreshes (up to 120 Hz) and its decoder keeps up.",
                    &["The tablet's", "120 Hz", "90 Hz", "60 Hz", "30 Hz"], index(&fpses, &mode.fps));
    fps.connect_selected_notify(saving(app, move |s, i| s.mode.fps = fpses[i]));

    let codecs = ["auto", "avc", "hevc"];
    let codec = combo("Codec", "Automatic: H.264, the quickest; HEVC for Sharpest. The tablet takes the first it decodes in hardware.",
                      &["Automatic", "H.264", "HEVC (H.265)"], index(&codecs, &mode.codec.as_str()));
    codec.connect_selected_notify(saving(app, move |s, i| s.mode.codec = codecs[i].into()));

    let rates = [0u32, 8000, 12000, 20000, 30000, 40000, 60000];
    let kbps = combo("Bitrate", "The most the stream may use; it still goes down by itself when frames arrive late.",
                     &["Automatic", "8 Mbit/s", "12 Mbit/s", "20 Mbit/s", "30 Mbit/s", "40 Mbit/s", "60 Mbit/s"],
                     index(&rates, &mode.kbps));
    kbps.connect_selected_notify(saving(app, move |s, i| s.mode.kbps = rates[i]));

    let frames = [0.0, 1.0, 2.0, 4.0, 8.0];
    let vbv = combo("Largest frame", "How large one frame may be against the average: large frames take longer to send.",
                    &["Automatic", "1× the average", "2× the average", "4× the average", "8× the average"],
                    frames.iter().position(|f| *f == mode.vbv_frames).unwrap_or(0));
    vbv.connect_selected_notify(saving(app, move |s, i| s.mode.vbv_frames = frames[i]));

    let packet_kinds = ["auto", "large", "small"];
    let packets = combo("Packets", "Large ones cost the tablet fewer decryptions; small ones fit one Ethernet frame each, for networks that drop IP fragments. Automatic turns to small ones if no frame arrives.",
                        &["Automatic", "Large", "Small"], index(&packet_kinds, &mode.packets.as_str()));
    packets.connect_selected_notify(saving(app, move |s, i| s.mode.packets = packet_kinds[i].into()));

    let periods = [0u32, 2, 5, 10, 30, 60];
    let keyframes = combo("Keyframes", "A keyframe comes whenever the tablet lost something; these come besides. Rarer ones mean fewer peaks of latency.",
                          &["Automatic", "Every 2 s", "Every 5 s", "Every 10 s", "Every 30 s", "Every 60 s"],
                          index(&periods, &mode.keyframe_seconds));
    keyframes.connect_selected_notify(saving(app, move |s, i| s.mode.keyframe_seconds = periods[i]));

    let expander = adw::ExpanderRow::builder().title("Codec, bitrate, packets").build();
    for row in [&fps, &codec, &kbps, &vbv, &packets, &keyframes] {
        expander.add_row(row);
    }

    let restore = gtk::Button::builder().label("Restore defaults").valign(gtk::Align::Center).build();
    restore.connect_clicked(move |_| {
        for row in [&fps, &codec, &kbps, &vbv, &packets, &keyframes] {
            row.set_selected(0);
        }
    });
    let restore_row = adw::ActionRow::new();
    restore_row.add_suffix(&restore);
    expander.add_row(&restore_row);

    let advanced = adw::PreferencesGroup::builder().title("Advanced").description("From the next session.").build();
    advanced.add(&expander);

    advanced
}

fn statistics_group(stats: &[adw::ActionRow; 5]) -> adw::PreferencesGroup {
    let statistics = adw::PreferencesGroup::builder().title("Statistics").description(HELP_STATS).build();
    for row in stats {
        statistics.add(row);
    }

    statistics
}

/// The resolutions for the tablet last seen: Automatic, native, then smaller at its proportions.
pub fn refresh_resolutions(app: &Shared) {
    let mut a = app.borrow_mut();
    let screen = a.settings.tablet_screen;

    let mut names = vec![screen.and_then(sizes::models).map_or("Automatic".to_string(), |m| format!("Automatic ({m})"))];
    let mut values = vec!["auto".to_string()];
    match screen {
        Some(screen) => {
            for (i, size) in sizes::all(screen).into_iter().enumerate() {
                if i == 0 {
                    names.push(format!("{} × {} (native)", size.0, size.1));
                    values.push("tablet".into());
                } else {
                    names.push(format!("{} × {}", size.0, size.1));
                    values.push(format!("{}x{}", size.0, size.1));
                }
            }
        }
        None => {
            names.push("Native".into());
            values.push("tablet".into());
        }
    }

    let selected = index(&values, &a.settings.mode.resolution);
    let model = gtk::StringList::new(&names.iter().map(String::as_str).collect::<Vec<_>>());
    a.resolutions = values;
    let row = a.resolution.clone();
    drop(a);

    row.set_model(Some(&model));
    row.set_selected(selected as u32);
}

pub fn show_report(app: &Shared, report: Option<Report>) {
    let ms = |v: Option<f64>| v.map_or("–".to_string(), |v| format!("{v:.1} ms"));

    let lines = match report {
        Some(r) => [
            format!("{:.1} ms (90%: {:.1})", r.latency, r.latency90),
            format!("{} (encoded at {})", ms(r.sending), ms(r.encoded)),
            format!("{:.1} ms (spread {}, decoder wait {}, decode {})", r.decoding, ms(r.stages[2]), ms(r.stages[3]), ms(r.stages[4])),
            format!("{} fps, {} lost{}", r.fps, r.lost, if r.skipped > 0 { format!(", {} not encoded", r.skipped) } else { String::new() }),
            format!("{:.1} of {:.1} Mbit/s", r.kbps as f64 / 1000.0, r.cap as f64 / 1000.0),
        ],
        None => std::array::from_fn(|_| "Shown while the desktop is on the tablet".to_string()),
    };

    let a = app.borrow();
    for (row, line) in a.stats.iter().zip(lines) {
        if row.subtitle().as_deref() != Some(line.as_str()) {
            row.set_subtitle(&line);
        }
    }
}
