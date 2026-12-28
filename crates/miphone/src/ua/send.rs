//! Builds and sends messages: who we are in them, and what every one of them carries.

use anyhow::Result;
use misip::message::{escape_user, uri_of, Message};
use misip::random_hex;
use misip::sdp::{Codec, Direction};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};

use super::call::Call;
use super::negotiation::{trace_sdp, SdpStep};
use super::Ua;
use crate::media::AudioCodec;
use crate::tr;

pub(super) const ALLOW: &str = "INVITE, ACK, CANCEL, OPTIONS, BYE, NOTIFY, INFO, UPDATE, PRACK";

pub(super) struct Pending {
    pub(super) msg: Message,
    pub(super) retried: bool,
}

impl<S: AsyncRead + AsyncWrite> Ua<'_, S> {
    // ----- identities -------------------------------------------------------------------

    fn user_escaped(&self) -> String {
        escape_user(&self.cfg.user)
    }

    pub(super) fn registrar(&self) -> String {
        format!("sips:{};transport=tls", self.cfg.host_port())
    }

    /// Address of record as a name-addr.
    pub(super) fn aor(&self) -> String {
        format!("\"{}\" <sips:{}@{};transport=tls>", self.cfg.user, self.user_escaped(), self.cfg.host_port())
    }

    pub(super) fn contact_uri(&self) -> String {
        format!("sips:{}@{};transport=tls", self.user_escaped(), self.local)
    }

    pub(super) fn contact(&self) -> String {
        format!("\"{}\" <{}>", self.cfg.user, self.contact_uri())
    }

    pub(super) fn via(&self) -> String {
        format!("SIP/2.0/TLS {};branch=z9hG4bK{}", self.local, random_hex(17))
    }

    /// Names of the audio codecs we accept; which one an answer takes follows the offer.
    pub(super) fn supported_codecs(&self) -> Vec<&str> {
        self.codecs.iter().map(String::as_str).collect()
    }

    /// The codecs we put into an offer, in the configured order.
    pub(super) fn offer_codecs(&self) -> Vec<Codec> {
        self.codecs.iter().filter_map(|name| AudioCodec::from_name(name)).map(AudioCodec::sdp).collect()
    }

    // ----- sending ----------------------------------------------------------------------

    pub(super) async fn send(&mut self, m: &Message) -> Result<()> {
        if self.verbose {
            dump(">>>", m);
        }
        self.wr.write_all(&m.to_bytes()).await?;
        self.wr.flush().await?;
        Ok(())
    }

    pub(super) fn base_request(&mut self, method: &str, uri: &str, from: &str, to: &str, call_id: &str) -> Message {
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
    pub(super) fn decorate(&mut self, m: &mut Message) {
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
    pub(super) async fn send_request(&mut self, mut m: Message) -> Result<()> {
        self.decorate(&mut m);
        if let Some(branch) = m.branch() {
            self.pending.insert(branch.to_string(), Pending { msg: m.clone(), retried: false });
        }
        self.send(&m).await
    }

    pub(super) fn reply(&self, req: &Message, code: u16, reason: &str, to_tag: Option<&str>) -> Message {
        let mut rsp = Message::response_to(req, code, reason, to_tag);
        rsp.add("Server", self.cfg.user_agent());
        rsp
    }

    pub(super) fn dialog_request(&mut self, call: &Call, method: &str) -> Message {
        let mut m = self.base_request(method, &call.target, &call.local, &call.remote, &call.call_id);
        for r in &call.routes {
            m.add("Route", r.clone());
        }
        m
    }

    /// ACK for a non-2xx final response: same branch as the INVITE (RFC 3261, 17.1.1.3).
    pub(super) async fn ack_failure(&mut self, invite: &Message, rsp: &Message) -> Result<()> {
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

    /// ACK for a 2xx: a new transaction, but with the INVITE's CSeq number.
    pub(super) async fn send_ack(&mut self, call: &Call, cseq: u32) -> Result<()> {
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

    /// Sends a new offer inside the dialog: hold, resume or a session refresh.
    pub(super) async fn send_reinvite(&mut self, call: &mut Call) -> Result<()> {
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
    pub(super) async fn send_refer(&mut self, call: &Call, number: &str) -> Result<()> {
        let mut refer = self.dialog_request(call, "REFER");
        refer.add("Refer-To", format!("<sips:{}@{}>", number, self.cfg.host_port()));
        refer.add("Referred-By", format!("<{}>", uri_of(&self.aor())));
        refer.add("Contact", self.contact());
        self.send_request(refer).await
    }
}

/// Prints a message for `--verbose`, hiding credentials.
pub(super) fn dump(prefix: &str, m: &Message) {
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
