//! Servo behind the [`comet_engine`] traits.

mod convert;
mod delegate;
mod engine;
mod isolation;
mod memory;
mod resources;

pub use engine::{EngineConfig, ServoEngine, install_crypto_provider};

/// How pages see this browser, for requests made outside the engine.
pub fn user_agent() -> String {
    servo::Preferences::default().user_agent
}

/// Becomes a page process if this process was launched to be one.
///
/// Servo starts page processes by re-running the current executable, so `main`
/// must call this before doing anything else, and in particular before starting
/// threads: confinement only covers threads started afterwards. Returns `true`
/// once the page process has finished, in which case `main` should return.
pub fn run_helper_process() -> bool {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() != Some("--content-process") {
        return false;
    }
    let Some(token) = args.next() else {
        eprintln!("--content-process is internal and needs a token");
        std::process::exit(2);
    };
    confine_this_process();
    install_crypto_provider();
    comet_media::install(servo::sound_changed);
    servo::run_content_process(token);
    true
}

/// Takes away what a process that handles untrusted content does not need: the
/// network and nearly all files. Only Linux can do so yet. Call it before
/// starting threads.
pub fn confine_this_process() {
    #[cfg(target_os = "linux")]
    if let Err(error) = isolation::exit_with_parent() {
        eprintln!("comet-zero: a page may outlive the browser if it crashes: {error}");
    }
    // If the kernel can confine us but something went wrong, do not carry on
    // unprotected. Without kernel support, the browser process has already
    // warned the person using it.
    #[cfg(target_os = "linux")]
    if isolation::detect() == comet_engine::Isolation::Sandboxed
        && let Err(error) = isolation::confine_this_thread()
    {
        eprintln!("comet-zero: could not sandbox a page, so it will not run: {error}");
        std::process::exit(1);
    }
}
