//! Hold, transfer and a second call.

use misip::sdp::Direction;

use super::*;
use crate::ua::call::number_in;

#[tokio::test]
async fn holds_resumes_and_transfers() {
    let (mut server, tx, handle) = start();
    register(&mut server).await;
    let (invite, ok) = incoming_call(&mut server, &tx, None).await;
    let answer = AudioSdp::parse(ok.body_str()).unwrap();
    assert!(ok.header("Session-Expires").is_none(), "no timer was asked for");

    tx.send(Command::Hold).await.unwrap();
    let hold = server.recv().await;
    assert_eq!(hold.method(), Some("INVITE"));
    assert_eq!(hold.uri(), Some("sip:2000@10.0.0.1:5061;transport=TLS"));
    assert_eq!(hold.call_id(), "call-x");
    assert_eq!(hold.header("From"), ok.header("To"));
    assert_eq!(hold.header("To"), ok.header("From"));
    let offer = AudioSdp::parse(hold.body_str()).unwrap();
    assert_eq!(offer.direction, Direction::SendOnly);
    assert_eq!((offer.port, offer.session_id, offer.session_version), (answer.port, answer.session_id, answer.session_version + 1));
    assert_eq!(offer.codecs, answer.codecs);
    assert_authorized(&hold, "n1");
    accept_reinvite(&mut server, &hold, "recvonly", None).await;

    // While we hold, an offer from the peer is answered without accepting audio.
    let mut peer_offer = invite.clone();
    peer_offer.set("Via", "SIP/2.0/TLS 10.0.0.1;branch=z9hG4bK-c2");
    peer_offer.set("To", ok.header("To").unwrap());
    peer_offer.set("CSeq", "2 INVITE");
    server.send(&peer_offer).await;
    let held_answer = server.recv().await;
    assert_eq!((held_answer.status(), direction_of(&held_answer)), (Some(200), Direction::SendOnly));

    // The peer refuses to resume: the call stays on hold.
    tx.send(Command::Resume).await.unwrap();
    let resume = server.recv().await;
    assert_eq!(direction_of(&resume), Direction::SendRecv);
    server.reply(&resume, 500, None).await;
    let ack = server.recv().await;
    assert_eq!((ack.method(), ack.branch()), (Some("ACK"), resume.branch()));

    // Already on hold, so the transfer request goes out at once.
    tx.send(Command::Transfer("30 00".into())).await.unwrap();
    let refer = server.recv().await;
    assert_eq!(refer.method(), Some("REFER"));
    assert_eq!(refer.header("Refer-To"), Some("<sips:3000@pbx.example.org:5061>"));
    assert_eq!(refer.header("Referred-By").unwrap(), format!("<{AOR_URI}>"));
    assert_eq!(refer.uri(), Some("sip:2000@10.0.0.1:5061;transport=TLS"));
    server.reply(&refer, 202, None).await;

    let mut progress = Message::request("NOTIFY", CONTACT_URI);
    progress.add("Via", "SIP/2.0/TLS 10.0.0.1;branch=z9hG4bK-n1");
    progress.add("From", ok.header("From").unwrap());
    progress.add("To", ok.header("To").unwrap());
    progress.add("Call-ID", "call-x");
    progress.add("CSeq", "3 NOTIFY");
    progress.add("Event", "refer");
    progress.add("Subscription-State", "active");
    progress.set_body("message/sipfrag", "SIP/2.0 180 Ringing\r\n");
    server.send(&progress).await;
    assert_eq!(server.recv().await.cseq(), Some((3, "NOTIFY")));
    progress.set("CSeq", "4 NOTIFY");
    progress.set_body("message/sipfrag", "SIP/2.0 200 OK\r\n");
    server.send(&progress).await;
    assert_eq!(server.recv().await.cseq(), Some((4, "NOTIFY")));
    let bye = server.recv().await;
    assert_eq!(bye.method(), Some("BYE"));
    server.reply(&bye, 200, None).await;

    quit(&mut server, tx, handle).await;
}

#[tokio::test]
async fn transfer_holds_first() {
    let (mut server, tx, handle) = start();
    register(&mut server).await;
    incoming_call(&mut server, &tx, None).await;
    tx.send(Command::Transfer("3000".into())).await.unwrap();
    let hold = server.recv().await;
    assert_eq!((hold.method(), direction_of(&hold)), (Some("INVITE"), Direction::SendOnly));
    accept_reinvite(&mut server, &hold, "recvonly", None).await;
    let refer = server.recv().await;
    assert_eq!(refer.method(), Some("REFER"));
    assert_eq!(refer.header("Refer-To"), Some("<sips:3000@pbx.example.org:5061>"));
    // The transfer target is busy; the held call stays and can be resumed.
    server.reply(&refer, 603, None).await;
    tx.send(Command::Resume).await.unwrap();
    let resume = server.recv().await;
    assert_eq!(direction_of(&resume), Direction::SendRecv);
    accept_reinvite(&mut server, &resume, "sendrecv", None).await;
    tx.send(Command::Hangup).await.unwrap();
    let bye = server.recv().await;
    assert_eq!(bye.method(), Some("BYE"));
    server.reply(&bye, 200, None).await;
    quit(&mut server, tx, handle).await;
}

/// Waits until the front end is told of these calls: number and phase of the current one
/// and of the other one.
async fn shown(events: &mut mpsc::UnboundedReceiver<Event>, current: Option<(&str, CallPhase)>, other: Option<(&str, CallPhase)>) -> Snapshot {
    let is = |call: &Option<CallSnapshot>, wanted: Option<(&str, CallPhase)>| call.as_ref().map(|c| (number_in(&c.peer), c.phase)) == wanted;
    let wait = async {
        loop {
            if let Event::State(state) = events.recv().await.expect("the UA stopped") {
                if is(&state.call, current) && is(&state.other, other) {
                    return state;
                }
            }
        }
    };
    timeout(Duration::from_secs(5), wait).await.unwrap_or_else(|_| panic!("never shown: {current:?}, {other:?}"))
}

/// Brings up a call from 2000 that is on hold, and a second one to 3000 that is not answered
/// yet. Returns the INVITE of the first, our 200 to it, and our INVITE of the second.
async fn second_call(server: &mut Server, tx: &mpsc::Sender<Command>, session_expires: Option<&str>) -> (Message, Message, Message) {
    let (first, ok) = incoming_call(server, tx, None).await;
    tx.send(Command::Hold).await.unwrap();
    let hold = server.recv().await;
    accept_reinvite(server, &hold, "recvonly", session_expires).await;
    tx.send(Command::Call("3000".into())).await.unwrap();
    let second = server.recv().await;
    assert_eq!((second.method(), second.uri()), (Some("INVITE"), Some("sips:3000@pbx.example.org:5061")));
    assert_ne!(second.call_id(), "call-x");
    (first, ok, second)
}

/// The other end answers our call; takes the ACK.
async fn answer_second(server: &mut Server, invite: &Message) {
    let mut ok = Message::response_to(invite, 200, "OK", Some("peer3"));
    ok.add("Contact", "<sip:3000@10.0.0.1:5061;transport=TLS>");
    ok.set_body("application/sdp", format!("{PEER_SDP}a=sendrecv\r\n"));
    server.send(&ok).await;
    let ack = server.recv().await;
    assert_eq!((ack.method(), ack.call_id()), (Some("ACK"), invite.call_id()));
}

#[tokio::test]
async fn makes_a_second_call_beside_one_on_hold() {
    use CallPhase::{Active, Dialing, Held};
    let (mut server, tx, handle, mut events) = start_watched("[\"PCMA\", \"PCMU\"]");
    register(&mut server).await;
    let (first, first_ok, second) = second_call(&mut server, &tx, None).await;
    let state = shown(&mut events, Some(("3000", Dialing)), Some(("2000", Held))).await;
    let ids: Vec<CallId> = state.calls().map(|c| c.id).collect();
    assert!(ids[0] > ids[1], "{ids:?}");

    // No room for a third, in or out; and there is nothing to answer or to resume.
    let mut third = first.clone();
    third.set("Via", "SIP/2.0/TLS 10.0.0.1;branch=z9hG4bK-third");
    third.set("Call-ID", "call-third");
    server.send(&third).await;
    assert_eq!(server.recv().await.status(), Some(486));
    for command in [Command::Call("4000".into()), Command::Answer, Command::Resume] {
        tx.send(command).await.unwrap();
    }
    answer_second(&mut server, &second).await;
    shown(&mut events, Some(("3000", Active)), Some(("2000", Held))).await;

    // The first call is still looked after: it stays on hold when its peer makes an offer.
    let mut offer = first.clone();
    offer.set("Via", "SIP/2.0/TLS 10.0.0.1;branch=z9hG4bK-c2");
    offer.set("To", first_ok.header("To").unwrap());
    offer.set("CSeq", "2 INVITE");
    server.send(&offer).await;
    let answer = server.recv().await;
    assert_eq!((answer.status(), answer.call_id(), direction_of(&answer)), (Some(200), "call-x", Direction::SendOnly));

    // Commands are about the call that is not on hold. Without it the first is left.
    tx.send(Command::Hangup).await.unwrap();
    let bye = server.recv().await;
    assert_eq!((bye.method(), bye.call_id()), (Some("BYE"), second.call_id()));
    assert_eq!(bye.uri(), Some("sip:3000@10.0.0.1:5061;transport=TLS"));
    server.reply(&bye, 200, None).await;
    let state = shown(&mut events, Some(("2000", Held)), None).await;
    assert_eq!(state.call.unwrap().id, ids[1]);
    tx.send(Command::Resume).await.unwrap();
    let resume = server.recv().await;
    assert_eq!((resume.call_id(), direction_of(&resume)), ("call-x", Direction::SendRecv));
    accept_reinvite(&mut server, &resume, "sendrecv", None).await;
    shown(&mut events, Some(("2000", Active)), None).await;

    // The telephone system may give the call another partner.
    tx.send(Command::Partner("Dave (2002)".into())).await.unwrap();
    shown(&mut events, Some(("2002", Active)), None).await;

    // A second call needs the first to be on hold.
    tx.send(Command::Call("3000".into())).await.unwrap();
    tx.send(Command::Hangup).await.unwrap();
    let bye = server.recv().await;
    assert_eq!((bye.method(), bye.call_id()), (Some("BYE"), "call-x"));
    server.reply(&bye, 200, None).await;
    quit(&mut server, tx, handle).await;
}

#[tokio::test]
async fn either_of_two_calls_can_end_first() {
    use CallPhase::{Active, Held};
    let (mut server, tx, handle, mut events) = start_watched("[\"PCMA\", \"PCMU\"]");
    register(&mut server).await;
    // The number is busy: the call on hold is not touched.
    let (_, ok, second) = second_call(&mut server, &tx, None).await;
    server.reply(&second, 486, Some("x3")).await;
    assert_eq!(server.recv().await.method(), Some("ACK"));
    shown(&mut events, Some(("2000", Held)), None).await;

    // The caller on hold gives up: the second call goes on alone.
    tx.send(Command::Call("3000".into())).await.unwrap();
    let second = server.recv().await;
    answer_second(&mut server, &second).await;
    let mut bye = Message::request("BYE", CONTACT_URI);
    bye.add("Via", "SIP/2.0/TLS 10.0.0.1;branch=z9hG4bK-b1");
    bye.add("From", ok.header("From").unwrap());
    bye.add("To", ok.header("To").unwrap());
    bye.add("Call-ID", "call-x");
    bye.add("CSeq", "2 BYE");
    server.send(&bye).await;
    assert_eq!(server.recv().await.cseq(), Some((2, "BYE")));
    shown(&mut events, Some(("3000", Active)), None).await;
    tx.send(Command::Hangup).await.unwrap();
    let bye = server.recv().await;
    assert_eq!((bye.method(), bye.call_id()), (Some("BYE"), second.call_id()));
    server.reply(&bye, 200, None).await;
    quit(&mut server, tx, handle).await;
}

#[tokio::test]
async fn a_call_on_hold_is_refreshed_and_ended_with_the_program() {
    let (mut server, tx, handle) = start();
    register(&mut server).await;
    let (_, _, second) = second_call(&mut server, &tx, Some("4;refresher=uac")).await;
    answer_second(&mut server, &second).await;
    // Only the first call has a timer, and it is the one that is refreshed.
    let refresh = server.recv().await;
    assert_eq!((refresh.method(), refresh.call_id(), direction_of(&refresh)), (Some("INVITE"), "call-x", Direction::SendOnly));
    accept_reinvite(&mut server, &refresh, "recvonly", Some("1800;refresher=uac")).await;

    tx.send(Command::Quit).await.unwrap();
    for call_id in ["call-x", second.call_id()] {
        let bye = server.recv().await;
        assert_eq!((bye.method(), bye.call_id()), (Some("BYE"), call_id));
    }
    sign_off(&mut server).await;
    timeout(Duration::from_secs(5), handle).await.expect("UA did not stop").unwrap().unwrap();
}

/// Hold and retrieve as the PBX does them when the user holds via the server (CTI):
/// an offer with `inactive`, later an INVITE without SDP that we answer with an offer.
#[tokio::test]
async fn follows_hold_and_retrieve_by_pbx() {
    let (mut server, tx, handle) = start();
    register(&mut server).await;
    let (invite, ok) = incoming_call(&mut server, &tx, None).await;
    let first = AudioSdp::parse(ok.body_str()).unwrap();

    let mut hold = invite.clone();
    hold.set("Via", "SIP/2.0/TLS 10.0.0.1;branch=z9hG4bK-h1");
    hold.set("To", ok.header("To").unwrap());
    hold.set("CSeq", "2 INVITE");
    hold.add("Session-Expires", "1800;Refresher=uas");
    hold.set_body("application/sdp", format!("{PEER_SDP}a=inactive\r\n"));
    server.send(&hold).await;
    let rsp = server.recv().await;
    assert_eq!((rsp.status(), direction_of(&rsp)), (Some(200), Direction::Inactive));
    assert_eq!(rsp.header("Session-Expires"), Some("1800;refresher=uas"));

    let mut retrieve = Message::request("INVITE", CONTACT_URI);
    retrieve.add("Via", "SIP/2.0/TLS 10.0.0.1;branch=z9hG4bK-h2");
    retrieve.add("Contact", "<sip:2000@10.0.0.1:5061;transport=TLS>");
    retrieve.add("From", ok.header("From").unwrap());
    retrieve.add("To", ok.header("To").unwrap());
    retrieve.add("Call-ID", "call-x");
    retrieve.add("CSeq", "3 INVITE");
    retrieve.add("Session-Expires", "1800;Refresher=uas");
    server.send(&retrieve).await;
    let rsp = server.recv().await;
    assert_eq!((rsp.status(), rsp.cseq()), (Some(200), Some((3, "INVITE"))));
    let offer = AudioSdp::parse(rsp.body_str()).unwrap();
    assert_eq!(offer.direction, Direction::SendRecv);
    assert_eq!(offer.codecs.iter().map(|c| c.pt).collect::<Vec<_>>(), vec![8, 0, 101]);
    assert_eq!((offer.port, offer.session_id), (first.port, first.session_id));
    assert_eq!(offer.session_version, first.session_version + 2);

    // The answer arrives in the ACK; afterwards the call works as before.
    let mut ack = Message::request("ACK", CONTACT_URI);
    ack.add("Via", "SIP/2.0/TLS 10.0.0.1;branch=z9hG4bK-h3");
    ack.add("From", ok.header("From").unwrap());
    ack.add("To", ok.header("To").unwrap());
    ack.add("Call-ID", "call-x");
    ack.add("CSeq", "3 ACK");
    ack.set_body("application/sdp", format!("{PEER_SDP}a=sendrecv\r\n"));
    server.send(&ack).await;
    tx.send(Command::Hold).await.unwrap();
    let our_hold = server.recv().await;
    assert_eq!((our_hold.method(), direction_of(&our_hold)), (Some("INVITE"), Direction::SendOnly));
    assert_eq!(AudioSdp::parse(our_hold.body_str()).unwrap().session_version, first.session_version + 3);
    accept_reinvite(&mut server, &our_hold, "recvonly", None).await;
    tx.send(Command::Hangup).await.unwrap();
    let bye = server.recv().await;
    assert_eq!(bye.method(), Some("BYE"));
    server.reply(&bye, 200, None).await;
    quit(&mut server, tx, handle).await;
}
