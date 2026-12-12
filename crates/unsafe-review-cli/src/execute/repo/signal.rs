//! Keep signal delivery away from the scan thread. Drop closes the iterator
//! and joins the worker, including when the analysis returns an error.

#[cfg(unix)]
use signal_hook::{
    consts::signal::{SIGINT, SIGTERM},
    iterator::{Handle, Signals},
};
#[cfg(unix)]
use std::thread::{self, JoinHandle};

pub(super) struct Guard {
    #[cfg(unix)]
    handle: Handle,
    #[cfg(unix)]
    thread: Option<JoinHandle<()>>,
}

impl Guard {
    #[cfg(unix)]
    pub(super) fn install(handler: impl FnOnce(&str) + Send + 'static) -> Result<Self, String> {
        let mut signals = Signals::new([SIGTERM, SIGINT])
            .map_err(|err| format!("install repo signal handler failed: {err}"))?;
        let handle = signals.handle();
        let thread = thread::spawn(move || {
            if let Some(signal) = signals.forever().next() {
                let name = if signal == SIGTERM {
                    "SIGTERM"
                } else {
                    "SIGINT"
                };
                handler(name);
                std::process::exit(128 + signal);
            }
        });
        Ok(Self {
            handle,
            thread: Some(thread),
        })
    }

    #[cfg(not(unix))]
    pub(super) fn install(_handler: impl FnOnce(&str) + Send + 'static) -> Result<Self, String> {
        Ok(Self {})
    }
}

#[cfg(unix)]
impl Drop for Guard {
    fn drop(&mut self) {
        self.handle.close();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
