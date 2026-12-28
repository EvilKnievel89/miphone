//! Consultation calls of an ACD agent. The phone of an agent has a single line, so SIP knows
//! one call only: the telephone system connects it with one partner or the other. Who that is,
//! and what can be done, the MiCollab server tells over its event channel, and there the
//! Mitel client also asks for it (`PUT /ucs/rest/api/v1/call/<session>`).

use std::time::Instant;

use serde_json::{json, Value};

/// What the telephone system allows with a call, from `ALLOWED_FEATURES`.
mod feature {
    pub const ALTERNATE: u32 = 128;
    pub const CONSULTATION: u32 = 2048;
    pub const CANCEL_CONSULTATION: u32 = 4096;
    pub const TRANSFER: u32 = 8192;
    pub const RETRIEVE: u32 = 4194304;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Originated,
    /// It rings at the other end.
    Delivered,
    /// It rings here.
    Received,
    Established,
    Failed,
    Held,
    Retrieved,
    Transferred,
    Cleared,
    Other,
}

/// An event about a call at one of the user's phones.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallEvent {
    /// Number of the phone.
    pub device: String,
    kind: Kind,
    cause: String,
    session: String,
    /// The number of the call at the telephone system, and of the call this one belongs to.
    call: String,
    primary: Option<String>,
    // Handed back to the server the way they came.
    event_call: Value,
    monitor: Value,
    features: Option<u32>,
    /// The other side: number, and name if there is one.
    party: Option<(String, Option<String>)>,
    /// The number that was called; there even if the other side is not named.
    dialled: Option<String>,
}

impl CallEvent {
    /// Whether a call begins with it that has nothing to do with another one.
    pub fn starts_call(&self) -> bool {
        self.kind == Kind::Received || (self.kind == Kind::Originated && self.cause != "ConsCallInvoked")
    }

    pub fn parse(event: &Value) -> Option<CallEvent> {
        let text = |key: &str| event.get(key).and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty()).map(str::to_string);
        let kind = match text("EVENT__NAME")?.as_str() {
            "CallOriginatedEvent" => Kind::Originated,
            "CallDeliveredEvent" => Kind::Delivered,
            "CallReceivedEvent" => Kind::Received,
            "CallEstablishedEvent" => Kind::Established,
            "CallFailedEvent" => Kind::Failed,
            "CallHeldEvent" => Kind::Held,
            "CallRetrievedEvent" => Kind::Retrieved,
            "CallTransferredEvent" => Kind::Transferred,
            "CallClearedEvent" => Kind::Cleared,
            _ => Kind::Other,
        };
        let session = text("SESSION_ID")?;
        let features = event.get("ALLOWED_FEATURES").and_then(|v| v.as_u64().or_else(|| v.as_str()?.trim().parse().ok()));
        // Without a name the server repeats the number in its place.
        let party = text("DI2_OTHER_DEVICE_DN").map(|number| {
            let name = text("DI2_OTHER_DEVICE_NAME").filter(|name| *name != number);
            (number, name)
        });
        Some(CallEvent {
            device: text("THIS_DEVICE_NUM")?,
            kind,
            cause: text("EVENT_CAUSE_TEXT").unwrap_or_default(),
            call: text("GLOBAL_CALL_ID").unwrap_or_else(|| session.split('_').next().unwrap_or_default().to_string()),
            session,
            primary: text("PRIMARY_CALL_ID"),
            event_call: event.get("EVENT_CALL_ID").cloned().unwrap_or(json!("")),
            monitor: event.get("MONITOR_ID").cloned().unwrap_or(json!("")),
            features: features.map(|f| f as u32),
            party,
            dialled: text("DIALED_DIGITS"),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Being set up, or it rings.
    Dialing,
    Active,
    /// The other side is busy or cannot be reached; there is a tone to be heard.
    Failed,
}

/// A call as the telephone system sees it.
#[derive(Debug)]
pub struct Line {
    session: String,
    call: String,
    device: String,
    event_call: Value,
    monitor: Value,
    features: u32,
    /// The call this one was made from, if it is a consultation.
    asked_from: Option<String>,
    pub number: String,
    pub name: Option<String>,
    pub state: State,
    pub held: bool,
    pub connected: Option<Instant>,
}

impl Line {
    fn new(e: &CallEvent) -> Line {
        Line {
            session: e.session.clone(),
            call: e.call.clone(),
            device: e.device.clone(),
            event_call: Value::Null,
            monitor: Value::Null,
            features: 0,
            asked_from: None,
            number: String::new(),
            name: None,
            state: State::Dialing,
            held: false,
            connected: None,
        }
    }

    /// The other side, written as `Name (number)` or just the number.
    pub fn peer(&self) -> String {
        match &self.name {
            Some(name) => format!("{name} ({})", self.number),
            None => self.number.clone(),
        }
    }

    fn allows(&self, features: u32) -> bool {
        self.features & features != 0
    }

    fn answered(&mut self) {
        self.state = State::Active;
        self.connected.get_or_insert_with(Instant::now);
    }

    fn request(&self, feature: &str) -> Request {
        let body = json!({ "feature": feature, "eventCallId": self.event_call, "monitorId": self.monitor, "srcDev": self.device });
        Request { session: self.session.clone(), body }
    }
}

/// Something to ask the server for, about one call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub session: String,
    pub body: Value,
}

/// A change that is more than another state of the same calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// The two others talk to each other now; our call ends.
    Transferred,
    /// The first partner is gone, and the call goes on with the one consulted.
    FirstLeft,
}

/// The calls at the user's phone.
#[derive(Debug, Default)]
pub struct Lines {
    lines: Vec<Line>,
    /// The number asked for: the first event of a consultation does not name it.
    dialled: Option<String>,
}

impl Lines {
    /// Takes in an event about the user's phone; those of other phones are not for here.
    pub fn on_event(&mut self, e: &CallEvent) -> Option<Change> {
        if matches!(e.kind, Kind::Transferred | Kind::Cleared) {
            let two = self.consultation().is_some();
            let line = self.remove(|l| l.session == e.session)?;
            return match e.kind {
                Kind::Transferred => two.then_some(Change::Transferred),
                _ => self.after(&line),
            };
        }
        let index = match self.lines.iter().position(|l| l.session == e.session) {
            Some(index) => index,
            None if e.kind == Kind::Other => return None,
            None => {
                self.lines.push(Line::new(e));
                self.lines.len() - 1
            }
        };
        let line = &mut self.lines[index];
        line.event_call.clone_from(&e.event_call);
        line.monitor.clone_from(&e.monitor);
        if let Some(features) = e.features {
            line.features = features;
        }
        // The first event of a consultation names the partner of the other call.
        if let Some((number, name)) = e.party.clone().filter(|_| e.kind != Kind::Originated) {
            (line.number, line.name) = (number, name);
        } else if let Some(number) = e.dialled.clone().filter(|_| line.number.is_empty()) {
            line.number = number;
        }
        match e.kind {
            Kind::Originated if e.cause == "ConsCallInvoked" => {
                line.asked_from.clone_from(&e.primary);
                line.number = self.dialled.take().unwrap_or_default();
                self.hold_all_but(index);
            }
            Kind::Established => {
                line.answered();
                line.held = false;
            }
            Kind::Failed => line.state = State::Failed,
            Kind::Held => line.held = true,
            Kind::Retrieved => {
                line.answered();
                line.held = false;
                // With the end of a consultation the other call is gone without a word; while
                // it lasts, the calls have changed places.
                let lasts = line.allows(feature::ALTERNATE | feature::CANCEL_CONSULTATION | feature::TRANSFER);
                let other = e.primary.as_ref().filter(|call| **call != e.call);
                if let Some(other) = other.filter(|_| !lasts && e.cause == "RetrieveInvoked")
                    && let Some(gone) = self.remove(|l| l.call == *other)
                {
                    return self.after(&gone);
                }
                self.hold_all_but(index);
            }
            _ => {}
        }
        None
    }

    fn remove(&mut self, fits: impl Fn(&Line) -> bool) -> Option<Line> {
        let index = self.lines.iter().position(fits)?;
        Some(self.lines.remove(index))
    }

    /// What it means for the rest that this call is gone.
    fn after(&mut self, gone: &Line) -> Option<Change> {
        let left = self.lines.iter_mut().find(|l| l.asked_from.as_ref() == Some(&gone.call))?;
        left.asked_from = None;
        Some(Change::FirstLeft)
    }

    /// There is sound for one call only.
    fn hold_all_but(&mut self, index: usize) {
        for (i, line) in self.lines.iter_mut().enumerate() {
            line.held |= i != index && line.state == State::Active;
        }
    }

    /// The call is over.
    pub fn clear(&mut self) {
        *self = Lines::default();
    }

    /// The call a consultation was started from, and the consultation.
    pub fn consultation(&self) -> Option<(&Line, &Line)> {
        let second = self.lines.iter().find(|l| l.asked_from.is_some())?;
        let first = self.lines.iter().find(|l| Some(&l.call) == second.asked_from.as_ref())?;
        Some((first, second))
    }

    /// The call, if there are not two. The latest, should the end of an earlier one have been
    /// missed while the event channel was down.
    pub fn single(&self) -> Option<&Line> {
        self.lines.last().filter(|_| self.consultation().is_none())
    }

    /// Of two calls the one the user is connected with, and the one that waits.
    pub fn in_use_and_waiting(&self) -> Option<(&Line, &Line)> {
        let (first, second) = self.consultation()?;
        Some(if second.held && !first.held { (first, second) } else { (second, first) })
    }

    pub fn can_consult(&self) -> bool {
        self.single().is_some_and(|l| l.allows(feature::CONSULTATION))
    }

    /// Calls somebody else while the partner waits.
    pub fn consult(&mut self, number: &str) -> Option<Request> {
        if !self.can_consult() {
            return None;
        }
        let mut request = self.single()?.request("ConsultationCall");
        request.body["callDataMap"] = json!({ "consultedDevice": number });
        self.dialled = Some(number.to_string());
        Some(request)
    }

    /// The call is handed to this number without asking first. The telephone system reports
    /// that like a consultation, too.
    pub fn hands_over_to(&mut self, number: &str) {
        self.dialled = Some(number.to_string());
    }

    /// Talks to the one who waits, and lets the other one wait.
    pub fn swap(&self) -> Option<Request> {
        let (in_use, waiting) = self.in_use_and_waiting()?;
        // Asked of the one who waits, though it may only be allowed with the other.
        (in_use.allows(feature::ALTERNATE) || waiting.allows(feature::ALTERNATE)).then(|| waiting.request("AlternateCall"))
    }

    /// Connects the two others. Also possible while it still rings at the second one.
    pub fn transfer(&self) -> Option<Request> {
        let (first, second) = self.consultation()?;
        Some([second, first].into_iter().find(|l| l.allows(feature::TRANSFER))?.request("TransferCall"))
    }

    /// Ends the call that is not on hold and goes back to the other one.
    pub fn end_current(&self) -> Option<Request> {
        let (in_use, _) = self.in_use_and_waiting()?;
        // Spelt like this by the server.
        in_use.allows(feature::CANCEL_CONSULTATION).then(|| in_use.request("CancelConsulationCall"))
    }

    /// Takes back a call that the telephone system left on hold when the other one ended.
    pub fn retrieve(&self) -> Option<Request> {
        Some(self.single().filter(|l| l.held && l.allows(feature::RETRIEVE))?.request("Retrieve"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIRST: &str = "AA01";
    const SECOND: &str = "AA02";

    fn event(name: &str, cause: &str, call: &str, primary: Option<&str>, features: u32, other: (&str, &str)) -> CallEvent {
        let mut event = json!({ "EVENT__NAME": name, "EVENT_CAUSE_TEXT": cause, "SESSION_ID": format!("{call}_11000"), "GLOBAL_CALL_ID": call, "THIS_DEVICE_NUM": "1000",
            "EVENT_CALL_ID": "830", "MONITOR_ID": "11000", "ALLOWED_FEATURES": features.to_string(), "DI2_OTHER_DEVICE_DN": other.0, "DI2_OTHER_DEVICE_NAME": other.1 });
        if let Some(primary) = primary {
            event["PRIMARY_CALL_ID"] = json!(primary);
        }
        CallEvent::parse(&event).unwrap()
    }

    const BOB: (&str, &str) = ("1001", "Bob");
    const CAROL: (&str, &str) = ("0015550100", "0015550100");

    fn asked(request: Option<Request>) -> Option<(String, String)> {
        request.map(|r| (r.session, r.body["feature"].as_str().unwrap().to_string()))
    }

    fn about(call: &str, feature: &str) -> Option<(String, String)> {
        Some((format!("{call}_11000"), feature.to_string()))
    }

    /// A call to Bob, as the server reports it.
    fn talking() -> Lines {
        let mut lines = Lines::default();
        for e in [
            event("CallOriginatedEvent", "NewCallInvoked", FIRST, None, 458752, ("", "")),
            event("CallDeliveredEvent", "Delivered", FIRST, None, 393248, BOB),
            event("CallEstablishedEvent", "Answered", FIRST, None, 539428864, BOB),
        ] {
            assert_eq!(lines.on_event(&e), None);
        }
        lines
    }

    /// From there a call to Carol that rings.
    fn consulting() -> Lines {
        let mut lines = talking();
        let request = lines.consult("+15550100").unwrap();
        assert_eq!(request.session, "AA01_11000");
        let body = json!({ "feature": "ConsultationCall", "callDataMap": { "consultedDevice": "+15550100" }, "eventCallId": "830", "monitorId": "11000", "srcDev": "1000" });
        assert_eq!(request.body, body);
        lines.on_event(&event("CallOriginatedEvent", "ConsCallInvoked", SECOND, Some(FIRST), 2560000, BOB));
        let (first, second) = lines.consultation().unwrap();
        assert!(first.held && !second.held);
        assert_eq!((first.number.as_str(), first.name.as_deref()), ("1001", Some("Bob")));
        assert_eq!((second.number.as_str(), second.state), ("+15550100", State::Dialing), "not the one named in the event");
        assert!(!lines.can_consult() && lines.transfer().is_none() && lines.swap().is_none());
        lines.on_event(&event("CallDeliveredEvent", "Delivered", SECOND, Some(FIRST), 421920, CAROL));
        lines
    }

    fn answered() -> Lines {
        let mut lines = consulting();
        lines.on_event(&event("CallEstablishedEvent", "Answered", SECOND, Some(FIRST), 537342592, CAROL));
        lines
    }

    #[test]
    fn consults_and_transfers() {
        let mut lines = consulting();
        assert_eq!(asked(lines.transfer()), about(SECOND, "TransferCall"), "while it rings");
        lines.on_event(&event("CallEstablishedEvent", "Answered", SECOND, Some(FIRST), 537342592, CAROL));
        let (_, second) = lines.consultation().unwrap();
        assert_eq!((second.number.as_str(), second.name.as_deref(), second.state), ("0015550100", None, State::Active));
        assert_eq!(asked(lines.transfer()), about(SECOND, "TransferCall"));
        assert_eq!(asked(lines.swap()), about(FIRST, "AlternateCall"), "the one who waits");
        // It is reported once for each of the two calls.
        let done = |call| event("CallTransferredEvent", "TransferInvoked", call, Some(FIRST), 0, CAROL);
        assert_eq!(lines.on_event(&done(FIRST)), Some(Change::Transferred));
        assert_eq!(lines.on_event(&done(SECOND)), None);
        assert!(lines.lines.is_empty());
    }

    #[test]
    fn goes_back_when_nobody_can_be_reached() {
        let mut lines = talking();
        lines.consult("1002").unwrap();
        lines.on_event(&event("CallOriginatedEvent", "ConsCallInvoked", SECOND, Some(FIRST), 2560000, BOB));
        lines.on_event(&event("CallFailedEvent", "DestinationUnavailable", SECOND, Some(FIRST), 4591616, ("1002", "Dave")));
        let (_, second) = lines.consultation().unwrap();
        assert_eq!((second.name.as_deref(), second.state), (Some("Dave"), State::Failed));
        assert_eq!(asked(lines.end_current()), about(SECOND, "CancelConsulationCall"));
        // Only the retrieved call is reported; that the other one is gone follows from it.
        assert_eq!(lines.on_event(&event("CallRetrievedEvent", "RetrieveInvoked", FIRST, Some(SECOND), 539428864, BOB)), None);
        assert!(lines.consultation().is_none() && lines.can_consult());
        assert!(lines.single().is_some_and(|l| l.number == "1001" && !l.held));
    }

    #[test]
    fn a_transfer_without_asking_looks_like_a_consultation() {
        for told in [true, false] {
            let mut lines = talking();
            if told {
                lines.hands_over_to("1002");
            }
            lines.on_event(&event("CallHeldEvent", "ConsHoldInvoked", FIRST, None, 393216, BOB));
            lines.on_event(&event("CallOriginatedEvent", "ConsCallInvoked", SECOND, Some(FIRST), 2560000, BOB));
            // The other side is not named if the call is diverted there.
            let mut rings = event("CallDeliveredEvent", "DivertedAlwaysTo", SECOND, Some(FIRST), 421920, ("", ""));
            rings.dialled = Some("1002".into());
            lines.on_event(&rings);
            assert_eq!(lines.consultation().unwrap().1.number, "1002");
            assert_eq!(lines.on_event(&event("CallTransferredEvent", "TransferInvoked", FIRST, Some(FIRST), 0, ("", ""))), Some(Change::Transferred));
        }
    }

    #[test]
    fn swaps_as_recorded() {
        let mut lines = answered();
        for (back, other, party) in [(FIRST, SECOND, BOB), (SECOND, FIRST, CAROL), (FIRST, SECOND, BOB)] {
            assert_eq!(asked(lines.swap()), about(back, "AlternateCall"));
            assert_eq!(lines.on_event(&event("CallRetrievedEvent", "AlternateCallInvoked", back, Some(other), 537342592, party)), None);
            let (in_use, waiting) = lines.in_use_and_waiting().unwrap();
            assert_eq!((in_use.call.as_str(), waiting.call.as_str(), in_use.held, waiting.held), (back, other, false, true));
        }
        // Bob is dismissed, and Carol stays.
        assert_eq!(asked(lines.end_current()), about(FIRST, "CancelConsulationCall"));
        let left = event("CallRetrievedEvent", "RetrieveInvoked", SECOND, Some(FIRST), 539428864, CAROL);
        assert_eq!(lines.on_event(&left), Some(Change::FirstLeft));
        assert_eq!(lines.on_event(&event("CallClearedEvent", "ClearInvoked", SECOND, None, 0, CAROL)), None);
        assert!(lines.lines.is_empty());
    }

    #[test]
    fn changes_places_and_ends_either_call() {
        // The partners change places, whichever of the two events is sent, or both.
        let held = event("CallHeldEvent", "ConsHoldInvoked", SECOND, Some(FIRST), 537342592, CAROL);
        let back = event("CallRetrievedEvent", "RetrieveInvoked", FIRST, Some(SECOND), 537342592, BOB);
        for events in [vec![&back], vec![&held, &back], vec![&back, &held]] {
            let mut lines = answered();
            events.into_iter().for_each(|e| assert_eq!(lines.on_event(e), None));
            let (first, second) = lines.consultation().unwrap();
            assert!(!first.held && second.held);
            // Hanging up on Bob leaves Carol.
            let left = event("CallRetrievedEvent", "RetrieveInvoked", SECOND, Some(FIRST), 539428864, CAROL);
            assert_eq!(lines.on_event(&left), Some(Change::FirstLeft));
            assert!(lines.can_consult() && lines.single().is_some_and(|l| l.number == "0015550100" && !l.held));
        }
    }

    #[test]
    fn one_of_the_others_hangs_up() {
        // Bob gives up waiting: the call goes on with Carol.
        let mut lines = answered();
        assert_eq!(lines.on_event(&event("CallClearedEvent", "Cleared", FIRST, None, 0, BOB)), Some(Change::FirstLeft));
        assert!(lines.consultation().is_none() && lines.single().is_some_and(|l| l.number == "0015550100"));
        // Carol hangs up: Bob is still on hold until he is taken back.
        let mut lines = answered();
        assert_eq!(lines.on_event(&event("CallClearedEvent", "Cleared", SECOND, None, 0, CAROL)), None);
        assert_eq!(lines.retrieve(), None, "not allowed yet");
        lines.on_event(&event("CallHeldEvent", "ConsHoldInvoked", FIRST, None, 4587520, BOB));
        assert_eq!(asked(lines.retrieve()), about(FIRST, "Retrieve"));
    }

    #[test]
    fn events_it_cannot_use_change_nothing() {
        let mut lines = talking();
        assert_eq!(CallEvent::parse(&json!({ "EVENT__NAME": "CallHeldEvent" })), None);
        for name in ["CallClearedEvent", "CallTransferredEvent", "ExtensionInUseEvent"] {
            assert_eq!(lines.on_event(&event(name, "", "AA09", None, 0, CAROL)), None);
        }
        assert!(lines.can_consult() && lines.single().is_some_and(|l| l.number == "1001"));
        // The end of the call is missed: the next one counts.
        lines.on_event(&event("CallEstablishedEvent", "Answered", SECOND, None, 539428864, CAROL));
        assert_eq!(lines.consult("1002").unwrap().session, "AA02_11000");
        // A call that began before the event channel was there is known from its next event.
        let mut lines = Lines::default();
        lines.on_event(&event("CallRetrievedEvent", "RetrieveInvoked", FIRST, Some(FIRST), 539428864, BOB));
        assert!(lines.can_consult());
        lines.clear();
        assert!(!lines.can_consult() && lines.consult("1002").is_none());
    }
}
