//! Calls made and taken, and who they are with.

use super::*;
use crate::tr;

#[tokio::test]
async fn answers_incoming_call_and_follows_reinvite() {
    let (mut server, tx, handle) = start();
    register(&mut server).await;

    let mut invite = Message::request("INVITE", CONTACT_URI);
    invite.add("Via", "SIP/2.0/TLS 10.0.0.1;branch=z9hG4bK-inv1;rport");
    invite.add("Max-Forwards", "25");
    invite.add("Contact", "<sip:2000@10.0.0.1:5061;transport=TLS>");
    invite.add("To", format!("<{CONTACT_URI}>"));
    invite.add("From", "\"Bob\"<sip:2000@10.0.0.1>;tag=peer1");
    invite.add("Call-ID", "call-in-1");
    invite.add("CSeq", "1 INVITE");
    invite.add("Supported", "100rel, timer, from-change");
    invite.add("P-Asserted-Identity", "\"Bob\"<sip:2000@10.0.0.1:5061;transport=TLS>");
    invite.set_body(
        "application/sdp",
        "v=0\r\no=- 2913 2913 IN IP4 10.0.0.1\r\ns=NSTREAMING\r\nc=IN IP4 10.0.0.1\r\nt=0 0\r\nm=audio 20184 RTP/AVP 8 0 101\r\n\
a=rtpmap:8 PCMA/8000\r\na=rtpmap:0 PCMU/8000\r\na=rtpmap:101 telephone-event/8000\r\na=fmtp:101 0-15\r\na=ptime:20\r\na=inactive\r\n",
    );
    server.send(&invite).await;

    let trying = server.recv().await;
    assert_eq!(trying.status(), Some(100));
    let ringing = server.recv().await;
    assert_eq!(ringing.status(), Some(180));
    assert_eq!(ringing.header("Require"), Some("100rel"));
    assert_eq!(ringing.header("RSeq"), Some("1"));
    assert_eq!(ringing.branch(), Some("z9hG4bK-inv1"));
    let our_to = ringing.header("To").unwrap().to_string();
    let our_tag = tag_of(&our_to).expect("180 without To tag").to_string();

    let mut prack = Message::request("PRACK", CONTACT_URI);
    prack.add("Via", "SIP/2.0/TLS 10.0.0.1;branch=z9hG4bK-prack");
    prack.add("To", our_to.clone());
    prack.add("From", "\"Bob\"<sip:2000@10.0.0.1>;tag=peer1");
    prack.add("Call-ID", "call-in-1");
    prack.add("CSeq", "2 PRACK");
    prack.add("RAck", "1 1 INVITE");
    server.send(&prack).await;
    assert_eq!(server.recv().await.cseq(), Some((2, "PRACK")));

    tx.send(Command::Answer).await.unwrap();
    let ok = server.recv().await;
    assert_eq!((ok.status(), ok.cseq()), (Some(200), Some((1, "INVITE"))));
    assert_eq!(tag_of(ok.header("To").unwrap()), Some(our_tag.as_str()));
    assert_eq!(uri_of(ok.header("Contact").unwrap()), CONTACT_URI);
    let answer = AudioSdp::parse(ok.body_str()).unwrap();
    assert_eq!(answer.codecs.iter().map(|c| c.pt).collect::<Vec<_>>(), vec![8, 101]);
    assert_eq!(answer.direction, misip::sdp::Direction::Inactive);
    assert_eq!(answer.addr, "10.0.0.5");
    assert_ne!(answer.port, 0);

    // The server now switches the stream on and offers a codec we do not have first.
    let mut reinvite = invite.clone();
    reinvite.set("Via", "SIP/2.0/TLS 10.0.0.1;branch=z9hG4bK-inv2;rport");
    reinvite.set("To", our_to.clone());
    reinvite.set("CSeq", "3 INVITE");
    reinvite.set_body(
        "application/sdp",
        "v=0\r\no=- 2913 2914 IN IP4 10.0.0.1\r\ns=NSTREAMING\r\nc=IN IP4 10.0.0.1\r\nt=0 0\r\nm=audio 20184 RTP/AVP 124 8 0 101\r\n\
a=rtpmap:124 opus/48000/2\r\na=rtpmap:8 PCMA/8000\r\na=rtpmap:0 PCMU/8000\r\na=rtpmap:101 telephone-event/8000\r\na=ptime:20\r\n",
    );
    server.send(&reinvite).await;
    let ok2 = server.recv().await;
    assert_eq!((ok2.status(), ok2.cseq()), (Some(200), Some((3, "INVITE"))));
    let answer2 = AudioSdp::parse(ok2.body_str()).unwrap();
    assert_eq!(answer2.codecs.iter().map(|c| c.pt).collect::<Vec<_>>(), vec![8, 101]);
    assert_eq!(answer2.direction, misip::sdp::Direction::SendRecv);
    assert_eq!(answer2.port, answer.port);
    assert_eq!(answer2.session_id, answer.session_id);
    assert_eq!(answer2.session_version, answer.session_version + 1);

    tx.send(Command::Hangup).await.unwrap();
    let bye = server.recv().await;
    assert_eq!(bye.method(), Some("BYE"));
    assert_eq!(bye.uri(), Some("sip:2000@10.0.0.1:5061;transport=TLS"));
    assert_eq!(tag_of(bye.header("From").unwrap()), Some(our_tag.as_str()));
    assert_eq!(tag_of(bye.header("To").unwrap()), Some("peer1"));
    assert_eq!(bye.call_id(), "call-in-1");
    assert_authorized(&bye, "n1");
    server.reply(&bye, 200, None).await;

    quit(&mut server, tx, handle).await;
}

#[tokio::test]
async fn places_call_with_challenge_and_prack() {
    let (mut server, tx, handle) = start();
    register(&mut server).await;

    tx.send(Command::Call("2000".into())).await.unwrap();
    let first = server.recv().await;
    assert_eq!(first.method(), Some("INVITE"));
    assert_eq!(first.uri(), Some("sips:2000@pbx.example.org:5061"));
    assert_eq!(first.header("To"), Some("<sips:2000@pbx.example.org:5061>"));
    let offer = AudioSdp::parse(first.body_str()).unwrap();
    assert_eq!(offer.codecs.iter().map(|c| c.pt).collect::<Vec<_>>(), vec![8, 0, 101]);

    // The server asks for fresh credentials for the call.
    let mut challenge = Message::response_to(&first, 401, "Unauthorized", Some("x1"));
    challenge.add("WWW-Authenticate", "Digest nonce=\"n2\",algorithm=MD5,realm=\"mbg\",qop=\"auth,auth-int\"");
    server.send(&challenge).await;
    let ack = server.recv().await;
    assert_eq!(ack.method(), Some("ACK"));
    assert_eq!(ack.branch(), first.branch());
    assert_eq!(tag_of(ack.header("To").unwrap()), Some("x1"));

    let invite = server.recv().await;
    assert_eq!(invite.method(), Some("INVITE"));
    assert_eq!(invite.call_id(), first.call_id());
    assert_eq!(invite.header("From"), first.header("From"));
    assert_eq!(invite.body, first.body);
    let invite_cseq = invite.cseq().unwrap().0;
    assert_eq!(invite_cseq, first.cseq().unwrap().0 + 1);
    assert_authorized(&invite, "n2");

    server.reply(&invite, 100, None).await;
    let mut ringing = Message::response_to(&invite, 180, "Ringing", Some("peer2"));
    ringing.add("Require", "100rel");
    ringing.add("RSeq", "688332707");
    ringing.add("Contact", "<sip:2000@10.0.0.1:5061;transport=TLS>");
    server.send(&ringing).await;

    let prack = server.recv().await;
    assert_eq!(prack.method(), Some("PRACK"));
    assert_eq!(prack.uri(), Some("sip:2000@10.0.0.1:5061;transport=TLS"));
    assert_eq!(prack.header("RAck").unwrap(), format!("688332707 {invite_cseq} INVITE"));
    assert_eq!(tag_of(prack.header("To").unwrap()), Some("peer2"));
    assert_authorized(&prack, "n2");
    server.reply(&prack, 200, None).await;

    let mut ok = Message::response_to(&invite, 200, "OK", Some("peer2"));
    ok.add("Contact", "<sip:2000@10.0.0.1:5061;transport=TLS>");
    ok.set_body(
        "application/sdp",
        "v=0\r\no=- 2832 2832 IN IP4 127.0.0.1\r\ns=NSTREAMING\r\nc=IN IP4 127.0.0.1\r\nt=0 0\r\nm=audio 20114 RTP/AVP 0 101\r\n\
a=rtpmap:0 PCMU/8000\r\na=rtpmap:101 telephone-event/8000\r\na=sendrecv\r\n",
    );
    server.send(&ok).await;
    let ack = server.recv().await;
    assert_eq!(ack.method(), Some("ACK"));
    assert_eq!(ack.uri(), Some("sip:2000@10.0.0.1:5061;transport=TLS"));
    assert_eq!(ack.cseq(), Some((invite_cseq, "ACK")));
    assert_ne!(ack.branch(), invite.branch());

    // The peer hangs up.
    let mut bye = Message::request("BYE", CONTACT_URI);
    bye.add("Via", "SIP/2.0/TLS 10.0.0.1;branch=z9hG4bK-bye");
    bye.add("From", ok.header("To").unwrap());
    bye.add("To", ok.header("From").unwrap());
    bye.add("Call-ID", invite.call_id());
    bye.add("CSeq", "1 BYE");
    server.send(&bye).await;
    assert_eq!(server.recv().await.cseq(), Some((1, "BYE")));

    quit(&mut server, tx, handle).await;
}

#[tokio::test]
async fn cancels_unanswered_call_and_rejects_second_call() {
    let (mut server, tx, handle) = start();
    register(&mut server).await;

    tx.send(Command::Call("2000".into())).await.unwrap();
    let invite = server.recv().await;
    server.reply(&invite, 100, None).await;

    // A call arriving meanwhile is refused as busy.
    let mut other = Message::request("INVITE", CONTACT_URI);
    other.add("Via", "SIP/2.0/TLS 10.0.0.1;branch=z9hG4bK-other");
    other.add("From", "<sip:3000@10.0.0.1>;tag=p3");
    other.add("To", format!("<{CONTACT_URI}>"));
    other.add("Call-ID", "call-in-2");
    other.add("CSeq", "1 INVITE");
    server.send(&other).await;
    assert_eq!(server.recv().await.status(), Some(486));

    tx.send(Command::Hangup).await.unwrap();
    let cancel = server.recv().await;
    assert_eq!(cancel.method(), Some("CANCEL"));
    assert_eq!(cancel.branch(), invite.branch());
    assert_eq!(cancel.uri(), invite.uri());
    assert_eq!(cancel.cseq(), Some((invite.cseq().unwrap().0, "CANCEL")));
    server.reply(&cancel, 200, None).await;
    server.reply(&invite, 487, Some("x9")).await;
    let ack = server.recv().await;
    assert_eq!(ack.method(), Some("ACK"));
    assert_eq!(ack.branch(), invite.branch());

    quit(&mut server, tx, handle).await;
}

#[tokio::test]
async fn names_the_caller_in_a_short_line() {
    let (mut server, tx, handle, mut events) = start_watched("[\"PCMA\", \"PCMU\"]");
    register(&mut server).await;
    incoming_call(&mut server, &tx, None).await;
    let mut lines = Vec::new();
    while let Ok(event) = events.try_recv() {
        if let Event::Log(line) = event {
            lines.push(line);
        }
    }
    // Without a hint how to take it: every front end has a way of its own.
    assert!(lines.iter().any(|line| line == tr!("Eingehender Anruf von Bob (2000).", "Incoming call from Bob (2000).")), "{lines:?}");
    tx.send(Command::Hangup).await.unwrap();
    let bye = server.recv().await;
    server.reply(&bye, 200, None).await;
    quit(&mut server, tx, handle).await;
}

/// The peer transfers the call to somebody else, as a MiVoice Business reports it.
#[tokio::test]
async fn shows_whom_the_call_was_transferred_to() {
    /// The peer of the call after everything the UA has reported so far.
    fn peer(events: &mut mpsc::UnboundedReceiver<Event>) -> String {
        let mut peer = None;
        while let Ok(event) = events.try_recv() {
            if let Event::State(Snapshot { call: Some(call), .. }) = event {
                peer = Some(call.peer);
            }
        }
        peer.expect("no change was reported")
    }
    let (mut server, tx, handle, mut events) = start_watched("[\"PCMA\", \"PCMU\"]");
    register(&mut server).await;
    let (invite, ok) = incoming_call(&mut server, &tx, None).await;

    // An OPTIONS is answered after everything before it was handled and reported.
    async fn settle(server: &mut Server) {
        let mut ping = Message::request("OPTIONS", CONTACT_URI);
        ping.add("Via", "SIP/2.0/TLS 10.0.0.1;branch=z9hG4bK-opt");
        ping.add("From", "<sip:pbx@10.0.0.1>;tag=o1");
        ping.add("To", format!("<{CONTACT_URI}>"));
        ping.add("Call-ID", "options-1");
        ping.add("CSeq", "1 OPTIONS");
        server.send(&ping).await;
        assert_eq!(server.recv().await.cseq(), Some((1, "OPTIONS")));
    }
    settle(&mut server).await;
    assert_eq!(peer(&mut events), "Bob (2000)");

    let update = |cseq: u32, identity: Option<&str>| {
        let mut m = Message::request("UPDATE", CONTACT_URI);
        m.add("Via", format!("SIP/2.0/TLS 10.0.0.1;branch=z9hG4bK-u{cseq}"));
        m.add("From", invite.header("From").unwrap());
        m.add("To", ok.header("To").unwrap());
        m.add("Call-ID", "call-x");
        m.add("CSeq", format!("{cseq} UPDATE"));
        m.add("Session-Expires", "1800;Refresher=uas");
        if let Some(identity) = identity {
            m.add("P-Asserted-Identity", identity);
        }
        m
    };
    // The new party has no name: the old one's must not stay.
    server.send(&update(2, Some("<sip:00491711234567@10.0.0.1:5061;transport=tls>"))).await;
    let rsp = server.recv().await;
    assert_eq!((rsp.status(), rsp.cseq()), (Some(200), Some((2, "UPDATE"))));
    assert_eq!(rsp.header("Session-Expires"), Some("1800;refresher=uas"));
    settle(&mut server).await;
    assert_eq!(peer(&mut events), "00491711234567");

    // The re-INVITE that follows still names the old party in From, and nobody else.
    let mut reinvite = invite.clone();
    reinvite.set("Via", "SIP/2.0/TLS 10.0.0.1;branch=z9hG4bK-c3");
    reinvite.set("To", ok.header("To").unwrap());
    reinvite.set("CSeq", "3 INVITE");
    server.send(&reinvite).await;
    assert_eq!(server.recv().await.status(), Some(200));
    server.send(&update(4, None)).await;
    assert_eq!(server.recv().await.status(), Some(200));
    settle(&mut server).await;
    while let Ok(event) = events.try_recv() {
        if let Event::State(state) = event {
            assert_eq!(state.call.unwrap().peer, "00491711234567");
        }
    }

    // A re-INVITE can name the new party as well; a later one without the name keeps it.
    reinvite.set("Via", "SIP/2.0/TLS 10.0.0.1;branch=z9hG4bK-c5");
    reinvite.set("CSeq", "5 INVITE");
    reinvite.add("P-Asserted-Identity", "\"Carol\"<sip:3000@10.0.0.1:5061;transport=tls>");
    server.send(&reinvite).await;
    assert_eq!(server.recv().await.status(), Some(200));
    server.send(&update(6, Some("<sip:3000@10.0.0.1:5061;transport=tls>"))).await;
    assert_eq!(server.recv().await.status(), Some(200));
    settle(&mut server).await;
    assert_eq!(peer(&mut events), "Carol (3000)");

    // The dialog itself is still the one with the old party.
    tx.send(Command::Hangup).await.unwrap();
    let bye = server.recv().await;
    assert_eq!(bye.method(), Some("BYE"));
    assert_eq!(bye.header("To"), invite.header("From"));
    server.reply(&bye, 200, None).await;
    quit(&mut server, tx, handle).await;
}

/// A call from a queue of the contact center: SIP names a port of the announcement system,
/// the MiCollab server tells who calls.
#[tokio::test]
async fn shows_who_calls_through_a_queue() {
    let (mut server, tx, handle, mut events) = start_watched("[\"PCMA\", \"PCMU\"]");
    register(&mut server).await;
    let notice = |via: &[&str], (number, name): (&str, Option<&str>), queue: Option<&str>, own_phone: bool| {
        let via = via.iter().map(|number| number.to_string()).collect();
        Command::Notice { notice: CallNotice { device: "1000".into(), via, caller: (number.into(), name.map(str::to_string)), queue: queue.map(str::to_string) }, own_phone }
    };
    let request = |method: &str, call: &str, cseq: u32, to_tag: &str, identity: &str| {
        let mut m = Message::request(method, CONTACT_URI);
        m.add("Via", format!("SIP/2.0/TLS 10.0.0.1;branch=z9hG4bK-{call}{method}"));
        m.add("Contact", "<sip:7001@10.0.0.1:5061;transport=TLS>");
        m.add("To", format!("<{CONTACT_URI}>{to_tag}"));
        m.add("From", "\"IVR Ports\"<sip:7001@10.0.0.1>;tag=peer1");
        m.add("Call-ID", call);
        m.add("CSeq", format!("{cseq} {method}"));
        m.add("P-Asserted-Identity", identity);
        m
    };
    const PORT: &str = "\"IVR Ports\"<sip:7001@10.0.0.1:5061;transport=tls>";
    /// What is shown after the next change.
    async fn shown(events: &mut mpsc::UnboundedReceiver<Event>) -> Option<(String, Option<String>)> {
        loop {
            if let Event::State(state) = events.recv().await.unwrap() {
                return state.call.map(|call| (call.peer, call.queue));
            }
        }
    }
    let call = |peer: &str, queue: Option<&str>| Some((peer.to_string(), queue.map(str::to_string)));
    while !matches!(events.try_recv(), Err(mpsc::error::TryRecvError::Empty)) {}

    server.send(&request("INVITE", "q1", 1, "", PORT)).await;
    assert_eq!(server.recv().await.status(), Some(100));
    let ringing = server.recv().await;
    assert_eq!(shown(&mut events).await, call("IVR Ports (7001)", None));
    tx.send(notice(&["7105"], ("7001", Some("IVR Ports")), Some("Support"), false)).await.unwrap();
    assert_eq!(shown(&mut events).await, call("IVR Ports (7001)", Some("Support")));
    // About another call: nothing is taken over, so the next change is that of the one after.
    tx.send(notice(&["7002"], ("555", None), None, true)).await.unwrap();
    tx.send(notice(&["7002"], ("555", None), Some("Sales"), false)).await.unwrap();
    tx.send(notice(&["7001", "7105"], ("00301112223", None), Some("Support"), false)).await.unwrap();
    assert_eq!(shown(&mut events).await, call("00301112223", Some("Support")));

    // SIP still names the port, which must not come back; then it names the caller as well.
    let to_tag = format!(";tag={}", tag_of(ringing.header("To").unwrap()).unwrap());
    server.send(&request("UPDATE", "q1", 2, &to_tag, PORT)).await;
    assert_eq!(server.recv().await.status(), Some(200));
    server.send(&request("UPDATE", "q1", 3, &to_tag, "\"Carol\"<sip:00301112223@10.0.0.1:5061;transport=tls>")).await;
    assert_eq!(server.recv().await.status(), Some(200));
    assert_eq!(shown(&mut events).await, call("Carol (00301112223)", Some("Support")));
    server.send(&request("CANCEL", "q1", 1, "", PORT)).await;
    assert_eq!((server.recv().await.status(), server.recv().await.status()), (Some(200), Some(487)));
    assert_eq!(shown(&mut events).await, None);

    // The queue names the port by another number than SIP: this phone is the one that rings.
    server.send(&request("INVITE", "q2", 1, "", PORT)).await;
    assert_eq!((server.recv().await.status(), server.recv().await.status()), (Some(100), Some(180)));
    assert_eq!(shown(&mut events).await, call("IVR Ports (7001)", None));
    tx.send(notice(&["7002"], ("1002", Some("Dave")), Some("Support"), true)).await.unwrap();
    assert_eq!(shown(&mut events).await, call("Dave (1002)", Some("Support")));
    server.send(&request("CANCEL", "q2", 1, "", PORT)).await;
    assert_eq!((server.recv().await.status(), server.recv().await.status()), (Some(200), Some(487)));
    assert_eq!(shown(&mut events).await, None);

    // The notice can be faster than the call.
    tx.send(notice(&["7001"], ("00301112223", None), Some("Support"), true)).await.unwrap();
    tokio::task::yield_now().await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    server.send(&request("INVITE", "q3", 1, "", PORT)).await;
    assert_eq!((server.recv().await.status(), server.recv().await.status()), (Some(100), Some(180)));
    assert_eq!(shown(&mut events).await, call("00301112223", Some("Support")));
    server.send(&request("CANCEL", "q3", 1, "", PORT)).await;
    assert_eq!((server.recv().await.status(), server.recv().await.status()), (Some(200), Some(487)));
    assert_eq!(shown(&mut events).await, None);

    // SIP names the queue, and the server the caller right away. The phone need not be known
    // as the own one for that. The caller stays when SIP names the queue again.
    const QUEUE: &str = "<sip:7105@10.0.0.1:5061;transport=tls>";
    server.send(&request("INVITE", "q4", 1, "", QUEUE)).await;
    assert_eq!(server.recv().await.status(), Some(100));
    let ringing = server.recv().await;
    assert_eq!(shown(&mut events).await, call("7105", None));
    tx.send(notice(&["7105"], ("00301112223", None), Some("Support"), false)).await.unwrap();
    assert_eq!(shown(&mut events).await, call("00301112223", Some("Support")));
    let to_tag = format!(";tag={}", tag_of(ringing.header("To").unwrap()).unwrap());
    server.send(&request("UPDATE", "q4", 2, &to_tag, QUEUE)).await;
    assert_eq!(server.recv().await.status(), Some(200));
    tx.send(Command::Answer).await.unwrap();
    assert_eq!(server.recv().await.status(), Some(200));
    assert_eq!(shown(&mut events).await, call("00301112223", Some("Support")));

    // The next call is announced before this one is over.
    tx.send(notice(&["7105"], ("1002", None), Some("Support"), true)).await.unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    server.send(&request("BYE", "q4", 3, &to_tag, QUEUE)).await;
    assert_eq!(server.recv().await.status(), Some(200));
    assert_eq!(shown(&mut events).await, None);
    server.send(&request("INVITE", "q5", 1, "", QUEUE)).await;
    assert_eq!((server.recv().await.status(), server.recv().await.status()), (Some(100), Some(180)));
    assert_eq!(shown(&mut events).await, call("1002", Some("Support")));
    server.send(&request("CANCEL", "q5", 1, "", QUEUE)).await;
    assert_eq!((server.recv().await.status(), server.recv().await.status()), (Some(200), Some(487)));
    quit(&mut server, tx, handle).await;
}

/// What does not fit the state of the call is refused, and the call goes on.
#[tokio::test]
async fn a_command_that_does_not_fit_leaves_the_call_alone() {
    let (mut server, tx, handle) = start();
    register(&mut server).await;
    tx.send(Command::Call("2000".into())).await.unwrap();
    let invite = server.recv().await;
    for command in [Command::Hold, Command::Resume, Command::Transfer("3000".into()), Command::Answer] {
        tx.send(command).await.unwrap();
    }
    tx.send(Command::Hangup).await.unwrap();
    let cancel = server.recv().await;
    assert_eq!((cancel.method(), cancel.branch()), (Some("CANCEL"), invite.branch()));
    server.reply(&cancel, 200, None).await;
    server.reply(&invite, 487, Some("x9")).await;
    assert_eq!(server.recv().await.method(), Some("ACK"));

    incoming_call(&mut server, &tx, None).await;
    tx.send(Command::Answer).await.unwrap();
    tx.send(Command::Hangup).await.unwrap();
    let bye = server.recv().await;
    assert_eq!((bye.method(), bye.call_id()), (Some("BYE"), "call-x"));
    server.reply(&bye, 200, None).await;
    quit(&mut server, tx, handle).await;
}
