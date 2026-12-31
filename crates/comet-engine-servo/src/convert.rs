//! Translations between Comet Zero's vocabulary and Servo's.

use comet_engine::{
    ColorScheme, CursorIcon, Feature, InputEvent, LoadStatus, MouseButton, PhysicalPosition,
    PixelRect, Pixels, RequestKind, WheelDelta,
};
use dpi::PhysicalSize;
use euclid::default::{Point2D, Rect, Size2D};
use servo::{Destination, DeviceIntRect, DevicePoint, WebViewPoint};

/// How far one wheel notch scrolls, matching Servo's own shell.
const PIXELS_PER_LINE: f64 = 76.0;

fn point(position: PhysicalPosition<f64>) -> WebViewPoint {
    DevicePoint::new(position.x as f32, position.y as f32).into()
}

pub fn input(event: InputEvent) -> servo::InputEvent {
    match event {
        InputEvent::MouseMoved(position) => {
            servo::InputEvent::MouseMove(servo::MouseMoveEvent::new(point(position)))
        }
        InputEvent::MouseLeft => {
            servo::InputEvent::MouseLeftViewport(servo::MouseLeftViewportEvent::default())
        }
        InputEvent::MouseButton {
            button,
            pressed,
            position,
        } => {
            let action = if pressed {
                servo::MouseButtonAction::Down
            } else {
                servo::MouseButtonAction::Up
            };
            let button = match button {
                MouseButton::Left => servo::MouseButton::Primary,
                MouseButton::Middle => servo::MouseButton::Auxiliary,
                MouseButton::Right => servo::MouseButton::Secondary,
                MouseButton::Back => servo::MouseButton::Back,
                MouseButton::Forward => servo::MouseButton::Forward,
                MouseButton::Other(number) => servo::MouseButton::Other(number),
            };
            servo::InputEvent::MouseButton(servo::MouseButtonEvent::new(
                action,
                button,
                point(position),
            ))
        }
        InputEvent::Wheel {
            delta,
            position,
            modifiers,
        } => {
            let (x, y, mode) = match delta {
                WheelDelta::Lines { x, y } => (
                    x * PIXELS_PER_LINE,
                    y * PIXELS_PER_LINE,
                    servo::WheelMode::DeltaLine,
                ),
                WheelDelta::Pixels { x, y } => (x, y, servo::WheelMode::DeltaPixel),
            };
            servo::InputEvent::Wheel(servo::WheelEvent::new(
                servo::WheelDelta { x, y, z: 0.0, mode },
                point(position),
                modifiers,
            ))
        }
        InputEvent::Keyboard(event) => {
            servo::InputEvent::Keyboard(servo::KeyboardEvent::new(event))
        }
        InputEvent::Text(text) => servo::InputEvent::Ime(servo::ImeEvent::Commit(text)),
    }
}

pub fn load_status(status: servo::LoadStatus) -> LoadStatus {
    match status {
        servo::LoadStatus::Started => LoadStatus::Started,
        servo::LoadStatus::HeadParsed => LoadStatus::HeadParsed,
        servo::LoadStatus::Complete => LoadStatus::Complete,
        servo::LoadStatus::Stopped => LoadStatus::Stopped,
    }
}

pub fn theme(scheme: ColorScheme) -> servo::Theme {
    match scheme {
        ColorScheme::Light => servo::Theme::Light,
        ColorScheme::Dark => servo::Theme::Dark,
    }
}

pub fn cursor(cursor: servo::Cursor) -> Option<CursorIcon> {
    use servo::Cursor;
    Some(match cursor {
        Cursor::None => return None,
        Cursor::Default => CursorIcon::Default,
        Cursor::Pointer => CursorIcon::Pointer,
        Cursor::ContextMenu => CursorIcon::ContextMenu,
        Cursor::Help => CursorIcon::Help,
        Cursor::Progress => CursorIcon::Progress,
        Cursor::Wait => CursorIcon::Wait,
        Cursor::Cell => CursorIcon::Cell,
        Cursor::Crosshair => CursorIcon::Crosshair,
        Cursor::Text => CursorIcon::Text,
        Cursor::VerticalText => CursorIcon::VerticalText,
        Cursor::Alias => CursorIcon::Alias,
        Cursor::Copy => CursorIcon::Copy,
        Cursor::Move => CursorIcon::Move,
        Cursor::NoDrop => CursorIcon::NoDrop,
        Cursor::NotAllowed => CursorIcon::NotAllowed,
        Cursor::Grab => CursorIcon::Grab,
        Cursor::Grabbing => CursorIcon::Grabbing,
        Cursor::EResize => CursorIcon::EResize,
        Cursor::NResize => CursorIcon::NResize,
        Cursor::NeResize => CursorIcon::NeResize,
        Cursor::NwResize => CursorIcon::NwResize,
        Cursor::SResize => CursorIcon::SResize,
        Cursor::SeResize => CursorIcon::SeResize,
        Cursor::SwResize => CursorIcon::SwResize,
        Cursor::WResize => CursorIcon::WResize,
        Cursor::EwResize => CursorIcon::EwResize,
        Cursor::NsResize => CursorIcon::NsResize,
        Cursor::NeswResize => CursorIcon::NeswResize,
        Cursor::NwseResize => CursorIcon::NwseResize,
        Cursor::ColResize => CursorIcon::ColResize,
        Cursor::RowResize => CursorIcon::RowResize,
        Cursor::AllScroll => CursorIcon::AllScroll,
        Cursor::ZoomIn => CursorIcon::ZoomIn,
        Cursor::ZoomOut => CursorIcon::ZoomOut,
    })
}

pub fn feature(feature: servo::PermissionFeature) -> Feature {
    use servo::PermissionFeature as Servo;
    match feature {
        Servo::Geolocation => Feature::Location,
        Servo::Notifications => Feature::Notifications,
        Servo::Camera => Feature::Camera,
        Servo::Microphone => Feature::Microphone,
        Servo::Push => Feature::Other("receive messages while closed"),
        Servo::Midi => Feature::Other("use your MIDI devices"),
        Servo::Speaker => Feature::Other("choose your speakers"),
        Servo::DeviceInfo => Feature::Other("list your media devices"),
        Servo::BackgroundSync => Feature::Other("sync in the background"),
        Servo::Bluetooth => Feature::Other("use Bluetooth"),
        Servo::PersistentStorage => Feature::Other("store data permanently"),
        Servo::ScreenWakeLock(_) => Feature::Other("keep your screen on"),
        Servo::Gamepad => Feature::Other("use your game controller"),
    }
}

pub fn request_kind(destination: Destination) -> RequestKind {
    match destination {
        Destination::Document => RequestKind::Document,
        Destination::Frame | Destination::IFrame => RequestKind::Frame,
        Destination::Script
        | Destination::Worker
        | Destination::SharedWorker
        | Destination::ServiceWorker
        | Destination::AudioWorklet
        | Destination::PaintWorklet => RequestKind::Script,
        Destination::Style | Destination::Xslt => RequestKind::Style,
        Destination::Image => RequestKind::Image,
        Destination::Font => RequestKind::Font,
        Destination::Audio | Destination::Video | Destination::Track => RequestKind::Media,
        // `fetch()`, `XMLHttpRequest` and beacons have no destination.
        Destination::None => RequestKind::Fetch,
        _ => RequestKind::Other,
    }
}

pub fn pixels(image: &servo::Image) -> Pixels {
    let data = image.data();
    let rgba = match image.format {
        servo::PixelFormat::RGBA8 => data.to_vec(),
        servo::PixelFormat::BGRA8 => data
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|p| [p[2], p[1], p[0], p[3]])
            .collect(),
        servo::PixelFormat::RGB8 => data
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect(),
        servo::PixelFormat::KA8 => data
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[0], p[0], p[1]])
            .collect(),
        servo::PixelFormat::K8 => data.iter().flat_map(|&p| [p, p, p, 255]).collect(),
    };
    Pixels {
        width: image.width,
        height: image.height,
        rgba,
    }
}

pub fn anchor(rect: DeviceIntRect) -> PixelRect {
    PixelRect {
        x: rect.min.x.max(0) as u32,
        y: rect.min.y.max(0) as u32,
        width: rect.width().max(0) as u32,
        height: rect.height().max(0) as u32,
    }
}

/// OpenGL puts the origin at the bottom left; the app puts it at the top left.
pub fn gl_rect(target: PixelRect, window: PhysicalSize<u32>) -> Rect<i32> {
    let bottom = i64::from(window.height) - i64::from(target.y) - i64::from(target.height);
    Rect::new(
        Point2D::new(target.x as i32, bottom as i32),
        Size2D::new(target.width as i32, target.height as i32),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gl_rect_flips_the_vertical_axis() {
        let window = PhysicalSize::new(800, 600);
        let target = PixelRect {
            x: 10,
            y: 40,
            width: 300,
            height: 500,
        };
        let flipped = gl_rect(target, window);
        assert_eq!((flipped.origin.x, flipped.origin.y), (10, 60));
        assert_eq!((flipped.size.width, flipped.size.height), (300, 500));
    }

    #[test]
    fn shift_turns_vertical_scrolling_sideways() {
        let event = input(InputEvent::Wheel {
            delta: WheelDelta::Lines { x: 0.0, y: -1.0 },
            position: PhysicalPosition::new(0.0, 0.0),
            modifiers: comet_engine::Modifiers::SHIFT,
        });
        let servo::InputEvent::Wheel(event) = event else {
            panic!("not a wheel event");
        };
        assert_eq!((event.delta.x, event.delta.y), (-PIXELS_PER_LINE, 0.0));
    }
}
