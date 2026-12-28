//! What the server answers to our requests.

use anyhow::Result;
use misip::digest::{Challenge, Session};
use misip::message::{display_name_of, tag_of, uri_of, Message};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::time::Duration;

use super::call::{number_in, peer_label, Call, CallState};
use super::negotiation::{apply_remote_answer, refresh_media, sdp_of};
use super::register::{Awaited, Subscription};
use super::send::Pending;
use super::session::session_from_response;
use super::Ua;
use crate::ringtone::{Ringer, Signal};
use crate::{tr, trf};

/// How long the busy tone sounds after a call to a busy number.
const BUSY_TONE: Duration = Duration::from_secs(4);

impl<S: AsyncRead + AsyncWrite> Ua<'_, S> {
    pub(super) async fn on_response(&mut self, rsp: Message) -> Result<()> {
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
}

pub(super) fn reason(rsp: &Message) -> &str {
    match &rsp.start {
        misip::message::StartLine::Response { reason, .. } => reason,
        _ => "",
    }
}
