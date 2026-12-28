//! Drives the user agent against a scripted server over an in-memory stream.
//! The flows mirror what the Mitel client and the MBG exchange.
//!
//! This file has the server and what several tests need; the tests are in the modules below.

mod calls;
mod cluster;
mod holding;
mod negotiation;
mod registration;

use std::net::SocketAddr;

use anyhow::Result;
use misip::message::{tag_of, uri_of, Framer, Message};
use misip::random_hex;
use misip::sdp::AudioSdp;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::{timeout, Duration, Instant};

use super::connect::{converse, Outcome, Place};
use super::*;
use crate::config::SipConfig;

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
