//! Signing in and off, and the hotdesk login.

use super::*;

#[tokio::test]
async fn signs_off_when_server_ends_hotdesk_login() {
    let (mut server, _tx, handle) = start();
    let sub = register(&mut server).await;
    // Normal confirmations and the harmless error code change nothing.
    for cause in ["0", "105", "103"] {
        server.send(&hotdesk_notify(&sub, cause, false)).await;
        assert_eq!(server.recv().await.status(), Some(200));
    }
    // Another device took the account over.
    server.send(&hotdesk_notify(&sub, "4", false)).await;
    assert_eq!(server.recv().await.status(), Some(200));
    sign_off(&mut server).await;
    assert_eq!(timeout(Duration::from_secs(5), handle).await.expect("UA did not stop").unwrap().unwrap(), End::Evicted);
}

#[tokio::test]
async fn signs_off_when_the_user_disconnects() {
    let (mut server, tx, handle) = start();
    register(&mut server).await;
    tx.send(Command::Disconnect).await.unwrap();
    sign_off(&mut server).await;
    assert_eq!(timeout(Duration::from_secs(5), handle).await.expect("UA did not stop").unwrap().unwrap(), End::Disconnected);
}

#[tokio::test]
async fn forgets_subscription_terminated_by_server() {
    let (mut server, tx, handle) = start();
    let sub = register(&mut server).await;
    server.send(&hotdesk_notify(&sub, "0", true)).await;
    assert_eq!(server.recv().await.status(), Some(200));
    // No subscription exists any more, so signing off only removes the registration.
    tx.send(Command::Quit).await.unwrap();
    let unreg = server.recv().await;
    assert_eq!(unreg.method(), Some("REGISTER"));
    assert!(unreg.header("Contact").unwrap().ends_with(";expires=0"));
    server.reply(&unreg, 200, None).await;
    timeout(Duration::from_secs(5), handle).await.expect("UA did not stop").unwrap().unwrap();
}

#[tokio::test]
async fn registers_and_unregisters() {
    let (mut server, tx, handle) = start();
    register(&mut server).await;
    quit(&mut server, tx, handle).await;
}

/// An account that is not a hotdesk account: no hotdesk subscription, neither after
/// registering nor when signing off.
#[tokio::test]
async fn skips_hotdesk_for_ordinary_accounts() {
    let (mut server, tx, handle) = start();
    let first = server.recv().await;
    let mut challenge = Message::response_to(&first, 401, "Unauthorized", Some("srv1"));
    challenge.add("WWW-Authenticate", "Digest nonce=\"n1\",algorithm=MD5,realm=\"mbg\",qop=\"auth,auth-int\"");
    server.send(&challenge).await;
    let second = server.recv().await;
    let mut ok = Message::response_to(&second, 200, "OK", Some("srv2"));
    ok.add("Contact", format!("<{CONTACT_URI}>;expires=240"));
    server.send(&ok).await;
    // Messages are handled in order, so the answer to this OPTIONS shows that the
    // registration has been processed - and that no SUBSCRIBE came in between.
    let mut ping = Message::request("OPTIONS", CONTACT_URI);
    ping.add("Via", "SIP/2.0/TLS 10.0.0.1;branch=z9hG4bK-opt");
    ping.add("From", "<sip:pbx@10.0.0.1>;tag=o1");
    ping.add("To", format!("<{CONTACT_URI}>"));
    ping.add("Call-ID", "options-1");
    ping.add("CSeq", "1 OPTIONS");
    server.send(&ping).await;
    assert_eq!(server.recv().await.cseq(), Some((1, "OPTIONS")));

    // The next thing the UA sends is the call, not a SUBSCRIBE.
    tx.send(Command::Call("2000".into())).await.unwrap();
    let invite = server.recv().await;
    assert_eq!(invite.method(), Some("INVITE"));
    tx.send(Command::Hangup).await.unwrap();
    let cancel = server.recv().await;
    assert_eq!(cancel.method(), Some("CANCEL"));
    server.reply(&cancel, 200, None).await;
    server.reply(&invite, 487, Some("x")).await;
    assert_eq!(server.recv().await.method(), Some("ACK"));

    tx.send(Command::Quit).await.unwrap();
    let unreg = server.recv().await;
    assert_eq!(unreg.method(), Some("REGISTER"));
    assert!(unreg.header("Contact").unwrap().ends_with(";expires=0"));
    server.reply(&unreg, 200, None).await;
    timeout(Duration::from_secs(5), handle).await.expect("UA did not stop").unwrap().unwrap();
}
