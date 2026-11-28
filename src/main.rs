#![allow(clippy::type_complexity)] // closures and channels say what they carry

mod bench;
mod capture;
mod cli;
mod config;
mod error;
mod input;
mod net;
mod protocol;
mod session;
mod ui;

fn main() {
    let args: Vec<String> = std::env::args().collect();

    let result = match args.get(1).map(String::as_str) {
        None | Some("--background") => {
            ui::run(args.get(1).is_some());
            Ok(())
        }
        Some("--tablets") => {
            for plug in net::cable::plugged() {
                println!("{} on the cable, serial={}", plug.name, plug.serial);
            }
            Ok(())
        }
        Some("--show-cable") | Some("--show-wifi") => cli::show(&args),
        Some("--pair-cable") | Some("--pair-wifi") => cli::pair(args[1] == "--pair-cable"),
        Some("--bench") => {
            let seconds = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(10);
            let mirror = args.get(3).map(String::as_str) == Some("mirror");
            bench::run(seconds, mirror)
        }
        _ => {
            eprintln!("{}", cli::USAGE);
            std::process::exit(2);
        }
    };

    if let Err(e) = result {
        eprintln!("screenlet: {e}");
        std::process::exit(1);
    }
}
