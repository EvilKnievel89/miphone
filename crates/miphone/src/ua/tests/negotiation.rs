//! What is agreed on inside a call: the session timer and the codecs.

use misip::sdp::{Codec, Direction};

use super::*;
use crate::media::OPUS_FMTP;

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
