//! Several servers that stand in for each other.

use anyhow::anyhow;

use super::*;
use crate::dns::Target;
use crate::ua::connect::{run_on, Open, WATCH};
use crate::ua::register::ping_interval;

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
