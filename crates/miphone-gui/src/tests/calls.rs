//! Calls on the page and in the popup.

use std::time::{Duration, Instant};

use eframe::egui;
use miphone::micollab::Contact;
use miphone::tr;
use miphone::ua::{CallPhase, CallSnapshot, Command, Snapshot};

use crate::calls::LEAVE_GRACE;
use crate::history::{number_of, DayStats};
use crate::popup::{self, Corner};
use crate::tests::{agent_page, asked_for, call_event, contact, written, PhonePage};
use crate::{App, Page};

#[test]
fn popup_shows_a_call_that_came_in() {
    let mut app = PhonePage::new("incoming").app;
    assert_eq!(app.popup_call(), Some(popup::Content { peer: "Erika Muster (1001)".into(), queue: None, photo: None, talk: None }));
    app.popup_corner = None;
    assert_eq!(app.popup_call(), None, "switched off");
    app.popup_corner = Some(Corner::TopLeft);
    app.closing = Some(Instant::now());
    assert_eq!(app.popup_call(), None, "about to be declined");
    // Once answered it is watched in the main window while that is in use. Elsewhere the
    // popup stays and follows the call, unless the user closes it.
    let mut app = PhonePage::new("call").app;
    assert_eq!(app.popup_call(), None);
    app.elsewhere = true;
    let talk = |app: &App| app.popup_call().and_then(|content| content.talk).map(|talk| (talk.held, talk.muted));
    assert_eq!(talk(&app), Some((false, false)));
    let call = app.state.call.as_mut().unwrap();
    (call.phase, call.muted) = (CallPhase::Held, true);
    assert_eq!(talk(&app), Some((true, true)));
    app.popup_closed = true;
    assert_eq!(app.popup_call(), None);
    app.popup_closed = false;
    // No sample covers that the main window is in use.
    app.elsewhere = false;
    app.popup_preview = Some(Instant::now());
    assert_eq!(app.popup_call(), None);
    app.state.call = None;
    assert!(app.popup_call().is_some());
}

#[test]
fn popup_shows_a_call_in_progress_while_the_user_is_elsewhere() {
    let mut page = PhonePage::new("dialing");
    let (app, ctx) = (&mut page.app, page.ctx.clone());
    // The windows with their focus, as the program is told; whether the popup is there.
    let popup = |app: &mut App, windows: &[(egui::ViewportId, bool)]| {
        let info = |focused| egui::ViewportInfo { focused: Some(focused), ..Default::default() };
        let viewports = windows.iter().map(|(id, focused)| (*id, info(*focused))).collect();
        let mut output = ctx.run_ui(egui::RawInput { viewports, ..Default::default() }, |ui| app.update_popup(ui.ctx()));
        output.textures_delta.clear();
        app.popup_call()
    };
    let (main, books) = (egui::ViewportId::ROOT, egui::ViewportId::from_hash_of("address_books"));
    let wait = |app: &mut App| app.elsewhere_since = Instant::now().checked_sub(LEAVE_GRACE);
    assert_eq!(popup(app, &[(main, true)]), None);
    assert_eq!(popup(app, &[(main, false)]), None, "may be on the way to another window of the program");
    wait(app);
    let content = popup(app, &[(main, false)]).expect("the popup");
    assert_eq!(content.talk, Some(popup::Talk { since: None, held: false, muted: false }));
    assert!(content.photo.is_some());
    // A click on the popup gives it the focus, and it stays.
    assert!(popup(app, &[(main, false), (popup::viewport(), true)]).is_some());
    assert_eq!(popup(app, &[(main, false), (books, true)]), None, "another window of the program");
    wait(app);
    assert!(popup(app, &[(main, false), (books, false)]).is_some());
    // It follows the call when the other side answers, and goes with the return.
    app.on_state(Snapshot { call: Some(CallSnapshot { phase: CallPhase::Active, ..app.state.call.clone().unwrap() }), ..Snapshot::default() }, &page.ctx);
    assert!(popup(app, &[(main, false)]).unwrap().talk.unwrap().since.is_some());
    assert_eq!(popup(app, &[(main, true)]), None);
    // One that came in rings in the popup in any case. Answered there it stays only if the
    // main window was not in use before the click.
    let call = |phase| Some(CallSnapshot { incoming: true, phase, ..page.app.state.call.clone().unwrap() });
    let (rings, answered) = (call(CallPhase::Incoming), call(CallPhase::Active));
    let app = &mut page.app;
    for used in [true, false] {
        app.state.call = rings.clone();
        assert!(popup(app, &[(main, used)]).is_some());
        if !used {
            wait(app);
            assert!(popup(app, &[(main, false)]).is_some());
        }
        let clicked = [(main, false), (popup::viewport(), true)];
        assert!(popup(app, &clicked).is_some());
        app.state.call = answered.clone();
        assert_eq!(popup(app, &clicked).is_some(), !used);
    }
}

#[test]
fn a_call_the_user_makes_can_be_muted_and_ended_before_it_is_answered() {
    let mut page = PhonePage::new("dialing");
    for choice in [popup::Choice::Mute(true), popup::Choice::HangUp] {
        *page.app.popup_clicked.lock().unwrap() = Some(choice);
        page.app.update_popup(&page.ctx);
        let sent = page.commands.try_recv().expect("a command");
        assert!(matches!((choice, sent), (popup::Choice::Mute(_), Command::Mute(true)) | (popup::Choice::HangUp, Command::Hangup)));
    }
    page.click(tr!("Stumm", "Mute"));
    assert!(matches!(page.commands.try_recv(), Ok(Command::Mute(true))));
    page.click(tr!("Abbrechen", "Cancel"));
    assert!(matches!(page.commands.try_recv(), Ok(Command::Hangup)));
}

#[test]
fn an_agent_consults_somebody_and_goes_back() {
    let (mut page, mut requests) = agent_page("call");
    page.app.dial = "10 02".into();
    page.draw(0.1, vec![]);
    page.draw(0.1, vec![]);
    page.pointer = egui::pos2(5.0, 5.0);
    // Not known to the telephone system yet: only the transfer is possible.
    page.click("Rückfrage");
    assert_eq!(asked_for(&mut requests), None);
    page.app.on_call_event(&call_event("CallEstablishedEvent", "Answered", "A1", "", 2099200, "1001"));
    page.draw(0.1, vec![]);
    page.click("Rückfrage");
    let request = requests.try_recv().unwrap();
    assert_eq!((request.session.as_str(), &request.body["callDataMap"]["consultedDevice"]), ("A1", &serde_json::json!("1002")));
    assert_eq!(page.app.dial, "");

    page.app.call_asked = None;
    page.app.on_call_event(&call_event("CallOriginatedEvent", "ConsCallInvoked", "A2", "A1", 2560000, "1001"));
    page.draw(0.1, vec![]);
    assert!(page.shows("Max Beispiel (1002)") && page.shows("Ruft an ..."), "{:?}", page.texts);
    assert!(page.texts.iter().any(|(text, _)| text.starts_with("Wartet: Erika Muster (1001)")));
    page.click("Beide verbinden");
    assert_eq!(asked_for(&mut requests), None, "it does not ring yet");
    page.app.on_call_event(&call_event("CallFailedEvent", "DestinationUnavailable", "A2", "A1", 4591616, "1002"));
    page.draw(0.1, vec![]);
    assert!(page.shows("Nicht erreichbar"));
    // Twice, but the server is asked once; and SIP, which would end everything, not at all.
    page.click("Auflegen");
    page.app.hang_up();
    assert_eq!(asked_for(&mut requests), Some(("A2".into(), "CancelConsulationCall".into())));
    assert!(asked_for(&mut requests).is_none() && page.commands.try_recv().is_err());
    page.app.on_call_event(&call_event("CallRetrievedEvent", "RetrieveInvoked", "A1", "A2", 2099200, "1001"));
    assert_eq!(written(&page.app), [("1002".to_string(), false)]);
    page.draw(0.1, vec![]);
    assert!(!page.shows("Beide verbinden"));
    page.app.call_asked = None;
    page.click("Auflegen");
    assert!(matches!(page.commands.try_recv(), Ok(Command::Hangup)));
}

#[test]
fn an_agent_connects_the_two_others() {
    let (mut page, mut requests) = agent_page("consult");
    page.app.elsewhere = true;
    page.app.popup_corner = Some(Corner::BottomRight);
    assert!(page.app.popup_call().is_some_and(|content| content.peer == "Max Beispiel (1002)" && content.talk.unwrap().since.is_some()));
    page.click("Makeln");
    assert_eq!(asked_for(&mut requests), Some(("A1".into(), "AlternateCall".into())), "the one who waits");
    page.app.call_asked = None;
    page.app.on_call_event(&call_event("CallRetrievedEvent", "AlternateCallInvoked", "A1", "A2", 471680, "1001"));
    page.draw(0.1, vec![]);
    assert!(page.texts.iter().any(|(text, _)| text.starts_with("Wartet: Max Beispiel (1002)")), "{:?}", page.texts);
    assert!(page.app.popup_call().is_some_and(|content| content.peer == "Erika Muster (1001)"));
    page.click("Beide verbinden");
    assert_eq!(asked_for(&mut requests), Some(("A2".into(), "TransferCall".into())));
    for call in ["A1", "A2"] {
        page.app.on_call_event(&call_event("CallTransferredEvent", "TransferInvoked", call, "A1", 0, "1002"));
    }
    page.app.on_state(Snapshot { registered: true, ..Snapshot::default() }, &page.ctx);
    assert_eq!(written(&page.app), [("1002".to_string(), true), ("1001".to_string(), true)]);
    assert!(page.app.consulted.is_none() && page.app.call_asked.is_none() && page.commands.try_recv().is_err());
}

#[test]
fn a_call_handed_over_while_it_rings_counts_as_forwarded() {
    // The server tells it before the call ends, or too late.
    for told in [true, false] {
        let (mut page, mut requests) = agent_page("call");
        page.app.on_call_event(&call_event("CallEstablishedEvent", "Answered", "A1", "", 2099200, "1001"));
        page.app.on_call_event(&call_event("CallOriginatedEvent", "ConsCallInvoked", "A2", "A1", 2560000, "1001"));
        page.app.on_call_event(&call_event("CallDeliveredEvent", "Delivered", "A2", "A1", 421920, "1002"));
        page.draw(0.1, vec![]);
        page.click("Beide verbinden");
        assert_eq!(asked_for(&mut requests), Some(("A2".into(), "TransferCall".into())));
        let events = ["A1", "A2"].map(|call| call_event("CallTransferredEvent", "TransferInvoked", call, "A1", 0, "1002"));
        if told {
            events.iter().for_each(|e| page.app.on_call_event(e));
        }
        page.app.on_state(Snapshot { registered: true, ..Snapshot::default() }, &page.ctx);
        if !told {
            events.iter().for_each(|e| page.app.on_call_event(e));
        }
        let mut written: Vec<_> = page.app.history.iter().map(|e| (number_of(&e.peer), e.answered, e.forwarded)).collect();
        written.sort();
        assert_eq!(written, [("1001".to_string(), true, false), ("1002".to_string(), false, true)], "told: {told}");
        assert_eq!(DayStats::of(&page.app.history, chrono::Local::now().date_naive()).unreached, 0);
        assert!(!page.app.handing_over);
    }
    // Without asking first; here, too, the end of the call may come before the last event.
    for told in [true, false] {
        let (mut page, mut requests) = agent_page("call");
        page.app.on_call_event(&call_event("CallEstablishedEvent", "Answered", "A1", "", 2099200, "1001"));
        page.app.dial = "10 02".into();
        page.draw(0.1, vec![]);
        page.draw(0.1, vec![]);
        page.click("Vermitteln");
        assert!(matches!(page.commands.try_recv(), Ok(Command::Transfer(number)) if number == "10 02"));
        page.app.on_call_event(&call_event("CallHeldEvent", "ConsHoldInvoked", "A1", "", 393216, "1001"));
        page.app.on_call_event(&call_event("CallOriginatedEvent", "ConsCallInvoked", "A2", "A1", 2560000, "1001"));
        page.app.on_call_event(&call_event("CallDeliveredEvent", "DivertedAlwaysTo", "A2", "A1", 421920, ""));
        if told {
            page.app.on_call_event(&call_event("CallTransferredEvent", "TransferInvoked", "A1", "A1", 0, ""));
        }
        page.app.on_state(Snapshot { registered: true, ..Snapshot::default() }, &page.ctx);
        let mut written: Vec<_> = page.app.history.iter().map(|e| (number_of(&e.peer), e.answered, e.forwarded)).collect();
        written.sort();
        assert_eq!(written, [("1001".to_string(), true, false), ("1002".to_string(), false, true)], "told: {told}");
        assert!(requests.try_recv().is_err());
    }
    // Given up while it rings, nobody was reached.
    let (mut page, _requests) = agent_page("call");
    page.app.on_call_event(&call_event("CallEstablishedEvent", "Answered", "A1", "", 2099200, "1001"));
    page.app.on_call_event(&call_event("CallOriginatedEvent", "ConsCallInvoked", "A2", "A1", 2560000, "1001"));
    page.app.on_call_event(&call_event("CallRetrievedEvent", "RetrieveInvoked", "A1", "A2", 2099200, "1001"));
    assert!(page.app.history.iter().all(|e| !e.answered && !e.forwarded) && page.app.history.len() == 1);
}

#[test]
fn an_agent_keeps_the_partner_who_is_left() {
    let (mut page, _requests) = agent_page("consult");
    page.app.on_call_event(&call_event("CallClearedEvent", "Cleared", "A1", "", 0, "1001"));
    // SIP still takes it for the call with the first one.
    assert!(matches!(page.commands.try_recv(), Ok(Command::Partner(peer)) if peer == "Max Beispiel (1002)"));
    assert_eq!(written(&page.app), [("1001".to_string(), true)]);
    assert!(page.app.shown().is_some_and(|t| t.peer == "Max Beispiel (1002)" && !t.incoming && t.connected.is_some()));

    // The other way round the first one may have to be taken back.
    let (mut page, mut requests) = agent_page("consult");
    page.app.on_call_event(&call_event("CallClearedEvent", "Cleared", "A2", "", 0, "1002"));
    page.app.on_call_event(&call_event("CallHeldEvent", "ConsHoldInvoked", "A1", "", 4587520, "1001"));
    assert_eq!(written(&page.app), [("1002".to_string(), true)]);
    page.draw(0.1, vec![]);
    page.click("Fortsetzen");
    assert_eq!(asked_for(&mut requests), Some(("A1".into(), "Retrieve".into())));
    assert!(page.commands.try_recv().is_err());
}

#[test]
fn a_new_call_leaves_nothing_of_an_earlier_one() {
    let (mut page, _requests) = agent_page("consult");
    page.app.state.call = None;
    page.app.on_call_event(&call_event("CallReceivedEvent", "NewCall", "A5", "", 0, "1003"));
    assert!(page.app.lines.consultation().is_none() && page.app.lines.single().is_some_and(|l| l.number == "1003"));
}

#[test]
fn only_agents_are_offered_the_consultation() {
    let mut page = PhonePage::new("call");
    page.app.number = Some("1000".into());
    page.app.on_call_event(&call_event("CallEstablishedEvent", "Answered", "A1", "", 2099200, "1001"));
    page.app.dial = "1002".into();
    page.draw(0.1, vec![]);
    page.draw(0.1, vec![]);
    assert!(!page.app.lines.can_consult() && !page.shows("Rückfrage") && page.shows("Vermitteln an 1002"));
    // The other phones of an agent have their own calls.
    let (mut page, _requests) = agent_page("call");
    page.app.number = Some("1009".into());
    page.app.on_call_event(&call_event("CallEstablishedEvent", "Answered", "A1", "", 2099200, "1001"));
    assert!(!page.app.lines.can_consult());
}

#[test]
fn each_of_two_calls_is_timed_and_written_down_by_itself() {
    let mut page = PhonePage::new("phone");
    assert!(page.app.store.is_none() && !page.app.store_usable, "a test must not write into the real history");
    page.app.history.clear();
    let call = |id, peer: &str, incoming, phase| Some(CallSnapshot { id, peer: peer.into(), queue: None, incoming, phase, muted: false, codec: None, levels: None });
    let (app, ctx) = (&mut page.app, page.ctx.clone());
    let mut state = |call, other| app.on_state(Snapshot { registered: true, call, other }, &ctx);
    state(call(1, "1001", true, CallPhase::Active), None);
    let first = call(1, "1001", true, CallPhase::Held);
    state(first.clone(), None);
    // The second one takes the place of the first on the screen, not in the history.
    state(call(2, "1002", false, CallPhase::Dialing), first.clone());
    assert!(page.app.history.is_empty());
    assert!(page.app.shown().is_some_and(|t| t.peer == "1002" && t.connected.is_none()));
    // Nobody answers it; the first one is shown again with the time it had.
    let since = page.app.tracked[0].connected;
    page.app.on_state(Snapshot { registered: true, call: first, other: None }, &page.ctx);
    assert!(page.app.shown().is_some_and(|t| t.peer == "1001" && since.is_some() && t.connected == since));
    page.app.on_state(Snapshot { registered: true, ..Snapshot::default() }, &page.ctx);
    let written: Vec<_> = page.app.history.iter().map(|e| (e.peer.as_str(), e.incoming, e.answered)).collect();
    assert_eq!(written, [("1002", false, false), ("1001", true, true)]);
    assert!(page.app.tracked.is_empty());
}

#[test]
fn a_call_raises_the_window_only_without_the_popup() {
    for (corner, raised) in [(Some(Corner::TopLeft), false), (None, true)] {
        let mut page = PhonePage::new("phone");
        page.app.popup_corner = corner;
        page.app.page = Page::History;
        let call = CallSnapshot { id: 1, peer: "1001".into(), queue: None, incoming: true, phase: CallPhase::Incoming, muted: false, codec: None, levels: None };
        let state = Snapshot { registered: true, call: Some(call), ..Snapshot::default() };
        let (app, ctx) = (&mut page.app, page.ctx.clone());
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| app.on_state(state.clone(), ui.ctx()));
        output.textures_delta.clear();
        let commands = &output.viewport_output[&egui::ViewportId::ROOT].commands;
        assert_eq!(commands.contains(&egui::ViewportCommand::Focus), raised);
        assert_eq!(commands.contains(&egui::ViewportCommand::Minimized(false)), raised);
        // Either way the taskbar points to it, and it shows the call when it is opened.
        assert!(commands.iter().any(|command| matches!(command, egui::ViewportCommand::RequestUserAttention(_))));
        assert!(page.app.page == Page::Phone);
    }
}

#[test]
fn clicks_in_the_popup_reach_the_call() {
    let mut page = PhonePage::new("incoming");
    for (choice, answers) in [(popup::Choice::Answer, true), (popup::Choice::Decline, false)] {
        *page.app.popup_clicked.lock().unwrap() = Some(choice);
        page.app.update_popup(&page.ctx);
        let sent = page.commands.try_recv().expect("a command");
        assert_eq!((matches!(sent, Command::Answer), matches!(sent, Command::Hangup)), (answers, !answers));
        page.app.update_popup(&page.ctx);
        assert!(page.commands.try_recv().is_err(), "a click counts once");
    }
    // During the call. The second click of a double click on "answer" does not mute, and
    // one to decline comes too late to hang up.
    let mut page = PhonePage::new("call");
    for choice in [popup::Choice::Mute(true), popup::Choice::Decline, popup::Choice::Answer] {
        *page.app.popup_clicked.lock().unwrap() = Some(choice);
        page.app.update_popup(&page.ctx);
        assert!(page.commands.try_recv().is_err(), "{choice:?}");
    }
    page.app.tracked[0].connected = Instant::now().checked_sub(Duration::from_secs(5));
    *page.app.popup_clicked.lock().unwrap() = Some(popup::Choice::Mute(true));
    page.app.update_popup(&page.ctx);
    assert!(matches!(page.commands.try_recv(), Ok(Command::Mute(true))));
    *page.app.popup_clicked.lock().unwrap() = Some(popup::Choice::HangUp);
    page.app.update_popup(&page.ctx);
    assert!(matches!(page.commands.try_recv(), Ok(Command::Hangup)));
    // Closing leaves the call alone; the next one is shown again.
    *page.app.popup_clicked.lock().unwrap() = Some(popup::Choice::Close);
    page.app.update_popup(&page.ctx);
    page.app.elsewhere = true;
    assert!(page.commands.try_recv().is_err() && page.app.popup_call().is_none());
    let next = page.app.state.clone();
    page.app.tracked.clear();
    page.app.state.call = None;
    page.app.on_state(next, &page.ctx);
    assert!(page.app.popup_call().is_some());
}

#[test]
fn shows_the_picture_of_the_caller() {
    let page = PhonePage::new("incoming");
    let (mut app, ctx) = (page.app, page.ctx);
    let photo = |app: &mut App, peer: &str| {
        app.state.call.as_mut().unwrap().peer = peer.into();
        app.update_popup(&ctx);
        app.popup_call().unwrap().photo
    };
    let erika = photo(&mut app, "Erika Muster (1001)");
    assert!(erika.is_some());
    // The number alone tells who it is, in any way of writing it.
    assert_eq!(photo(&mut app, "00491701234567"), erika);
    assert_eq!(photo(&mut app, "1002"), None, "has no picture");
    assert_eq!(photo(&mut app, "0301112223"), None, "unknown");
    // A number two contacts share goes with the one whose name is shown.
    let picture = Some("demo".to_string());
    let shared = |first: &str, last: &str, picture: &Option<String>| Contact { id: "c1".into(), picture: picture.clone(), ..contact(first, last, "77") };
    app.set_contacts(vec![shared("Anna", "A", &picture), shared("Berta", "B", &None)]);
    assert_eq!((app.named("77").as_str(), photo(&mut app, "77")), ("Berta B (77)", None));
    app.set_contacts(vec![shared("Anna", "A", &None), shared("Berta", "B", &picture)]);
    assert!(photo(&mut app, "77").is_some());
}
