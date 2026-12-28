//! A call and what is known about it.

use std::sync::atomic::{AtomicU64, Ordering};

use misip::message::Message;
use misip::sdp::{AudioSdp, Codec};

use super::session::SessionTimer;
use super::CallId;
use crate::media::Media;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CallState {
    /// Incoming call is ringing here, or our INVITE is waiting for a final response.
    Ringing,
    /// We sent CANCEL and wait for the final response to the INVITE.
    Cancelling,
    Established,
}

pub(super) struct Call {
    pub(super) id: CallId,
    pub(super) call_id: String,
    pub(super) incoming: bool,
    pub(super) state: CallState,
    /// Our From/To header value including tag.
    pub(super) local: String,
    /// The peer's From/To header value (tag is added once known).
    pub(super) remote: String,
    pub(super) local_tag: String,
    /// Request-URI for requests inside the dialog.
    pub(super) target: String,
    pub(super) routes: Vec<String>,
    /// Incoming: the peer's INVITE. Outgoing: our most recent INVITE.
    pub(super) invite: Message,
    pub(super) media: Option<Media>,
    pub(super) sdp_id: u64,
    pub(super) sdp_version: u64,
    pub(super) peer: String,
    /// Name of the queue the call comes from.
    pub(super) queue: Option<String>,
    /// Numbers of what the call came through, once the caller took their place in `peer`.
    pub(super) passed_on_by: Vec<String>,
    pub(super) ringing_reported: bool,
    /// Our last SDP, the basis for offers we make inside the dialog.
    pub(super) local_sdp: Option<AudioSdp>,
    /// The peer's last SDP and the negotiated codec, to (re)configure the audio path.
    pub(super) remote_sdp: Option<AudioSdp>,
    pub(super) codec: Option<Codec>,
    pub(super) dtmf_pt: Option<u8>,
    /// Our re-INVITE that is waiting for its final response.
    pub(super) reinvite: Option<Message>,
    /// Hold as requested by the user, and as confirmed by the peer.
    pub(super) held: bool,
    pub(super) held_confirmed: bool,
    pub(super) muted: bool,
    /// Number to transfer to once the hold is confirmed.
    pub(super) transfer_to: Option<String>,
    pub(super) session: Option<SessionTimer>,
}

impl Call {
    pub(super) fn new(call_id: String, incoming: bool, local: String, remote: String, local_tag: String, target: String, invite: Message, peer: String) -> Call {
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

    pub(super) fn established(&self) -> bool {
        self.state == CallState::Established
    }

    /// An incoming call that waits to be answered.
    pub(super) fn rings_here(&self) -> bool {
        self.incoming && self.state == CallState::Ringing
    }
}

/// How a call names its peer: `Name (number)`, or the number alone.
pub(super) fn peer_label(name: Option<&str>, number: &str) -> String {
    match name {
        Some(name) => format!("{name} ({number})"),
        None => number.to_string(),
    }
}

/// The number in a label made by [`peer_label`].
pub(super) fn number_in(peer: &str) -> &str {
    peer.rsplit(" (").next().unwrap_or(peer).trim_end_matches(')')
}
