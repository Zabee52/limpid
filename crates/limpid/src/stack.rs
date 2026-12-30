//! A host can pay for the render stack once per worker instead of once per template.

use std::cell::Cell;
use std::thread;

use crate::RENDER_STACK_BYTES;

thread_local! {
    static AVAILABLE: Cell<bool> = const { Cell::new(false) };
}

/// Runs a synchronous host loop on a new thread with space for repeated parses and renders.
///
/// Inside `run`, top-level [parses](crate::Environment::parse) and
/// [renders](crate::Template::render) use this thread. Each render still has its own context,
/// limits and partial cache. Hooks share the loop's thread-local state across calls, even after
/// a panic. Keep request state in [registers](crate::Registers) and discard the worker after a
/// hook panic if a hook could have left its own state inconsistent. Calls from inside a parser
/// or render hook get a separate stack as usual.
///
/// The host loop has 8 MiB of headroom in addition to the engine's render stack. Call from
/// the top of the loop and budget one stack per concurrent worker. This waits for the thread
/// to finish, returns an I/O error if it could not start, and resumes a panic from `run`.
///
/// ```
/// use limpid::{Environment, ParseOptions, RenderOptions, Value, with_render_stack};
///
/// let env = Environment::builder().build();
/// let pages = with_render_stack(|| {
///     let template = env.parse("Hi {{ name }}", &ParseOptions::default())?;
///     let mut pages = Vec::new();
///     for name in ["Sam", "Jo"] {
///         let data = Value::hash([("name", Value::str(name))]);
///         pages.push(template.render(&data, RenderOptions::default())?.output);
///     }
///     Ok::<_, limpid::Error>(pages)
/// })??;
/// assert_eq!(pages, [b"Hi Sam".as_slice(), b"Hi Jo"]);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub fn with_render_stack<T: Send>(run: impl FnOnce() -> T + Send) -> std::io::Result<T> {
    run_scoped(RENDER_STACK_BYTES.saturating_add(8 << 20), || {
        let _reset = Lease(AVAILABLE.replace(true));
        run()
    })
    .map(propagate)
}

/// The caller decides whether a panic should unwind or become a render error.
pub(super) fn run_scoped<T: Send>(
    bytes: usize,
    run: impl FnOnce() -> T + Send,
) -> std::io::Result<thread::Result<T>> {
    thread::scope(|scope| {
        let worker = thread::Builder::new().stack_size(bytes).spawn_scoped(scope, run)?;
        Ok(worker.join())
    })
}

pub(super) fn propagate<T>(outcome: thread::Result<T>) -> T {
    match outcome {
        Ok(result) => result,
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

/// Only the outermost call may rely on the whole stack being available.
pub(super) struct Lease(bool);

impl Lease {
    pub(super) fn take() -> Option<Self> {
        if AVAILABLE.replace(false) { Some(Self(true)) } else { None }
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        AVAILABLE.set(self.0);
    }
}
