//! The close, minimise and zoom buttons on a Mac, which sit in the row of tabs.
//!
//! The system draws them, but it puts them where a plain title bar would have
//! them. winit cannot move them, so this talks to AppKit.

#[cfg(target_os = "macos")]
mod mac {
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject, Bool, Imp, Sel};
    use objc2::{ffi, sel};
    use objc2_app_kit::{NSButton, NSView, NSWindow, NSWindowButton};
    use objc2_foundation::NSPoint;
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use winit::window::Window;

    /// From the left edge of the window to the first button.
    const LEFT: f64 = 14.0;

    fn view_of(window: &Window) -> Option<Retained<NSView>> {
        let RawWindowHandle::AppKit(handle) = window.window_handle().ok()?.as_raw() else {
            return None;
        };
        // SAFETY: winit gives out the pointer to its live content view, on the
        // main thread only, and retaining keeps it alive while it is used here.
        unsafe { Retained::retain(handle.ns_view.as_ptr().cast::<NSView>()) }
    }

    fn buttons(window: &NSWindow) -> Option<[Retained<NSButton>; 3]> {
        Some([
            window.standardWindowButton(NSWindowButton::CloseButton)?,
            window.standardWindowButton(NSWindowButton::MiniaturizeButton)?,
            window.standardWindowButton(NSWindowButton::ZoomButton)?,
        ])
    }

    /// Centres the buttons in a row of this height at the top of the window.
    /// The system moves them back now and then, so this is called for every
    /// frame, and does nothing when they are in place.
    pub fn place(window: &Window, height: f32, visible: bool) {
        if window.fullscreen().is_some() {
            return;
        }
        let Some(ns_window) = view_of(window).and_then(|view| view.window()) else {
            return;
        };
        let Some(buttons) = buttons(&ns_window) else {
            return;
        };
        for button in &buttons {
            if button.isHidden() == visible {
                button.setHidden(!visible);
            }
        }
        let height = f64::from(height);
        // SAFETY: these only read the view hierarchy, on the main thread.
        let bar = unsafe { buttons[0].superview().and_then(|bar| bar.superview()) };
        let Some(bar) = bar else { return };
        let mut frame = bar.frame();
        let top = ns_window.frame().size.height - height;
        if (frame.size.height - height).abs() > 0.5 || (frame.origin.y - top).abs() > 0.5 {
            frame.size.height = height;
            frame.origin.y = top;
            bar.setFrame(frame);
        }
        let apart = buttons[1].frame().origin.x - buttons[0].frame().origin.x;
        for (index, button) in buttons.iter().enumerate() {
            let frame = button.frame();
            let wanted = NSPoint::new(
                LEFT + index as f64 * apart,
                ((height - frame.size.height) / 2.0).round(),
            );
            let off = (frame.origin.x - wanted.x).abs() + (frame.origin.y - wanted.y).abs();
            if off > 0.5 {
                button.setFrameOrigin(wanted);
            }
        }
    }

    extern "C-unwind" fn no(_: &AnyObject, _: Sel) -> Bool {
        Bool::NO
    }

    /// AppKit moves the window when somebody drags where a title bar would be.
    /// Our tabs are there, and they are dragged for other reasons, so the view
    /// says no, and the interface asks for the window to be moved itself.
    pub fn keep_drags(window: &Window) {
        let Some(view) = view_of(window) else { return };
        let object: &AnyObject = &view;
        let class: *const AnyClass = object.class();
        // SAFETY: `no` has the signature of `mouseDownCanMoveWindow`, which
        // takes no arguments and returns a BOOL ("B@:" on Apple silicon, and
        // "c@:" on Intel, where only the encoding differs). Adding a method to a class that inherits it
        // overrides it for winit's views alone.
        unsafe {
            let method: Imp =
                std::mem::transmute(no as extern "C-unwind" fn(&AnyObject, Sel) -> Bool);
            let types = if cfg!(target_arch = "aarch64") {
                c"B@:"
            } else {
                c"c@:"
            };
            ffi::class_addMethod(
                class.cast_mut(),
                sel!(mouseDownCanMoveWindow),
                method,
                types.as_ptr(),
            );
        }
    }
}

#[cfg(target_os = "macos")]
pub use mac::{keep_drags, place};

#[cfg(not(target_os = "macos"))]
pub fn place(_: &winit::window::Window, _: f32, _: bool) {}

#[cfg(not(target_os = "macos"))]
pub fn keep_drags(_: &winit::window::Window) {}
