//! Reads files the way the browser does, in a process of its own: this program,
//! started again. That is why it has a `main` instead of the usual tests.

use std::cell::Cell;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use comet_pdf::{Document, Event, Place, Refusal, Request, Tile};

fn main() {
    if std::env::args().nth(1).as_deref() == Some("--worker") {
        if std::env::args().nth(2).is_some() {
            std::thread::spawn(|| {
                std::thread::sleep(Duration::from_millis(400));
                std::process::exit(1);
            });
        }
        comet_pdf::run().unwrap();
        return;
    }
    let checks: [(&str, fn()); 6] = [
        ("shows_a_file", shows_a_file),
        ("turns_down_what_is_no_pdf", turns_down_what_is_no_pdf),
        ("survives_damage_anywhere", survives_damage_anywhere),
        ("asks_for_a_password", asks_for_a_password),
        (
            "loses_only_the_page_that_is_too_much",
            loses_only_the_page_that_is_too_much,
        ),
        (
            "goes_on_when_its_process_is_gone",
            goes_on_when_its_process_is_gone,
        ),
    ];
    for (name, check) in checks {
        check();
        println!("{name} ... ok");
    }
}

/// Puts a PDF together from its objects. The first is the catalog.
fn pdf(objects: &[Vec<u8>]) -> Vec<u8> {
    let mut file = b"%PDF-1.7\n".to_vec();
    let mut places = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        places.push(file.len());
        file.extend(format!("{} 0 obj\n", index + 1).bytes());
        file.extend(object);
        file.extend(b"\nendobj\n");
    }
    let start = file.len();
    file.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).bytes());
    for place in places {
        file.extend(format!("{place:010} 00000 n \n").bytes());
    }
    let count = objects.len() + 1;
    file.extend(format!("trailer\n<</Size {count}/Root 1 0 R/Info 2 0 R>>\n").bytes());
    file.extend(format!("startxref\n{start}\n%%EOF\n").bytes());
    file
}

fn stream(entries: &str, data: &[u8]) -> Vec<u8> {
    let mut object = format!("<<{entries}/Length {}>>\nstream\n", data.len()).into_bytes();
    object.extend(data);
    object.extend(b"\nendstream");
    object
}

/// A file with a page for each of these contents.
fn with_pages(contents: Vec<Vec<u8>>) -> Vec<u8> {
    let first = 5;
    let kids: String = (0..contents.len())
        .map(|page| format!("{} 0 R ", first + page * 2))
        .collect();
    let mut objects = vec![
        b"<</Type/Catalog/Pages 3 0 R>>".to_vec(),
        b"<</Title(A test)>>".to_vec(),
        format!("<</Type/Pages/Count {}/Kids[{kids}]>>", contents.len()).into_bytes(),
        b"<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>".to_vec(),
    ];
    for (page, content) in contents.into_iter().enumerate() {
        objects.push(
            format!(
                "<</Type/Page/Parent 3 0 R/MediaBox[0 0 300 400]/Contents {} 0 R\
                 /Resources<</Font<</F 4 0 R>>>>>>",
                first + page * 2 + 1
            )
            .into_bytes(),
        );
        objects.push(content);
    }
    pdf(&objects)
}

fn text(text: &str) -> Vec<u8> {
    let content = format!(
        "1 0 0 rg 0 0 150 200 re f 0 g \
         BT /F 20 Tf 30 350 Td ({text}) Tj 0 -30 Td (second line) Tj ET"
    );
    stream("", content.as_bytes())
}

fn simple() -> Vec<u8> {
    with_pages(vec![text("The first page"), text("Another page")])
}

fn open(file: Vec<u8>) -> Document {
    let start = || {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.arg("--worker");
        command
    };
    let mut document = Document::new(start, Arc::new(|| {}));
    document.open(Arc::new(file), String::new());
    document
}

fn wait(document: &mut Document) -> Event {
    let started = Instant::now();
    loop {
        if let Some(event) = document.news() {
            return event;
        }
        assert!(
            started.elapsed() < Duration::from_secs(90),
            "nothing happened"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn whole(page: u32) -> Request {
    Request::Draw(Tile {
        page,
        scale: 1.0,
        x: 0,
        y: 0,
        width: 300,
        height: 400,
    })
}

fn shows_a_file() {
    let mut document = open(simple());
    let Event::Opened { sizes, title } = wait(&mut document) else {
        panic!("it did not open");
    };
    assert_eq!(sizes, [(300.0, 400.0); 2]);
    assert_eq!(title.as_deref(), Some("A test"));

    document.ask(whole(0));
    let Event::Drawn(_, pixels) = wait(&mut document) else {
        panic!("it was not drawn");
    };
    let at = |x: usize, y: usize| &pixels[(y * 300 + x) * 4..][..4];
    // The red square is in the corner that the file calls the lower left.
    assert_eq!(at(10, 390), [255, 0, 0, 255]);
    assert_eq!(at(290, 390), [255; 4]);
    let upper_half = pixels[..200 * 300 * 4].chunks(4);
    assert!(upper_half.into_iter().any(|p| p == [0, 0, 0, 255]), "text");

    // A part of the page, twice as large.
    document.ask(Request::Draw(Tile {
        page: 0,
        scale: 2.0,
        x: 250,
        y: 700,
        width: 100,
        height: 50,
    }));
    let Event::Drawn(_, pixels) = wait(&mut document) else {
        panic!("the part was not drawn");
    };
    assert_eq!(pixels[..4], [255, 0, 0, 255]);
    assert_eq!(pixels[99 * 4..][..4], [255; 4]);

    document.ask(Request::Find {
        search: 1,
        query: "PAGE".into(),
        from: 0,
        most: 9,
    });
    let Event::Found { next: 2, spans, .. } = wait(&mut document) else {
        panic!("it was not searched");
    };
    let pages: Vec<u32> = spans.iter().map(|span| span.page).collect();
    assert_eq!(pages, [0, 1]);

    let from = Place { page: 0, glyph: 4 };
    let to = Place { page: 1, glyph: 7 };
    document.ask(Request::Copy { from, to });
    let Event::Copied(text) = wait(&mut document) else {
        panic!("it was not copied");
    };
    assert_eq!(text, "first page\nsecond line\nAnother");
}

fn turns_down_what_is_no_pdf() {
    for file in [
        &b""[..],
        b"%PDF-1.7",
        b"<!doctype html><p>Not found",
        &[0xff; 5000],
    ] {
        let event = wait(&mut open(file.to_vec()));
        assert!(matches!(event, Event::Refused(Refusal::Damaged)));
    }
}

/// Overwrites a different part each time. What comes of it does not matter, as
/// long as there is an answer to everything.
fn survives_damage_anywhere() {
    let whole_file = simple();
    for start in (0..whole_file.len()).step_by(29) {
        let mut file = whole_file.clone();
        for (index, byte) in file.iter_mut().skip(start).take(12).enumerate() {
            *byte = byte.wrapping_mul(31).wrapping_add((start + index) as u8);
        }
        let mut document = open(file);
        let Event::Opened { sizes, .. } = wait(&mut document) else {
            continue;
        };
        for page in 0..sizes.len() as u32 {
            document.ask(whole(page));
            document.ask(Request::Text { page });
            wait(&mut document);
            wait(&mut document);
        }
    }
}

fn asks_for_a_password() {
    // The check values are made up, so that no password fits them.
    let mut file = simple();
    let lock = format!(
        "/Encrypt<</Filter/Standard/V 2/R 3/Length 128/P -4/O<{0}>/U<{0}>>>/ID[<{1}><{1}>]",
        "5a".repeat(32),
        "a5".repeat(16)
    );
    let trailer = file.windows(5).rposition(|part| part == b"/Root");
    let trailer = trailer.unwrap();
    file.splice(trailer..trailer, lock.bytes());
    let mut document = open(file.clone());
    for password in ["wrong", "also wrong"] {
        let event = wait(&mut document);
        assert!(matches!(event, Event::Refused(Refusal::Locked)));
        document.open(Arc::new(file.clone()), password.into());
    }
}

/// Compresses data that repeats itself every `distance` bytes, with the fixed
/// codes of the deflate format and the longest copies it has. `distance` is
/// either 1 or 13.
fn deflate(data: &[u8], distance: usize) -> Vec<u8> {
    let mut out = vec![0x78, 0x9c];
    let (mut bits, mut count) = (0_u32, 0);
    let mut put = |value: u32, length: u32, reversed: bool| {
        for bit in 0..length {
            let bit = if reversed { length - 1 - bit } else { bit };
            bits |= (value >> bit & 1) << count;
            count += 1;
            if count == 8 {
                out.push(bits as u8);
                (bits, count) = (0, 0);
            }
        }
    };
    put(0b011, 3, false);
    let mut at = 0;
    while at < data.len() {
        let end = at + 258;
        let repeats = at >= distance
            && end <= data.len()
            && data[at..end] == data[at - distance..end - distance];
        if repeats {
            put(0b1100_0101, 8, true);
            match distance {
                1 => put(0, 5, true),
                _ => {
                    put(7, 5, true);
                    put(0, 2, false);
                }
            }
            at = end;
        } else {
            match u32::from(data[at]) {
                byte @ 0..144 => put(0x30 + byte, 8, true),
                byte => put(0x190 + byte - 144, 9, true),
            }
            at += 1;
        }
    }
    put(0, 7, true);
    put(0, 7, false);
    out
}

/// Half a megabyte that unpacks into thirteen gigabytes.
fn loses_only_the_page_that_is_too_much() {
    // The copies in the compressed data take up 13 bits each, so it repeats
    // itself every 13 bytes and can be compressed once more.
    let mut blanks = deflate(&[b' '; 1 + 258 * 80], 1);
    let part = blanks[4..17].to_vec();
    assert_eq!(part, blanks[17..30]);
    blanks.splice(4..4, part.repeat(6_300_000));
    let bomb = deflate(&blanks, 13);
    assert!(bomb.len() < 600_000);
    let bomb = stream("/Filter[/FlateDecode/FlateDecode]", &bomb);
    // The same without the excess is fine, so it is not turned down for another reason.
    let content = b"0 0 1 rg 0 0 300 400 re f".to_vec();
    let small = deflate(&deflate(&content, 1), 13);
    let small = stream("/Filter[/FlateDecode/FlateDecode]", &small);

    let mut document = open(with_pages(vec![text("One"), bomb, small]));
    assert!(matches!(wait(&mut document), Event::Opened { .. }));
    document.ask(whole(0));
    document.ask(whole(1));
    let mut drawn = Vec::new();
    for _ in 0..2 {
        if let Event::Drawn(tile, _) = wait(&mut document) {
            drawn.push(tile.page);
        }
    }
    assert_eq!(drawn, [0]);
    document.ask(whole(2));
    let Event::Drawn(_, pixels) = wait(&mut document) else {
        panic!("the page after it was not drawn");
    };
    assert_eq!(pixels[..4], [0, 0, 255, 255]);
}

fn goes_on_when_its_process_is_gone() {
    let is_first = Cell::new(true);
    let start = move || {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.arg("--worker");
        if is_first.replace(false) {
            command.arg("--short-lived");
        }
        command
    };
    let mut document = Document::new(start, Arc::new(|| {}));
    document.open(Arc::new(simple()), String::new());
    assert!(matches!(wait(&mut document), Event::Opened { .. }));
    std::thread::sleep(Duration::from_millis(600));
    document.ask(whole(0));
    document.ask(whole(1));
    for _ in 0..2 {
        assert!(matches!(wait(&mut document), Event::Drawn(..)));
    }
}
