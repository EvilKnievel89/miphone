//! SIP user agent: one TLS connection to the server, registration, hotdesk subscription
//! and up to two calls, one of them on hold. Modelled on the message flows of the Mitel MiCollab client.
//!
//! The transport is reliable, so there are no retransmission timers; requests are matched
//! to responses by their Via branch.
//!
//! This file has what front ends see and the state `Ua` of a connection. What is done with
//! that state is in the modules below, each with its own part of `impl Ua`:
//!
//! * `connect` - opens the connection, chooses among the servers of a cluster, and waits for
//!   whatever comes next: a message, a command or a timer.
//! * `register` - registration, hotdesk subscription, watching the server, signing off.
//! * `requests` and `responses` - what the server sends.
//! * `commands` - what the user wants.
//! * `send` - builds and sends messages.
//! * `call`, `session`, `negotiation` - one call, its session timer, its codecs and sound.

use std::collections::HashMap;
use std::net::SocketAddr;

use anyhow::Result;
use misip::digest::Session;
use misip::message::Message;
use tokio::io::{AsyncRead, AsyncWrite, WriteHalf};
use tokio::sync::mpsc;
use tokio::time::{Duration, Instant};

use crate::config::SipConfig;
use crate::media::{AudioSettings, Levels, Media};
use crate::ringtone::{Ringer, Signal};
use crate::wsp::CallNotice;

use call::{Call, CallState};
use connect::Watch;
use register::{Awaited, Subscription};
use send::{dump, Pending};

/// Reports a line of text to the user (console or user interface), given in German and English.
macro_rules! say {
    ($ua:expr, $de:literal, $en:literal $(, $arg:expr)* $(,)?) => { $ua.say($crate::trf!($de, $en $(, $arg)*)) };
}

mod call;
mod commands;
mod connect;
mod negotiation;
mod register;
mod requests;
mod responses;
mod send;
mod session;
#[cfg(test)]
mod tests;

pub use connect::run;

/// What the user agent tells its front end.
#[derive(Debug, Clone)]
pub enum Event {
    /// A message for the user.
    Log(String),
    /// The state changed.
    State(Snapshot),
}

/// Current state, as much as a front end needs to draw itself.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub registered: bool,
    /// The call the user deals with. If there are two, the one that is not on hold.
    pub call: Option<CallSnapshot>,
    /// A second call beside that one.
    pub other: Option<CallSnapshot>,
}

impl Snapshot {
    pub fn calls(&self) -> impl Iterator<Item = &CallSnapshot> {
        self.call.iter().chain(&self.other)
    }
}

/// Tells calls apart, also those of earlier connections.
pub type CallId = u64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallSnapshot {
    pub id: CallId,
    pub peer: String,
    /// Name of the queue of the contact center the call comes from.
    pub queue: Option<String>,
    pub incoming: bool,
    pub phase: CallPhase,
    pub muted: bool,
    /// Negotiated audio codec, once known.
    pub codec: Option<String>,
    /// How loud both sides are, once there is sound. Changes without a new snapshot.
    pub levels: Option<std::sync::Arc<Levels>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallPhase {
    /// Ringing here, waiting to be answered.
    Incoming,
    /// Our call is being set up or rings at the other end.
    Dialing,
    Active,
    /// Held by us.
    Held,
}

/// Long enough to stand for "never" on a timer.
const FAR: Duration = Duration::from_secs(365 * 24 * 3600);

#[derive(Debug)]
pub enum Command {
    Call(String),
    Answer,
    Hangup,
    Dtmf(String),
    Mute(bool),
    Hold,
    Resume,
    Transfer(String),
    /// New audio codecs by name, in the order of the offer; they apply from the next offer
    /// or answer on. Names we do not implement are dropped, an empty list is ignored.
    SetCodecs(Vec<String>),
    /// What the MiCollab server tells about a ringing call; `own_phone` if it is about this
    /// phone and not another one of the user.
    Notice { notice: CallNotice, own_phone: bool },
    /// Who the current call is with now, if the telephone system connected it with somebody
    /// else and SIP does not tell.
    Partner(String),
    /// Signs off at the telephone system, to connect again later.
    Disconnect,
    /// Ends a disconnection. For whoever runs the user agent; while it runs, it does nothing.
    Connect,
    Quit,
}

/// Why the user agent signed off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    Quit,
    /// The user disconnected the phone.
    Disconnected,
    /// The server ended the login, as it does when another client signs in.
    Evicted,
}

struct Ua<'a, S> {
    cfg: &'a SipConfig,
    password: &'a str,
    verbose: bool,
    /// Audio codecs by name, in the order we offer them; from the configuration at first.
    codecs: Vec<String>,
    wr: WriteHalf<S>,
    local: SocketAddr,
    /// Sound devices for calls; `None` opens none (tests).
    audio: Option<AudioSettings>,
    events: mpsc::UnboundedSender<Event>,
    published: Snapshot,
    cseq: u32,
    /// Digest session and the header it goes into (Authorization or Proxy-Authorization).
    auth: Option<(Session, &'static str)>,
    pending: HashMap<String, Pending>,
    reg_call_id: String,
    reg_tag: String,
    registered: bool,
    /// The server accepted the registration at least once on this connection.
    accepted: bool,
    unregistering: bool,
    unregistered: bool,
    next_register: Instant,
    sub: Subscription,
    hotdesk_confirmed: bool,
    /// The server refused the hotdesk subscription; do not ask again on this connection.
    hotdesk_refused: bool,
    /// Set when the server withdrew the hotdesk login; the softphone then signs off.
    evicted: bool,
    /// At most `MAX_CALLS`, in the order in which they began.
    calls: Vec<Call>,
    /// A notice about a call that is not here yet.
    notice: Option<(Instant, CallNotice)>,
    /// The tone while our call rings at the other end.
    ringback: Option<Ringer>,
    /// The tone after a call: busy, or the one that tells that the call is over. It ends
    /// by itself.
    after_call: Option<Ringer>,
    /// The short tone at the moment a call is connected.
    connected_tone: Option<Ringer>,
    /// The calls that were in progress when the tones were last looked at.
    connected: Vec<CallId>,
    /// Lifetime of the registration to ask for.
    expires: u32,
    /// Set for a server that is watched: whether it still answers.
    watch: Option<Watch>,
    /// There is another server to go to if this one refuses us.
    elsewhere: bool,
    /// The server refused us or fell silent; another one has to be tried.
    useless: bool,
    /// What the server has to answer, and until when.
    awaited: Option<(Awaited, Instant)>,
    /// When to ask for a sign of life; `None` if the server does not answer such requests.
    next_ping: Option<Instant>,
    ping_interval: Duration,
}

impl<S: AsyncRead + AsyncWrite> Ua<'_, S> {
    fn say(&self, text: String) {
        let _ = self.events.send(Event::Log(text));
    }

    fn snapshot(&self) -> Snapshot {
        let show = |c: &Call| CallSnapshot {
            id: c.id,
            peer: c.peer.clone(),
            queue: c.queue.clone(),
            incoming: c.incoming,
            phase: match (c.state, c.incoming) {
                (CallState::Established, _) if c.held => CallPhase::Held,
                (CallState::Established, _) => CallPhase::Active,
                (_, true) => CallPhase::Incoming,
                (_, false) => CallPhase::Dialing,
            },
            muted: c.muted,
            codec: c.codec.as_ref().filter(|_| c.state == CallState::Established).map(|k| k.name.clone()),
            levels: c.media.as_ref().map(Media::levels),
        };
        let current = self.current();
        let other = self.calls.iter().find(|c| current.is_some_and(|current| current.id != c.id));
        Snapshot { registered: self.registered, call: current.map(show), other: other.map(show) }
    }

    // ----- the calls --------------------------------------------------------------------

    /// The call the user deals with, which commands are about: the latest that is not on hold,
    /// or the latest if all are.
    fn current(&self) -> Option<&Call> {
        self.calls.iter().rfind(|c| !c.held).or(self.calls.last())
    }

    /// The call a message belongs to.
    fn call_of(&mut self, m: &Message) -> Option<&mut Call> {
        self.calls.iter_mut().find(|c| c.call_id == m.call_id())
    }

    /// Takes a call out of the list, to change or to end it; if none fits, nothing changes.
    fn take_call(&mut self, fits: impl Fn(&Call) -> bool) -> Option<Call> {
        let index = self.calls.iter().position(fits)?;
        Some(self.calls.remove(index))
    }

    /// Takes the current call out of the list if it is in progress.
    fn take_established(&mut self) -> Option<Call> {
        let id = self.current().filter(|c| c.established())?.id;
        self.take_call(|c| c.id == id)
    }

    /// Puts a call into the list, at the place it had if it was there before.
    fn keep_call(&mut self, call: Call) {
        let index = self.calls.partition_point(|c| c.id < call.id);
        self.calls.insert(index, call);
    }

    /// The output device for calls, if sound is in use at all (not in tests).
    fn tone_output(&self) -> Option<Option<String>> {
        self.audio.as_ref().map(|audio| audio.lock().unwrap().output.clone())
    }

    /// Starts and stops the tones around a call. While our call rings at the other end, the
    /// telephone system only says that it rings (180); the tone is ours to make, unless the
    /// other end sends sound of its own before the call is answered (early media).
    fn update_tones(&mut self) {
        let rings = self.calls.iter().any(|c| !c.incoming && c.state == CallState::Ringing && c.ringing_reported && c.remote_sdp.is_none());
        match (rings, self.ringback.is_some()) {
            (true, false) => self.ringback = self.tone_output().map(|output| Ringer::signal(Signal::Ringback, output, None)),
            (false, true) => self.ringback = None,
            _ => {}
        }
        let connected: Vec<CallId> = self.calls.iter().filter(|c| c.established()).map(|c| c.id).collect();
        // A call that was in progress is over, whoever ended it: a short tone says so, also if
        // another one is on hold.
        if self.calls.iter().any(|c| !c.held) {
            self.after_call = None;
        } else if self.connected.iter().any(|id| !connected.contains(id)) {
            self.after_call = self.tone_output().map(|output| Ringer::signal(Signal::Ended, output, None));
        }
        // A call was answered, here or at the other end: a short tone says so.
        if connected.iter().any(|id| !self.connected.contains(id)) {
            self.connected_tone = self.tone_output().map(|output| Ringer::signal(Signal::Connected, output, None));
        }
        self.connected = connected;
    }

    /// Tells the front end about a changed state.
    fn publish(&mut self) {
        self.update_tones();
        let now = self.snapshot();
        if now != self.published {
            self.published = now.clone();
            let _ = self.events.send(Event::State(now));
        }
    }

    // ----- incoming messages ------------------------------------------------------------

    async fn on_message(&mut self, m: Message) -> Result<()> {
        if self.verbose {
            dump("<<<", &m);
        }
        self.on_sign_of_life();
        if m.is_request() {
            self.on_request(m).await
        } else {
            self.on_response(m).await
        }
    }
}

/// Characters of a number that can be dialled.
pub fn dialable(number: &str) -> String {
    number.chars().filter(|c| c.is_ascii_digit() || "+*#".contains(*c)).collect()
}
