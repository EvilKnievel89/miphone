//! Sample data for `--demo`, to work on the layout without a connection.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use miphone::micollab::{self, Contact, Status};
use miphone::store::{AddressBook, CxLogin};
use miphone::ua::{CallPhase, CallSnapshot, End};
use miphone::update::Release;
use miphone::wsp::Presence;
use miphone::{cti, tr};

use crate::backend::{offline_text, ContactGroup};
use crate::books::{BookForm, BookState};
use crate::calls::Tracked;
use crate::contacts::{ContactForm, ContactTab};
use crate::history::HistoryEntry;
use crate::login::LinkForm;
use crate::settings::Section;
use crate::updates::UpdateState;
use crate::widgets::Widget;
use crate::{agent, levels, numbers, pictures, statuses, App, Page};

impl App {
    pub fn enter_demo(&mut self, variant: &str) {
        self.demo = true;
        self.logged_in = true;
        self.number = Some("1234".into());
        self.user_name = "Max Mustermann".into();
        self.status_line = tr!("Demo-Modus ohne Verbindung", "Demo mode without a connection").into();
        self.state.registered = true;
        let now = chrono::Local::now();
        let entry = |peer: &str, incoming, answered, minutes, secs| HistoryEntry {
            peer: peer.into(),
            incoming,
            answered,
            forwarded: false,
            started: now - chrono::Duration::minutes(minutes),
            duration: answered.then(|| Duration::from_secs(secs)),
        };
        let status = |id: i64, name: &str, im: &str, calls| Status { id: id.into(), name: name.into(), im_status: im.into(), available_for_calls: calls, from_teams: false, message: None };
        self.statuses = vec![status(1, "Im Büro", "Idle", true), status(2, "Mobil", "Away", true), status(3, "Nicht stören", "Away", false)];
        self.current_status = self.statuses.first().cloned();
        self.own_message.on_server(Some(if variant == "message" { String::new() } else { "Bis 12 Uhr im Termin".into() }));
        let person = |id: &str, first: &str, last: &str, dept: &str, numbers: &[&str]| Contact {
            id: id.into(),
            first_name: first.into(),
            last_name: last.into(),
            department: dept.into(),
            phones: numbers.iter().map(|n| micollab::Phone { number: (*n).into(), label: "Work".into() }).collect(),
            presence_id: Some(format!("{id}@demo")),
            ..Contact::default()
        };
        self.set_contacts(vec![
            person("c1", "Erika", "Muster", "Vertrieb", &["1001", "0170 1234567", "+49 30 1234567"]),
            person("c2", "Max", "Beispiel", "Technik", &["1002"]),
            person("c3", "Anna", "Schmidt", "Buchhaltung", &["1003"]),
            person("c4", "Jonas", "Weber", "Technik", &["1004"]),
        ]);
        // Two of them have a picture.
        for (contact, background, clothes) in [("c1", [120, 170, 200], [40, 60, 90]), ("c4", [200, 180, 140], [70, 110, 90])] {
            self.pictures.insert_sample(contact, "demo", pictures::sample(background, clothes));
            self.contacts.iter_mut().filter(|c| c.id == contact).for_each(|c| c.picture = Some("demo".into()));
        }
        self.rebuild_names();
        self.groups = vec![ContactGroup { name: "Favoriten".into(), members: vec!["c1".into(), "c4".into()] }];
        self.set_own_contacts(vec![
            Contact { company: "Beispiel Handwerk".into(), presence_id: None, ..person("own-1", "Petra", "Klein", "", &["030 5550100"]) },
            Contact { presence_id: None, ..person("own-2", "Tom", "Berger", "", &[]) },
        ]);
        let seen = |telephony: &str, external: &str, name: &str| Presence {
            telephony_state: telephony.into(),
            external_presence: external.into(),
            status_name: name.into(),
            available_for_calls: true,
            ..Presence::default()
        };
        let saying = |text: &str, presence| Presence { message: Some(text.into()), ..presence };
        self.contact_presence = HashMap::from([
            ("c1@demo".to_string(), saying("Heute Nachmittag auf der Messe, dringende Fragen bitte an Max Beispiel", seen("Idle", "Default", "Im Büro"))),
            ("c2@demo".to_string(), saying("", seen("In A Call", "Default", "Im Büro"))),
            ("c3@demo".to_string(), seen("Idle", "Away", "Abwesend")),
        ]);
        self.history = vec![entry("Erika Muster (1001)", true, true, 95, 312), entry("0170 1234567", false, true, 40, 75), entry("1002", true, false, 12, 0)];
        let call = |phase| CallSnapshot { id: 1, peer: "Erika Muster (1001)".into(), queue: None, incoming: true, phase, muted: false, codec: Some("opus".into()), levels: None };
        match variant {
            "dial" => self.dial = "03012".into(),
            "cat" => self.widget_below_pad = Widget::Cat,
            "dog" => self.widget_below_pad = Widget::Dog,
            "bark" => {
                self.widget_below_pad = Widget::Dog;
                self.state.call = Some(CallSnapshot { codec: None, ..call(CallPhase::Incoming) });
            }
            "recent" => {
                // Enough calls to fill the widget below the dial pad.
                let earlier = (1..=12).rev().map(|n| entry(["1003", "030 5550100", "1004"][n % 3], n % 2 == 0, n % 4 != 0, n as i64 * 400, 60));
                self.history.splice(0..0, earlier);
                self.widget_below_pad = Widget::History;
            }
            "call" => {
                self.state.call = Some(CallSnapshot { levels: Some(levels::sample()), ..call(CallPhase::Active) });
                self.tracked = vec![Tracked { id: 1, peer: "Erika Muster (1001)".into(), incoming: true, started: now, connected: Some(Instant::now()), forwarded: false }];
            }
            "consult" => {
                self.enter_demo("call");
                (self.number, self.acd) = (Some("1000".into()), true);
                for (name, cause, session, primary, features, number, person) in [
                    ("CallEstablishedEvent", "Answered", "A1", "", 2099200, "1001", "Erika Muster"),
                    ("CallOriginatedEvent", "ConsCallInvoked", "A2", "A1", 2560000, "1001", "Erika Muster"),
                    ("CallEstablishedEvent", "Answered", "A2", "A1", 471680, "1002", "Max Beispiel"),
                ] {
                    let event = serde_json::json!({ "EVENT__NAME": name, "EVENT_CAUSE_TEXT": cause, "SESSION_ID": session, "PRIMARY_CALL_ID": primary, "THIS_DEVICE_NUM": "1000",
                        "ALLOWED_FEATURES": features, "DI2_OTHER_DEVICE_DN": number, "DI2_OTHER_DEVICE_NAME": person });
                    if let Some(event) = cti::CallEvent::parse(&event) {
                        self.on_call_event(&event);
                    }
                }
            }
            "dialing" => {
                self.state.call = Some(CallSnapshot { incoming: false, codec: None, ..call(CallPhase::Dialing) });
                self.tracked = vec![Tracked { id: 1, peer: "Erika Muster (1001)".into(), incoming: false, started: now, connected: None, forwarded: false }];
            }
            "incoming" => self.state.call = Some(CallSnapshot { codec: None, ..call(CallPhase::Incoming) }),
            "queue" => self.state.call = Some(CallSnapshot { queue: Some("Kundendienst".into()), codec: None, ..call(CallPhase::Incoming) }),
            "history" => self.page = Page::History,
            "contacts" => self.page = Page::Contacts,
            "available" => (self.page, self.only_available) = (Page::Contacts, true),
            "numbers" => {
                self.page = Page::Contacts;
                self.demo_number_menu = true;
            }
            "own" => {
                self.page = Page::Contacts;
                self.contact_tab = ContactTab::Own;
            }
            "newcontact" => {
                self.page = Page::Contacts;
                self.contact_form = Some(ContactForm::default());
            }
            "savenumber" => self.save_offer = Some("0170 7654321".into()),
            "missed" => self.missed_calls = 2,
            "closing" => self.closing = Some(Instant::now()),
            "settings" => {
                self.page = Page::Settings;
                self.can_switch_account = true;
            }
            "ringing" => self.show_section(Section::Ringing),
            "audio" => self.show_section(Section::Audio),
            "connection" => {
                self.show_section(Section::Connection);
                self.can_switch_account = true;
            }
            "general" => self.show_section(Section::General),
            "books" | "newbook" => {
                self.show_section(Section::Contacts);
                self.books_window = true;
                let book = |id: &str, name: &str, url: &str, user: &str| AddressBook { id: id.into(), kind: AddressBook::CARDDAV.into(), name: name.into(), url: url.into(), user: user.into(), password: String::new() };
                self.address_books = vec![
                    book("b1", "Kunden", "https://dav.example.org/.well-known/carddav", ""),
                    book("b2", "Lieferanten", "https://cloud.example.com/remote.php/dav/addressbooks/users/max/lieferanten/", "max"),
                    book("b3", "Verband", "https://adressen.example.net/dav/", "max"),
                ];
                let people = |n: usize| (0..n).map(|i| Contact { id: format!("carddav:{n}-{i}"), ..Contact::default() }).collect::<Vec<_>>();
                self.book_contacts = HashMap::from([("b1".to_string(), people(1256)), ("b3".to_string(), people(87))]);
                self.book_states = HashMap::from([("b1".to_string(), BookState::Loaded), ("b2".to_string(), BookState::Loading), ("b3".to_string(), BookState::Failed("CardDAV: adressen.example.net lehnt Benutzername oder Kennwort ab".into()))]);
                self.merge_address_books();
                if variant == "newbook" {
                    self.book_form = Some(BookForm::default());
                }
            }
            "status" => self.demo_status_menu = true,
            "agent" => self.agent = agent::Agent::sample(true),
            "team" => {
                self.agent = agent::Agent::sample(false);
                self.page = Page::Team;
            }
            "cx" => {
                self.show_section(Section::ContactCenter);
                self.agent = agent::Agent::sample(false);
                self.cx_login = CxLogin { server: "cx.example.org".into(), user: "max.mustermann@example.org".into(), password: "geheim".into() };
                self.cx_form = agent::Form::of(&self.cx_login);
            }
            "message" => self.own_message.edit(),
            "offline" => {
                self.demo_status_menu = true;
                self.state.registered = false;
                self.offline = Some(End::Evicted);
                self.status_from_teams = Some(true);
                self.status_line = offline_text(End::Evicted).into();
            }
            "teams" => {
                self.demo_status_menu = true;
                self.status_from_teams = Some(true);
                self.statuses = vec![Status { from_teams: true, ..status(1, "Available", "Idle", true) }];
                self.current_status = self.statuses.first().cloned();
            }
            "managestatus" | "editstatus" => {
                self.show_section(Section::Reach);
                self.status_from_teams = Some(true);
                (self.status_window, self.status_page) = (true, statuses::Page::sample());
                if variant == "editstatus" {
                    self.status_page.open(0);
                }
            }
            "mynumbers" | "editnumber" => {
                self.show_section(Section::Reach);
                (self.numbers_window, self.numbers_page) = (true, numbers::Page::sample());
                if variant == "editnumber" {
                    self.numbers_page.open(Some(5));
                }
            }
            "update" => {
                self.update = UpdateState::Available(Release::sample("9.9.9"));
                self.update_window = true;
            }
            // The login form as on first start, without reading or writing saved data.
            "login" => self.logged_in = false,
            "link" => {
                self.logged_in = false;
                self.login.link = Some(LinkForm::default());
            }
            "reset" => {
                self.logged_in = false;
                self.login.confirm_reset = true;
            }
            _ => {}
        }
    }
}
