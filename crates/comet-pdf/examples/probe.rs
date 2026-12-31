//! Opens a PDF the way the browser does and says how long everything takes:
//! `cargo run --release -p comet-pdf --example probe -- FILE [PAGE [PICTURE.ppm]]`

use std::io::Write;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use comet_pdf::{Document, Event, Request, Tile};

fn main() {
    let mut arguments = std::env::args().skip(1);
    let file = arguments.next().expect("the first argument is a PDF");
    if file == "--worker" {
        comet_pdf::run().unwrap();
        return;
    }
    let page = arguments.next().map_or(1, |n| n.parse().unwrap()) - 1;
    let started = Instant::now();
    let told = |what: &str| {
        println!(
            "{:8.1} ms  {what}",
            started.elapsed().as_secs_f64() * 1000.0
        );
    };
    let program = std::env::current_exe().unwrap();
    let start = move || {
        let mut command = Command::new(&program);
        command.arg("--worker");
        command
    };
    let mut document = Document::new(start, Arc::new(|| {}));
    document.open(Arc::new(std::fs::read(file).unwrap()), String::new());
    let wait = move |document: &mut Document| loop {
        match document.news() {
            Some(event) => return event,
            None => std::thread::sleep(Duration::from_micros(100)),
        }
    };
    let Event::Opened { sizes, title } = wait(&mut document) else {
        return told("turned down");
    };
    told(&format!("opened: {} pages, {title:?}", sizes.len()));
    let (width, height) = sizes[page as usize];
    // As large as on a screen with fine pixels, at 100%.
    let scale = 96.0 / 72.0 * 2.0;
    let tile = Tile {
        page,
        scale,
        x: 0,
        y: 0,
        width: (width * scale) as u32,
        height: (height * scale) as u32,
    };
    for _ in 0..2 {
        document.ask(Request::Draw(tile));
        match wait(&mut document) {
            Event::Drawn(tile, pixels) => {
                told(&format!("drawn: {} x {}", tile.width, tile.height));
                if let Some(path) = arguments.next() {
                    let mut out = format!("P6 {} {} 255\n", tile.width, tile.height).into_bytes();
                    pixels.chunks(4).for_each(|p| out.extend(&p[..3]));
                    std::fs::File::create(path)
                        .unwrap()
                        .write_all(&out)
                        .unwrap();
                }
            }
            _ => told("could not be drawn"),
        }
    }
    document.ask(Request::Text { page });
    if let Event::Text(_, text) = wait(&mut document) {
        told(&format!("text: {} glyphs", text.glyphs.len()));
        println!("{}", text.string(0, 1500));
    }
    let (mut next, mut count) = (0, 0);
    while next < sizes.len() as u32 {
        document.ask(Request::Find {
            search: 0,
            query: "the".into(),
            from: next,
            most: u32::MAX,
        });
        let Event::Found {
            next: to, spans, ..
        } = wait(&mut document)
        else {
            return told("could not be searched");
        };
        (next, count) = (to, count + spans.len());
    }
    told(&format!("searched all pages: {count} matches for \"the\""));
}
