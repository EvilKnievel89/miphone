//! SIP user agent: one TLS connection to the server, registration, hotdesk subscription
//! and up to two calls, one of them on hold. Modelled on the message flows of the Mitel MiCollab client.
//!
//! The transport is reliable, so there are no retransmission timers; requests are matched
//! to responses by their Via branch.

use crate::{tr, trf};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{anyhow, Context, Result};
use misip::digest::{Challenge, Session};
use misip::message::{display_name_of, escape_user, param, tag_of, uri_of, user_of_uri, Framer, Message};
use misip::random_hex;
use misip::sdp::{AudioSdp, Codec, Direction};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, WriteHalf};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::time::{sleep_until, timeout, Duration, Instant};
use tokio_native_tls::{TlsConnector, TlsStream};

use crate::config::SipConfig;
use crate::dns::Target;
use crate::media::{AudioCodec, AudioSettings, Levels, Media, MediaConfig};
use crate::ringtone::{Ringer, Signal};
use crate::wsp::CallNotice;

/// Reports a line of text to the user (console or user interface), given in German and English.
macro_rules! say {
    ($ua:expr, $de:literal, $en:literal $(, $arg:expr)* $(,)?) => { $ua.say($crate::trf!($de, $en $(, $arg)*)) };
}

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

/// How long the busy tone sounds after a call to a busy number.
const BUSY_TONE: Duration = Duration::from_secs(4);

/// Long enough to stand for "never" on a timer.
const FAR: Duration = Duration::from_secs(365 * 24 * 3600);

/// How soon to try again what has to wait for the end of a call.
const AFTER_CALL: Duration = Duration::from_secs(10);

/// How long a notice about a call waits for the call itself. Normally the call is first.
const NOTICE_LIFE: Duration = Duration::from_secs(2);

/// How many calls there can be at a time.
const MAX_CALLS: usize = 2;

const ALLOW: &str = "INVITE, ACK, CANCEL, OPTIONS, BYE, NOTIFY, INFO, UPDATE, PRACK";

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CallState {
    /// Incoming call is ringing here, or our INVITE is waiting for a final response.
    Ringing,
    /// We sent CANCEL and wait for the final response to the INVITE.
    Cancelling,
    Established,
}

struct Call {
    id: CallId,
    call_id: String,
    incoming: bool,
    state: CallState,
    /// Our From/To header value including tag.
    local: String,
    /// The peer's From/To header value (tag is added once known).
    remote: String,
    local_tag: String,
    /// Request-URI for requests inside the dialog.
    target: String,
    routes: Vec<String>,
    /// Incoming: the peer's INVITE. Outgoing: our most recent INVITE.
    invite: Message,
    media: Option<Media>,
    sdp_id: u64,
    sdp_version: u64,
    peer: String,
    /// Name of the queue the call comes from.
    queue: Option<String>,
    /// Numbers of what the call came through, once the caller took their place in `peer`.
    passed_on_by: Vec<String>,
    ringing_reported: bool,
    /// Our last SDP, the basis for offers we make inside the dialog.
    local_sdp: Option<AudioSdp>,
    /// The peer's last SDP and the negotiated codec, to (re)configure the audio path.
    remote_sdp: Option<AudioSdp>,
    codec: Option<Codec>,
    dtmf_pt: Option<u8>,
    /// Our re-INVITE that is waiting for its final response.
    reinvite: Option<Message>,
    /// Hold as requested by the user, and as confirmed by the peer.
    held: bool,
    held_confirmed: bool,
    muted: bool,
    /// Number to transfer to once the hold is confirmed.
    transfer_to: Option<String>,
    session: Option<SessionTimer>,
}

impl Call {
    fn new(call_id: String, incoming: bool, local: String, remote: String, local_tag: String, target: String, invite: Message, peer: String) -> Call {
        static LAST_ID: AtomicU64 = AtomicU64::new(0);
        let sdp_id = rand::random::<u64>() >> 1;
        Call {
            id: LAST_ID.fetch_add(1, Ordering::Relaxed) + 1,
            call_id,
            incoming,
            state: CallState::Ringing,
            local,
            remote,
            local_tag,
            target,
            routes: Vec::new(),
            invite,
            media: None,
            sdp_id,
            sdp_version: sdp_id,
            peer,
            queue: None,
            passed_on_by: Vec::new(),
            ringing_reported: incoming,
            local_sdp: None,
            remote_sdp: None,
            codec: None,
            dtmf_pt: None,
            reinvite: None,
            held: false,
            held_confirmed: false,
            muted: false,
            transfer_to: None,
            session: None,
        }
    }

    fn established(&self) -> bool {
        self.state == CallState::Established
    }

    /// An incoming call that waits to be answered.
    fn rings_here(&self) -> bool {
        self.incoming && self.state == CallState::Ringing
    }
}

/// Session timer (RFC 4028): the call must be refreshed within `interval` seconds,
/// otherwise both sides consider it dead.
struct SessionTimer {
    interval: u32,
    we_refresh: bool,
    /// When we have to act: refresh, or give up if the peer did not refresh.
    due: Instant,
}

impl SessionTimer {
    fn new(interval: u32, we_refresh: bool) -> Self {
        let secs = if we_refresh { interval / 2 } else { interval - (interval / 3).min(32) };
        SessionTimer { interval, we_refresh, due: Instant::now() + Duration::from_secs(secs.max(1) as u64) }
    }
}

struct Pending {
    msg: Message,
    retried: bool,
}

struct Subscription {
    call_id: String,
    tag: String,
    to_tag: Option<String>,
}

impl Subscription {
    fn new() -> Self {
        Subscription { call_id: random_hex(16), tag: random_hex(10), to_tag: None }
    }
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Awaited {
    /// OPTIONS, which a server need not know.
    Ping,
    /// REGISTER, which it has to answer.
    Register,
}

/// How the servers of a cluster are looked after.
#[derive(Clone, Copy)]
struct Watch {
    /// How long a server may take to answer before it counts as failed.
    answer: Duration,
    /// How often a silent server is asked for a sign of life, unless it names an interval itself.
    ping: Duration,
    /// How often a better server is looked for, while connected to one that only stands in.
    /// Not quite the time after which the registration is renewed, so that the two do not meet.
    switchback: Duration,
}

const WATCH: Watch = Watch { answer: Duration::from_secs(10), ping: Duration::from_secs(60), switchback: Duration::from_millis(149_500) };

/// The longest wait for a better server that accepts connections but turned us away again and again.
const MAX_SWITCHBACK: Duration = Duration::from_secs(40 * 60);

/// Lifetime of the registration at servers found via DNS, as the Mitel client asks for it.
const CLUSTER_EXPIRES: u32 = 300;

/// How long opening a connection and its TLS handshake may take, each.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);

type Opening<S> = Pin<Box<dyn Future<Output = Result<(S, SocketAddr)>> + Send>>;
/// Opens a connection to a server; gives it with our own address.
type Open<S> = Box<dyn Fn(Target) -> Opening<S> + Send + Sync>;

/// The place of a connection among the servers of a cluster.
struct Place<'a, S> {
    /// What the server is called in messages.
    name: String,
    /// `None` for a server that stands alone and is not found via DNS.
    watch: Option<Watch>,
    /// There is another server to try if this one is of no use.
    elsewhere: bool,
    /// The servers to prefer to this one.
    better: &'a [Target],
    open: Option<&'a Open<S>>,
}

/// How a connection ended, unless it was lost.
enum Outcome<S> {
    End(End),
    /// A better server is back, here is the connection to it. We signed off at the old one.
    Better { index: usize, stream: S, local: SocketAddr },
    /// The server is of no use at the moment: it refuses us or does not answer.
    Useless(anyhow::Error),
}

/// Runs until the softphone signs off (`Ok`) or the connection fails (`Err`). If DNS names
/// several servers, a failed one is replaced by the next, and by the better one again once
/// that is back.
pub async fn run(
    cfg: &SipConfig,
    password: &str,
    verbose: bool,
    audio: Option<AudioSettings>,
    events: &mpsc::UnboundedSender<Event>,
    cmds: &mut mpsc::Receiver<Command>,
) -> Result<End> {
    let (host, port) = cfg.connect_to();
    // Port 0: DNS names the servers; they are tried in its order until one answers.
    let (servers, watch) = if port == 0 { (crate::dns::sip_tls_servers(host).await, Some(WATCH)) } else { (vec![Target::single(host, port)], None) };
    let connector = tls_connector(cfg)?;
    let host = host.to_string();
    let open: Open<TlsStream<TcpStream>> = Box::new(move |server| Box::pin(open_tls(connector.clone(), host.clone(), server)));
    run_on(&servers, watch, open, cfg, password, verbose, audio, events, cmds).await
}

fn tls_connector(cfg: &SipConfig) -> Result<TlsConnector> {
    let mut builder = native_tls::TlsConnector::builder();
    if cfg.tls_insecure {
        builder.danger_accept_invalid_certs(true);
        builder.danger_accept_invalid_hostnames(true);
    }
    let mut pinned = 0;
    for pem in cfg.ca_certificates() {
        match native_tls::Certificate::from_pem(pem.as_bytes()) {
            Ok(cert) => {
                builder.add_root_certificate(cert);
                pinned += 1;
            }
            Err(e) => eprintln!("{}", trf!("Zertifikat aus dem Profil nicht lesbar: {e}", "The certificate from the profile cannot be read: {e}")),
        }
    }
    if pinned > 0 {
        // The profile names the authority that issued this server's certificate. Such servers
        // are addressed by IP address, which their certificate does not contain, so the name
        // is not compared; the certificate still has to be issued by a trusted authority.
        builder.danger_accept_invalid_hostnames(true);
    }
    Ok(TlsConnector::from(builder.build()?))
}

/// Connects to a server. Its certificate is for `domain`, whatever server DNS named for that.
async fn open_tls(connector: TlsConnector, domain: String, server: Target) -> Result<(TlsStream<TcpStream>, SocketAddr)> {
    let too_long = || anyhow!(tr!("Zeitueberschreitung", "timeout"));
    // A PBX address that is only reachable inside the company network would otherwise keep
    // the attempt (and a pending change to the other account) waiting for the system's timeout.
    let tcp = timeout(CONNECT_TIMEOUT, TcpStream::connect((server.host.as_str(), server.port))).await.map_err(|_| too_long())??;
    tcp.set_nodelay(true).ok();
    let local = tcp.local_addr()?;
    let tls = timeout(CONNECT_TIMEOUT, connector.connect(&domain, tcp)).await.map_err(|_| too_long()).and_then(|r| Ok(r?)).context(tr!("TLS-Handshake", "TLS handshake"))?;
    Ok((tls, local))
}

/// Runs the user agent on the first of the servers that is of use.
async fn run_on<S>(
    servers: &[Target],
    watch: Option<Watch>,
    open: Open<S>,
    cfg: &SipConfig,
    password: &str,
    verbose: bool,
    audio: Option<AudioSettings>,
    events: &mpsc::UnboundedSender<Event>,
    cmds: &mut mpsc::Receiver<Command>,
) -> Result<End>
where
    S: AsyncRead + AsyncWrite + Send + 'static,
{
    let mut watch = watch;
    let mut codecs = cfg.codecs.clone();
    let mut failures = Vec::new();
    let mut index = 0;
    // The connection to a better server, opened while another one stood in.
    let mut ready = None;
    while let Some(server) = servers.get(index) {
        let returned = ready.is_some();
        let opened = match ready.take() {
            Some(connection) => Ok(connection),
            None => open(server.clone()).await,
        };
        let error = match opened {
            Err(e) => e,
            Ok((stream, local)) => {
                let place = Place {
                    name: if servers.len() > 1 { server.to_string() } else { cfg.host_port() },
                    watch,
                    elsewhere: index + 1 < servers.len(),
                    // Servers of the same priority are as good as this one.
                    better: &servers[..servers.partition_point(|s| s.priority < server.priority)],
                    open: Some(&open),
                };
                match converse(stream, local, place, &mut codecs, cfg, password, verbose, audio.clone(), events, cmds).await? {
                    Outcome::End(end) => return Ok(end),
                    Outcome::Better { index: better, stream, local } => {
                        index = better;
                        ready = Some((stream, local));
                        failures.clear();
                        continue;
                    }
                    Outcome::Useless(e) => {
                        // It takes connections, but is not ready yet: do not leave the server
                        // that stands in for it that often.
                        if let Some(watch) = watch.as_mut().filter(|_| returned) {
                            watch.switchback = (watch.switchback * 2).min(MAX_SWITCHBACK);
                        }
                        e
                    }
                }
            }
        };
        if let Some(next) = servers.get(index + 1) {
            let _ = events.send(Event::Log(trf!("{server}: {error:#}. Weiter mit {next}.", "{server}: {error:#}. Going on with {next}.")));
        }
        failures.push(format!("{server}: {error:#}"));
        index += 1;
    }
    Err(anyhow!(trf!("Verbindung zu {}", "Connection to {}", failures.join("; "))))
}

/// Looks for a better server; gives the connection to the first one that takes it.
async fn find_better<S>(better: &[Target], open: &Open<S>) -> Option<(usize, S, SocketAddr)> {
    for (index, server) in better.iter().enumerate() {
        if let Ok((stream, local)) = open(server.clone()).await {
            return Some((index, stream, local));
        }
    }
    None
}

/// Runs the user agent on an established, reliable byte stream. `local` is the address put into Via and Contact.
async fn converse<S>(
    stream: S,
    local: SocketAddr,
    place: Place<'_, S>,
    codecs: &mut Vec<String>,
    cfg: &SipConfig,
    password: &str,
    verbose: bool,
    audio: Option<AudioSettings>,
    events: &mpsc::UnboundedSender<Event>,
    cmds: &mut mpsc::Receiver<Command>,
) -> Result<Outcome<S>>
where
    S: AsyncRead + AsyncWrite + Send + 'static,
{
    let (mut rd, wr) = tokio::io::split(stream);

    let (net_tx, mut net_rx) = mpsc::channel::<Message>(64);
    tokio::spawn(async move {
        let mut framer = Framer::new();
        let mut buf = [0u8; 8192];
        loop {
            match rd.read(&mut buf).await {
                Ok(0) | Err(_) => return,
                Ok(n) => {
                    framer.push(&buf[..n]);
                    while let Some(m) = framer.next_message() {
                        match m {
                            Ok(m) => {
                                if net_tx.send(m).await.is_err() {
                                    return;
                                }
                            }
                            Err(e) => {
                                eprintln!("{e}");
                                return;
                            }
                        }
                    }
                }
            }
        }
    });

    let mut ua = Ua {
        cfg,
        password,
        verbose,
        codecs: codecs.clone(),
        wr,
        local,
        audio,
        events: events.clone(),
        published: Snapshot::default(),
        cseq: rand::random::<u32>() >> 2,
        auth: None,
        pending: HashMap::new(),
        reg_call_id: random_hex(16),
        reg_tag: random_hex(10),
        registered: false,
        accepted: false,
        unregistering: false,
        unregistered: false,
        next_register: Instant::now(),
        sub: Subscription::new(),
        hotdesk_confirmed: false,
        hotdesk_refused: false,
        evicted: false,
        calls: Vec::new(),
        notice: None,
        ringback: None,
        after_call: None,
        connected_tone: None,
        connected: Vec::new(),
        expires: if place.watch.is_some() { cfg.expires.min(CLUSTER_EXPIRES) } else { cfg.expires },
        watch: place.watch,
        elsewhere: place.elsewhere,
        useless: false,
        awaited: None,
        next_ping: None,
        ping_interval: place.watch.map_or(FAR, |w| w.ping),
    };
    say!(ua, "Verbunden mit {} (lokal {})", "Connected to {} (local {})", place.name, local);
    let result = serve(&mut ua, &mut net_rx, &place, cmds).await;
    // The codecs may have been changed meanwhile, and the next server is to know.
    codecs.clone_from(&ua.codecs);
    match result {
        // Whatever goes wrong before the server accepted us even once speaks against the server.
        Err(e) if ua.useless || (place.watch.is_some() && !ua.accepted) => {
            ua.registered = false;
            ua.publish();
            Ok(Outcome::Useless(e))
        }
        result => result,
    }
}

/// Handles what comes in, from the server, the user and the clock, until the connection ends.
async fn serve<S>(ua: &mut Ua<'_, S>, net_rx: &mut mpsc::Receiver<Message>, place: &Place<'_, S>, cmds: &mut mpsc::Receiver<Command>) -> Result<Outcome<S>>
where
    S: AsyncRead + AsyncWrite + Send + 'static,
{
    // Only a server that stands in for a better one has to look out for that.
    let switchback = place.watch.map(|w| w.switchback).filter(|_| !place.better.is_empty()).zip(place.open);
    let mut next_look = Instant::now() + switchback.map_or(FAR, |(wait, _)| wait);
    let mut look = None;

    loop {
        tokio::select! {
            m = net_rx.recv() => match m {
                Some(m) => {
                    ua.on_message(m).await?;
                    if ua.evicted {
                        say!(ua, "Das Softphone wird abgemeldet.", "The softphone is signing off.");
                        ua.shutdown(net_rx).await;
                        ua.registered = false;
                        ua.publish();
                        return Ok(Outcome::End(End::Evicted));
                    }
                }
                None => return Err(anyhow!(tr!("Server hat die Verbindung geschlossen", "The server closed the connection"))),
            },
            c = cmds.recv() => match c {
                Some(Command::Quit | Command::Disconnect) | None => {
                    ua.shutdown(net_rx).await;
                    ua.registered = false;
                    ua.publish();
                    return Ok(Outcome::End(if matches!(c, Some(Command::Disconnect)) { End::Disconnected } else { End::Quit }));
                }
                Some(c) => ua.on_command(c).await?,
            },
            _ = sleep_until(ua.next_register) => ua.send_register(ua.expires).await?,
            _ = sleep_until(ua.watch_due()) => ua.on_watch_timer().await?,
            _ = sleep_until(next_look), if look.is_none() => match switchback {
                // A call is not to be cut off; look again when it may be over.
                Some(_) if !ua.calls.is_empty() => next_look = Instant::now() + AFTER_CALL,
                Some((_, open)) => look = Some(Box::pin(find_better(place.better, open))),
                None => next_look = Instant::now() + FAR,
            },
            found = async { look.as_mut().expect("checked by the condition").await }, if look.is_some() => {
                look = None;
                next_look = Instant::now() + switchback.map_or(FAR, |(wait, _)| wait);
                match found {
                    Some(_) if !ua.calls.is_empty() => next_look = Instant::now() + AFTER_CALL,
                    Some((index, stream, local)) => {
                        say!(ua, "{} ist wieder erreichbar, wechsle dorthin.", "{} is back, going there.", place.better[index]);
                        ua.shutdown(net_rx).await;
                        ua.registered = false;
                        ua.publish();
                        return Ok(Outcome::Better { index, stream, local });
                    }
                    None => {}
                }
            },
            _ = sleep_until(ua.session_due()) => ua.on_session_timer().await?,
        }
        ua.publish();
    }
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

    // ----- identities -------------------------------------------------------------------

    fn user_escaped(&self) -> String {
        escape_user(&self.cfg.user)
    }

    fn registrar(&self) -> String {
        format!("sips:{};transport=tls", self.cfg.host_port())
    }

    /// Address of record as a name-addr.
    fn aor(&self) -> String {
        format!("\"{}\" <sips:{}@{};transport=tls>", self.cfg.user, self.user_escaped(), self.cfg.host_port())
    }

    fn contact_uri(&self) -> String {
        format!("sips:{}@{};transport=tls", self.user_escaped(), self.local)
    }

    fn contact(&self) -> String {
        format!("\"{}\" <{}>", self.cfg.user, self.contact_uri())
    }

    fn via(&self) -> String {
        format!("SIP/2.0/TLS {};branch=z9hG4bK{}", self.local, random_hex(17))
    }

    /// Names of the audio codecs we accept; which one an answer takes follows the offer.
    fn supported_codecs(&self) -> Vec<&str> {
        self.codecs.iter().map(String::as_str).collect()
    }

    /// The codecs we put into an offer, in the configured order.
    fn offer_codecs(&self) -> Vec<Codec> {
        self.codecs.iter().filter_map(|name| AudioCodec::from_name(name)).map(AudioCodec::sdp).collect()
    }

    // ----- sending ----------------------------------------------------------------------

    async fn send(&mut self, m: &Message) -> Result<()> {
        if self.verbose {
            dump(">>>", m);
        }
        self.wr.write_all(&m.to_bytes()).await?;
        self.wr.flush().await?;
        Ok(())
    }

    fn base_request(&mut self, method: &str, uri: &str, from: &str, to: &str, call_id: &str) -> Message {
        self.cseq += 1;
        let mut m = Message::request(method, uri);
        m.add("Via", self.via());
        m.add("Max-Forwards", "70");
        m.add("From", from);
        m.add("To", to);
        m.add("Call-ID", call_id);
        m.add("CSeq", format!("{} {}", self.cseq, method));
        m
    }

    /// Adds credentials and the identifying headers every request carries.
    fn decorate(&mut self, m: &mut Message) {
        m.remove("Authorization");
        m.remove("Proxy-Authorization");
        if let Some((session, header)) = &mut self.auth {
            let value = session.authorize(m.method().unwrap_or(""), m.uri().unwrap_or(""), &m.body);
            m.add(header, value);
        }
        m.set("User-Agent", self.cfg.user_agent());
        if let Some(id) = self.cfg.aastra_id() {
            m.set("X-Aastra-Id", id);
        }
    }

    /// Sends a request and remembers it, so that it can be repeated with credentials after a 401/407.
    async fn send_request(&mut self, mut m: Message) -> Result<()> {
        self.decorate(&mut m);
        if let Some(branch) = m.branch() {
            self.pending.insert(branch.to_string(), Pending { msg: m.clone(), retried: false });
        }
        self.send(&m).await
    }

    fn reply(&self, req: &Message, code: u16, reason: &str, to_tag: Option<&str>) -> Message {
        let mut rsp = Message::response_to(req, code, reason, to_tag);
        rsp.add("Server", self.cfg.user_agent());
        rsp
    }

    fn dialog_request(&mut self, call: &Call, method: &str) -> Message {
        let mut m = self.base_request(method, &call.target, &call.local, &call.remote, &call.call_id);
        for r in &call.routes {
            m.add("Route", r.clone());
        }
        m
    }

    /// ACK for a non-2xx final response: same branch as the INVITE (RFC 3261, 17.1.1.3).
    async fn ack_failure(&mut self, invite: &Message, rsp: &Message) -> Result<()> {
        let mut ack = Message::request("ACK", invite.uri().unwrap_or(""));
        ack.add("Via", invite.header("Via").unwrap_or(""));
        ack.add("Max-Forwards", "70");
        ack.add("From", invite.header("From").unwrap_or(""));
        ack.add("To", rsp.header("To").unwrap_or(""));
        ack.add("Call-ID", invite.call_id());
        ack.add("CSeq", format!("{} ACK", invite.cseq().map(|c| c.0).unwrap_or(0)));
        ack.add("User-Agent", self.cfg.user_agent());
        self.send(&ack).await
    }

    // ----- registration -----------------------------------------------------------------

    async fn send_register(&mut self, expires: u32) -> Result<()> {
        let (uri, aor, call_id) = (self.registrar(), self.aor(), self.reg_call_id.clone());
        let from = format!("{aor};tag={}", self.reg_tag);
        let mut m = self.base_request("REGISTER", &uri, &from, &aor, &call_id);
        m.add("Allow", ALLOW);
        m.add("Contact", format!("{};expires={}", self.contact(), expires));
        // Fallback in case no answer arrives; a 200 replaces this with the real refresh time.
        self.next_register = Instant::now() + Duration::from_secs(30);
        // An earlier one without an answer still counts.
        if !matches!(self.awaited, Some((Awaited::Register, _))) {
            self.await_answer(Awaited::Register);
        }
        self.send_request(m).await
    }

    // ----- watching the server ------------------------------------------------------------

    fn await_answer(&mut self, what: Awaited) {
        self.awaited = self.watch.map(|w| (what, Instant::now() + w.answer));
    }

    /// When the server has to be looked after. During a call it is left alone: the call may
    /// go on without the server, but not without this connection.
    fn watch_due(&self) -> Instant {
        let due = match self.awaited {
            _ if !self.calls.is_empty() => None,
            Some((_, due)) => Some(due),
            None => self.next_ping,
        };
        due.unwrap_or_else(|| Instant::now() + FAR)
    }

    async fn on_watch_timer(&mut self) -> Result<()> {
        match self.awaited {
            None => self.send_ping().await,
            // It may just not know the request. A registration it has to answer.
            Some((Awaited::Ping, _)) => {
                self.next_ping = None;
                self.send_register(self.expires).await
            }
            Some((Awaited::Register, _)) => {
                self.useless = true;
                Err(anyhow!(tr!("Der Server antwortet nicht", "The server does not answer")))
            }
        }
    }

    /// Asks the server for a sign of life; any answer will do.
    async fn send_ping(&mut self) -> Result<()> {
        let uri = self.registrar();
        let from = format!("{};tag={}", self.aor(), random_hex(10));
        let mut m = self.base_request("OPTIONS", &uri, &from, &format!("<{uri}>"), &random_hex(16));
        m.add("Accept", "application/sdp");
        self.await_answer(Awaited::Ping);
        self.send_request(m).await
    }

    /// The server sent something, so it is alive.
    fn on_sign_of_life(&mut self) {
        if matches!(self.awaited, Some((Awaited::Ping, _))) {
            self.awaited = None;
        }
        if let (Some(next), Some(_)) = (&mut self.next_ping, self.watch) {
            *next = Instant::now() + self.ping_interval;
        }
    }

    /// Subscribes to (or with `expires` 0 unsubscribes from) the hotdesk state of the account.
    async fn send_subscribe(&mut self, expires: u32) -> Result<()> {
        let (uri, aor, call_id) = (self.registrar(), self.aor(), self.sub.call_id.clone());
        let from = format!("{aor};tag={}", self.sub.tag);
        let to = match &self.sub.to_tag {
            Some(t) => format!("{aor};tag={t}"),
            None => aor,
        };
        let mut m = self.base_request("SUBSCRIBE", &uri, &from, &to, &call_id);
        m.add("Accept", "application/mihotdesk");
        m.add("Contact", self.contact());
        m.add("Event", "mihotdesk");
        m.add("Expires", expires.to_string());
        self.send_request(m).await
    }

    async fn on_register_response(&mut self, rsp: &Message, code: u16) -> Result<()> {
        if self.unregistering {
            self.unregistered = true;
            return Ok(());
        }
        if !(200..300).contains(&code) {
            self.registered = false;
            // The server has a problem or sends us away. With wrong credentials another one
            // would not help, and a call is not to be cut off.
            if self.elsewhere && self.calls.is_empty() && matches!(code, 300..=399 | 408 | 500..=599) {
                self.useless = true;
                return Err(anyhow!(trf!("Registrierung abgelehnt: {code} {}", "Registration refused: {code} {}", reason(rsp))));
            }
            self.next_register = Instant::now() + Duration::from_secs(60);
            let hint = if code == 401 || code == 403 { tr!(" (Benutzername/Passwort pruefen)", " (check user name and password)") } else { "" };
            say!(self, "Registrierung fehlgeschlagen: {code} {}{hint}. Neuer Versuch in 60 s.", "Registration failed: {code} {}{hint}. Next attempt in 60 s.", reason(rsp));
            return Ok(());
        }
        let ours = self.contact_uri();
        let expires = rsp
            .headers_all("Contact")
            .find(|c| uri_of(c).eq_ignore_ascii_case(&ours))
            .and_then(|c| param(c, "expires"))
            .or(rsp.header("Expires"))
            .and_then(|e| e.parse::<u32>().ok())
            .unwrap_or(self.expires);
        // Refresh at half the granted lifetime, like the original client.
        self.next_register = Instant::now() + Duration::from_secs((expires / 2).max(15) as u64);
        if self.watch.is_some() && !self.accepted {
            self.ping_interval = ping_interval(rsp).unwrap_or(self.ping_interval);
            self.next_ping = Some(Instant::now() + self.ping_interval);
        }
        self.accepted = true;
        if !self.registered {
            self.registered = true;
            say!(self, "Registriert als {} (Gueltigkeit {expires} s)", "Registered as {} (valid for {expires} s)", self.cfg.user);
        }
        // Only hotdesk accounts have a hotdesk state to watch; the server marks them in its
        // answer. For other accounts the subscription would be refused every time.
        let hotdesk = rsp.header("P-Login").is_some_and(|v| v.to_ascii_lowercase().contains("mihotdesk"));
        if self.cfg.hotdesk_subscribe && hotdesk && !self.hotdesk_refused {
            self.send_subscribe(1800).await?;
        }
        Ok(())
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

    async fn on_response(&mut self, rsp: Message) -> Result<()> {
        let code = rsp.status().unwrap_or(0);
        let Some((_, method)) = rsp.cseq() else { return Ok(()) };
        let method = method.to_string();
        let branch = rsp.branch().unwrap_or("").to_string();
        if method == "REGISTER" && code >= 200 {
            self.awaited = None;
        }

        if code == 401 || code == 407 {
            let challenge = rsp
                .header("WWW-Authenticate")
                .map(|v| (v, "Authorization"))
                .or(rsp.header("Proxy-Authenticate").map(|v| (v, "Proxy-Authorization")))
                .and_then(|(v, h)| Challenge::parse(v).map(|c| (c, h)));
            if let (Some(p), Some((challenge, header))) = (self.pending.remove(&branch), challenge) {
                // Retry once; a stale nonce after a successful login may be retried again.
                if !p.retried || challenge.stale {
                    if method == "INVITE" {
                        self.ack_failure(&p.msg, &rsp).await?;
                    }
                    let user = self.cfg.auth_user.as_deref().unwrap_or(&self.cfg.user);
                    self.auth = Some((Session::new(user, self.password, challenge), header));
                    let mut m = p.msg;
                    self.cseq += 1;
                    m.set("CSeq", format!("{} {}", self.cseq, method));
                    m.set("Via", self.via());
                    self.decorate(&mut m);
                    if let Some(b) = m.branch() {
                        self.pending.insert(b.to_string(), Pending { msg: m.clone(), retried: true });
                    }
                    if method == "INVITE" {
                        if let Some(call) = self.call_of(&m) {
                            if call.reinvite.is_some() {
                                call.reinvite = Some(m.clone());
                            } else {
                                call.invite = m.clone();
                            }
                        }
                    }
                    if method == "REGISTER" {
                        self.await_answer(Awaited::Register);
                    }
                    return self.send(&m).await;
                }
            }
        }
        if code >= 200 {
            self.pending.remove(&branch);
        }

        match method.as_str() {
            "REGISTER" if code >= 200 => self.on_register_response(&rsp, code).await?,
            "SUBSCRIBE" if (200..300).contains(&code) => {
                self.sub.to_tag = rsp.header("To").and_then(tag_of).map(str::to_string);
            }
            "SUBSCRIBE" if code >= 300 => {
                if self.verbose {
                    eprintln!("{}", trf!("Hotdesk-Subscription abgelehnt: {code} {}", "Hot desk subscription refused: {code} {}", reason(&rsp)));
                }
                self.sub = Subscription::new();
                self.hotdesk_refused = true;
            }
            "INVITE" => self.on_invite_response(&rsp, code).await?,
            "REFER" if (200..300).contains(&code) => say!(self, "Vermittlung vom Server angenommen ...", "The server accepted the transfer ..."),
            "REFER" if code >= 300 => {
                say!(self, "Vermittlung abgelehnt: {code} {}. Mit 'resume' zurueck zum Gespraech.", "Transfer refused: {code} {}. Back to the call with 'resume'.", reason(&rsp));
            }
            _ => {}
        }
        Ok(())
    }

    async fn on_invite_response(&mut self, rsp: &Message, code: u16) -> Result<()> {
        let Some(mut call) = self.take_call(|c| c.call_id == rsp.call_id()) else { return Ok(()) };
        let cseq = rsp.cseq().map(|c| c.0);
        if cseq.is_some() && call.reinvite.as_ref().and_then(|m| m.cseq()).map(|c| c.0) == cseq {
            return self.on_reinvite_response(call, rsp, code).await;
        }
        if call.incoming || code <= 100 || call.established() {
            self.keep_call(call);
            return Ok(());
        }
        if code >= 300 {
            self.ack_failure(&call.invite, rsp).await?;
            if call.state == CallState::Cancelling || code == 487 {
                say!(self, "Anruf abgebrochen.", "Call cancelled.");
            } else {
                say!(self, "Anruf fehlgeschlagen: {code} {}", "Call failed: {code} {}", reason(rsp));
                if matches!(code, 486 | 600) {
                    self.after_call = self.tone_output().map(|output| Ringer::signal(Signal::Busy, output, Some(BUSY_TONE)));
                }
            }
            return Ok(()); // call (and its media) is dropped
        }

        // 1xx with tag or 2xx: learn the dialog.
        if let Some(to) = rsp.header("To") {
            call.remote = to.to_string();
        }
        if let Some(c) = rsp.header("Contact") {
            call.target = uri_of(c).to_string();
        }
        let mut routes: Vec<String> = rsp.headers_all("Record-Route").map(str::to_string).collect();
        routes.reverse();
        call.routes = routes;
        if let Some(name) = rsp.header("P-Asserted-Identity").and_then(display_name_of) {
            call.peer = peer_label(Some(name), number_in(&call.peer));
        }
        let invite_cseq = call.invite.cseq().map(|c| c.0).unwrap_or(0);

        if code < 200 {
            if rsp.has_token("Require", "100rel") {
                if let Some(rseq) = rsp.header("RSeq") {
                    let mut prack = self.dialog_request(&call, "PRACK");
                    prack.add("RAck", format!("{rseq} {invite_cseq} INVITE"));
                    self.send_request(prack).await?;
                }
            }
            if let Some(sdp) = sdp_of(rsp) {
                apply_remote_answer(&mut call, sdp, self.verbose);
            }
            if !call.ringing_reported && code == 180 {
                call.ringing_reported = true;
                say!(self, "Es klingelt bei {}.", "Ringing at {}.", call.peer);
            }
            self.keep_call(call);
            return Ok(());
        }

        self.send_ack(&call, invite_cseq).await?;
        if call.state == CallState::Cancelling {
            // The answer crossed our CANCEL: the call exists, so end it properly.
            let bye = self.dialog_request(&call, "BYE");
            self.send_request(bye).await?;
            say!(self, "Anruf abgebrochen.", "Call cancelled.");
            return Ok(());
        }
        call.state = CallState::Established;
        if let Some(media) = &call.media {
            media.levels().start_over(); // the ringback tone does not count
        }
        call.session = session_from_response(rsp);
        say!(self, "Verbunden mit {}.", "Connected to {}.", call.peer);
        // The answer may already have arrived in a provisional response; then the 200 has no SDP.
        if let Some(sdp) = sdp_of(rsp) {
            apply_remote_answer(&mut call, sdp, self.verbose);
        }
        self.keep_call(call);
        Ok(())
    }

    /// ACK for a 2xx: a new transaction, but with the INVITE's CSeq number.
    async fn send_ack(&mut self, call: &Call, cseq: u32) -> Result<()> {
        let mut ack = Message::request("ACK", &call.target);
        ack.add("Via", self.via());
        ack.add("Max-Forwards", "70");
        ack.add("From", call.local.clone());
        ack.add("To", call.remote.clone());
        ack.add("Call-ID", call.call_id.clone());
        ack.add("CSeq", format!("{cseq} ACK"));
        for r in &call.routes {
            ack.add("Route", r.clone());
        }
        self.decorate(&mut ack);
        self.send(&ack).await
    }

    /// Final response to an offer we made inside the dialog (hold, resume, refresh).
    async fn on_reinvite_response(&mut self, mut call: Call, rsp: &Message, code: u16) -> Result<()> {
        if code < 200 {
            self.keep_call(call);
            return Ok(());
        }
        let Some(req) = call.reinvite.take() else {
            self.keep_call(call);
            return Ok(());
        };
        if code >= 300 {
            self.ack_failure(&req, rsp).await?;
            if code == 481 || code == 408 {
                say!(self, "Das Gespraech mit {} besteht nicht mehr.", "The call with {} no longer exists.", call.peer);
                return Ok(());
            }
            if call.held != call.held_confirmed {
                say!(self, "{} abgelehnt: {code} {}", "{} refused: {code} {}", if call.held { tr!("Halten", "Hold") } else { tr!("Fortsetzen", "Resume") }, reason(rsp));
                call.held = call.held_confirmed;
            }
            call.transfer_to = None;
            refresh_media(&call);
            self.keep_call(call);
            return Ok(());
        }
        self.send_ack(&call, req.cseq().map(|c| c.0).unwrap_or(0)).await?;
        if let Some(t) = session_from_response(rsp) {
            call.session = Some(t);
        }
        if let Some(sdp) = sdp_of(rsp) {
            apply_remote_answer(&mut call, sdp, self.verbose);
        }
        if call.held != call.held_confirmed {
            call.held_confirmed = call.held;
            self.say(if call.held { tr!("Gespraech wird gehalten.", "The call is on hold.") } else { tr!("Gespraech fortgesetzt.", "The call is resumed.") }.to_string());
        }
        if call.held {
            if let Some(number) = call.transfer_to.take() {
                self.send_refer(&call, &number).await?;
            }
        }
        self.keep_call(call);
        Ok(())
    }

    /// Sends a new offer inside the dialog: hold, resume or a session refresh.
    async fn send_reinvite(&mut self, call: &mut Call) -> Result<()> {
        let Some(mut sdp) = call.local_sdp.clone() else { return Ok(()) };
        call.sdp_version += 1;
        sdp.session_version = call.sdp_version;
        sdp.direction = if call.held { Direction::SendOnly } else { Direction::SendRecv };
        let mut m = self.dialog_request(call, "INVITE");
        m.add("Allow", ALLOW);
        m.add("Contact", self.contact());
        m.add("Supported", "timer");
        m.add("Session-Expires", format!("{};refresher=uac", call.session.as_ref().map(|s| s.interval).unwrap_or(1800)));
        m.add("Min-SE", "90");
        m.set_body("application/sdp", sdp.build());
        trace_sdp(self.verbose, SdpStep::OfferSent, &sdp);
        call.local_sdp = Some(sdp);
        self.decorate(&mut m);
        if let Some(b) = m.branch() {
            self.pending.insert(b.to_string(), Pending { msg: m.clone(), retried: false });
        }
        self.send(&m).await?;
        call.reinvite = Some(m);
        Ok(())
    }

    /// Blind transfer: asks the peer's side to call `number` instead of us.
    async fn send_refer(&mut self, call: &Call, number: &str) -> Result<()> {
        let mut refer = self.dialog_request(call, "REFER");
        refer.add("Refer-To", format!("<sips:{}@{}>", number, self.cfg.host_port()));
        refer.add("Referred-By", format!("<{}>", uri_of(&self.aor())));
        refer.add("Contact", self.contact());
        self.send_request(refer).await
    }

    fn session_due(&self) -> Instant {
        self.calls
            .iter()
            .filter_map(|c| c.session.as_ref())
            .map(|s| s.due)
            .min()
            .unwrap_or_else(|| Instant::now() + Duration::from_secs(86400))
    }

    async fn on_session_timer(&mut self) -> Result<()> {
        let next = self.calls.iter().filter_map(|c| Some((c.session.as_ref()?.due, c.id))).min();
        let Some(mut call) = next.and_then(|(_, id)| self.take_call(|c| c.id == id)) else { return Ok(()) };
        let Some((interval, we_refresh)) = call.session.as_ref().map(|s| (s.interval, s.we_refresh)) else { return Ok(()) };
        if !we_refresh {
            say!(self, "Die Gegenstelle hat das Gespraech nicht aufgefrischt; es wird beendet.", "The other side did not refresh the call; it is being ended.");
            let bye = self.dialog_request(&call, "BYE");
            return self.send_request(bye).await;
        }
        if call.reinvite.is_some() || call.state != CallState::Established {
            // Something else is being negotiated; try again shortly.
            call.session = Some(SessionTimer { interval, we_refresh, due: Instant::now() + Duration::from_secs(5) });
        } else {
            // Re-armed here in case the answer never comes; a 200 sets the real next time.
            call.session = Some(SessionTimer::new(interval, true));
            self.send_reinvite(&mut call).await?;
        }
        self.keep_call(call);
        Ok(())
    }

    async fn on_request(&mut self, req: Message) -> Result<()> {
        let method = req.method().unwrap_or("").to_string();
        let in_call = self.call_of(&req).is_some();
        match method.as_str() {
            "INVITE" => self.on_invite(req, in_call).await,
            "UPDATE" if in_call && !req.body.is_empty() => self.on_reinvite(req).await,
            "ACK" => {
                // Answer to an offer we made in a 200 (INVITE without SDP).
                let verbose = self.verbose;
                if let (Some(call), Some(sdp)) = (self.call_of(&req), sdp_of(&req)) {
                    apply_remote_answer(call, sdp, verbose);
                }
                Ok(())
            }
            "BYE" => {
                let rsp = self.reply(&req, 200, "OK", None);
                self.send(&rsp).await?;
                if let Some(call) = self.take_call(|c| c.call_id == req.call_id()) {
                    say!(self, "{} hat aufgelegt.", "{} hung up.", call.peer);
                }
                Ok(())
            }
            "CANCEL" => {
                let tag = self.call_of(&req).map(|c| c.local_tag.clone());
                let rsp = self.reply(&req, 200, "OK", tag.as_deref());
                self.send(&rsp).await?;
                if let Some(call) = self.take_call(|c| c.call_id == req.call_id() && c.rings_here()) {
                    let rsp = self.reply(&call.invite, 487, "Request Terminated", Some(&call.local_tag));
                    self.send(&rsp).await?;
                    say!(self, "Anruf von {} verpasst.", "Missed call from {}.", call.peer);
                }
                Ok(())
            }
            "NOTIFY" => {
                let rsp = self.reply(&req, 200, "OK", None);
                self.send(&rsp).await?;
                let event = req.header("Event").unwrap_or("").trim().to_ascii_lowercase();
                if event == "mihotdesk" {
                    self.on_hotdesk_notify(&req);
                } else if event.starts_with("refer") && in_call {
                    return self.on_transfer_progress(&req).await;
                }
                Ok(())
            }
            "OPTIONS" => {
                let mut rsp = self.reply(&req, 200, "OK", Some(&random_hex(10)));
                rsp.add("Allow", ALLOW);
                self.send(&rsp).await
            }
            "UPDATE" if in_call => {
                // Session refresh without a new offer, or the news that the call was transferred.
                self.take_over_identity(&req);
                let mut rsp = self.reply(&req, 200, "OK", None);
                rsp.add("Contact", self.contact());
                let timer = accept_session_timer(&req, &mut rsp);
                if let (Some(call), Some(t)) = (self.call_of(&req), timer) {
                    call.session = Some(t);
                }
                self.send(&rsp).await
            }
            "PRACK" | "INFO" if in_call => {
                let rsp = self.reply(&req, 200, "OK", None);
                self.send(&rsp).await
            }
            _ => {
                let mut rsp = self.reply(&req, 405, "Method Not Allowed", Some(&random_hex(10)));
                rsp.add("Allow", ALLOW);
                self.send(&rsp).await
            }
        }
    }

    /// Hotdesk state of the account, sent by the server after each (re)subscription and when
    /// the state changes. The Mitel client treats the causes -2, -1, 0 and 105 as "all fine",
    /// 103 as an error without consequences, and every other cause (the account was taken
    /// over or logged out) as the order to switch the softphone off.
    fn on_hotdesk_notify(&mut self, req: &Message) {
        let body = req.body_str();
        let attr = |name: &str| {
            let start = body.find(&format!("{name}=\""))? + name.len() + 2;
            let len = body[start..].find('"')?;
            Some(&body[start..start + len])
        };
        let terminated = req.header("Subscription-State").is_some_and(|s| s.trim_start().starts_with("terminated"));
        if terminated {
            // A later refresh of the registration subscribes again.
            self.sub = Subscription::new();
        }
        if self.unregistering {
            return; // the server's farewell to our own sign-off
        }
        let cause = attr("cause").unwrap_or("");
        let text = attr("display").map(|d| format!(" \"{d}\"")).unwrap_or_default();
        match cause {
            "0" | "-1" | "-2" | "105" => {
                if !self.hotdesk_confirmed {
                    self.hotdesk_confirmed = true;
                    say!(self, "Hotdesk-Anmeldung vom Server bestaetigt.", "The server confirmed the hot desk login.");
                }
            }
            "103" => say!(self, "Hotdesk-Fehlermeldung vom Server (cause=103{text}); das Softphone bleibt angemeldet.", "Hot desk error from the server (cause=103{text}); the softphone stays signed in."),
            "" => {
                if self.verbose {
                    eprintln!("{}", tr!("Hotdesk-Meldung ohne cause-Angabe ignoriert.", "Ignored a hot desk message without a cause."));
                }
            }
            other => {
                say!(self, "Der Server hat die Hotdesk-Anmeldung dieses Softphones beendet (cause={other}{text}).", "The server ended the hot desk login of this softphone (cause={other}{text}).");
                self.evicted = true;
            }
        }
    }
    async fn on_invite(&mut self, req: Message, in_call: bool) -> Result<()> {
        let has_to_tag = req.header("To").and_then(tag_of).is_some();
        if in_call && has_to_tag {
            return self.on_reinvite(req).await;
        }
        if has_to_tag {
            let rsp = self.reply(&req, 481, "Call/Transaction Does Not Exist", None);
            return self.send(&rsp).await;
        }
        if !self.calls.is_empty() {
            let rsp = self.reply(&req, 486, "Busy Here", Some(&random_hex(10)));
            return self.send(&rsp).await;
        }

        let local_tag = random_hex(10);
        let from = req.header("From").unwrap_or("").to_string();
        let identity = req.header("P-Asserted-Identity").unwrap_or(&from);
        let number = user_of_uri(uri_of(identity)).unwrap_or("unbekannt");
        let peer = peer_label(display_name_of(identity), number);
        let trying = self.reply(&req, 100, "Trying", None);
        self.send(&trying).await?;
        let mut ringing = self.reply(&req, 180, "Ringing", Some(&local_tag));
        ringing.add("Contact", self.contact());
        if req.has_token("Supported", "100rel") || req.has_token("Require", "100rel") {
            ringing.add("Require", "100rel");
            ringing.add("RSeq", "1");
        }
        self.send(&ringing).await?;

        let mut call = Call::new(
            req.call_id().to_string(),
            true,
            format!("{};tag={local_tag}", req.header("To").unwrap_or("")),
            from,
            local_tag,
            req.header("Contact").map(uri_of).unwrap_or("").to_string(),
            req.clone(),
            peer.clone(),
        );
        call.routes = req.headers_all("Record-Route").map(str::to_string).collect();
        if let Ok(offer) = AudioSdp::parse(req.body_str()) {
            trace_sdp(self.verbose, SdpStep::OfferReceived, &offer);
        }
        self.calls.push(call);
        // Only a notice that names this very number: the call it was about may be gone.
        if let Some((_, notice)) = self.notice.take().filter(|(since, _)| since.elapsed() < NOTICE_LIFE) {
            self.on_notice(notice, false);
        }
        let peer = self.call_of(&req).map_or(peer, |call| call.peer.clone());
        say!(self, "Eingehender Anruf von {peer}.", "Incoming call from {peer}.");
        Ok(())
    }

    /// Takes over who really calls, and through which queue, while a call rings here. SIP names
    /// the caller only once the call is answered.
    fn on_notice(&mut self, notice: CallNotice, own_phone: bool) {
        // Another call may be about to end while the server already tells about the next one.
        let Some(call) = self.calls.iter_mut().find(|call| call.rings_here()) else {
            self.notice = Some((Instant::now(), notice));
            return;
        };
        let invited_by = call.invite.header("P-Asserted-Identity").or_else(|| call.invite.header("From")).and_then(|v| user_of_uri(uri_of(v)));
        let shown = number_in(&call.peer).to_string();
        let (number, name) = notice.caller;
        let same_call = notice.via.iter().chain([&number]).any(|n| *n == shown || Some(n.as_str()) == invited_by);
        // A queue gives calls only to a phone that is free, so it has to be the one that rings,
        // even if SIP names it by another number.
        if !same_call && !(own_phone && notice.queue.is_some()) {
            return;
        }
        if notice.queue.is_some() {
            call.queue = notice.queue;
        }
        if number == shown {
            return;
        }
        let peer = peer_label(name.as_deref(), &number);
        call.peer = peer.clone();
        call.passed_on_by.extend(notice.via.into_iter().chain([shown]));
        call.passed_on_by.retain(|by| *by != number);
        say!(self, "Der Anruf kommt von {peer}.", "The call is from {peer}.");
    }

    /// Progress of a transfer, reported by the peer as the status line of the new call.
    async fn on_transfer_progress(&mut self, req: &Message) -> Result<()> {
        let line = req.body_str().lines().next().unwrap_or("").trim().to_string();
        let code: u16 = line.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
        if (200..300).contains(&code) {
            if let Some(call) = self.take_call(|c| c.call_id == req.call_id()) {
                let bye = self.dialog_request(&call, "BYE");
                self.send_request(bye).await?;
                say!(self, "Vermittelt.", "Transferred.");
            }
        } else if code >= 300 {
            say!(self, "Vermittlung fehlgeschlagen ({line}). Mit 'resume' zurueck zum Gespraech.", "Transfer failed ({line}). Back to the call with 'resume'.");
        }
        Ok(())
    }

    /// Whom we talk to now, from a request inside the dialog. When the peer transfers the call to
    /// somebody else, the PBX keeps the dialog and names the new party in P-Asserted-Identity,
    /// usually in an UPDATE without a body. From goes on naming the old party, so a request
    /// without that header says nothing about a change.
    fn take_over_identity(&mut self, req: &Message) {
        let Some(identity) = req.header("P-Asserted-Identity") else { return };
        let Some(number) = user_of_uri(uri_of(identity)).filter(|n| !n.is_empty()) else { return };
        let name = display_name_of(identity);
        let Some(call) = self.call_of(req) else { return };
        if call.passed_on_by.iter().any(|by| by == number) {
            return; // we know better who calls
        }
        let same_number = number_in(&call.peer) == number;
        if same_number && name.is_none() {
            return; // keep the name we know
        }
        // A new number without a name must not inherit the name of the old party.
        let peer = peer_label(name, number);
        if peer == call.peer {
            return;
        }
        call.peer = peer.clone();
        if !same_number {
            say!(self, "Neuer Gespraechspartner: {peer}.", "The call is now with {peer}.");
        }
    }

    /// New offer inside the dialog (re-INVITE or UPDATE): codec change, hold, resume, refresh.
    async fn on_reinvite(&mut self, req: Message) -> Result<()> {
        self.take_over_identity(&req);
        let Some(mut call) = self.take_call(|c| c.call_id == req.call_id()) else { return Ok(()) };
        let ip = self.local.ip().to_string();
        let port = call.media.as_ref().map(|m| m.port());
        let rsp = match (port, AudioSdp::parse(req.body_str())) {
            // Our own offer is still open; the peer has to try again (RFC 3261, 14.2).
            _ if call.reinvite.is_some() => self.reply(&req, 491, "Request Pending", None),
            // INVITE without SDP: the peer asks us for a fresh offer and answers it in its ACK.
            // The PBX does this when it retrieves a call it had put on hold.
            (Some(port), _) if req.body.is_empty() => {
                call.sdp_version += 1;
                let codecs = self.offer_codecs();
                let mut offer = AudioSdp::offer(&ip, port, call.sdp_id, &codecs);
                offer.session_version = call.sdp_version;
                if call.held {
                    offer.direction = Direction::SendOnly;
                }
                let mut rsp = self.reply(&req, 200, "OK", None);
                rsp.add("Contact", self.contact());
                rsp.add("Allow", ALLOW);
                if let Some(t) = accept_session_timer(&req, &mut rsp) {
                    call.session = Some(t);
                }
                rsp.set_body("application/sdp", offer.build());
                trace_sdp(self.verbose, SdpStep::OfferSent, &offer);
                call.local_sdp = Some(offer);
                rsp
            }
            (Some(port), Ok(offer)) => {
                trace_sdp(self.verbose, SdpStep::OfferReceived, &offer);
                call.sdp_version += 1;
                match AudioSdp::answer(&offer, &ip, port, call.sdp_id, call.sdp_version, &self.supported_codecs()) {
                    Some(mut answer) => {
                        if call.held {
                            // While we hold the call we do not accept audio from the peer.
                            answer.direction = if answer.direction.can_send() { Direction::SendOnly } else { Direction::Inactive };
                        }
                        let mut rsp = self.reply(&req, 200, "OK", None);
                        rsp.add("Contact", self.contact());
                        rsp.add("Allow", ALLOW);
                        if let Some(t) = accept_session_timer(&req, &mut rsp) {
                            call.session = Some(t);
                        }
                        rsp.set_body("application/sdp", answer.build());
                        trace_sdp(self.verbose, SdpStep::AnswerSent, &answer);
                        update_media(&mut call, offer, &answer);
                        rsp
                    }
                    None => {
                        trace_no_codec(self.verbose, &self.supported_codecs());
                        self.reply(&req, 488, "Not Acceptable Here", None)
                    }
                }
            }
            // Not answered yet or no usable SDP: we cannot renegotiate now.
            _ => self.reply(&req, 491, "Request Pending", None),
        };
        self.keep_call(call);
        self.send(&rsp).await
    }

    // ----- user commands ----------------------------------------------------------------

    async fn on_command(&mut self, cmd: Command) -> Result<()> {
        match cmd {
            Command::Call(number) => self.start_call(&number).await,
            Command::Answer => self.answer().await,
            Command::Hangup => self.hangup().await,
            Command::Hold => self.set_hold(true, None).await,
            Command::Resume => self.set_hold(false, None).await,
            Command::Transfer(number) => {
                let number = dialable(&number);
                if number.is_empty() {
                    say!(self, "Keine gueltige Nummer.", "Not a valid number.");
                    return Ok(());
                }
                self.set_hold(true, Some(number)).await
            }
            Command::Dtmf(digits) => {
                match self.current().filter(|c| c.established()).and_then(|c| c.media.as_ref()) {
                    Some(media) if media.send_dtmf(&digits) => {}
                    Some(_) => say!(self, "Die Gegenstelle akzeptiert keine Tonwahl per RTP.", "The other side does not accept DTMF over RTP."),
                    None => say!(self, "Kein aktives Gespraech.", "No active call."),
                }
                Ok(())
            }
            Command::Mute(on) => {
                let current = self.current().map(|c| c.id);
                let call = self.calls.iter_mut().find(|c| Some(c.id) == current);
                match call.and_then(|c| c.media.as_ref().map(|m| (m, &mut c.muted))) {
                    Some((media, muted)) => {
                        media.set_muted(on);
                        *muted = on;
                        say!(self, "Mikrofon {}.", "Microphone {}.", if on { tr!("stumm", "muted") } else { tr!("aktiv", "active") });
                    }
                    None => say!(self, "Kein aktives Gespraech.", "No active call."),
                }
                Ok(())
            }
            Command::SetCodecs(names) => {
                let names: Vec<String> = names.into_iter().filter(|n| AudioCodec::from_name(n).is_some()).collect();
                if !names.is_empty() {
                    if self.verbose {
                        eprintln!("{}", trf!("*** Codecs: {}", "*** Codecs: {}", names.join(", ")));
                    }
                    self.codecs = names;
                }
                Ok(())
            }
            Command::Notice { notice, own_phone } => {
                self.on_notice(notice, own_phone);
                Ok(())
            }
            Command::Partner(peer) => {
                let current = self.current().map(|c| c.id);
                if let Some(call) = self.calls.iter_mut().find(|c| Some(c.id) == current) {
                    call.peer = peer;
                }
                Ok(())
            }
            Command::Connect | Command::Disconnect | Command::Quit => Ok(()),
        }
    }

    /// Holds or resumes the call. With `transfer_to` the call is transferred as soon as it is
    /// on hold, the way the Mitel client does a blind transfer.
    async fn set_hold(&mut self, hold: bool, transfer_to: Option<String>) -> Result<()> {
        let Some(mut call) = self.take_established() else {
            say!(self, "Kein aktives Gespraech.", "No active call.");
            return Ok(());
        };
        if call.reinvite.is_some() {
            say!(self, "Bitte kurz warten, eine Aenderung am Gespraech laeuft noch.", "Please wait a moment, a change to the call is still under way.");
        } else if let (true, true, Some(number)) = (call.held, call.held_confirmed, &transfer_to) {
            say!(self, "Vermittle an {number} ...", "Transferring to {number} ...");
            self.send_refer(&call, number).await?;
        } else if call.held == hold && transfer_to.is_none() {
            self.say(if hold { tr!("Das Gespraech wird bereits gehalten.", "The call is on hold already.") } else { tr!("Das Gespraech wird nicht gehalten.", "The call is not on hold.") }.to_string());
        } else {
            if let Some(number) = &transfer_to {
                say!(self, "Vermittle an {number} ...", "Transferring to {number} ...");
            }
            call.held = hold;
            call.transfer_to = transfer_to;
            refresh_media(&call); // stop or restart audio right away
            self.send_reinvite(&mut call).await?;
        }
        self.keep_call(call);
        Ok(())
    }

    async fn start_call(&mut self, number: &str) -> Result<()> {
        // Beside a call on hold there can be a second one.
        if self.calls.len() >= MAX_CALLS || !self.calls.iter().all(|c| c.held && c.held_confirmed) {
            say!(self, "Es besteht bereits ein Anruf.", "There is a call already.");
            return Ok(());
        }
        if !self.registered {
            say!(self, "Noch nicht registriert.", "Not registered yet.");
            return Ok(());
        }
        let number = dialable(number);
        if number.is_empty() {
            say!(self, "Keine gueltige Nummer.", "Not a valid number.");
            return Ok(());
        }
        let media = Media::start(self.audio.as_ref()).context("RTP-Socket")?;
        let uri = format!("sips:{}@{}", number, self.cfg.host_port());
        let local_tag = random_hex(10);
        let local = format!("{};tag={local_tag}", self.aor());
        let remote = format!("<{uri}>");
        let call_id = random_hex(16);
        let mut call = Call::new(call_id.clone(), false, local.clone(), remote.clone(), local_tag, uri.clone(), Message::request("INVITE", &uri), number.clone());
        let codecs = self.offer_codecs();
        let offer = AudioSdp::offer(&self.local.ip().to_string(), media.port(), call.sdp_id, &codecs);

        let mut invite = self.base_request("INVITE", &uri, &local, &remote, &call_id);
        invite.add("Allow", ALLOW);
        invite.add("Contact", self.contact());
        invite.add("Min-SE", "90");
        invite.add("Session-Expires", "1800");
        invite.add("Supported", "100rel, timer");
        invite.set_body("application/sdp", offer.build());
        trace_sdp(self.verbose, SdpStep::OfferSent, &offer);
        self.decorate(&mut invite);
        if let Some(b) = invite.branch() {
            self.pending.insert(b.to_string(), Pending { msg: invite.clone(), retried: false });
        }
        self.send(&invite).await?;
        say!(self, "Rufe {number} an ...", "Calling {number} ...");
        call.invite = invite;
        call.media = Some(media);
        call.local_sdp = Some(offer);
        self.keep_call(call);
        Ok(())
    }

    async fn answer(&mut self) -> Result<()> {
        let Some(mut call) = self.take_call(Call::rings_here) else {
            say!(self, "Kein eingehender Anruf.", "No incoming call.");
            return Ok(());
        };
        let media = Media::start(self.audio.as_ref()).context("RTP-Socket")?;
        let port = media.port();
        call.media = Some(media);
        let ip = self.local.ip().to_string();
        let body = if call.invite.body.is_empty() {
            // INVITE without offer: we offer, the peer answers in its ACK.
            let codecs = self.offer_codecs();
            let offer = AudioSdp::offer(&ip, port, call.sdp_id, &codecs);
            let body = offer.build();
            trace_sdp(self.verbose, SdpStep::OfferSent, &offer);
            call.local_sdp = Some(offer);
            body
        } else {
            // The offer itself was already traced when the INVITE came in.
            let answer = AudioSdp::parse(call.invite.body_str())
                .ok()
                .and_then(|offer| AudioSdp::answer(&offer, &ip, port, call.sdp_id, call.sdp_version, &self.supported_codecs()).map(|a| (offer, a)));
            match answer {
                Some((offer, answer)) => {
                    trace_sdp(self.verbose, SdpStep::AnswerSent, &answer);
                    update_media(&mut call, offer, &answer);
                    answer.build()
                }
                None => {
                    trace_no_codec(self.verbose, &self.supported_codecs());
                    let rsp = self.reply(&call.invite, 488, "Not Acceptable Here", Some(&call.local_tag));
                    say!(self, "Kein gemeinsamer Codec, Anruf abgewiesen.", "No common codec, call rejected.");
                    return self.send(&rsp).await;
                }
            }
        };
        let mut rsp = self.reply(&call.invite, 200, "OK", Some(&call.local_tag));
        rsp.add("Contact", self.contact());
        rsp.add("Allow", ALLOW);
        call.session = accept_session_timer(&call.invite, &mut rsp);
        rsp.set_body("application/sdp", body);
        call.state = CallState::Established;
        say!(self, "Verbunden mit {}.", "Connected to {}.", call.peer);
        self.keep_call(call);
        self.send(&rsp).await
    }

    async fn hangup(&mut self) -> Result<()> {
        let current = self.current().map(|c| c.id);
        let Some(call) = self.take_call(|c| Some(c.id) == current) else {
            say!(self, "Kein Anruf.", "No call.");
            return Ok(());
        };
        self.end_call(call).await
    }

    /// Hangs up, declines or cancels, whatever the state of the call asks for.
    async fn end_call(&mut self, mut call: Call) -> Result<()> {
        match (call.state, call.incoming) {
            (CallState::Established, _) => {
                let bye = self.dialog_request(&call, "BYE");
                self.send_request(bye).await?;
                say!(self, "Aufgelegt.", "Hung up.");
            }
            (CallState::Ringing, true) => {
                let rsp = self.reply(&call.invite, 603, "Decline", Some(&call.local_tag));
                self.send(&rsp).await?;
                say!(self, "Anruf abgewiesen.", "Call rejected.");
            }
            (CallState::Ringing, false) => {
                // CANCEL shares branch, Request-URI, From, To and CSeq number with the INVITE.
                let inv = &call.invite;
                let mut cancel = Message::request("CANCEL", inv.uri().unwrap_or(""));
                cancel.add("Via", inv.header("Via").unwrap_or(""));
                cancel.add("Max-Forwards", "70");
                cancel.add("From", inv.header("From").unwrap_or(""));
                cancel.add("To", inv.header("To").unwrap_or(""));
                cancel.add("Call-ID", inv.call_id());
                cancel.add("CSeq", format!("{} CANCEL", inv.cseq().map(|c| c.0).unwrap_or(0)));
                cancel.add("User-Agent", self.cfg.user_agent());
                self.send(&cancel).await?;
                call.state = CallState::Cancelling;
                call.media = None;
                self.keep_call(call); // kept until the INVITE gets its final response
            }
            (CallState::Cancelling, _) => self.keep_call(call),
        }
        Ok(())
    }

    /// Ends all calls and removes the registration, waiting briefly for the server's answer.
    async fn shutdown(&mut self, net_rx: &mut mpsc::Receiver<Message>) {
        for call in std::mem::take(&mut self.calls) {
            let _ = self.end_call(call).await;
        }
        if !self.registered {
            return;
        }
        self.unregistering = true;
        // Like the original: end the hotdesk subscription first, then remove the registration.
        if self.cfg.hotdesk_subscribe && self.sub.to_tag.is_some() && self.send_subscribe(0).await.is_err() {
            return;
        }
        if self.send_register(0).await.is_err() {
            return;
        }
        let wait = async {
            while !self.unregistered {
                match net_rx.recv().await {
                    Some(m) => {
                        if self.on_message(m).await.is_err() {
                            return;
                        }
                    }
                    None => return,
                }
            }
        };
        if timeout(Duration::from_secs(3), wait).await.is_ok() && self.unregistered {
            say!(self, "Abgemeldet.", "Signed off.");
        }
    }
}

/// How often the server wants to be asked whether it is there. A telephone system with a
/// standby names it with the address of each server: `<sip:...>;state=active;ping-interval=60`.
fn ping_interval(rsp: &Message) -> Option<Duration> {
    let servers = rsp.header("P-Alternate-Server")?;
    let (_, value) = servers.split_once("ping-interval=")?;
    let digits = value.split(|c: char| !c.is_ascii_digit()).next()?;
    Some(Duration::from_secs(digits.parse::<u64>().ok()?.clamp(15, 600)))
}

fn reason(rsp: &Message) -> &str {
    match &rsp.start {
        misip::message::StartLine::Response { reason, .. } => reason,
        _ => "",
    }
}

/// The SDP body of a message, if it has one. Other bodies and empty ones are not session descriptions.
fn sdp_of(m: &Message) -> Option<&str> {
    let is_sdp = m.header("Content-Type").is_some_and(|c| c.trim().to_ascii_lowercase().starts_with("application/sdp"));
    (is_sdp && !m.body.is_empty()).then(|| m.body_str())
}

/// How a call names its peer: `Name (number)`, or the number alone.
fn peer_label(name: Option<&str>, number: &str) -> String {
    match name {
        Some(name) => format!("{name} ({number})"),
        None => number.to_string(),
    }
}

/// The number in a label made by [`peer_label`].
fn number_in(peer: &str) -> &str {
    peer.rsplit(" (").next().unwrap_or(peer).trim_end_matches(')')
}

/// Characters of a number that can be dialled.
pub fn dialable(number: &str) -> String {
    number.chars().filter(|c| c.is_ascii_digit() || "+*#".contains(*c)).collect()
}

/// `Session-Expires` of a message: interval in seconds and the refresher role, if named.
fn session_expires(m: &Message) -> Option<(u32, Option<String>)> {
    let v = m.header("Session-Expires").or_else(|| m.header("x"))?;
    let secs = v.split(';').next()?.trim().parse().ok()?;
    Some((secs, param(v, "refresher").map(str::to_ascii_lowercase)))
}

/// As the called side of a request: accepts the session timer it asks for (capped at 30 minutes
/// like the Mitel client), writes the headers into our 200 and returns the timer to run.
fn accept_session_timer(req: &Message, rsp: &mut Message) -> Option<SessionTimer> {
    let (secs, refresher) = session_expires(req)?;
    let interval = secs.min(1800);
    let refresher = refresher.filter(|r| r == "uac").unwrap_or_else(|| "uas".to_string());
    rsp.add("Session-Expires", format!("{interval};refresher={refresher}"));
    rsp.add("Supported", "timer");
    Some(SessionTimer::new(interval, refresher == "uas"))
}

/// As the calling side: the timer the peer's 2xx established. Without a named refresher it is us.
fn session_from_response(rsp: &Message) -> Option<SessionTimer> {
    let (secs, refresher) = session_expires(rsp)?;
    Some(SessionTimer::new(secs, refresher.as_deref() != Some("uas")))
}

/// Applies the peer's SDP answer to our offer.
fn apply_remote_answer(call: &mut Call, sdp: &str, verbose: bool) {
    match AudioSdp::parse(sdp) {
        Ok(remote) => {
            trace_sdp(verbose, SdpStep::AnswerReceived, &remote);
            call.codec = remote.audio_codec().cloned();
            call.dtmf_pt = remote.dtmf_pt();
            call.remote_sdp = Some(remote);
            refresh_media(call);
        }
        Err(e) => eprintln!("{}", trf!("SDP der Gegenstelle nicht verwertbar: {e}\n{sdp}", "The SDP of the other side is unusable: {e}\n{sdp}")),
    }
}

/// Applies the peer's offer and our answer to it.
fn update_media(call: &mut Call, remote: AudioSdp, local: &AudioSdp) {
    call.codec = local.audio_codec().cloned();
    call.dtmf_pt = local.dtmf_pt();
    call.remote_sdp = Some(remote);
    call.local_sdp = Some(local.clone());
    refresh_media(call);
}

/// Points the audio path at the peer according to the last negotiation and our hold state.
fn refresh_media(call: &Call) {
    let (Some(media), Some(remote), Some(codec)) = (&call.media, &call.remote_sdp, &call.codec) else { return };
    let Some(audio) = AudioCodec::from_name(&codec.name) else {
        eprintln!("{}", trf!("Codec {} wird nicht unterstuetzt, kein Audio.", "The codec {} is not supported, no audio.", codec.name));
        return;
    };
    let addr = format!("{}:{}", remote.addr, remote.port)
        .parse::<SocketAddr>()
        .ok()
        .filter(|a| a.port() != 0 && !a.ip().is_unspecified());
    media.configure(MediaConfig {
        remote: addr,
        codec: audio,
        payload_type: codec.pt,
        dtmf_payload_type: call.dtmf_pt,
        // Directions are from the peer's point of view; a call we hold is silent both ways.
        send: !call.held && remote.direction.can_recv(),
        recv: !call.held && remote.direction.can_send(),
    });
}
/// Which step of the codec negotiation an SDP is, for `--verbose`.
#[derive(Clone, Copy)]
enum SdpStep {
    OfferSent,
    OfferReceived,
    AnswerSent,
    AnswerReceived,
}

/// Prints for `--verbose` what is offered and what is taken, one line per SDP.
fn trace_sdp(verbose: bool, step: SdpStep, sdp: &AudioSdp) {
    if verbose {
        let what = match step {
            SdpStep::OfferSent => tr!("Angebot gesendet", "Offer sent"),
            SdpStep::OfferReceived => tr!("Angebot empfangen", "Offer received"),
            SdpStep::AnswerSent => tr!("Antwort gesendet", "Answer sent"),
            SdpStep::AnswerReceived => tr!("Antwort empfangen", "Answer received"),
        };
        eprintln!("*** SDP {what}: {}", sdp.summary());
    }
}

/// Prints for `--verbose` that an offer had no codec we accept.
fn trace_no_codec(verbose: bool, supported: &[&str]) {
    if verbose {
        eprintln!("{}", trf!("*** SDP: kein gemeinsamer Codec (erlaubt: {})", "*** SDP: no common codec (allowed: {})", supported.join(", ")));
    }
}

/// Prints a message for `--verbose`, hiding credentials.
fn dump(prefix: &str, m: &Message) {
    let text = String::from_utf8_lossy(&m.to_bytes()).into_owned();
    eprintln!("{prefix}");
    for line in text.trim_end().lines() {
        let lower = line.to_ascii_lowercase();
        if lower.starts_with("authorization:") || lower.starts_with("proxy-authorization:") {
            eprintln!("    {} <{}>", line.split(' ').next().unwrap_or(""), tr!("ausgeblendet", "hidden"));
        } else {
            eprintln!("    {line}");
        }
    }
}

#[cfg(test)]
mod tests {
    //! Drives the user agent against a scripted server over an in-memory stream.
    //! The flows mirror what the Mitel client and the MBG exchange.

    use super::*;
    use crate::media::OPUS_FMTP;
    use tokio::io::DuplexStream;
    use tokio::task::JoinHandle;

    const PASSWORD: &str = "secret";

    struct Server {
        stream: DuplexStream,
        framer: Framer,
    }

    impl Server {
        async fn recv(&mut self) -> Message {
            self.recv_within(5).await.expect("no message from UA")
        }

        /// The next message, if there is one before the time (in seconds) is over.
        async fn recv_within(&mut self, secs: u64) -> Option<Message> {
            let end = Instant::now() + Duration::from_secs(secs);
            loop {
                if let Some(m) = self.framer.next_message() {
                    return Some(m.unwrap());
                }
                let mut buf = [0u8; 4096];
                let n = tokio::time::timeout_at(end, self.stream.read(&mut buf)).await.ok()?.unwrap();
                assert!(n > 0, "UA closed the stream");
                self.framer.push(&buf[..n]);
            }
        }

        async fn send(&mut self, m: &Message) {
            self.stream.write_all(&m.to_bytes()).await.unwrap();
        }

        async fn reply(&mut self, req: &Message, code: u16, tag: Option<&str>) {
            self.send(&Message::response_to(req, code, "Test", tag)).await;
        }
    }

    fn config(codecs: &str) -> SipConfig {
        let text = format!("[sip]\nserver = \"pbx.example.org\"\nuser = \"alice@example.org-1000\"\npassword = \"secret\"\ncodecs = {codecs}\n\
aastra_id = 'type=\"32\" model=\"02\" version=\"10.3.8.0\" mac=\"001122334455\"'\n");
        toml::from_str::<crate::config::Config>(&text).unwrap().sip
    }

    fn start() -> (Server, mpsc::Sender<Command>, JoinHandle<Result<End>>) {
        start_with("[\"PCMA\", \"PCMU\"]")
    }

    fn start_with(codecs: &'static str) -> (Server, mpsc::Sender<Command>, JoinHandle<Result<End>>) {
        let (server, tx, handle, _) = start_watched(codecs);
        (server, tx, handle)
    }

    /// Like `start_with`, with the events the UA reports to its front end.
    fn start_watched(codecs: &'static str) -> (Server, mpsc::Sender<Command>, JoinHandle<Result<End>>, mpsc::UnboundedReceiver<Event>) {
        let (client, server) = tokio::io::duplex(65536);
        let (tx, mut rx) = mpsc::channel(8);
        let (events, log) = mpsc::unbounded_channel();
        let handle = tokio::spawn(async move {
            let cfg = config(codecs);
            let local: SocketAddr = "10.0.0.5:50000".parse().unwrap();
            let place = Place { name: "test".into(), watch: None, elsewhere: false, better: &[], open: None };
            match converse(client, local, place, &mut cfg.codecs.clone(), &cfg, PASSWORD, false, None, &events, &mut rx).await? {
                Outcome::End(end) => Ok(end),
                _ => panic!("a server that stands alone is not left"),
            }
        });
        (Server { stream: server, framer: Framer::new() }, tx, handle, log)
    }

    /// Checks the digest response of a request against the expected credentials.
    fn assert_authorized(req: &Message, nonce: &str) {
        let auth = req.header("Authorization").expect("request without credentials");
        let field = |name: &str| {
            let start = auth.find(&format!("{name}=")).unwrap_or_else(|| panic!("{name} missing in {auth}")) + name.len() + 1;
            auth[start..].split(',').next().unwrap().trim_matches('"').to_string()
        };
        assert_eq!(field("nonce"), nonce);
        assert_eq!(field("uri"), req.uri().unwrap());
        assert_eq!(field("qop"), "auth-int");
        let nc = u32::from_str_radix(&field("nc"), 16).unwrap();
        let expected = misip::digest::response(
            "alice@example.org-1000",
            "mbg",
            PASSWORD,
            req.method().unwrap(),
            req.uri().unwrap(),
            nonce,
            Some("auth-int"),
            nc,
            &field("cnonce"),
            &req.body,
        );
        assert_eq!(field("response"), expected);
    }

    const AOR_URI: &str = "sips:alice%40example.org-1000@pbx.example.org:5061;transport=tls";
    const CONTACT_URI: &str = "sips:alice%40example.org-1000@10.0.0.5:50000;transport=tls";

    /// REGISTER, challenge, REGISTER with credentials, hotdesk SUBSCRIBE.
    async fn register(server: &mut Server) -> Message {
        let first = server.recv().await;
        assert_eq!(first.method(), Some("REGISTER"));
        assert_eq!(first.uri(), Some("sips:pbx.example.org:5061;transport=tls"));
        assert!(first.header("Authorization").is_none());
        assert_eq!(uri_of(first.header("To").unwrap()), AOR_URI);
        assert_eq!(first.header("Contact").unwrap(), format!("\"alice@example.org-1000\" <{CONTACT_URI}>;expires=1800"));
        assert_eq!(first.header("X-Aastra-Id").unwrap(), "type=\"32\" model=\"02\" version=\"10.3.8.0\" mac=\"001122334455\"");
        assert!(first.header("Via").unwrap().starts_with("SIP/2.0/TLS 10.0.0.5:50000;branch=z9hG4bK"));

        let mut challenge = Message::response_to(&first, 401, "Unauthorized", Some("srv1"));
        challenge.add("WWW-Authenticate", "Digest nonce=\"n1\",algorithm=MD5,realm=\"mbg\",qop=\"auth,auth-int\"");
        server.send(&challenge).await;

        let second = server.recv().await;
        assert_eq!(second.method(), Some("REGISTER"));
        assert_eq!(second.call_id(), first.call_id());
        assert_eq!(second.cseq().unwrap().0, first.cseq().unwrap().0 + 1);
        assert_ne!(second.branch(), first.branch());
        assert_authorized(&second, "n1");

        let mut ok = Message::response_to(&second, 200, "OK", Some("srv2"));
        // The server echoes the binding with a shorter lifetime and different case.
        ok.add("Contact", "\"alice@example.org-1000\"<sips:alice%40example.org-1000@10.0.0.5:50000;transport=TLS>;expires=240");
        ok.add("Expires", "240");
        ok.add("P-Login", "mihotdesk");
        server.send(&ok).await;

        let sub = server.recv().await;
        assert_eq!(sub.method(), Some("SUBSCRIBE"));
        assert_eq!(sub.header("Event"), Some("mihotdesk"));
        assert_eq!(sub.header("Accept"), Some("application/mihotdesk"));
        assert_authorized(&sub, "n1");
        assert_eq!(sub.header("Expires"), Some("1800"));
        server.reply(&sub, 200, Some("sub1")).await;
        // The server confirms the hotdesk login. Waiting for our answer also makes sure the
        // subscription is established before a test goes on.
        server.send(&hotdesk_notify(&sub, "0", false)).await;
        assert_eq!(server.recv().await.cseq(), Some((7, "NOTIFY")));
        sub
    }

    async fn quit(server: &mut Server, tx: mpsc::Sender<Command>, handle: JoinHandle<Result<End>>) {
        tx.send(Command::Quit).await.unwrap();
        sign_off(server).await;
        timeout(Duration::from_secs(5), handle).await.expect("UA did not stop").unwrap().unwrap();
    }

    /// SUBSCRIBE with Expires 0 inside the existing subscription, then REGISTER with expires=0.
    async fn sign_off(server: &mut Server) {
        let unsub = server.recv().await;
        assert_eq!(unsub.method(), Some("SUBSCRIBE"));
        assert_eq!(unsub.header("Expires"), Some("0"));
        assert_eq!(tag_of(unsub.header("To").unwrap()), Some("sub1"));
        server.reply(&unsub, 200, None).await;
        // The server confirms the end of the subscription; this must not be reported as an eviction.
        server.send(&hotdesk_notify(&unsub, "6", true)).await;
        let unreg = server.recv().await;
        assert_eq!(unreg.method(), Some("REGISTER"));
        assert!(unreg.header("Contact").unwrap().ends_with(";expires=0"));
        server.reply(&unreg, 200, Some("srv3")).await;
        assert_eq!(server.recv().await.cseq().map(|c| c.1.to_string()), Some("NOTIFY".to_string()));
    }

    /// A hotdesk NOTIFY inside the subscription created by `subscribe`.
    fn hotdesk_notify(subscribe: &Message, cause: &str, terminated: bool) -> Message {
        let mut n = Message::request("NOTIFY", CONTACT_URI);
        n.add("Via", format!("SIP/2.0/TLS 10.0.0.1;branch=z9hG4bK-n{}", random_hex(6)));
        n.add("From", format!("{};tag=sub1", subscribe.header("To").unwrap().split(";tag=").next().unwrap()));
        n.add("To", subscribe.header("From").unwrap());
        n.add("Call-ID", subscribe.call_id());
        n.add("CSeq", "7 NOTIFY");
        n.add("Event", "mihotdesk");
        n.add("Subscription-State", if terminated { "terminated;reason=deactivated" } else { "active;expires=1800" });
        n.set_body("application/mihotdesk", format!("<mihotdesk cause=\"{cause}\" display=\"Test\">\r\n</mihotdesk>\r\n"));
        n
    }

    #[tokio::test]
    async fn signs_off_when_server_ends_hotdesk_login() {
        let (mut server, _tx, handle) = start();
        let sub = register(&mut server).await;
        // Normal confirmations and the harmless error code change nothing.
        for cause in ["0", "105", "103"] {
            server.send(&hotdesk_notify(&sub, cause, false)).await;
            assert_eq!(server.recv().await.status(), Some(200));
        }
        // Another device took the account over.
        server.send(&hotdesk_notify(&sub, "4", false)).await;
        assert_eq!(server.recv().await.status(), Some(200));
        sign_off(&mut server).await;
        assert_eq!(timeout(Duration::from_secs(5), handle).await.expect("UA did not stop").unwrap().unwrap(), End::Evicted);
    }

    #[tokio::test]
    async fn signs_off_when_the_user_disconnects() {
        let (mut server, tx, handle) = start();
        register(&mut server).await;
        tx.send(Command::Disconnect).await.unwrap();
        sign_off(&mut server).await;
        assert_eq!(timeout(Duration::from_secs(5), handle).await.expect("UA did not stop").unwrap().unwrap(), End::Disconnected);
    }

    #[tokio::test]
    async fn forgets_subscription_terminated_by_server() {
        let (mut server, tx, handle) = start();
        let sub = register(&mut server).await;
        server.send(&hotdesk_notify(&sub, "0", true)).await;
        assert_eq!(server.recv().await.status(), Some(200));
        // No subscription exists any more, so signing off only removes the registration.
        tx.send(Command::Quit).await.unwrap();
        let unreg = server.recv().await;
        assert_eq!(unreg.method(), Some("REGISTER"));
        assert!(unreg.header("Contact").unwrap().ends_with(";expires=0"));
        server.reply(&unreg, 200, None).await;
        timeout(Duration::from_secs(5), handle).await.expect("UA did not stop").unwrap().unwrap();
    }

    #[tokio::test]
    async fn registers_and_unregisters() {
        let (mut server, tx, handle) = start();
        register(&mut server).await;
        quit(&mut server, tx, handle).await;
    }

    #[tokio::test]
    async fn answers_incoming_call_and_follows_reinvite() {
        let (mut server, tx, handle) = start();
        register(&mut server).await;

        let mut invite = Message::request("INVITE", CONTACT_URI);
        invite.add("Via", "SIP/2.0/TLS 10.0.0.1;branch=z9hG4bK-inv1;rport");
        invite.add("Max-Forwards", "25");
        invite.add("Contact", "<sip:2000@10.0.0.1:5061;transport=TLS>");
        invite.add("To", format!("<{CONTACT_URI}>"));
        invite.add("From", "\"Bob\"<sip:2000@10.0.0.1>;tag=peer1");
        invite.add("Call-ID", "call-in-1");
        invite.add("CSeq", "1 INVITE");
        invite.add("Supported", "100rel, timer, from-change");
        invite.add("P-Asserted-Identity", "\"Bob\"<sip:2000@10.0.0.1:5061;transport=TLS>");
        invite.set_body(
            "application/sdp",
            "v=0\r\no=- 2913 2913 IN IP4 10.0.0.1\r\ns=NSTREAMING\r\nc=IN IP4 10.0.0.1\r\nt=0 0\r\nm=audio 20184 RTP/AVP 8 0 101\r\n\
a=rtpmap:8 PCMA/8000\r\na=rtpmap:0 PCMU/8000\r\na=rtpmap:101 telephone-event/8000\r\na=fmtp:101 0-15\r\na=ptime:20\r\na=inactive\r\n",
        );
        server.send(&invite).await;

        let trying = server.recv().await;
        assert_eq!(trying.status(), Some(100));
        let ringing = server.recv().await;
        assert_eq!(ringing.status(), Some(180));
        assert_eq!(ringing.header("Require"), Some("100rel"));
        assert_eq!(ringing.header("RSeq"), Some("1"));
        assert_eq!(ringing.branch(), Some("z9hG4bK-inv1"));
        let our_to = ringing.header("To").unwrap().to_string();
        let our_tag = tag_of(&our_to).expect("180 without To tag").to_string();

        let mut prack = Message::request("PRACK", CONTACT_URI);
        prack.add("Via", "SIP/2.0/TLS 10.0.0.1;branch=z9hG4bK-prack");
        prack.add("To", our_to.clone());
        prack.add("From", "\"Bob\"<sip:2000@10.0.0.1>;tag=peer1");
        prack.add("Call-ID", "call-in-1");
        prack.add("CSeq", "2 PRACK");
        prack.add("RAck", "1 1 INVITE");
        server.send(&prack).await;
        assert_eq!(server.recv().await.cseq(), Some((2, "PRACK")));

        tx.send(Command::Answer).await.unwrap();
        let ok = server.recv().await;
        assert_eq!((ok.status(), ok.cseq()), (Some(200), Some((1, "INVITE"))));
        assert_eq!(tag_of(ok.header("To").unwrap()), Some(our_tag.as_str()));
        assert_eq!(uri_of(ok.header("Contact").unwrap()), CONTACT_URI);
        let answer = AudioSdp::parse(ok.body_str()).unwrap();
        assert_eq!(answer.codecs.iter().map(|c| c.pt).collect::<Vec<_>>(), vec![8, 101]);
        assert_eq!(answer.direction, misip::sdp::Direction::Inactive);
        assert_eq!(answer.addr, "10.0.0.5");
        assert_ne!(answer.port, 0);

        // The server now switches the stream on and offers a codec we do not have first.
        let mut reinvite = invite.clone();
        reinvite.set("Via", "SIP/2.0/TLS 10.0.0.1;branch=z9hG4bK-inv2;rport");
        reinvite.set("To", our_to.clone());
        reinvite.set("CSeq", "3 INVITE");
        reinvite.set_body(
            "application/sdp",
            "v=0\r\no=- 2913 2914 IN IP4 10.0.0.1\r\ns=NSTREAMING\r\nc=IN IP4 10.0.0.1\r\nt=0 0\r\nm=audio 20184 RTP/AVP 124 8 0 101\r\n\
a=rtpmap:124 opus/48000/2\r\na=rtpmap:8 PCMA/8000\r\na=rtpmap:0 PCMU/8000\r\na=rtpmap:101 telephone-event/8000\r\na=ptime:20\r\n",
        );
        server.send(&reinvite).await;
        let ok2 = server.recv().await;
        assert_eq!((ok2.status(), ok2.cseq()), (Some(200), Some((3, "INVITE"))));
        let answer2 = AudioSdp::parse(ok2.body_str()).unwrap();
        assert_eq!(answer2.codecs.iter().map(|c| c.pt).collect::<Vec<_>>(), vec![8, 101]);
        assert_eq!(answer2.direction, misip::sdp::Direction::SendRecv);
        assert_eq!(answer2.port, answer.port);
        assert_eq!(answer2.session_id, answer.session_id);
        assert_eq!(answer2.session_version, answer.session_version + 1);

        tx.send(Command::Hangup).await.unwrap();
        let bye = server.recv().await;
        assert_eq!(bye.method(), Some("BYE"));
        assert_eq!(bye.uri(), Some("sip:2000@10.0.0.1:5061;transport=TLS"));
        assert_eq!(tag_of(bye.header("From").unwrap()), Some(our_tag.as_str()));
        assert_eq!(tag_of(bye.header("To").unwrap()), Some("peer1"));
        assert_eq!(bye.call_id(), "call-in-1");
        assert_authorized(&bye, "n1");
        server.reply(&bye, 200, None).await;

        quit(&mut server, tx, handle).await;
    }

    #[tokio::test]
    async fn places_call_with_challenge_and_prack() {
        let (mut server, tx, handle) = start();
        register(&mut server).await;

        tx.send(Command::Call("2000".into())).await.unwrap();
        let first = server.recv().await;
        assert_eq!(first.method(), Some("INVITE"));
        assert_eq!(first.uri(), Some("sips:2000@pbx.example.org:5061"));
        assert_eq!(first.header("To"), Some("<sips:2000@pbx.example.org:5061>"));
        let offer = AudioSdp::parse(first.body_str()).unwrap();
        assert_eq!(offer.codecs.iter().map(|c| c.pt).collect::<Vec<_>>(), vec![8, 0, 101]);

        // The server asks for fresh credentials for the call.
        let mut challenge = Message::response_to(&first, 401, "Unauthorized", Some("x1"));
        challenge.add("WWW-Authenticate", "Digest nonce=\"n2\",algorithm=MD5,realm=\"mbg\",qop=\"auth,auth-int\"");
        server.send(&challenge).await;
        let ack = server.recv().await;
        assert_eq!(ack.method(), Some("ACK"));
        assert_eq!(ack.branch(), first.branch());
        assert_eq!(tag_of(ack.header("To").unwrap()), Some("x1"));

        let invite = server.recv().await;
        assert_eq!(invite.method(), Some("INVITE"));
        assert_eq!(invite.call_id(), first.call_id());
        assert_eq!(invite.header("From"), first.header("From"));
        assert_eq!(invite.body, first.body);
        let invite_cseq = invite.cseq().unwrap().0;
        assert_eq!(invite_cseq, first.cseq().unwrap().0 + 1);
        assert_authorized(&invite, "n2");

        server.reply(&invite, 100, None).await;
        let mut ringing = Message::response_to(&invite, 180, "Ringing", Some("peer2"));
        ringing.add("Require", "100rel");
        ringing.add("RSeq", "688332707");
        ringing.add("Contact", "<sip:2000@10.0.0.1:5061;transport=TLS>");
        server.send(&ringing).await;

        let prack = server.recv().await;
        assert_eq!(prack.method(), Some("PRACK"));
        assert_eq!(prack.uri(), Some("sip:2000@10.0.0.1:5061;transport=TLS"));
        assert_eq!(prack.header("RAck").unwrap(), format!("688332707 {invite_cseq} INVITE"));
        assert_eq!(tag_of(prack.header("To").unwrap()), Some("peer2"));
        assert_authorized(&prack, "n2");
        server.reply(&prack, 200, None).await;

        let mut ok = Message::response_to(&invite, 200, "OK", Some("peer2"));
        ok.add("Contact", "<sip:2000@10.0.0.1:5061;transport=TLS>");
        ok.set_body(
            "application/sdp",
            "v=0\r\no=- 2832 2832 IN IP4 127.0.0.1\r\ns=NSTREAMING\r\nc=IN IP4 127.0.0.1\r\nt=0 0\r\nm=audio 20114 RTP/AVP 0 101\r\n\
a=rtpmap:0 PCMU/8000\r\na=rtpmap:101 telephone-event/8000\r\na=sendrecv\r\n",
        );
        server.send(&ok).await;
        let ack = server.recv().await;
        assert_eq!(ack.method(), Some("ACK"));
        assert_eq!(ack.uri(), Some("sip:2000@10.0.0.1:5061;transport=TLS"));
        assert_eq!(ack.cseq(), Some((invite_cseq, "ACK")));
        assert_ne!(ack.branch(), invite.branch());

        // The peer hangs up.
        let mut bye = Message::request("BYE", CONTACT_URI);
        bye.add("Via", "SIP/2.0/TLS 10.0.0.1;branch=z9hG4bK-bye");
        bye.add("From", ok.header("To").unwrap());
        bye.add("To", ok.header("From").unwrap());
        bye.add("Call-ID", invite.call_id());
        bye.add("CSeq", "1 BYE");
        server.send(&bye).await;
        assert_eq!(server.recv().await.cseq(), Some((1, "BYE")));

        quit(&mut server, tx, handle).await;
    }

    #[tokio::test]
    async fn cancels_unanswered_call_and_rejects_second_call() {
        let (mut server, tx, handle) = start();
        register(&mut server).await;

        tx.send(Command::Call("2000".into())).await.unwrap();
        let invite = server.recv().await;
        server.reply(&invite, 100, None).await;

        // A call arriving meanwhile is refused as busy.
        let mut other = Message::request("INVITE", CONTACT_URI);
        other.add("Via", "SIP/2.0/TLS 10.0.0.1;branch=z9hG4bK-other");
        other.add("From", "<sip:3000@10.0.0.1>;tag=p3");
        other.add("To", format!("<{CONTACT_URI}>"));
        other.add("Call-ID", "call-in-2");
        other.add("CSeq", "1 INVITE");
        server.send(&other).await;
        assert_eq!(server.recv().await.status(), Some(486));

        tx.send(Command::Hangup).await.unwrap();
        let cancel = server.recv().await;
        assert_eq!(cancel.method(), Some("CANCEL"));
        assert_eq!(cancel.branch(), invite.branch());
        assert_eq!(cancel.uri(), invite.uri());
        assert_eq!(cancel.cseq(), Some((invite.cseq().unwrap().0, "CANCEL")));
        server.reply(&cancel, 200, None).await;
        server.reply(&invite, 487, Some("x9")).await;
        let ack = server.recv().await;
        assert_eq!(ack.method(), Some("ACK"));
        assert_eq!(ack.branch(), invite.branch());

        quit(&mut server, tx, handle).await;
    }

    const PEER_SDP: &str = "v=0\r\no=- 1 1 IN IP4 127.0.0.1\r\ns=NSTREAMING\r\nc=IN IP4 127.0.0.1\r\nt=0 0\r\nm=audio 20184 RTP/AVP 8 101\r\n\
a=rtpmap:8 PCMA/8000\r\na=rtpmap:101 telephone-event/8000\r\na=ptime:20\r\n";

    /// Brings up an answered incoming call. Returns the peer's INVITE and our 200.
    async fn incoming_call(server: &mut Server, tx: &mpsc::Sender<Command>, session_expires: Option<&str>) -> (Message, Message) {
        let mut invite = Message::request("INVITE", CONTACT_URI);
        invite.add("Via", "SIP/2.0/TLS 10.0.0.1;branch=z9hG4bK-c1");
        invite.add("Contact", "<sip:2000@10.0.0.1:5061;transport=TLS>");
        invite.add("To", format!("<{CONTACT_URI}>"));
        invite.add("From", "\"Bob\"<sip:2000@10.0.0.1>;tag=peer1");
        invite.add("Call-ID", "call-x");
        invite.add("CSeq", "1 INVITE");
        invite.add("Supported", "timer");
        if let Some(se) = session_expires {
            invite.add("Session-Expires", se);
        }
        invite.set_body("application/sdp", format!("{PEER_SDP}a=sendrecv\r\n"));
        server.send(&invite).await;
        assert_eq!(server.recv().await.status(), Some(100));
        assert_eq!(server.recv().await.status(), Some(180));
        tx.send(Command::Answer).await.unwrap();
        let ok = server.recv().await;
        assert_eq!(ok.status(), Some(200));
        let mut ack = Message::request("ACK", CONTACT_URI);
        ack.add("Via", "SIP/2.0/TLS 10.0.0.1;branch=z9hG4bK-a1");
        ack.add("To", ok.header("To").unwrap());
        ack.add("From", ok.header("From").unwrap());
        ack.add("Call-ID", "call-x");
        ack.add("CSeq", "1 ACK");
        server.send(&ack).await;
        (invite, ok)
    }

    #[tokio::test]
    async fn names_the_caller_in_a_short_line() {
        let (mut server, tx, handle, mut events) = start_watched("[\"PCMA\", \"PCMU\"]");
        register(&mut server).await;
        incoming_call(&mut server, &tx, None).await;
        let mut lines = Vec::new();
        while let Ok(event) = events.try_recv() {
            if let Event::Log(line) = event {
                lines.push(line);
            }
        }
        // Without a hint how to take it: every front end has a way of its own.
        assert!(lines.iter().any(|line| line == tr!("Eingehender Anruf von Bob (2000).", "Incoming call from Bob (2000).")), "{lines:?}");
        tx.send(Command::Hangup).await.unwrap();
        let bye = server.recv().await;
        server.reply(&bye, 200, None).await;
        quit(&mut server, tx, handle).await;
    }

    /// Answers the UA's re-INVITE with 200 and the given stream direction, and takes the ACK.
    async fn accept_reinvite(server: &mut Server, re: &Message, direction: &str, session_expires: Option<&str>) {
        let mut ok = Message::response_to(re, 200, "OK", None);
        ok.add("Contact", "<sip:2000@10.0.0.1:5061;transport=TLS>");
        if let Some(se) = session_expires {
            ok.add("Session-Expires", se);
        }
        ok.set_body("application/sdp", format!("{PEER_SDP}a={direction}\r\n"));
        server.send(&ok).await;
        let ack = server.recv().await;
        assert_eq!(ack.method(), Some("ACK"));
        assert_eq!(ack.cseq(), Some((re.cseq().unwrap().0, "ACK")));
        assert_eq!(ack.uri(), Some("sip:2000@10.0.0.1:5061;transport=TLS"));
    }

    fn direction_of(m: &Message) -> misip::sdp::Direction {
        AudioSdp::parse(m.body_str()).unwrap().direction
    }

    /// The peer transfers the call to somebody else, as a MiVoice Business reports it.
    #[tokio::test]
    async fn shows_whom_the_call_was_transferred_to() {
        /// The peer of the call after everything the UA has reported so far.
        fn peer(events: &mut mpsc::UnboundedReceiver<Event>) -> String {
            let mut peer = None;
            while let Ok(event) = events.try_recv() {
                if let Event::State(Snapshot { call: Some(call), .. }) = event {
                    peer = Some(call.peer);
                }
            }
            peer.expect("no change was reported")
        }
        let (mut server, tx, handle, mut events) = start_watched("[\"PCMA\", \"PCMU\"]");
        register(&mut server).await;
        let (invite, ok) = incoming_call(&mut server, &tx, None).await;

        // An OPTIONS is answered after everything before it was handled and reported.
        async fn settle(server: &mut Server) {
            let mut ping = Message::request("OPTIONS", CONTACT_URI);
            ping.add("Via", "SIP/2.0/TLS 10.0.0.1;branch=z9hG4bK-opt");
            ping.add("From", "<sip:pbx@10.0.0.1>;tag=o1");
            ping.add("To", format!("<{CONTACT_URI}>"));
            ping.add("Call-ID", "options-1");
            ping.add("CSeq", "1 OPTIONS");
            server.send(&ping).await;
            assert_eq!(server.recv().await.cseq(), Some((1, "OPTIONS")));
        }
        settle(&mut server).await;
        assert_eq!(peer(&mut events), "Bob (2000)");

        let update = |cseq: u32, identity: Option<&str>| {
            let mut m = Message::request("UPDATE", CONTACT_URI);
            m.add("Via", format!("SIP/2.0/TLS 10.0.0.1;branch=z9hG4bK-u{cseq}"));
            m.add("From", invite.header("From").unwrap());
            m.add("To", ok.header("To").unwrap());
            m.add("Call-ID", "call-x");
            m.add("CSeq", format!("{cseq} UPDATE"));
            m.add("Session-Expires", "1800;Refresher=uas");
            if let Some(identity) = identity {
                m.add("P-Asserted-Identity", identity);
            }
            m
        };
        // The new party has no name: the old one's must not stay.
        server.send(&update(2, Some("<sip:00491711234567@10.0.0.1:5061;transport=tls>"))).await;
        let rsp = server.recv().await;
        assert_eq!((rsp.status(), rsp.cseq()), (Some(200), Some((2, "UPDATE"))));
        assert_eq!(rsp.header("Session-Expires"), Some("1800;refresher=uas"));
        settle(&mut server).await;
        assert_eq!(peer(&mut events), "00491711234567");

        // The re-INVITE that follows still names the old party in From, and nobody else.
        let mut reinvite = invite.clone();
        reinvite.set("Via", "SIP/2.0/TLS 10.0.0.1;branch=z9hG4bK-c3");
        reinvite.set("To", ok.header("To").unwrap());
        reinvite.set("CSeq", "3 INVITE");
        server.send(&reinvite).await;
        assert_eq!(server.recv().await.status(), Some(200));
        server.send(&update(4, None)).await;
        assert_eq!(server.recv().await.status(), Some(200));
        settle(&mut server).await;
        while let Ok(event) = events.try_recv() {
            if let Event::State(state) = event {
                assert_eq!(state.call.unwrap().peer, "00491711234567");
            }
        }

        // A re-INVITE can name the new party as well; a later one without the name keeps it.
        reinvite.set("Via", "SIP/2.0/TLS 10.0.0.1;branch=z9hG4bK-c5");
        reinvite.set("CSeq", "5 INVITE");
        reinvite.add("P-Asserted-Identity", "\"Carol\"<sip:3000@10.0.0.1:5061;transport=tls>");
        server.send(&reinvite).await;
        assert_eq!(server.recv().await.status(), Some(200));
        server.send(&update(6, Some("<sip:3000@10.0.0.1:5061;transport=tls>"))).await;
        assert_eq!(server.recv().await.status(), Some(200));
        settle(&mut server).await;
        assert_eq!(peer(&mut events), "Carol (3000)");

        // The dialog itself is still the one with the old party.
        tx.send(Command::Hangup).await.unwrap();
        let bye = server.recv().await;
        assert_eq!(bye.method(), Some("BYE"));
        assert_eq!(bye.header("To"), invite.header("From"));
        server.reply(&bye, 200, None).await;
        quit(&mut server, tx, handle).await;
    }

    /// A call from a queue of the contact center: SIP names a port of the announcement system,
    /// the MiCollab server tells who calls.
    #[tokio::test]
    async fn shows_who_calls_through_a_queue() {
        let (mut server, tx, handle, mut events) = start_watched("[\"PCMA\", \"PCMU\"]");
        register(&mut server).await;
        let notice = |via: &[&str], (number, name): (&str, Option<&str>), queue: Option<&str>, own_phone: bool| {
            let via = via.iter().map(|number| number.to_string()).collect();
            Command::Notice { notice: CallNotice { device: "1000".into(), via, caller: (number.into(), name.map(str::to_string)), queue: queue.map(str::to_string) }, own_phone }
        };
        let request = |method: &str, call: &str, cseq: u32, to_tag: &str, identity: &str| {
            let mut m = Message::request(method, CONTACT_URI);
            m.add("Via", format!("SIP/2.0/TLS 10.0.0.1;branch=z9hG4bK-{call}{method}"));
            m.add("Contact", "<sip:7001@10.0.0.1:5061;transport=TLS>");
            m.add("To", format!("<{CONTACT_URI}>{to_tag}"));
            m.add("From", "\"IVR Ports\"<sip:7001@10.0.0.1>;tag=peer1");
            m.add("Call-ID", call);
            m.add("CSeq", format!("{cseq} {method}"));
            m.add("P-Asserted-Identity", identity);
            m
        };
        const PORT: &str = "\"IVR Ports\"<sip:7001@10.0.0.1:5061;transport=tls>";
        /// What is shown after the next change.
        async fn shown(events: &mut mpsc::UnboundedReceiver<Event>) -> Option<(String, Option<String>)> {
            loop {
                if let Event::State(state) = events.recv().await.unwrap() {
                    return state.call.map(|call| (call.peer, call.queue));
                }
            }
        }
        let call = |peer: &str, queue: Option<&str>| Some((peer.to_string(), queue.map(str::to_string)));
        while !matches!(events.try_recv(), Err(mpsc::error::TryRecvError::Empty)) {}

        server.send(&request("INVITE", "q1", 1, "", PORT)).await;
        assert_eq!(server.recv().await.status(), Some(100));
        let ringing = server.recv().await;
        assert_eq!(shown(&mut events).await, call("IVR Ports (7001)", None));
        tx.send(notice(&["7105"], ("7001", Some("IVR Ports")), Some("Support"), false)).await.unwrap();
        assert_eq!(shown(&mut events).await, call("IVR Ports (7001)", Some("Support")));
        // About another call: nothing is taken over, so the next change is that of the one after.
        tx.send(notice(&["7002"], ("555", None), None, true)).await.unwrap();
        tx.send(notice(&["7002"], ("555", None), Some("Sales"), false)).await.unwrap();
        tx.send(notice(&["7001", "7105"], ("00301112223", None), Some("Support"), false)).await.unwrap();
        assert_eq!(shown(&mut events).await, call("00301112223", Some("Support")));

        // SIP still names the port, which must not come back; then it names the caller as well.
        let to_tag = format!(";tag={}", tag_of(ringing.header("To").unwrap()).unwrap());
        server.send(&request("UPDATE", "q1", 2, &to_tag, PORT)).await;
        assert_eq!(server.recv().await.status(), Some(200));
        server.send(&request("UPDATE", "q1", 3, &to_tag, "\"Carol\"<sip:00301112223@10.0.0.1:5061;transport=tls>")).await;
        assert_eq!(server.recv().await.status(), Some(200));
        assert_eq!(shown(&mut events).await, call("Carol (00301112223)", Some("Support")));
        server.send(&request("CANCEL", "q1", 1, "", PORT)).await;
        assert_eq!((server.recv().await.status(), server.recv().await.status()), (Some(200), Some(487)));
        assert_eq!(shown(&mut events).await, None);

        // The queue names the port by another number than SIP: this phone is the one that rings.
        server.send(&request("INVITE", "q2", 1, "", PORT)).await;
        assert_eq!((server.recv().await.status(), server.recv().await.status()), (Some(100), Some(180)));
        assert_eq!(shown(&mut events).await, call("IVR Ports (7001)", None));
        tx.send(notice(&["7002"], ("1002", Some("Dave")), Some("Support"), true)).await.unwrap();
        assert_eq!(shown(&mut events).await, call("Dave (1002)", Some("Support")));
        server.send(&request("CANCEL", "q2", 1, "", PORT)).await;
        assert_eq!((server.recv().await.status(), server.recv().await.status()), (Some(200), Some(487)));
        assert_eq!(shown(&mut events).await, None);

        // The notice can be faster than the call.
        tx.send(notice(&["7001"], ("00301112223", None), Some("Support"), true)).await.unwrap();
        tokio::task::yield_now().await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        server.send(&request("INVITE", "q3", 1, "", PORT)).await;
        assert_eq!((server.recv().await.status(), server.recv().await.status()), (Some(100), Some(180)));
        assert_eq!(shown(&mut events).await, call("00301112223", Some("Support")));
        server.send(&request("CANCEL", "q3", 1, "", PORT)).await;
        assert_eq!((server.recv().await.status(), server.recv().await.status()), (Some(200), Some(487)));
        assert_eq!(shown(&mut events).await, None);

        // SIP names the queue, and the server the caller right away. The phone need not be known
        // as the own one for that. The caller stays when SIP names the queue again.
        const QUEUE: &str = "<sip:7105@10.0.0.1:5061;transport=tls>";
        server.send(&request("INVITE", "q4", 1, "", QUEUE)).await;
        assert_eq!(server.recv().await.status(), Some(100));
        let ringing = server.recv().await;
        assert_eq!(shown(&mut events).await, call("7105", None));
        tx.send(notice(&["7105"], ("00301112223", None), Some("Support"), false)).await.unwrap();
        assert_eq!(shown(&mut events).await, call("00301112223", Some("Support")));
        let to_tag = format!(";tag={}", tag_of(ringing.header("To").unwrap()).unwrap());
        server.send(&request("UPDATE", "q4", 2, &to_tag, QUEUE)).await;
        assert_eq!(server.recv().await.status(), Some(200));
        tx.send(Command::Answer).await.unwrap();
        assert_eq!(server.recv().await.status(), Some(200));
        assert_eq!(shown(&mut events).await, call("00301112223", Some("Support")));

        // The next call is announced before this one is over.
        tx.send(notice(&["7105"], ("1002", None), Some("Support"), true)).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        server.send(&request("BYE", "q4", 3, &to_tag, QUEUE)).await;
        assert_eq!(server.recv().await.status(), Some(200));
        assert_eq!(shown(&mut events).await, None);
        server.send(&request("INVITE", "q5", 1, "", QUEUE)).await;
        assert_eq!((server.recv().await.status(), server.recv().await.status()), (Some(100), Some(180)));
        assert_eq!(shown(&mut events).await, call("1002", Some("Support")));
        server.send(&request("CANCEL", "q5", 1, "", QUEUE)).await;
        assert_eq!((server.recv().await.status(), server.recv().await.status()), (Some(200), Some(487)));
        quit(&mut server, tx, handle).await;
    }

    #[tokio::test]
    async fn holds_resumes_and_transfers() {
        let (mut server, tx, handle) = start();
        register(&mut server).await;
        let (invite, ok) = incoming_call(&mut server, &tx, None).await;
        let answer = AudioSdp::parse(ok.body_str()).unwrap();
        assert!(ok.header("Session-Expires").is_none(), "no timer was asked for");

        tx.send(Command::Hold).await.unwrap();
        let hold = server.recv().await;
        assert_eq!(hold.method(), Some("INVITE"));
        assert_eq!(hold.uri(), Some("sip:2000@10.0.0.1:5061;transport=TLS"));
        assert_eq!(hold.call_id(), "call-x");
        assert_eq!(hold.header("From"), ok.header("To"));
        assert_eq!(hold.header("To"), ok.header("From"));
        let offer = AudioSdp::parse(hold.body_str()).unwrap();
        assert_eq!(offer.direction, Direction::SendOnly);
        assert_eq!((offer.port, offer.session_id, offer.session_version), (answer.port, answer.session_id, answer.session_version + 1));
        assert_eq!(offer.codecs, answer.codecs);
        assert_authorized(&hold, "n1");
        accept_reinvite(&mut server, &hold, "recvonly", None).await;

        // While we hold, an offer from the peer is answered without accepting audio.
        let mut peer_offer = invite.clone();
        peer_offer.set("Via", "SIP/2.0/TLS 10.0.0.1;branch=z9hG4bK-c2");
        peer_offer.set("To", ok.header("To").unwrap());
        peer_offer.set("CSeq", "2 INVITE");
        server.send(&peer_offer).await;
        let held_answer = server.recv().await;
        assert_eq!((held_answer.status(), direction_of(&held_answer)), (Some(200), Direction::SendOnly));

        // The peer refuses to resume: the call stays on hold.
        tx.send(Command::Resume).await.unwrap();
        let resume = server.recv().await;
        assert_eq!(direction_of(&resume), Direction::SendRecv);
        server.reply(&resume, 500, None).await;
        let ack = server.recv().await;
        assert_eq!((ack.method(), ack.branch()), (Some("ACK"), resume.branch()));

        // Already on hold, so the transfer request goes out at once.
        tx.send(Command::Transfer("30 00".into())).await.unwrap();
        let refer = server.recv().await;
        assert_eq!(refer.method(), Some("REFER"));
        assert_eq!(refer.header("Refer-To"), Some("<sips:3000@pbx.example.org:5061>"));
        assert_eq!(refer.header("Referred-By").unwrap(), format!("<{AOR_URI}>"));
        assert_eq!(refer.uri(), Some("sip:2000@10.0.0.1:5061;transport=TLS"));
        server.reply(&refer, 202, None).await;

        let mut progress = Message::request("NOTIFY", CONTACT_URI);
        progress.add("Via", "SIP/2.0/TLS 10.0.0.1;branch=z9hG4bK-n1");
        progress.add("From", ok.header("From").unwrap());
        progress.add("To", ok.header("To").unwrap());
        progress.add("Call-ID", "call-x");
        progress.add("CSeq", "3 NOTIFY");
        progress.add("Event", "refer");
        progress.add("Subscription-State", "active");
        progress.set_body("message/sipfrag", "SIP/2.0 180 Ringing\r\n");
        server.send(&progress).await;
        assert_eq!(server.recv().await.cseq(), Some((3, "NOTIFY")));
        progress.set("CSeq", "4 NOTIFY");
        progress.set_body("message/sipfrag", "SIP/2.0 200 OK\r\n");
        server.send(&progress).await;
        assert_eq!(server.recv().await.cseq(), Some((4, "NOTIFY")));
        let bye = server.recv().await;
        assert_eq!(bye.method(), Some("BYE"));
        server.reply(&bye, 200, None).await;

        quit(&mut server, tx, handle).await;
    }

    #[tokio::test]
    async fn transfer_holds_first() {
        let (mut server, tx, handle) = start();
        register(&mut server).await;
        incoming_call(&mut server, &tx, None).await;
        tx.send(Command::Transfer("3000".into())).await.unwrap();
        let hold = server.recv().await;
        assert_eq!((hold.method(), direction_of(&hold)), (Some("INVITE"), Direction::SendOnly));
        accept_reinvite(&mut server, &hold, "recvonly", None).await;
        let refer = server.recv().await;
        assert_eq!(refer.method(), Some("REFER"));
        assert_eq!(refer.header("Refer-To"), Some("<sips:3000@pbx.example.org:5061>"));
        // The transfer target is busy; the held call stays and can be resumed.
        server.reply(&refer, 603, None).await;
        tx.send(Command::Resume).await.unwrap();
        let resume = server.recv().await;
        assert_eq!(direction_of(&resume), Direction::SendRecv);
        accept_reinvite(&mut server, &resume, "sendrecv", None).await;
        tx.send(Command::Hangup).await.unwrap();
        let bye = server.recv().await;
        assert_eq!(bye.method(), Some("BYE"));
        server.reply(&bye, 200, None).await;
        quit(&mut server, tx, handle).await;
    }

    /// What does not fit the state of the call is refused, and the call goes on.
    #[tokio::test]
    async fn a_command_that_does_not_fit_leaves_the_call_alone() {
        let (mut server, tx, handle) = start();
        register(&mut server).await;
        tx.send(Command::Call("2000".into())).await.unwrap();
        let invite = server.recv().await;
        for command in [Command::Hold, Command::Resume, Command::Transfer("3000".into()), Command::Answer] {
            tx.send(command).await.unwrap();
        }
        tx.send(Command::Hangup).await.unwrap();
        let cancel = server.recv().await;
        assert_eq!((cancel.method(), cancel.branch()), (Some("CANCEL"), invite.branch()));
        server.reply(&cancel, 200, None).await;
        server.reply(&invite, 487, Some("x9")).await;
        assert_eq!(server.recv().await.method(), Some("ACK"));

        incoming_call(&mut server, &tx, None).await;
        tx.send(Command::Answer).await.unwrap();
        tx.send(Command::Hangup).await.unwrap();
        let bye = server.recv().await;
        assert_eq!((bye.method(), bye.call_id()), (Some("BYE"), "call-x"));
        server.reply(&bye, 200, None).await;
        quit(&mut server, tx, handle).await;
    }

    /// Waits until the front end is told of these calls: number and phase of the current one
    /// and of the other one.
    async fn shown(events: &mut mpsc::UnboundedReceiver<Event>, current: Option<(&str, CallPhase)>, other: Option<(&str, CallPhase)>) -> Snapshot {
        let is = |call: &Option<CallSnapshot>, wanted: Option<(&str, CallPhase)>| call.as_ref().map(|c| (number_in(&c.peer), c.phase)) == wanted;
        let wait = async {
            loop {
                if let Event::State(state) = events.recv().await.expect("the UA stopped") {
                    if is(&state.call, current) && is(&state.other, other) {
                        return state;
                    }
                }
            }
        };
        timeout(Duration::from_secs(5), wait).await.unwrap_or_else(|_| panic!("never shown: {current:?}, {other:?}"))
    }

    /// Brings up a call from 2000 that is on hold, and a second one to 3000 that is not answered
    /// yet. Returns the INVITE of the first, our 200 to it, and our INVITE of the second.
    async fn second_call(server: &mut Server, tx: &mpsc::Sender<Command>, session_expires: Option<&str>) -> (Message, Message, Message) {
        let (first, ok) = incoming_call(server, tx, None).await;
        tx.send(Command::Hold).await.unwrap();
        let hold = server.recv().await;
        accept_reinvite(server, &hold, "recvonly", session_expires).await;
        tx.send(Command::Call("3000".into())).await.unwrap();
        let second = server.recv().await;
        assert_eq!((second.method(), second.uri()), (Some("INVITE"), Some("sips:3000@pbx.example.org:5061")));
        assert_ne!(second.call_id(), "call-x");
        (first, ok, second)
    }

    /// The other end answers our call; takes the ACK.
    async fn answer_second(server: &mut Server, invite: &Message) {
        let mut ok = Message::response_to(invite, 200, "OK", Some("peer3"));
        ok.add("Contact", "<sip:3000@10.0.0.1:5061;transport=TLS>");
        ok.set_body("application/sdp", format!("{PEER_SDP}a=sendrecv\r\n"));
        server.send(&ok).await;
        let ack = server.recv().await;
        assert_eq!((ack.method(), ack.call_id()), (Some("ACK"), invite.call_id()));
    }

    #[tokio::test]
    async fn makes_a_second_call_beside_one_on_hold() {
        use CallPhase::{Active, Dialing, Held};
        let (mut server, tx, handle, mut events) = start_watched("[\"PCMA\", \"PCMU\"]");
        register(&mut server).await;
        let (first, first_ok, second) = second_call(&mut server, &tx, None).await;
        let state = shown(&mut events, Some(("3000", Dialing)), Some(("2000", Held))).await;
        let ids: Vec<CallId> = state.calls().map(|c| c.id).collect();
        assert!(ids[0] > ids[1], "{ids:?}");

        // No room for a third, in or out; and there is nothing to answer or to resume.
        let mut third = first.clone();
        third.set("Via", "SIP/2.0/TLS 10.0.0.1;branch=z9hG4bK-third");
        third.set("Call-ID", "call-third");
        server.send(&third).await;
        assert_eq!(server.recv().await.status(), Some(486));
        for command in [Command::Call("4000".into()), Command::Answer, Command::Resume] {
            tx.send(command).await.unwrap();
        }
        answer_second(&mut server, &second).await;
        shown(&mut events, Some(("3000", Active)), Some(("2000", Held))).await;

        // The first call is still looked after: it stays on hold when its peer makes an offer.
        let mut offer = first.clone();
        offer.set("Via", "SIP/2.0/TLS 10.0.0.1;branch=z9hG4bK-c2");
        offer.set("To", first_ok.header("To").unwrap());
        offer.set("CSeq", "2 INVITE");
        server.send(&offer).await;
        let answer = server.recv().await;
        assert_eq!((answer.status(), answer.call_id(), direction_of(&answer)), (Some(200), "call-x", Direction::SendOnly));

        // Commands are about the call that is not on hold. Without it the first is left.
        tx.send(Command::Hangup).await.unwrap();
        let bye = server.recv().await;
        assert_eq!((bye.method(), bye.call_id()), (Some("BYE"), second.call_id()));
        assert_eq!(bye.uri(), Some("sip:3000@10.0.0.1:5061;transport=TLS"));
        server.reply(&bye, 200, None).await;
        let state = shown(&mut events, Some(("2000", Held)), None).await;
        assert_eq!(state.call.unwrap().id, ids[1]);
        tx.send(Command::Resume).await.unwrap();
        let resume = server.recv().await;
        assert_eq!((resume.call_id(), direction_of(&resume)), ("call-x", Direction::SendRecv));
        accept_reinvite(&mut server, &resume, "sendrecv", None).await;
        shown(&mut events, Some(("2000", Active)), None).await;

        // The telephone system may give the call another partner.
        tx.send(Command::Partner("Dave (2002)".into())).await.unwrap();
        shown(&mut events, Some(("2002", Active)), None).await;

        // A second call needs the first to be on hold.
        tx.send(Command::Call("3000".into())).await.unwrap();
        tx.send(Command::Hangup).await.unwrap();
        let bye = server.recv().await;
        assert_eq!((bye.method(), bye.call_id()), (Some("BYE"), "call-x"));
        server.reply(&bye, 200, None).await;
        quit(&mut server, tx, handle).await;
    }

    #[tokio::test]
    async fn either_of_two_calls_can_end_first() {
        use CallPhase::{Active, Held};
        let (mut server, tx, handle, mut events) = start_watched("[\"PCMA\", \"PCMU\"]");
        register(&mut server).await;
        // The number is busy: the call on hold is not touched.
        let (_, ok, second) = second_call(&mut server, &tx, None).await;
        server.reply(&second, 486, Some("x3")).await;
        assert_eq!(server.recv().await.method(), Some("ACK"));
        shown(&mut events, Some(("2000", Held)), None).await;

        // The caller on hold gives up: the second call goes on alone.
        tx.send(Command::Call("3000".into())).await.unwrap();
        let second = server.recv().await;
        answer_second(&mut server, &second).await;
        let mut bye = Message::request("BYE", CONTACT_URI);
        bye.add("Via", "SIP/2.0/TLS 10.0.0.1;branch=z9hG4bK-b1");
        bye.add("From", ok.header("From").unwrap());
        bye.add("To", ok.header("To").unwrap());
        bye.add("Call-ID", "call-x");
        bye.add("CSeq", "2 BYE");
        server.send(&bye).await;
        assert_eq!(server.recv().await.cseq(), Some((2, "BYE")));
        shown(&mut events, Some(("3000", Active)), None).await;
        tx.send(Command::Hangup).await.unwrap();
        let bye = server.recv().await;
        assert_eq!((bye.method(), bye.call_id()), (Some("BYE"), second.call_id()));
        server.reply(&bye, 200, None).await;
        quit(&mut server, tx, handle).await;
    }

    #[tokio::test]
    async fn a_call_on_hold_is_refreshed_and_ended_with_the_program() {
        let (mut server, tx, handle) = start();
        register(&mut server).await;
        let (_, _, second) = second_call(&mut server, &tx, Some("4;refresher=uac")).await;
        answer_second(&mut server, &second).await;
        // Only the first call has a timer, and it is the one that is refreshed.
        let refresh = server.recv().await;
        assert_eq!((refresh.method(), refresh.call_id(), direction_of(&refresh)), (Some("INVITE"), "call-x", Direction::SendOnly));
        accept_reinvite(&mut server, &refresh, "recvonly", Some("1800;refresher=uac")).await;

        tx.send(Command::Quit).await.unwrap();
        for call_id in ["call-x", second.call_id()] {
            let bye = server.recv().await;
            assert_eq!((bye.method(), bye.call_id()), (Some("BYE"), call_id));
        }
        sign_off(&mut server).await;
        timeout(Duration::from_secs(5), handle).await.expect("UA did not stop").unwrap().unwrap();
    }

    #[tokio::test]
    async fn refreshes_session_and_ends_call_nobody_refreshes() {
        let (mut server, tx, handle) = start();
        register(&mut server).await;
        // The caller wants the called side (us) to refresh every 4 seconds.
        let (_, ok) = incoming_call(&mut server, &tx, Some("4;Refresher=uas")).await;
        assert_eq!(ok.header("Session-Expires"), Some("4;refresher=uas"));
        assert!(ok.has_token("Supported", "timer"));

        let started = std::time::Instant::now();
        let refresh = server.recv().await;
        let waited = started.elapsed();
        assert!(waited >= Duration::from_millis(1500) && waited < Duration::from_millis(3500), "refresh after {waited:?}");
        assert_eq!(refresh.method(), Some("INVITE"));
        assert_eq!(refresh.header("Session-Expires"), Some("4;refresher=uac"));
        assert_eq!(direction_of(&refresh), Direction::SendRecv);
        // From now on the peer promises to refresh, but never does.
        accept_reinvite(&mut server, &refresh, "sendrecv", Some("4;refresher=uas")).await;
        let bye = server.recv().await;
        assert_eq!(bye.method(), Some("BYE"));
        assert!(started.elapsed() >= Duration::from_millis(4000));
        server.reply(&bye, 200, None).await;
        quit(&mut server, tx, handle).await;
    }

    #[tokio::test]
    async fn outgoing_call_announces_and_runs_session_timer() {
        let (mut server, tx, handle) = start();
        register(&mut server).await;
        tx.send(Command::Call("2000".into())).await.unwrap();
        let invite = server.recv().await;
        assert_eq!(invite.header("Session-Expires"), Some("1800"));
        assert_eq!(invite.header("Min-SE"), Some("90"));
        assert!(invite.has_token("Supported", "timer") && invite.has_token("Supported", "100rel"));
        let mut ok = Message::response_to(&invite, 200, "OK", Some("peer9"));
        ok.add("Contact", "<sip:2000@10.0.0.1:5061;transport=TLS>");
        ok.add("Require", "timer");
        ok.add("Session-Expires", "2;refresher=uac");
        ok.set_body("application/sdp", format!("{PEER_SDP}a=sendrecv\r\n"));
        server.send(&ok).await;
        assert_eq!(server.recv().await.method(), Some("ACK"));
        // We are the refresher: a new offer after half the interval.
        let refresh = server.recv().await;
        assert_eq!(refresh.method(), Some("INVITE"));
        assert_eq!(refresh.header("Session-Expires"), Some("2;refresher=uac"));
        assert_eq!(tag_of(refresh.header("To").unwrap()), Some("peer9"));
        // A refresh by UPDATE from the peer is accepted as well.
        accept_reinvite(&mut server, &refresh, "sendrecv", Some("1800;refresher=uac")).await;
        let mut update = Message::request("UPDATE", CONTACT_URI);
        update.add("Via", "SIP/2.0/TLS 10.0.0.1;branch=z9hG4bK-u1");
        update.add("From", ok.header("To").unwrap());
        update.add("To", ok.header("From").unwrap());
        update.add("Call-ID", invite.call_id());
        update.add("CSeq", "1 UPDATE");
        update.add("Session-Expires", "600;refresher=uac");
        server.send(&update).await;
        let rsp = server.recv().await;
        assert_eq!((rsp.status(), rsp.header("Session-Expires")), (Some(200), Some("600;refresher=uac")));
        tx.send(Command::Hangup).await.unwrap();
        let bye = server.recv().await;
        assert_eq!(bye.method(), Some("BYE"));
        server.reply(&bye, 200, None).await;
        quit(&mut server, tx, handle).await;
    }

    /// Hold and retrieve as the PBX does them when the user holds via the server (CTI):
    /// an offer with `inactive`, later an INVITE without SDP that we answer with an offer.
    #[tokio::test]
    async fn follows_hold_and_retrieve_by_pbx() {
        let (mut server, tx, handle) = start();
        register(&mut server).await;
        let (invite, ok) = incoming_call(&mut server, &tx, None).await;
        let first = AudioSdp::parse(ok.body_str()).unwrap();

        let mut hold = invite.clone();
        hold.set("Via", "SIP/2.0/TLS 10.0.0.1;branch=z9hG4bK-h1");
        hold.set("To", ok.header("To").unwrap());
        hold.set("CSeq", "2 INVITE");
        hold.add("Session-Expires", "1800;Refresher=uas");
        hold.set_body("application/sdp", format!("{PEER_SDP}a=inactive\r\n"));
        server.send(&hold).await;
        let rsp = server.recv().await;
        assert_eq!((rsp.status(), direction_of(&rsp)), (Some(200), Direction::Inactive));
        assert_eq!(rsp.header("Session-Expires"), Some("1800;refresher=uas"));

        let mut retrieve = Message::request("INVITE", CONTACT_URI);
        retrieve.add("Via", "SIP/2.0/TLS 10.0.0.1;branch=z9hG4bK-h2");
        retrieve.add("Contact", "<sip:2000@10.0.0.1:5061;transport=TLS>");
        retrieve.add("From", ok.header("From").unwrap());
        retrieve.add("To", ok.header("To").unwrap());
        retrieve.add("Call-ID", "call-x");
        retrieve.add("CSeq", "3 INVITE");
        retrieve.add("Session-Expires", "1800;Refresher=uas");
        server.send(&retrieve).await;
        let rsp = server.recv().await;
        assert_eq!((rsp.status(), rsp.cseq()), (Some(200), Some((3, "INVITE"))));
        let offer = AudioSdp::parse(rsp.body_str()).unwrap();
        assert_eq!(offer.direction, Direction::SendRecv);
        assert_eq!(offer.codecs.iter().map(|c| c.pt).collect::<Vec<_>>(), vec![8, 0, 101]);
        assert_eq!((offer.port, offer.session_id), (first.port, first.session_id));
        assert_eq!(offer.session_version, first.session_version + 2);

        // The answer arrives in the ACK; afterwards the call works as before.
        let mut ack = Message::request("ACK", CONTACT_URI);
        ack.add("Via", "SIP/2.0/TLS 10.0.0.1;branch=z9hG4bK-h3");
        ack.add("From", ok.header("From").unwrap());
        ack.add("To", ok.header("To").unwrap());
        ack.add("Call-ID", "call-x");
        ack.add("CSeq", "3 ACK");
        ack.set_body("application/sdp", format!("{PEER_SDP}a=sendrecv\r\n"));
        server.send(&ack).await;
        tx.send(Command::Hold).await.unwrap();
        let our_hold = server.recv().await;
        assert_eq!((our_hold.method(), direction_of(&our_hold)), (Some("INVITE"), Direction::SendOnly));
        assert_eq!(AudioSdp::parse(our_hold.body_str()).unwrap().session_version, first.session_version + 3);
        accept_reinvite(&mut server, &our_hold, "recvonly", None).await;
        tx.send(Command::Hangup).await.unwrap();
        let bye = server.recv().await;
        assert_eq!(bye.method(), Some("BYE"));
        server.reply(&bye, 200, None).await;
        quit(&mut server, tx, handle).await;
    }

    /// Codecs chosen while running apply to the next offer; unknown names and an empty list
    /// change nothing.
    #[tokio::test]
    async fn changes_codecs_while_running() {
        let (mut server, tx, handle) = start();
        register(&mut server).await;
        tx.send(Command::SetCodecs(vec!["PCMU".into(), "G729".into(), "opus".into()])).await.unwrap();
        tx.send(Command::SetCodecs(Vec::new())).await.unwrap();
        tx.send(Command::Call("2000".into())).await.unwrap();
        let invite = server.recv().await;
        let offer = AudioSdp::parse(invite.body_str()).unwrap();
        assert_eq!(offer.codecs.iter().map(|c| c.pt).collect::<Vec<_>>(), vec![0, 124, 101]);
        server.reply(&invite, 486, None).await;
        assert_eq!(server.recv().await.method(), Some("ACK"));
        quit(&mut server, tx, handle).await;
    }

    /// With Opus first in the codec list it is offered first and taken when the peer offers it,
    /// and a later offer without Opus switches the call back to G.711.
    #[tokio::test]
    async fn negotiates_opus() {
        const OPUS_OFFER: &str = "v=0\r\no=- 5 5 IN IP4 127.0.0.1\r\ns=NSTREAMING\r\nc=IN IP4 127.0.0.1\r\nt=0 0\r\nm=audio 20184 RTP/AVP 124 8 0 101\r\n\
b=AS:128\r\na=rtpmap:124 opus/48000/2\r\na=fmtp:124 maxaveragebitrate=16000;maxplaybackrate=16000;stereo=0;useinbandfec=1\r\n\
a=rtpmap:8 PCMA/8000\r\na=rtpmap:0 PCMU/8000\r\na=rtpmap:101 telephone-event/8000\r\na=fmtp:101 0-15\r\na=ptime:20\r\na=sendrecv\r\n";
        let (mut server, tx, handle) = start_with("[\"opus\", \"G722\", \"PCMA\", \"PCMU\"]");
        register(&mut server).await;

        tx.send(Command::Call("2000".into())).await.unwrap();
        let invite = server.recv().await;
        let offer = AudioSdp::parse(invite.body_str()).unwrap();
        assert_eq!(offer.codecs.iter().map(|c| c.pt).collect::<Vec<_>>(), vec![124, 9, 8, 0, 101]);
        assert_eq!(offer.codecs[0], Codec::opus(124, OPUS_FMTP));
        let mut ok = Message::response_to(&invite, 200, "OK", Some("peer5"));
        ok.add("Contact", "<sip:2000@10.0.0.1:5061;transport=TLS>");
        ok.set_body("application/sdp", OPUS_OFFER.replace(" 124 8 0 101", " 124 101"));
        server.send(&ok).await;
        assert_eq!(server.recv().await.method(), Some("ACK"));

        // The peer renegotiates and offers Opus among others: Opus stays.
        let mut re = Message::request("INVITE", CONTACT_URI);
        re.add("Via", "SIP/2.0/TLS 10.0.0.1;branch=z9hG4bK-o1");
        re.add("Contact", "<sip:2000@10.0.0.1:5061;transport=TLS>");
        re.add("From", ok.header("To").unwrap());
        re.add("To", ok.header("From").unwrap());
        re.add("Call-ID", invite.call_id());
        re.add("CSeq", "1 INVITE");
        re.set_body("application/sdp", OPUS_OFFER);
        server.send(&re).await;
        let rsp = server.recv().await;
        let answer = AudioSdp::parse(rsp.body_str()).unwrap();
        assert_eq!(answer.codecs.iter().map(|c| c.pt).collect::<Vec<_>>(), vec![124, 101]);
        assert_eq!(answer.codecs[0].fmtp.as_deref(), Some("maxaveragebitrate=16000;maxplaybackrate=16000;stereo=0;useinbandfec=1"));
        assert_eq!((answer.codecs[0].rate, answer.codecs[0].channels), (48000, 2));

        // An offer without Opus (e.g. after a transfer to a plain phone) falls back to G.711.
        re.set("Via", "SIP/2.0/TLS 10.0.0.1;branch=z9hG4bK-o2");
        re.set("CSeq", "2 INVITE");
        re.set_body("application/sdp", format!("{PEER_SDP}a=sendrecv\r\n"));
        server.send(&re).await;
        let rsp = server.recv().await;
        assert_eq!(AudioSdp::parse(rsp.body_str()).unwrap().codecs.iter().map(|c| c.pt).collect::<Vec<_>>(), vec![8, 101]);

        tx.send(Command::Hangup).await.unwrap();
        let bye = server.recv().await;
        assert_eq!(bye.method(), Some("BYE"));
        server.reply(&bye, 200, None).await;
        quit(&mut server, tx, handle).await;
    }

    /// An account that is not a hotdesk account: no hotdesk subscription, neither after
    /// registering nor when signing off.
    #[tokio::test]
    async fn skips_hotdesk_for_ordinary_accounts() {
        let (mut server, tx, handle) = start();
        let first = server.recv().await;
        let mut challenge = Message::response_to(&first, 401, "Unauthorized", Some("srv1"));
        challenge.add("WWW-Authenticate", "Digest nonce=\"n1\",algorithm=MD5,realm=\"mbg\",qop=\"auth,auth-int\"");
        server.send(&challenge).await;
        let second = server.recv().await;
        let mut ok = Message::response_to(&second, 200, "OK", Some("srv2"));
        ok.add("Contact", format!("<{CONTACT_URI}>;expires=240"));
        server.send(&ok).await;
        // Messages are handled in order, so the answer to this OPTIONS shows that the
        // registration has been processed - and that no SUBSCRIBE came in between.
        let mut ping = Message::request("OPTIONS", CONTACT_URI);
        ping.add("Via", "SIP/2.0/TLS 10.0.0.1;branch=z9hG4bK-opt");
        ping.add("From", "<sip:pbx@10.0.0.1>;tag=o1");
        ping.add("To", format!("<{CONTACT_URI}>"));
        ping.add("Call-ID", "options-1");
        ping.add("CSeq", "1 OPTIONS");
        server.send(&ping).await;
        assert_eq!(server.recv().await.cseq(), Some((1, "OPTIONS")));

        // The next thing the UA sends is the call, not a SUBSCRIBE.
        tx.send(Command::Call("2000".into())).await.unwrap();
        let invite = server.recv().await;
        assert_eq!(invite.method(), Some("INVITE"));
        tx.send(Command::Hangup).await.unwrap();
        let cancel = server.recv().await;
        assert_eq!(cancel.method(), Some("CANCEL"));
        server.reply(&cancel, 200, None).await;
        server.reply(&invite, 487, Some("x")).await;
        assert_eq!(server.recv().await.method(), Some("ACK"));

        tx.send(Command::Quit).await.unwrap();
        let unreg = server.recv().await;
        assert_eq!(unreg.method(), Some("REGISTER"));
        assert!(unreg.header("Contact").unwrap().ends_with(";expires=0"));
        server.reply(&unreg, 200, None).await;
        timeout(Duration::from_secs(5), handle).await.expect("UA did not stop").unwrap().unwrap();
    }

    // ----- clusters ---------------------------------------------------------------------

    /// Two servers as DNS names them, `a` to be preferred. The clock of these tests runs
    /// ahead whenever everybody waits, so minutes pass at once.
    struct Cluster {
        /// Which servers can be reached.
        up: std::sync::Arc<std::sync::Mutex<[bool; 2]>>,
        connections: mpsc::UnboundedReceiver<(usize, Server)>,
        tx: mpsc::Sender<Command>,
        handle: JoinHandle<Result<End>>,
        _log: mpsc::UnboundedReceiver<Event>,
    }

    impl Cluster {
        fn start(up: [bool; 2]) -> Cluster {
            let up = std::sync::Arc::new(std::sync::Mutex::new(up));
            let (connected, connections) = mpsc::unbounded_channel();
            let (tx, mut rx) = mpsc::channel(8);
            let (events, _log) = mpsc::unbounded_channel();
            let reachable = up.clone();
            let open: Open<DuplexStream> = Box::new(move |server| {
                let index = if server.host == "a" { 0 } else { 1 };
                let (reachable, connected) = (reachable.clone(), connected.clone());
                Box::pin(async move {
                    if !reachable.lock().unwrap()[index] {
                        return Err(anyhow!("unreachable"));
                    }
                    let (client, stream) = tokio::io::duplex(65536);
                    let _ = connected.send((index, Server { stream, framer: Framer::new() }));
                    Ok((client, "10.0.0.5:50000".parse().unwrap()))
                })
            });
            let handle = tokio::spawn(async move {
                let servers = [Target { host: "a".into(), port: 5061, priority: 1, weight: 100 }, Target { host: "b".into(), port: 5061, priority: 2, weight: 100 }];
                run_on(&servers, Some(WATCH), open, &config("[\"PCMA\"]"), PASSWORD, false, None, &events, &mut rx).await
            });
            Cluster { up, connections, tx, handle, _log }
        }

        fn set(&self, index: usize, up: bool) {
            self.up.lock().unwrap()[index] = up;
        }

        /// The next connection the UA opens, which has to be to this server.
        async fn connection(&mut self, index: usize, within: u64) -> Server {
            let (to, server) = timeout(Duration::from_secs(within), self.connections.recv()).await.expect("no connection").unwrap();
            assert_eq!(to, index);
            server
        }

        /// Answers the UA at one server until it opens a connection to the first one.
        async fn leaves(&mut self, server: &mut Server) -> Server {
            loop {
                tokio::select! {
                    // The sign-off may be there already, too; that is left to the test.
                    biased;
                    found = self.connections.recv() => {
                        let (to, better) = found.unwrap();
                        assert_eq!(to, 0);
                        return better;
                    }
                    m = server.recv_within(5000) => accept(server, &m.expect("no message from UA")).await,
                }
            }
        }

        /// Whether the UA leaves things as they are for so long, while the server answers.
        async fn stays(&mut self, server: &mut Server, secs: u64) -> Vec<String> {
            let mut asked = Vec::new();
            let end = Instant::now() + Duration::from_secs(secs);
            while Instant::now() < end {
                let Some(m) = server.recv_within((end - Instant::now()).as_secs().max(1)).await else { break };
                asked.push(m.method().expect("a request").to_string());
                accept(server, &m).await;
            }
            assert!(self.connections.try_recv().is_err(), "the UA looks for another server");
            asked
        }
    }

    /// Answers a request the way a telephone system with a standby does.
    async fn accept(server: &mut Server, req: &Message) {
        let mut ok = Message::response_to(req, 200, "OK", Some("s"));
        if req.method() == Some("REGISTER") {
            ok.add("Contact", req.header("Contact").unwrap().to_string());
            ok.add("P-Alternate-Server", "<sip:a:5061;transport=tls>;state=active;ping-interval=60,<sip:b:5061;transport=tls>;state=inactive;ping-interval=60");
        }
        server.send(&ok).await;
    }

    async fn accept_register(server: &mut Server) {
        let register = server.recv().await;
        assert_eq!(register.method(), Some("REGISTER"));
        assert!(register.header("Contact").unwrap().ends_with(";expires=300"), "asks for the short lifetime");
        accept(server, &register).await;
    }

    #[tokio::test(start_paused = true)]
    async fn stays_with_the_first_server_while_it_answers() {
        let mut cluster = Cluster::start([true, true]);
        let mut a = cluster.connection(0, 1).await;
        accept_register(&mut a).await;
        let asked = cluster.stays(&mut a, 1000).await;
        let count = |method: &str| asked.iter().filter(|m| *m == method).count();
        assert!(count("OPTIONS") >= 10 && count("REGISTER") == 6, "{asked:?}");
        cluster.tx.send(Command::Quit).await.unwrap();
        let sign_off = a.recv().await;
        assert_eq!(sign_off.method(), Some("REGISTER"));
        accept(&mut a, &sign_off).await;
        assert_eq!(cluster.handle.await.unwrap().unwrap(), End::Quit);
    }

    #[tokio::test(start_paused = true)]
    async fn goes_to_the_next_server_if_one_refuses_or_is_silent() {
        for code in [None, Some(503), Some(500), Some(302), Some(408)] {
            let mut cluster = Cluster::start([true, true]);
            let mut a = cluster.connection(0, 1).await;
            let register = a.recv().await;
            if let Some(code) = code {
                a.reply(&register, code, Some("s")).await;
            }
            let mut b = cluster.connection(1, 11).await;
            accept_register(&mut b).await;
        }
        // Wrong credentials are wrong everywhere.
        let mut cluster = Cluster::start([true, true]);
        let mut a = cluster.connection(0, 1).await;
        let register = a.recv().await;
        a.reply(&register, 403, Some("s")).await;
        assert!(timeout(Duration::from_secs(50), cluster.connections.recv()).await.is_err());
        // A server that closes the connection right away is of no use either.
        let mut cluster = Cluster::start([true, true]);
        drop(cluster.connection(0, 1).await);
        accept_register(&mut cluster.connection(1, 1).await).await;
    }

    #[tokio::test(start_paused = true)]
    async fn fails_if_no_server_is_of_use() {
        let cluster = Cluster::start([false, false]);
        let error = cluster.handle.await.unwrap().unwrap_err().to_string();
        assert!(error.contains("a:5061") && error.contains("b:5061"), "{error}");
        // The last one falling silent ends the attempt; whoever runs the UA starts over.
        let mut cluster = Cluster::start([false, true]);
        let mut b = cluster.connection(1, 1).await;
        accept_register(&mut b).await;
        assert!(timeout(Duration::from_secs(90), cluster.handle).await.expect("noticed in time").unwrap().is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn notices_that_a_server_died_silently() {
        let mut cluster = Cluster::start([true, true]);
        let mut a = cluster.connection(0, 1).await;
        accept_register(&mut a).await;
        cluster.set(0, false);
        // Asked after a minute, asked again, and then left.
        let mut b = cluster.connection(1, 85).await;
        accept_register(&mut b).await;
        assert_eq!(a.recv().await.method(), Some("OPTIONS"));
        assert_eq!(a.recv().await.method(), Some("REGISTER"));
    }

    #[tokio::test(start_paused = true)]
    async fn keeps_a_server_that_ignores_pings() {
        let mut cluster = Cluster::start([true, true]);
        let mut a = cluster.connection(0, 1).await;
        accept_register(&mut a).await;
        assert_eq!(a.recv_within(61).await.unwrap().method(), Some("OPTIONS"));
        let register = a.recv_within(11).await.unwrap();
        assert_eq!(register.method(), Some("REGISTER"));
        accept(&mut a, &register).await;
        let asked = cluster.stays(&mut a, 1000).await;
        assert!(asked.len() == 6 && asked.iter().all(|m| m == "REGISTER"), "not asked again: {asked:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn returns_to_the_better_server() {
        let mut cluster = Cluster::start([false, true]);
        let mut b = cluster.connection(1, 1).await;
        accept_register(&mut b).await;
        cluster.stays(&mut b, 400).await;
        cluster.set(0, true);
        // Signs off at one, then registers at the other on the connection it opened for the test.
        let mut a = cluster.leaves(&mut b).await;
        let bye = b.recv().await;
        assert!(bye.method() == Some("REGISTER") && bye.header("Contact").unwrap().ends_with(";expires=0"));
        accept(&mut b, &bye).await;
        accept_register(&mut a).await;
        cluster.stays(&mut a, 1000).await;
    }

    #[tokio::test(start_paused = true)]
    async fn waits_longer_if_the_better_server_is_not_ready() {
        let mut cluster = Cluster::start([true, true]);
        let mut waits = Vec::new();
        let mut a = cluster.connection(0, 1).await;
        for _ in 0..3 {
            let register = a.recv().await;
            a.reply(&register, 503, None).await;
            let mut b = cluster.connection(1, 1).await;
            accept_register(&mut b).await;
            let since = Instant::now();
            a = cluster.leaves(&mut b).await;
            waits.push(since.elapsed().as_secs());
            let sign_off = b.recv().await;
            assert_eq!(sign_off.method(), Some("REGISTER"));
            accept(&mut b, &sign_off).await;
        }
        assert_eq!(waits, [149, 299, 598]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_call_is_not_cut_off_by_the_watch() {
        let mut cluster = Cluster::start([false, true]);
        let mut b = cluster.connection(1, 1).await;
        accept_register(&mut b).await;
        let (invite, _) = incoming_call(&mut b, &cluster.tx, None).await;
        cluster.set(0, true);
        // Neither pings nor a change to the better server, only the registration goes on. That
        // the server does not answer it has no consequences yet.
        for _ in 0..5 {
            assert_eq!(b.recv_within(151).await.unwrap().method(), Some("REGISTER"));
        }
        assert!(cluster.connections.try_recv().is_err());
        let mut bye = Message::request("BYE", CONTACT_URI);
        bye.add("Via", "SIP/2.0/TLS 10.0.0.1;branch=z9hG4bK-b1");
        for header in ["To", "From", "Call-ID"] {
            bye.add(header, invite.header(header).unwrap().to_string());
        }
        bye.add("CSeq", "2 BYE");
        b.send(&bye).await;
        // Now it counts, and the start over finds the better server.
        assert!(timeout(Duration::from_secs(15), cluster.handle).await.expect("ends after the call").unwrap().is_err());
    }

    #[test]
    fn reads_the_ping_interval() {
        let answer = |value: &str| {
            let mut m = Message::response_to(&Message::request("REGISTER", "sip:x"), 200, "OK", None);
            m.add("P-Alternate-Server", value);
            ping_interval(&m).map(|d| d.as_secs())
        };
        assert_eq!(answer("<sip:10.0.0.1:5061;transport=tls>;state=active;ping-interval=60,<sip:10.0.0.2:5061>;state=inactive;ping-interval=90"), Some(60));
        assert_eq!((answer("<sip:a>;ping-interval=1"), answer("<sip:a>;ping-interval="), answer("<sip:a>")), (Some(15), None, None));
    }
}
