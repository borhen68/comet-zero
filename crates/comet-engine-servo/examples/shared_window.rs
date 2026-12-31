//! Spike: can egui and Servo draw into the same window and OpenGL context?
//!
//! Draws an egui panel beside a page and a translucent egui window on top of it,
//! which is only possible if both share one context.
//!
//!     cargo run -p comet-engine-servo --example shared_window -- https://nodejs.org

use std::error::Error;
use std::sync::Arc;

use comet_engine::{ColorScheme, PixelRect, Storage, ViewEvent, ViewOptions, WebEngine, WebView};
use comet_engine_servo::{EngineConfig, ServoEngine, run_helper_process};
use egui_glow::EguiGlow;
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy};
use winit::window::{Window, WindowId};

const PANEL: u32 = 240;

struct Spike {
    proxy: EventLoopProxy<()>,
    parts: Option<Parts>,
}

// Fields drop in order: the window goes last because the others draw into it.
struct Parts {
    view: Box<dyn WebView>,
    egui: EguiGlow,
    engine: ServoEngine,
    window: Window,
}

fn main() -> Result<(), Box<dyn Error>> {
    if run_helper_process() {
        return Ok(());
    }
    let event_loop = EventLoop::with_user_event().build()?;
    let proxy = event_loop.create_proxy();
    event_loop.run_app(&mut Spike { proxy, parts: None })?;
    Ok(())
}

fn page_size(window: PhysicalSize<u32>) -> PhysicalSize<u32> {
    PhysicalSize::new(window.width.saturating_sub(PANEL).max(1), window.height)
}

impl ApplicationHandler<()> for Spike {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        let window = event_loop
            .create_window(Window::default_attributes().with_title("Shared window spike"))
            .expect("window");
        let proxy = self.proxy.clone();
        let wake = Arc::new(move || {
            let _ = proxy.send_event(());
        });
        let engine = ServoEngine::new(
            &window,
            window.inner_size(),
            EngineConfig {
                wake,
                policy: None,
                private: false,
            },
        )
        .expect("engine");
        let egui = EguiGlow::new(event_loop, engine.surface().gl(), None, None, false);
        let url = std::env::args().nth(1).expect("usage: shared_window <url>");
        let view = engine
            .create_view(ViewOptions {
                url: url.parse().expect("a full URL"),
                size: page_size(window.inner_size()),
                scale_factor: window.scale_factor(),
                color_scheme: ColorScheme::Light,
                storage: Storage::Memory,
                opened_from: None,
            })
            .expect("view");
        self.parts = Some(Parts {
            view,
            egui,
            engine,
            window,
        });
    }

    fn user_event(&mut self, _: &ActiveEventLoop, (): ()) {
        let Some(parts) = &self.parts else { return };
        parts.engine.pump();
        for (_, event) in parts.engine.drain_events() {
            if matches!(event, ViewEvent::FrameReady) {
                parts.window.request_redraw();
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        let Some(parts) = &mut self.parts else { return };
        let _ = parts.egui.on_window_event(&parts.window, &event);
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => {
                parts.engine.surface().resize(size);
                parts.view.resize(page_size(size));
            }
            WindowEvent::RedrawRequested => {
                let size = parts.window.inner_size();
                let page = page_size(size);
                parts.view.paint();
                parts.engine.surface().bind().expect("surface");
                parts.view.composite(
                    PixelRect {
                        x: PANEL,
                        y: 0,
                        width: page.width,
                        height: page.height,
                    },
                    size,
                );
                let points = PANEL as f32 / parts.window.scale_factor() as f32;
                parts.egui.run(&parts.window, |ui| {
                    egui::Panel::left("panel")
                        .exact_size(points)
                        .resizable(false)
                        .show(ui, |ui| ui.heading("egui panel"));
                    egui::Window::new("egui over Servo")
                        .default_pos([points + 80.0, 120.0])
                        .show(ui.ctx(), |ui| ui.label("Same window, same GL context."));
                });
                parts.egui.paint(&parts.window);
                parts.engine.surface().present();
            }
            _ => {}
        }
    }
}
