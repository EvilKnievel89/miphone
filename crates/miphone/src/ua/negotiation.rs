//! What offer and answer (SDP) mean for the sound of a call.

use std::net::SocketAddr;

use misip::message::Message;
use misip::sdp::AudioSdp;

use super::call::Call;
use crate::media::{AudioCodec, MediaConfig};
use crate::{tr, trf};

/// The SDP body of a message, if it has one. Other bodies and empty ones are not session descriptions.
pub(super) fn sdp_of(m: &Message) -> Option<&str> {
    let is_sdp = m.header("Content-Type").is_some_and(|c| c.trim().to_ascii_lowercase().starts_with("application/sdp"));
    (is_sdp && !m.body.is_empty()).then(|| m.body_str())
}

/// Applies the peer's SDP answer to our offer.
pub(super) fn apply_remote_answer(call: &mut Call, sdp: &str, verbose: bool) {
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
pub(super) fn update_media(call: &mut Call, remote: AudioSdp, local: &AudioSdp) {
    call.codec = local.audio_codec().cloned();
    call.dtmf_pt = local.dtmf_pt();
    call.remote_sdp = Some(remote);
    call.local_sdp = Some(local.clone());
    refresh_media(call);
}

/// Points the audio path at the peer according to the last negotiation and our hold state.
pub(super) fn refresh_media(call: &Call) {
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
pub(super) enum SdpStep {
    OfferSent,
    OfferReceived,
    AnswerSent,
    AnswerReceived,
}

/// Prints for `--verbose` what is offered and what is taken, one line per SDP.
pub(super) fn trace_sdp(verbose: bool, step: SdpStep, sdp: &AudioSdp) {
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
pub(super) fn trace_no_codec(verbose: bool, supported: &[&str]) {
    if verbose {
        eprintln!("{}", trf!("*** SDP: kein gemeinsamer Codec (erlaubt: {})", "*** SDP: no common codec (allowed: {})", supported.join(", ")));
    }
}
