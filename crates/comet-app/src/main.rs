//! Comet Zero: a calm, private, keyboard-first web browser.

mod address;
mod app;
mod arguments;
mod blocking;
mod commands;
mod core;
mod downloads;
mod input;
mod palette;
mod pdf;
mod profile;
mod reader;
mod scripts;
mod search;
mod settings;
mod source;
mod system;
mod tabs;
mod theme;
mod ui;
mod window_buttons;

use std::process::ExitCode;
use std::time::Instant;

use comet_store::{SiteList, Store};
use winit::event_loop::EventLoop;

use crate::app::{App, Start, UserEvent};
use crate::arguments::{Command, Options};
use crate::blocking::Guard;
use crate::profile::{Opened, Profile};

fn main() -> ExitCode {
    let started = Instant::now();
    // Servo runs each page in a copy of this program, and PDFs are read in one too.
    // Those copies stop here.
    if comet_engine_servo::run_helper_process() || pdf::run_helper_process() {
        return ExitCode::SUCCESS;
    }

    let options = match arguments::parse(std::env::args().skip(1)) {
        Ok(Command::Run(options)) => options,
        Ok(Command::Print(text)) => {
            println!("{text}");
            return ExitCode::SUCCESS;
        }
        Err(message) => {
            eprintln!("comet-zero: {message}\n\n{}", arguments::USAGE);
            return ExitCode::from(2);
        }
    };
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("error")).init();

    match run(options, started) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("comet-zero: {message}");
            ExitCode::FAILURE
        }
    }
}

fn run(options: Options, started: Instant) -> Result<(), String> {
    // This only works while there is a single thread.
    let local_offset = time::UtcOffset::current_local_offset().unwrap_or(time::UtcOffset::UTC);

    let profile = if options.private {
        None
    } else {
        match Profile::open(options.profile)? {
            Opened::Ready(profile) => Some(profile),
            Opened::InUse(directory) => {
                return profile::hand_over(&directory, &options.addresses).map_err(|error| {
                    format!(
                        "another Comet Zero is using {} but does not answer: {error}",
                        directory.display()
                    )
                });
            }
        }
    };
    let explain = |error| format!("could not open the database: {error}");
    let store = match &profile {
        Some(profile) => Store::open(&profile.database()).map_err(explain)?,
        None => Store::in_memory().map_err(explain)?,
    };
    // The cache holds nothing but the filter lists in a form that loads faster,
    // so a private window may use it too.
    let cache = match &profile {
        Some(profile) => Some(profile.cache.clone()),
        None => dirs::cache_dir().map(|cache| cache.join("comet-zero")),
    };
    let off_for = store
        .sites(SiteList::Unblocked)
        .map_err(explain)?
        .into_iter()
        .collect();
    let guard = Guard::new(cache, off_for);

    let event_loop = EventLoop::<UserEvent>::with_user_event()
        .build()
        .map_err(|e| format!("could not connect to the display: {e}"))?;
    let start = Start {
        addresses: options.addresses,
        store,
        profile,
        guard,
        local_offset,
        timings: options.timings,
        started,
    };
    let proxy = event_loop.create_proxy();
    system::receive_addresses(move |url| drop(proxy.send_event(UserEvent::Open(Some(url)))));
    let mut app = App::new(start, event_loop.create_proxy());
    event_loop.run_app(&mut app).map_err(|e| e.to_string())?;
    app.into_result()
}
