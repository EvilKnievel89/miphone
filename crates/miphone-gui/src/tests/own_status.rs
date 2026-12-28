//! Status, message and connection of the user.

use eframe::egui;
use miphone::ua::{Command, End};
use tokio::sync::mpsc;

use crate::backend::{connect_again, offline_text, OwnChange};
use crate::tests::{texts, PhonePage};

#[test]
fn disconnects_and_connects_the_phone() {
    let mut page = PhonePage::new("status");
    page.header = true;
    for _ in 0..3 {
        page.draw(0.1, vec![]);
    }
    page.click("Trennen");
    assert!(matches!(page.commands.try_recv(), Ok(Command::Disconnect)));
    assert!(page.app.offline.is_none(), "not before the server was told");
    page.app.state.registered = false;
    page.app.offline = Some(End::Evicted);
    page.draw(0.1, vec![]);
    page.draw(0.1, vec![]);
    assert!(page.shows(offline_text(End::Evicted)) && !page.shows("Trennen"));
    page.click("Verbinden");
    assert!(matches!(page.commands.try_recv(), Ok(Command::Connect)));
    assert!(page.app.offline.is_none());
    // Not during a call, which would end.
    let mut page = PhonePage::new("call");
    (page.header, page.app.demo_status_menu) = (true, true);
    for _ in 0..3 {
        page.draw(0.1, vec![]);
    }
    page.click("Trennen");
    assert!(page.commands.try_recv().is_err());
}

#[test]
fn changes_and_deletes_the_personal_message() {
    let mut page = PhonePage::new("phone");
    let (tx, mut changes) = mpsc::channel(4);
    (page.header, page.app.status_choice) = (true, Some(tx));
    page.draw(0.1, vec![]);
    page.draw(0.1, vec![]);
    let key = |key| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() };
    let all = || egui::Event::Key { key: egui::Key::A, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::COMMAND };
    let mut sent = || if let Ok(OwnChange::Message(text)) = changes.try_recv() { Some(text) } else { None };

    // With a number in the field, which neither the digits nor Enter are to touch.
    page.app.dial = "1002".into();
    page.click("Bis 12 Uhr im Termin");
    page.draw(0.1, vec![all()]);
    page.type_text("Bis 15 Uhr");
    page.draw(0.1, vec![egui::Event::Text("0".into()), key(egui::Key::Enter)]);
    page.draw(0.1, vec![]);
    assert_eq!(sent().as_deref(), Some("Bis 15 Uhr0"));
    assert!(page.shows("Bis 15 Uhr0"), "shown at once");
    assert_eq!(page.app.dial, "1002");
    assert!(page.commands.try_recv().is_err(), "no call");

    // Going to another program and back leaves the field open and sends nothing.
    page.click("Bis 15 Uhr0");
    page.type_text(" im");
    page.focused = false;
    page.draw(0.1, vec![]);
    page.draw(0.1, vec![]);
    assert_eq!(sent(), None);
    page.focused = true;
    page.type_text(" Haus");
    page.draw(0.1, vec![key(egui::Key::Enter)]);
    assert_eq!(sent().as_deref(), Some("Bis 15 Uhr0 im Haus"));
    page.app.own_message.on_refused();
    page.app.own_message.on_server(Some("Bis 15 Uhr0".into()));
    page.draw(0.1, vec![]);

    // Escape leaves it, and so does a click elsewhere without a change, even if another
    // client changed the message meanwhile.
    page.click("Bis 15 Uhr0");
    page.type_text("x");
    page.draw(0.1, vec![key(egui::Key::Escape)]);
    page.draw(0.1, vec![]);
    assert!(page.shows("Bis 15 Uhr0"));
    page.click("Bis 15 Uhr0");
    page.app.own_message.on_server(Some("Im Lager".into()));
    page.click("5");
    assert!(page.shows("Im Lager"));
    assert_eq!(sent(), None);
    // With a change the click elsewhere saves.
    page.click("Im Lager");
    page.type_text(" 2");
    page.click("5");
    assert_eq!(sent().as_deref(), Some("Im Lager 2"));

    // The server refuses: what it has is shown again.
    page.app.own_message.on_refused();
    page.draw(0.1, vec![]);
    assert!(page.shows("Im Lager"));
    page.click(egui_material_icons::icons::ICON_CLOSE.codepoint);
    assert_eq!(sent().as_deref(), Some(""));
    assert!(page.shows("Nachricht eingeben ..."));
    // A notification that does not name the message says nothing about it.
    page.app.own_message.on_server(None);
    assert_eq!(page.app.own_message.text(), Some(""));
    page.app.logout();
    page.draw(0.1, vec![]);
    assert!(!page.app.own_message.known() && !page.shows("Nachricht eingeben ..."));
}

#[test]
fn waits_until_the_user_connects_again() {
    let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
    let (tx, mut rx) = mpsc::channel(8);
    for command in [Command::Disconnect, Command::Hangup, Command::Connect, Command::Mute(true), Command::Quit] {
        tx.try_send(command).unwrap();
    }
    assert!(runtime.block_on(connect_again(&mut rx)));
    assert!(!runtime.block_on(connect_again(&mut rx)), "the user quits");
    drop(tx);
    assert!(!runtime.block_on(connect_again(&mut rx)));
}

#[test]
fn says_that_teams_manages_the_status() {
    let mut page = PhonePage::new("status");
    let shown = |page: &mut PhonePage| {
        let (app, ctx) = (&mut page.app, page.ctx.clone());
        let mut output = egui::FullOutput::default();
        for _ in 0..3 {
            output = ctx.run_ui(egui::RawInput::default(), |ui| app.own_status(ui, 200.0));
            output.textures_delta.clear();
        }
        texts(&output).into_iter().map(|(text, _)| text).collect::<Vec<_>>()
    };
    let note = |texts: &[String]| texts.iter().any(|text| text.contains("Microsoft Teams"));
    let listed = |texts: &[String]| texts.iter().any(|text| text == "Im Büro");
    let texts = shown(&mut page);
    assert!(listed(&texts) && !note(&texts), "{texts:?}");
    page.app.status_from_teams = Some(true);
    let texts = shown(&mut page);
    assert!(note(&texts) && !listed(&texts), "{texts:?}");
    // Until the server has told, the current status gives it away; after that it does not count.
    page.app.current_status.as_mut().unwrap().from_teams = true;
    page.app.status_from_teams = None;
    assert!(note(&shown(&mut page)));
    page.app.status_from_teams = Some(false);
    assert!(listed(&shown(&mut page)));
}
