//! The connection to the server: opens it, goes on to another server of a cluster and back,
//! and hands on what comes in.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::pin::Pin;

use anyhow::{anyhow, Context, Result};
use misip::message::{Framer, Message};
use misip::random_hex;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::time::{sleep_until, timeout, Duration, Instant};
use tokio_native_tls::{TlsConnector, TlsStream};

use super::register::Subscription;
use super::{Command, End, Event, Snapshot, Ua, FAR};
use crate::config::SipConfig;
use crate::dns::Target;
use crate::media::AudioSettings;
use crate::{tr, trf};

/// How soon to try again what has to wait for the end of a call.
const AFTER_CALL: Duration = Duration::from_secs(10);

/// How the servers of a cluster are looked after.
#[derive(Clone, Copy)]
pub(super) struct Watch {
    /// How long a server may take to answer before it counts as failed.
    pub(super) answer: Duration,
    /// How often a silent server is asked for a sign of life, unless it names an interval itself.
    pub(super) ping: Duration,
    /// How often a better server is looked for, while connected to one that only stands in.
    /// Not quite the time after which the registration is renewed, so that the two do not meet.
    pub(super) switchback: Duration,
}

pub(super) const WATCH: Watch = Watch { answer: Duration::from_secs(10), ping: Duration::from_secs(60), switchback: Duration::from_millis(149_500) };

/// The longest wait for a better server that accepts connections but turned us away again and again.
const MAX_SWITCHBACK: Duration = Duration::from_secs(40 * 60);

/// Lifetime of the registration at servers found via DNS, as the Mitel client asks for it.
const CLUSTER_EXPIRES: u32 = 300;

/// How long opening a connection and its TLS handshake may take, each.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);

type Opening<S> = Pin<Box<dyn Future<Output = Result<(S, SocketAddr)>> + Send>>;
/// Opens a connection to a server; gives it with our own address.
pub(super) type Open<S> = Box<dyn Fn(Target) -> Opening<S> + Send + Sync>;

/// The place of a connection among the servers of a cluster.
pub(super) struct Place<'a, S> {
    /// What the server is called in messages.
    pub(super) name: String,
    /// `None` for a server that stands alone and is not found via DNS.
    pub(super) watch: Option<Watch>,
    /// There is another server to try if this one is of no use.
    pub(super) elsewhere: bool,
    /// The servers to prefer to this one.
    pub(super) better: &'a [Target],
    pub(super) open: Option<&'a Open<S>>,
}

/// How a connection ended, unless it was lost.
pub(super) enum Outcome<S> {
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
pub(super) async fn run_on<S>(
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
pub(super) async fn converse<S>(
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
