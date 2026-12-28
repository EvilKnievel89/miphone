//! What the server asks of us: calls that come in and what happens to them, and who the call
//! is with.

use anyhow::Result;
use misip::message::{display_name_of, tag_of, uri_of, user_of_uri, Message};
use misip::random_hex;
use misip::sdp::{AudioSdp, Direction};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::time::{Duration, Instant};

use super::call::{number_in, peer_label, Call};
use super::negotiation::{apply_remote_answer, sdp_of, trace_no_codec, trace_sdp, update_media, SdpStep};
use super::send::ALLOW;
use super::session::accept_session_timer;
use super::Ua;
use crate::wsp::CallNotice;

/// How long a notice about a call waits for the call itself. Normally the call is first.
const NOTICE_LIFE: Duration = Duration::from_secs(2);

impl<S: AsyncRead + AsyncWrite> Ua<'_, S> {
    pub(super) async fn on_request(&mut self, req: Message) -> Result<()> {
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
    pub(super) fn on_notice(&mut self, notice: CallNotice, own_phone: bool) {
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
}
