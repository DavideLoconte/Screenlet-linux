//! The Quick Settings toggle's way in: io.github.davideloconte.Screenlet1 on the session bus.

use super::{devices, Shared};
use crate::config::paired;
use crate::session::Path;
use adw::prelude::*;
use gtk::glib;

const INTERFACE: &str = "io.github.davideloconte.Screenlet1";
const PATH: &str = "/io/github/davideloconte/Screenlet";
const XML: &str = r#"<node><interface name="io.github.davideloconte.Screenlet1">
  <method name="Connect"/>
  <method name="Disconnect"/>
  <method name="ShowWindow"/>
  <method name="Quit"/>
  <property name="Active" type="b" access="read"/>
  <property name="Title" type="s" access="read"/>
</interface></node>"#;

pub fn export(application: &adw::Application, app: &Shared) {
    let Some(bus) = application.dbus_connection() else {
        return;
    };
    let Some(interface) = gtk::gio::DBusNodeInfo::for_xml(XML).ok().and_then(|n| n.lookup_interface(INTERFACE)) else {
        return;
    };

    let (a, g, application) = (app.clone(), app.clone(), application.clone());
    let registered = bus.register_object(PATH, &interface)
        .method_call(move |_, _, _, _, method, _, invocation| {
            match method {
                "Connect" => connect_any(&a),
                "Disconnect" => devices::disconnect(&a),
                "ShowWindow" => a.borrow().window.present(),
                "Quit" => {
                    devices::disconnect(&a);
                    application.quit();
                }
                _ => {}
            }
            invocation.return_value(None);
        })
        .property(move |_, _, _, _, name| match name {
            "Active" => g.borrow().session.is_some().to_variant(),
            _ => g.borrow().status.label().to_variant(),
        })
        .build();

    if registered.is_ok() {
        app.borrow_mut().bus = Some(bus);
    }
}

/// The toggle switched on: the tablet on the cable, else the first paired one on the network,
/// else the window. So too with two on the cable: which one is the user's to say.
fn connect_any(app: &Shared) {
    let plugged = app.borrow().plugged.clone();
    if plugged.len() > 1 {
        return app.borrow().window.present();
    }
    if let (Some(plug), false) = (plugged.first(), paired::all().is_empty()) {
        return devices::over_cable(app, plug, false);
    }

    let found = app.borrow().nearby.lock().unwrap().values().find(|t| paired::by_id(&t.id).is_some()).cloned();
    match found {
        Some(t) => devices::start(app, Path::Network(t.address, Some(t.id.clone())), t.name, false),
        None => app.borrow().window.present(),
    }
}

/// Tells the toggle what changed.
pub fn announce(app: &Shared) {
    let a = app.borrow();
    let Some(bus) = &a.bus else {
        return;
    };

    let changed = glib::VariantDict::new(None);
    changed.insert_value("Active", &a.session.is_some().to_variant());
    changed.insert_value("Title", &a.status.label().to_variant());

    let invalidated = glib::Variant::array_from_iter_with_type(glib::VariantTy::STRING, Vec::<glib::Variant>::new());
    let args = glib::Variant::tuple_from_iter([INTERFACE.to_variant(), changed.end(), invalidated]);
    let _ = bus.emit_signal(None, PATH, "org.freedesktop.DBus.Properties", "PropertiesChanged", Some(&args));
}
