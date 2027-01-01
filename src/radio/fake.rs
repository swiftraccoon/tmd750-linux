//! A radio on a made-up USB port, for the tests.
//!
//! It answers what the calls of this crate ask: which radio it is, and the
//! requests of programming mode.

use std::collections::VecDeque;
use std::fmt;
use std::future::{Future, pending, ready};
use std::io;
use std::num::NonZeroU32;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use cli_console::Signal;
use kenwood_tmd750::protocol::mcp::{ACK, HEADER_LEN, Header, HeaderCommand, NAK};
use kenwood_tmd750::radio::readiness::ControlHost;
use kenwood_tmd750::transport::{Endpoint, KENWOOD_VID, SerialCandidate, TMD750_MAIN_PID};
use kenwood_tmd750::types::IMAGE_LENGTH;
use kenwood_tmd750::{Configuration, Settings, TmD750};
use kenwood_transport::{Transport, TransportError};

use crate::stop::Stop;
use crate::url::UrlSlot;

/// How long the radio takes for an answer after [`Event::CtrlC`], so that the
/// call goes on for longer than the stop takes to reach it.
const SLOW: Duration = Duration::from_millis(50);

/// What happens to a radio that works otherwise.
#[derive(Debug, Clone)]
pub(crate) enum Event {
    /// It answers nothing.
    Mute,
    /// Another program has the port when it is opened, this many times.
    PortInUse(usize),
    /// It answers nothing any more once programming mode has begun.
    MuteInProgrammingMode,
    /// The user presses Ctrl-C at the first request with this command.
    CtrlC(HeaderCommand, Stop),
    /// The user presses Ctrl-C at the first write that holds this text.
    CtrlCAtText(String, Stop),
}

/// The radio and the computer that it is connected to. A clone has the same ones.
#[derive(Clone)]
pub(crate) struct FakeRadio(Arc<Mutex<Machine>>);

struct Machine {
    /// What [`FakeRadio::holding`] got. It names the radio and its pages.
    given: Configuration,
    memory: Vec<u8>,
    event: Option<Event>,
    is_programmed: bool,
    /// Whether the radio waits for the confirmation of a page that it has sent.
    sent_page: bool,
    is_slow: bool,
    /// How often programming mode began.
    sessions: usize,
    /// How often the port was opened while the radio was stuck in programming mode.
    opened_when_stuck: usize,
    /// The time on the clock of the computer.
    now: Duration,
}

impl fmt::Debug for FakeRadio {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("FakeRadio").finish_non_exhaustive()
    }
}

impl FakeRadio {
    /// A radio that holds `memory`, and `0xFF` where that was not read.
    pub(crate) fn holding(memory: Configuration) -> Self {
        let mut image = vec![0xFF; IMAGE_LENGTH];
        for (page, bytes) in memory.pages() {
            let start = page.address().as_usize();
            image[start..start + page.len()].copy_from_slice(bytes);
        }
        Self(Arc::new(Mutex::new(Machine {
            given: memory,
            memory: image,
            event: None,
            is_programmed: false,
            sent_page: false,
            is_slow: false,
            sessions: 0,
            opened_when_stuck: 0,
            now: Duration::ZERO,
        })))
    }

    fn lock(&self) -> MutexGuard<'_, Machine> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The radio as the installer finds it.
    pub(crate) fn connect(&self) -> TmD750<Self> {
        TmD750::find_with(self.clone()).unwrap()
    }

    /// Let `event` happen, and no other one.
    pub(crate) fn expect(&self, event: Event) {
        self.lock().event = Some(event);
    }

    /// Let nothing more happen.
    pub(crate) fn calm(&self) {
        let mut machine = self.lock();
        machine.event = None;
        machine.is_slow = false;
    }

    /// Turn the radio off and on.
    pub(crate) fn power_cycle(&self) {
        self.calm();
        self.lock().is_programmed = false;
    }

    /// How often programming mode has begun.
    pub(crate) fn sessions(&self) -> usize {
        self.lock().sessions
    }

    /// How often a call has come to the radio while it was stuck in programming mode.
    pub(crate) fn opened_when_stuck(&self) -> usize {
        self.lock().opened_when_stuck
    }

    /// What the radio holds in the pages that [`Self::holding`] got.
    pub(crate) fn memory(&self) -> Configuration {
        let machine = self.lock();
        let held = machine.given.pages().map(|(page, _)| {
            let start = page.address().as_usize();
            (page, machine.memory[start..start + page.len()].to_vec())
        });
        Configuration::from_pages(machine.given.identity().clone(), held).unwrap()
    }

    /// The reflector hosts URL at `slot`.
    pub(crate) fn url(&self, slot: UrlSlot) -> String {
        slot.read(&Settings::new(self.memory()).unwrap()).unwrap()
    }
}

impl Machine {
    /// Answer `data`: a request in programming mode, and else a piece of a command
    /// line, of which `line` has the pieces before it.
    fn answer(&mut self, line: &mut Vec<u8>, data: &[u8]) -> Vec<u8> {
        let is_mute = match self.event {
            Some(Event::Mute) => true,
            Some(Event::MuteInProgrammingMode) => self.is_programmed,
            _ => false,
        };
        if is_mute {
            return Vec::new();
        }
        if self.is_programmed {
            return self.frame(data);
        }
        line.extend(data);
        if line.ends_with(b"\r") {
            self.command(&std::mem::take(line))
        } else {
            Vec::new()
        }
    }

    /// Answer a command line.
    fn command(&mut self, line: &[u8]) -> Vec<u8> {
        let firmware = format!("FV {}", self.given.identity().firmware);
        let reply = match String::from_utf8_lossy(line).trim_end() {
            "ID" => "ID TM-D750",
            "FV" => &firmware,
            "TY" => "TY K,2,1",
            "AE" => "AE A1234567,K01",
            // The DV gateway is off.
            "GW" => "GW 0",
            "0M PROGRAM" => {
                self.is_programmed = true;
                self.sessions += 1;
                "0M"
            }
            _ => "?",
        };
        format!("{reply}\r").into_bytes()
    }

    /// Answer a request in programming mode.
    fn frame(&mut self, frame: &[u8]) -> Vec<u8> {
        if frame == [ACK] {
            let confirms = std::mem::take(&mut self.sent_page);
            return vec![if confirms { ACK } else { NAK }];
        }
        if frame == b"E" {
            self.is_programmed = false;
            return vec![ACK];
        }
        let (header, data) = frame.split_first_chunk::<HEADER_LEN>().unwrap();
        let header = Header::decode(header).unwrap();
        let stop = match &self.event {
            Some(Event::CtrlC(command, stop)) if *command == header.command() => Some(stop),
            Some(Event::CtrlCAtText(text, stop)) => {
                let mut places = data.windows(text.len());
                places.any(|place| place == text.as_bytes()).then_some(stop)
            }
            _ => None,
        };
        if let Some(stop) = stop {
            stop.ask(Signal::Interrupt);
            self.is_slow = true;
        }
        let page = header.page();
        let start = page.address().as_usize();
        let held = &mut self.memory[start..start + page.len()];
        match (header.command(), data) {
            (HeaderCommand::Read, _) => {
                self.sent_page = true;
                [&Header::write_request(page), &*held].concat()
            }
            (HeaderCommand::Fill, [byte]) => {
                held.fill(*byte);
                vec![ACK]
            }
            (_, bytes) => {
                held.copy_from_slice(bytes);
                vec![ACK]
            }
        }
    }
}

/// An open connection to the radio.
pub(crate) struct Link {
    radio: FakeRadio,
    /// What has come of a command line.
    line: Vec<u8>,
    /// What the radio has answered, and nobody has read.
    answers: VecDeque<u8>,
}

impl Transport for Link {
    fn write(&mut self, data: &[u8]) -> impl Future<Output = Result<(), TransportError>> + Send {
        let answer = self.radio.lock().answer(&mut self.line, data);
        self.answers.extend(answer);
        ready(Ok(()))
    }

    async fn read(&mut self, buffer: &mut [u8]) -> Result<usize, TransportError> {
        let is_slow = self.radio.lock().is_slow;
        if is_slow {
            tokio::time::sleep(SLOW).await;
        } else {
            tokio::task::yield_now().await;
        }
        if self.answers.is_empty() {
            pending::<()>().await;
        }
        let count = buffer.len().min(self.answers.len());
        for (place, byte) in buffer.iter_mut().zip(self.answers.drain(..count)) {
            *place = byte;
        }
        Ok(count)
    }

    fn close(&mut self) -> impl Future<Output = Result<(), TransportError>> + Send {
        ready(Ok(()))
    }
}

impl ControlHost for FakeRadio {
    type Connection = Link;

    fn enumerate(&mut self) -> Result<Vec<SerialCandidate>, TransportError> {
        Ok(vec![SerialCandidate {
            path: "/dev/fake-radio".to_owned(),
            vid: Some(KENWOOD_VID),
            pid: Some(TMD750_MAIN_PID),
        }])
    }

    fn open(
        &mut self,
        endpoint: &Endpoint,
        _baud: NonZeroU32,
    ) -> impl Future<Output = Result<Link, TransportError>> + Send {
        let mut machine = self.lock();
        machine.opened_when_stuck += usize::from(machine.is_programmed);
        let is_in_use = match &mut machine.event {
            Some(Event::PortInUse(times)) if *times > 0 => {
                *times -= 1;
                true
            }
            _ => false,
        };
        drop(machine);
        ready(if is_in_use {
            Err(TransportError::Open {
                path: endpoint.to_string(),
                source: io::ErrorKind::NotFound.into(),
            })
        } else {
            Ok(Link {
                radio: self.clone(),
                line: Vec::new(),
                answers: VecDeque::new(),
            })
        })
    }

    fn now(&self) -> Duration {
        self.lock().now
    }

    async fn wait(&mut self, duration: Duration) {
        self.lock().now += duration;
        tokio::task::yield_now().await;
    }
}
