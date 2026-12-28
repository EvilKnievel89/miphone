//! Contacts and numbers.

use eframe::egui;
use egui_material_icons::icons::ICON_FILTER_ALT;
use miphone::micollab::{self, Contact};
use miphone::wsp::Presence;
use miphone::{tr, trf};
use tokio::sync::mpsc;

use crate::contacts::{contact_matches, dial_key, initials, number_key, sort_contacts, ContactForm};
use crate::tests::{contact, texts};
use crate::App;

#[test]
fn contact_form_roundtrips() {
    let form = ContactForm {
        first_name: " Petra ".into(),
        last_name: "Klein".into(),
        company: "Beispiel Handwerk".into(),
        email: "petra@example.org".into(),
        numbers: ["".into(), " 0170 1234567 ".into(), "030 5550100".into()],
        ..ContactForm::default()
    };
    assert!(form.complete() && !ContactForm { company: "Nur Firma".into(), ..ContactForm::default() }.complete());
    let mut contact = form.contact();
    assert_eq!((contact.name().as_str(), contact.id.as_str(), contact.presence_id.as_ref()), ("Petra Klein", "", None));
    let phones: Vec<(&str, &str)> = contact.phones.iter().map(|p| (p.label.as_str(), p.number.as_str())).collect();
    assert_eq!(phones, vec![("Mobil", "0170 1234567"), ("Privat", "030 5550100")], "empty numbers are left out");

    // Opened again, every value is in its field and saving changes nothing.
    contact.id = "own-7".into();
    let again = ContactForm::edit(&contact);
    assert_eq!((again.id.as_str(), again.first_name.as_str(), &again.numbers), ("own-7", "Petra", &["".to_string(), "0170 1234567".into(), "030 5550100".into()]));
    assert_eq!(again.contact(), contact);
    // A number to save goes to the field of its kind.
    assert_eq!(ContactForm::for_number(" +49 170 1234567 ").numbers, [String::new(), "+49 170 1234567".into(), String::new()]);
    assert_eq!(ContactForm::for_number("030 5550100").numbers, ["030 5550100".to_string(), String::new(), String::new()]);
    // Numbers of a kind the form does not know are kept in the free fields.
    let foreign = Contact { phones: vec![contact.phones[0].clone(), micollab::Phone { number: "1001".into(), label: "Work".into() }], ..contact };
    assert_eq!(ContactForm::edit(&foreign).numbers, ["1001".to_string(), "0170 1234567".into(), String::new()]);
}

#[test]
fn searches_contacts() {
    let c = contact("Erika", "Muster", "+49 30 1234-56");
    for needle in ["", "eri", "muster", "erika mu", "vertrieb", "3012", "+4930", "34-56"] {
        assert!(contact_matches(&c, needle), "{needle:?} should match");
    }
    for needle in ["max", "technik", "999"] {
        assert!(!contact_matches(&c, needle), "{needle:?} should not match");
    }
    assert!(contact_matches(&c, "muster, er"));
    assert_eq!(dial_key("+49 (30) 12-34"), "+49301234");
}

#[test]
fn compares_numbers_written_differently() {
    // One national number in every form a telephone system or a contact may use.
    for written in ["+49 170 1234567", "0049 170 1234567", "00170 1234567", "0170 1234567", "+49 (0) 170 1234567", "0170/123-4567"] {
        assert_eq!(number_key(written), "01701234567", "{written}");
    }
    // Extensions, short numbers and numbers of other countries stay as they are.
    for (written, key) in [("1001", "1001"), ("8*1002", "81002"), ("0", "0"), ("00", "00"), ("110", "110"), ("+33 1 23 45", "+3312345"), ("", "")] {
        assert_eq!(number_key(written), key, "{written}");
    }
    // A contact saved with +49 is found by a search in the national form and the other way round.
    let c = contact("Erika", "Muster", "+49 170 1234567");
    assert!(contact_matches(&c, "0170 123") && contact_matches(&c, "+49170") && contact_matches(&c, "4567"));
    assert!(contact_matches(&contact("Max", "Beispiel", "0170 1234567"), "+49 170 12"));
    assert!(!contact_matches(&c, "0171"));
}

#[test]
fn filters_the_contacts_who_are_available() {
    let ctx = egui::Context::default();
    let mut app = App::empty(&eframe::CreationContext::_new_kittest(ctx.clone()));
    app.enter_demo("contacts");
    let (tx, mut watch_changed) = mpsc::unbounded_channel();
    app.watch_signal = Some(tx);
    let mut time = 0.0;
    let mut pointer = egui::Pos2::ZERO;
    // Draws the page `seconds` later, after a click on this text if there is one.
    let mut draw = |app: &mut App, seconds: f64, click: &str| {
        let mut shown = Vec::new();
        for step in 0..5 {
            time += if step == 0 { seconds } else { 0.01 };
            let button = |pressed| egui::Event::PointerButton { pos: pointer, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
            let events = match step {
                2 if !click.is_empty() => vec![egui::Event::PointerMoved(pointer), button(true)],
                3 if !click.is_empty() => vec![button(false)],
                _ => vec![],
            };
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(340.0, 590.0));
            let input = egui::RawInput { screen_rect: Some(screen), time: Some(time), events, focused: true, ..Default::default() };
            let mut output = ctx.run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| app.contacts_page(ui));
            });
            output.textures_delta.clear();
            shown = texts(&output);
            if step == 1 && !click.is_empty() {
                pointer = shown.iter().find(|(text, _)| text == click).unwrap_or_else(|| panic!("{click:?} is not shown")).1;
            }
        }
        shown.into_iter().map(|(text, _)| text).collect::<Vec<_>>()
    };
    let has = |shown: &[String], text: &str| shown.iter().any(|t| t == text);

    let all = draw(&mut app, 0.1, "");
    assert!(has(&all, "Erika Muster") && has(&all, "Max Beispiel") && has(&all, "Jonas Weber"));
    // One is in a call, one is away, of one nothing is known.
    let filtered = draw(&mut app, 0.1, ICON_FILTER_ALT.codepoint);
    assert!(app.only_available && has(&filtered, "Erika Muster"));
    assert!(!has(&filtered, "Max Beispiel") && !has(&filtered, "Anna Schmidt") && !has(&filtered, "Jonas Weber"));
    assert_eq!(app.watchlist.lock().unwrap().len(), 4, "the hidden ones are watched too");
    // The list follows the status.
    let idle = app.contact_presence["c1@demo"].clone();
    app.contact_presence.insert("c4@demo".into(), idle.clone());
    app.contact_presence.remove("c1@demo");
    let filtered = draw(&mut app, 0.1, "");
    assert!(has(&filtered, "Jonas Weber") && !has(&filtered, "Erika Muster"));
    // A search finds everybody, also in the external address books, and a click on the
    // button changes nothing meanwhile.
    app.phone_book = vec![Contact { id: "carddav:1".into(), ..contact("Erika", "Extern", "5") }];
    app.contact_search = "erika".into();
    for click in ["", ICON_FILTER_ALT.codepoint] {
        let found = draw(&mut app, 0.1, click);
        assert!(has(&found, "Erika Muster") && has(&found, "Erika Extern") && !has(&found, "Jonas Weber"));
    }
    // Afterwards the filter is back and asks for the status of all of them again.
    app.contact_search = " ".into();
    let filtered = draw(&mut app, 60.0, "");
    assert!(app.only_available && has(&filtered, "Jonas Weber") && !has(&filtered, "Erika Muster") && !has(&filtered, "Erika Extern"));
    assert_eq!((app.available_scan.progress(), app.watchlist.lock().unwrap().len()), (Some((0, 4)), 4));
    app.contact_search.clear();
    // The user's own contacts are not filtered, and the button does nothing there.
    let own = draw(&mut app, 0.1, tr!("Eigene", "Own"));
    assert!(has(&own, "Petra Klein"));
    assert!(has(&draw(&mut app, 0.1, ICON_FILTER_ALT.codepoint), "Petra Klein") && app.only_available);
    draw(&mut app, 0.1, tr!("Firma", "Company"));
    assert!(has(&draw(&mut app, 0.1, ICON_FILTER_ALT.codepoint), "Max Beispiel") && !app.only_available, "off again");

    // Of a large directory the server is asked part by part; the last one is found as well.
    let people = (0..1000).map(|i| Contact { id: format!("p{i}"), presence_id: Some(format!("P{i}@demo")), ..contact(&format!("Person{i:04}"), "", "1") });
    app.set_contacts(people.collect());
    app.contact_presence.clear();
    while watch_changed.try_recv().is_ok() {}
    let mut filtered = draw(&mut app, 0.1, ICON_FILTER_ALT.codepoint);
    assert!(has(&filtered, &trf!("Status wird abgefragt ... {} von {}", "Asking for the status ... {} of {}", 0, 1000)));
    for _ in 0..5 {
        // What the server answers: two of them are there.
        if watch_changed.try_recv().is_ok() {
            for id in app.watchlist.lock().unwrap().iter().map(|id| id.to_lowercase()) {
                let there = id == "p3@demo" || id == "p999@demo";
                app.contact_presence.insert(id, if there { idle.clone() } else { Presence::default() });
            }
        }
        filtered = draw(&mut app, 2.0, "");
    }
    assert!(has(&filtered, "Person0003") && has(&filtered, "Person0999") && !has(&filtered, "Person0004"));
    assert_eq!(app.available_scan.progress(), None);
}

#[test]
fn sorts_contacts_by_the_part_shown_first() {
    let mut list = vec![contact("Zoe", "Adler", "1"), contact("anna", "Zimmer", "2"), contact("Anna", "Berg", "3")];
    let order = |l: &[Contact]| l.iter().map(|c| c.phones[0].number.clone()).collect::<String>();
    sort_contacts(&mut list, false);
    assert_eq!(order(&list), "321");
    sort_contacts(&mut list, true);
    assert_eq!(order(&list), "132");
}

#[test]
fn builds_initials() {
    assert_eq!(initials("Erika Muster"), "EM");
    assert_eq!(initials("Erika von Muster"), "EM");
    assert_eq!(initials("e.muster@example.org"), "EM");
    assert_eq!(initials("Muster, Erika"), "ME");
    assert_eq!(initials("erika"), "E");
    assert_eq!(initials("Änne Österle"), "ÄÖ");
    assert_eq!(initials("  "), "?");
}
