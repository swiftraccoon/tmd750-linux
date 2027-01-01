//! Ending a command early without leaving the radio halfway.
//!
//! [`Stop::on_signals`] notes Ctrl-C and, on Unix, `SIGTERM` and `SIGHUP`.
//! Every wait of the flows in [`install`](mod@crate::install) looks at the
//! [`Stop`] that they got, and ends with [`Error::Stopped`]. An install then
//! puts the original URL back before it returns.

use std::io;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use cli_console::{Exit, Signal, aeprintln};
use tokio::runtime::Builder;

use crate::error::{Error, Result};

/// How often a wait looks whether it has to end.
pub(crate) const LOOK: Duration = Duration::from_millis(100);

/// A request to end early. A clone has the same one.
///
/// ```
/// use cli_console::Signal;
/// use tmd750_linux::{Error, Stop};
///
/// let stop = Stop::default();
/// assert!(stop.check().is_ok());
/// stop.ask(Signal::Interrupt);
/// assert!(matches!(
///     stop.check(),
///     Err(Error::Stopped(Signal::Interrupt))
/// ));
/// ```
#[derive(Debug, Clone, Default)]
pub struct Stop(Arc<Request>);

/// What the clones of a [`Stop`] share.
#[derive(Debug, Default)]
struct Request {
    signal: OnceLock<Signal>,
    left_to_do: Mutex<Option<String>>,
}

impl Stop {
    /// A stop that the signals of the operating system ask for.
    ///
    /// From this call on the first one no longer ends the program. The second one
    /// does, at once, with the exit code of a program that the signal has ended.
    /// The signals are Ctrl-C and, on Unix, `SIGTERM` and `SIGHUP`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Io`] when the program cannot listen for them.
    pub fn on_signals() -> Result<Self> {
        let stop = Self::default();
        let noted = stop.clone();
        let (sender, listening) = mpsc::channel();
        let thread = thread::Builder::new().name("signals".to_owned());
        let _detached = thread.spawn(move || {
            let runtime = Builder::new_current_thread().enable_io().build();
            let failed = runtime
                .and_then(|runtime| runtime.block_on(noted.listen(|| drop(sender.send(Ok(()))))));
            if let Err(error) = failed {
                drop(sender.send(Err(error)));
            }
        })?;
        let ended = |_| io::Error::other("the thread for signals ended");
        listening.recv().map_err(ended)??;
        Ok(stop)
    }

    /// Note the first signal, and end the program at the second. `ready` is called
    /// as soon as no signal gets lost.
    async fn listen(&self, ready: impl FnOnce()) -> io::Result<()> {
        let mut signals = Signals::new()?;
        ready();
        self.ask(signals.next().await);
        aeprintln!("Stopping. A second Ctrl-C ends the program at once");
        let signal = signals.next().await;
        if let Some(text) = self.left_to_do() {
            aeprintln!("{text}");
        }
        std::process::exit(Exit::Signal(signal).code().into())
    }

    /// Ask for the end. Only the first signal counts.
    pub fn ask(&self, signal: Signal) {
        let _first = self.0.signal.get_or_init(|| signal);
    }

    /// Go on, unless the end was asked for.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Stopped`] when it was.
    pub fn check(&self) -> Result<()> {
        let signal = self.0.signal.get();
        signal.map_or(Ok(()), |signal| Err(Error::Stopped(*signal)))
    }

    /// Wait until the end is asked for.
    pub(crate) async fn asked(&self) {
        while self.check().is_ok() {
            tokio::time::sleep(LOOK).await;
        }
    }

    /// Block the thread for `duration`, or until the end is asked for.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Stopped`] when it was asked for.
    pub(crate) fn sleep(&self, duration: Duration) -> Result<()> {
        let start = Instant::now();
        loop {
            self.check()?;
            let left = duration.saturating_sub(start.elapsed());
            if left.is_zero() {
                return Ok(());
            }
            thread::sleep(left.min(LOOK));
        }
    }

    /// Do `work` on a thread of its own, and block this one until it is done or the
    /// end is asked for. The other thread is left alone then.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Stopped`] when the end was asked for, and [`Error::Io`]
    /// when there is no thread for `work` or it panics.
    pub(crate) fn wait_for<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T> {
        self.check()?;
        let (sender, done) = mpsc::channel();
        let _detached = thread::Builder::new().spawn(move || drop(sender.send(work())))?;
        loop {
            match done.recv_timeout(LOOK) {
                Ok(result) => return Ok(result),
                Err(RecvTimeoutError::Timeout) => self.check()?,
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(io::Error::other("a thread ended without a result").into());
                }
            }
        }
    }

    /// What the user still has to do if the program ends now, however it ends: the
    /// steps that put the original URL back into the radio. `None` when it is there.
    #[must_use]
    pub fn left_to_do(&self) -> Option<String> {
        self.lock_left_to_do().clone()
    }

    pub(crate) fn set_left_to_do(&self, text: Option<String>) {
        *self.lock_left_to_do() = text;
    }

    fn lock_left_to_do(&self) -> MutexGuard<'_, Option<String>> {
        let left_to_do = self.0.left_to_do.lock();
        left_to_do.unwrap_or_else(PoisonError::into_inner)
    }
}

/// The signals that ask a program to end.
#[cfg(unix)]
struct Signals {
    interrupt: tokio::signal::unix::Signal,
    terminate: tokio::signal::unix::Signal,
    hangup: tokio::signal::unix::Signal,
}

#[cfg(unix)]
impl Signals {
    /// Take them over. This needs a Tokio runtime.
    fn new() -> io::Result<Self> {
        use tokio::signal::unix::{SignalKind, signal};

        Ok(Self {
            interrupt: signal(SignalKind::interrupt())?,
            terminate: signal(SignalKind::terminate())?,
            hangup: signal(SignalKind::hangup())?,
        })
    }

    async fn next(&mut self) -> Signal {
        tokio::select! {
            _ = self.interrupt.recv() => Signal::Interrupt,
            _ = self.terminate.recv() => Signal::Terminate,
            _ = self.hangup.recv() => Signal::Hangup,
        }
    }
}

/// The signals that ask a program to end.
#[cfg(windows)]
struct Signals(tokio::signal::windows::CtrlC);

#[cfg(windows)]
impl Signals {
    /// Take them over.
    fn new() -> io::Result<Self> {
        tokio::signal::windows::ctrl_c().map(Self)
    }

    async fn next(&mut self) -> Signal {
        let _pressed = self.0.recv().await;
        Signal::Interrupt
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Far more than a wait takes that a stop has ended.
    pub(crate) const SOON: Duration = Duration::from_secs(5);

    /// A stop that is asked for in a moment, when a wait has begun.
    pub(crate) fn stop_in_a_moment() -> Stop {
        let stop = Stop::default();
        let later = stop.clone();
        let _detached = thread::spawn(move || {
            thread::sleep(Duration::from_millis(300));
            later.ask(Signal::Interrupt);
        });
        stop
    }

    /// Check that `wait` ends soon because of its stop, and returns that.
    pub(crate) fn assert_stops<T: std::fmt::Debug>(wait: impl FnOnce(Stop) -> Result<T>) {
        let start = Instant::now();
        let result = wait(stop_in_a_moment());
        assert!(
            matches!(result, Err(Error::Stopped(Signal::Interrupt))),
            "it was stopped: {result:?}"
        );
        assert!(start.elapsed() < SOON, "soon: {:?}", start.elapsed());
    }

    #[test]
    fn a_stop_ends_each_blocking_wait() {
        const LONG: Duration = Duration::from_secs(60);

        assert_stops(|stop| stop.sleep(LONG));
        assert_stops(|stop| stop.wait_for(|| thread::sleep(LONG)));
    }

    #[test]
    fn a_wait_that_nothing_stops_ends_by_itself() {
        let stop = Stop::default();
        let start = Instant::now();
        stop.sleep(LOOK * 2).unwrap();
        assert!(start.elapsed() >= LOOK * 2, "it slept long enough");
        assert_eq!(stop.wait_for(|| 7).unwrap(), 7, "the result of the work");
    }

    #[tokio::test]
    async fn the_first_signal_counts() {
        let stop = stop_in_a_moment();
        stop.asked().await;
        stop.ask(Signal::Terminate);
        assert!(
            matches!(stop.check(), Err(Error::Stopped(Signal::Interrupt))),
            "not the second one"
        );
    }
}
