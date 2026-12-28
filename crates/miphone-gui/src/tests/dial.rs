//! The dial pad and what is around it.

use eframe::egui;
use egui_material_icons::icons::{ICON_BACKSPACE, ICON_CALL};
use miphone::micollab::Contact;
use miphone::ua::{CallPhase, CallSnapshot, Command};
use miphone::{tr, trf};

use crate::dial::{suggestions, SUGGESTIONS_SHOWN};
use crate::tests::{contact, PhonePage};
use crate::widgets::Widget;

#[test]
fn suggests_contacts_for_the_number_dialled() {
    let mut list = vec![contact("Erika", "Muster", "+49 30 1234567"), contact("Max", "Beispiel", "1002"), contact("", "", "1003"), contact("Petra", "Klein", "030 1234567")];
    let names = |list: &[Contact], typed: &str| suggestions(list.iter(), typed).into_iter().map(|s| s.name).collect::<Vec<_>>();
    // The number as typed and as written may differ; the first of two with the same counts.
    for typed in ["030", "030 123", "+4930", "0049 30 1", "0301234567"] {
        assert_eq!(names(&list, typed), ["Erika Muster"], "{typed}");
    }
    assert_eq!(suggestions(list.iter(), "030")[0].number, "+49 30 1234567", "as the contact has it");
    assert_eq!(names(&list, "100"), ["Max Beispiel"], "nobody without a name");
    // Too short, in the middle of a number, or nobody's.
    for typed in ["", "03", "abc", "234", "0301234568"] {
        assert!(names(&list, typed).is_empty(), "{typed}");
    }
    list.extend((0..9).map(|i| contact("Nr", "X", &format!("555{i}"))));
    assert_eq!(names(&list, "555").len(), SUGGESTIONS_SHOWN);
}

#[test]
fn dials_with_the_pad_and_holds_the_zero_for_plus() {
    let mut page = PhonePage::new("phone");
    page.point_at("0");
    page.button(true, 0.1);
    page.draw(0.3, vec![]);
    assert_eq!(page.app.dial, "", "not held long enough yet");
    page.draw(0.3, vec![]);
    page.draw(0.1, vec![]);
    assert_eq!(page.app.dial, "+", "once, however long it is held");
    page.button(false, 0.05);
    page.draw(0.1, vec![]);
    assert_eq!(page.app.dial, "+", "letting go adds no 0");
    for key in ["4", "9", "0", "0"] {
        page.click(key);
    }
    assert_eq!(page.app.dial, "+4900");
    page.click(ICON_BACKSPACE.codepoint);
    assert_eq!(page.app.dial, "+490");
}

#[test]
fn a_double_right_click_below_the_pad_chooses_the_widget() {
    let mut page = PhonePage::new("phone");
    let shown = |page: &PhonePage| page.texts.iter().map(|(text, _)| text.clone()).collect::<Vec<_>>();
    let before = shown(&page);
    let right_click = |page: &mut PhonePage| {
        for pressed in [true, false] {
            let event = egui::Event::PointerButton { pos: page.pointer, button: egui::PointerButton::Secondary, pressed, modifiers: Default::default() };
            page.draw(0.05, vec![event]);
        }
        page.draw(0.05, vec![]);
    };
    // Between the call button and the summary of the day.
    page.pointer = egui::pos2(170.0, 535.0);
    page.draw(0.1, vec![egui::Event::PointerMoved(page.pointer)]);
    page.draw(1.0, vec![]);
    assert_eq!(shown(&page), before, "nothing shows that there is something");
    right_click(&mut page);
    assert!(!page.shows(Widget::History.label()), "one click does nothing");
    right_click(&mut page);
    assert!(page.shows(Widget::Empty.label()) && page.shows(Widget::History.label()));
    page.click(Widget::History.label());
    page.draw(1.0, vec![]);
    assert!(page.app.widget_below_pad == Widget::History);
    assert!(!page.shows(Widget::Empty.label()), "the menu has closed");
    let latest = page.app.named("1002");
    assert!(page.shows(&latest), "{:?}", page.texts);
}

#[test]
fn the_pad_stays_in_its_place_with_any_widget() {
    let mut page = PhonePage::new("phone");
    let keys = |page: &PhonePage| page.texts.iter().filter(|(text, _)| ["1", "5", "0", ICON_CALL.codepoint].contains(&text.as_str())).cloned().collect::<Vec<_>>();
    let before = keys(&page);
    assert_eq!(before.len(), 4);
    for widget in Widget::ALL {
        page.app.widget_below_pad = widget;
        page.draw(0.1, vec![]);
        assert_eq!(keys(&page), before, "{widget:?}");
    }
}

#[test]
fn the_cat_moves_and_leaves_the_pad_alone() {
    let mut page = PhonePage::new("cat");
    // It begins sitting left of the middle.
    for (x, purrs) in [(280.0, false), (174.0, true)] {
        page.pointer = egui::pos2(x, 545.0);
        page.draw(0.1, vec![egui::Event::PointerMoved(page.pointer)]);
        page.button(true, 0.1);
        page.button(false, 0.1);
        assert_eq!(page.app.cat.purrs(), purrs, "clicked at {x}");
    }
    for _ in 0..200 {
        page.draw(0.125, vec![]);
    }
    page.click("5");
    assert_eq!(page.app.dial, "5");
}

#[test]
fn the_dog_barks_until_the_call_is_taken() {
    let mut page = PhonePage::new("bark");
    assert!(page.app.dog.barks());
    page.draw(5.0, vec![]);
    assert!(page.app.dog.barks());
    let call = page.app.state.call.clone().unwrap();
    page.app.state.call = Some(CallSnapshot { phase: CallPhase::Active, ..call });
    page.draw(0.1, vec![]);
    assert!(!page.app.dog.barks(), "in the call it is quiet");
    // One made from here is no reason to bark.
    let call = page.app.state.call.clone().unwrap();
    page.app.state.call = Some(CallSnapshot { phase: CallPhase::Dialing, incoming: false, ..call });
    page.draw(0.1, vec![]);
    assert!(!page.app.dog.barks());
    page.app.state.call = None;
    page.pointer = egui::pos2(174.0, 545.0);
    page.draw(0.1, vec![egui::Event::PointerMoved(page.pointer)]);
    page.button(true, 0.1);
    page.button(false, 0.1);
    assert!(page.app.dog.gives_paw());
}

#[test]
fn a_double_click_on_a_recent_call_takes_its_number() {
    let mut page = PhonePage::new("phone");
    page.app.widget_below_pad = Widget::History;
    page.draw(0.1, vec![]);
    // The second call from the top.
    let call = page.app.named("0170 1234567");
    page.point_at(&call);
    let click = |page: &mut PhonePage| {
        page.button(true, 0.05);
        page.button(false, 0.05);
    };
    click(&mut page);
    assert_eq!(page.app.dial, "", "one click does nothing");
    click(&mut page);
    page.draw(0.1, vec![]);
    page.draw(0.1, vec![]);
    assert_eq!(page.app.dial, "0170 1234567");
    assert!(page.app.suggestions.as_ref().is_some_and(|(_, found)| found.is_empty()), "no list covers the keys");
    assert!(page.commands.try_recv().is_err(), "nobody is called");
}

#[test]
fn offers_contacts_but_not_under_the_mouse_on_the_pad() {
    let mut page = PhonePage::new("phone");
    for key in ["1", "0", "0", "1"] {
        page.click(key);
        assert!(!page.shows("Erika Muster"), "the list would cover the keys being clicked");
    }
    // Away from the keys the list comes up, and a click in it calls.
    page.pointer = egui::pos2(5.0, 5.0);
    page.draw(0.1, vec![egui::Event::PointerMoved(page.pointer)]);
    page.draw(0.1, vec![]);
    page.draw(0.1, vec![]);
    page.click("Erika Muster");
    assert!(matches!(page.commands.try_recv(), Ok(Command::Call(number)) if number == "1001"));
    assert_eq!(page.app.dial, "");

    // During a call the number is only taken, to transfer the call to it.
    let mut page = PhonePage::new("call");
    page.app.dial = "1002".into();
    page.draw(0.1, vec![]);
    page.draw(0.1, vec![]);
    page.click("Max Beispiel");
    assert_eq!(page.app.dial, "1002");
    assert!(page.commands.try_recv().is_err() && !page.shows("Max Beispiel"));
}

#[test]
fn the_dog_stays_as_it_is_when_a_call_rings() {
    let mut shown = 0;
    for (variant, name) in [("bark", "Erika Muster"), ("queue", "Erika Muster-Beispielhausen, Vertrieb und Kundendienst")] {
        for height in (600..=720).step_by(8) {
            let mut page = PhonePage::new(variant);
            page.app.widget_below_pad = Widget::Dog;
            let mut call = page.app.state.call.take();
            call.as_mut().unwrap().peer = format!("{name} (1001)");
            // How large a dot of the dog is and where its last ones are: nothing else is drawn in
            // dots.
            let dog = |page: &mut PhonePage, line: String| {
                page.app.status_line = line;
                let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(400.0, height as f32));
                let mut found = None;
                for _ in 0..2 {
                    let input = egui::RawInput { screen_rect: Some(screen), focused: true, ..Default::default() };
                    let mut output = page.ctx.run_ui(input, |ui| page.app.main_screen(ui));
                    output.textures_delta.clear();
                    let mut dots = output.shapes.iter().filter_map(|clipped| if let egui::Shape::Mesh(mesh) = &clipped.shape { Some(mesh) } else { None });
                    found = dots.next_back().map(|mesh| (mesh.vertices[2].pos.y - mesh.vertices[0].pos.y, mesh.calc_bounds().bottom()));
                }
                found
            };
            let before = dog(&mut page, tr!("Bereit.", "Ready.").into());
            page.app.state.call = call;
            let rung = dog(&mut page, trf!("Eingehender Anruf von {name} (1001).", "Incoming call from {name} (1001)."));
            assert_eq!(rung, before, "{variant} in {height} points");
            shown += i32::from(before.is_some());
        }
    }
    assert!((8..30).contains(&shown), "it is to be seen in high windows only: {shown}");
}

#[test]
fn typed_digits_go_to_the_number() {
    let mut page = PhonePage::new("phone");
    page.type_text("1");
    page.type_text("002");
    assert_eq!(page.app.dial, "1002");
    assert!(page.shows("Max Beispiel"));
    // With the focus in the field every digit still arrives once.
    page.click("1002");
    page.type_text("5");
    assert_eq!(page.app.dial.len(), 5);
    page.type_text("+");
    assert_eq!(page.app.dial.matches('+').count(), 1);
    // The other characters of a number work as well, letters do not.
    let mut page = PhonePage::new("phone");
    page.type_text("+49x*#");
    assert_eq!(page.app.dial, "+49*#");
    // During a call they are tones; there is none for a +.
    let mut page = PhonePage::new("call");
    page.type_text("+");
    assert!(page.commands.try_recv().is_err());
    page.type_text("7");
    assert!(matches!(page.commands.try_recv(), Ok(Command::Dtmf(digit)) if digit == "7"));
    assert_eq!(page.app.dial, "");
}

#[test]
fn pad_decimal_pressed_twice_empties_the_number() {
    use egui::Key;
    // The events of a key as the window sends them.
    let press = |page: &mut PhonePage, key: Key, physical_key: Option<Key>, text: &str, wait: f64| {
        let event = |pressed| egui::Event::Key { key, physical_key, pressed, repeat: false, modifiers: Default::default() };
        page.draw(wait, vec![event(true), egui::Event::Text(text.into())]);
        page.draw(0.02, vec![event(false)]);
    };
    let typed = || {
        let mut page = PhonePage::new("phone");
        page.type_text("1002");
        page
    };
    for (key, text) in [(Key::Comma, ","), (Key::Period, ".")] {
        let mut page = typed();
        press(&mut page, key, None, text, 0.1);
        assert_eq!(page.app.dial, "1002", "once does nothing");
        press(&mut page, key, None, text, 0.2);
        assert_eq!(page.app.dial, "");
        // Also with the focus in the field, which takes the characters first.
        let mut page = typed();
        page.click("1002");
        press(&mut page, key, None, text, 0.1);
        press(&mut page, key, None, text, 0.2);
        assert_eq!(page.app.dial, "");
        page.type_text("7");
        assert_eq!(page.app.dial, "7");
    }
    let mut page = typed();
    press(&mut page, Key::Comma, None, ",", 0.1);
    press(&mut page, Key::Comma, None, ",", 0.8);
    assert_eq!(page.app.dial, "1002", "too slow");
    let mut page = typed();
    press(&mut page, Key::Comma, None, ",", 0.1);
    press(&mut page, Key::Num3, Some(Key::Num3), "3", 0.1);
    press(&mut page, Key::Comma, None, ",", 0.1);
    assert_eq!(page.app.dial, "10023", "another key between");
    let mut page = typed();
    press(&mut page, Key::Comma, Some(Key::Comma), ",", 0.1);
    press(&mut page, Key::Comma, Some(Key::Comma), ",", 0.1);
    assert_eq!(page.app.dial, "1002", "the comma next to the letters");
    // Held down it repeats, which is not a second press.
    let mut page = typed();
    let held = || vec![egui::Event::Key { key: Key::Comma, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() }];
    for _ in 0..5 {
        page.draw(0.05, held());
    }
    assert_eq!(page.app.dial, "1002", "held down");
}
