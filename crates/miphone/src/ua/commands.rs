//! What the user wants: calls, answers, holds, transfers, hangs up.

use anyhow::{Context, Result};
use misip::message::Message;
use misip::random_hex;
use misip::sdp::AudioSdp;
use tokio::io::{AsyncRead, AsyncWrite};

use super::call::{Call, CallState};
use super::negotiation::{refresh_media, trace_no_codec, trace_sdp, update_media, SdpStep};
use super::send::{Pending, ALLOW};
use super::session::accept_session_timer;
use super::{dialable, Command, Ua};
use crate::media::{AudioCodec, Media};
use crate::{tr, trf};

/// How many calls there can be at a time.
pub(super) const MAX_CALLS: usize = 2;

impl<S: AsyncRead + AsyncWrite> Ua<'_, S> {
    pub(super) async fn on_command(&mut self, cmd: Command) -> Result<()> {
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
    pub(super) async fn end_call(&mut self, mut call: Call) -> Result<()> {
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
}
