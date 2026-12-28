//! The agent status of the contact center (Mitel CX): a button beside the own name that shows
//! it and sets it, the task in the background that talks to the server, and the login in the
//! settings.

use std::sync::mpsc as std_mpsc;
use std::sync::Arc;
use std::time::Duration;

use eframe::egui;
use egui_material_icons::icons::ICON_SUPPORT_AGENT;
use miphone::cx::{self, AgentState, Change, Member, Mode, Reasons, Team, Wanted};
use miphone::store::CxLogin;
use miphone::{tr, trf};
use tokio::sync::mpsc;

use crate::mark::{self, Mark};
use crate::theme::{self, Palette};

/// How often the state is read anew, in case a change pushed by the server got lost.
const REFRESH: Duration = Duration::from_secs(60);
/// How long to wait before signing in or connecting again after a failure.
const RETRY: Duration = Duration::from_secs(30);
/// The side of the square button.
const BUTTON: f32 = 28.0;

/// A report of the task in the background, with the start it belongs to.
type Report = (u64, Reply);

/// What the task in the background reports.
#[derive(Debug, Clone, PartialEq)]
pub enum Reply {
    /// Signed in as the employee with the id `employee`, with the reasons to choose from and
    /// the current state.
    Ready { employee: String, reasons: Reasons, state: AgentState },
    State(AgentState),
    /// The user's agent groups with their agents, as read anew.
    Team(Team),
    /// The team could not be read.
    TeamFailed(String),
    /// An agent of the team changed their state.
    Member(Member),
    /// Signing in or reading failed; it is tried again.
    Failed(String),
    /// The server did not take the state the user chose.
    Refused(String),
}

/// Signs in at the contact center and keeps the state up to date, until the window drops its
/// end of `wanted`. Passes the states the user chooses on to the server.
async fn run(login: cx::Login, report: impl Fn(Reply) + Send + 'static, mut wanted: mpsc::Receiver<Wanted>) {
    let client = match cx::Client::new(&login) {
        Ok(client) => Arc::new(client),
        Err(e) => return report(Reply::Failed(format!("{e:#}"))),
    };
    let (employee, mut current) = loop {
        let refused = match client.me().await {
            Ok(me) => break me,
            Err(e) => {
                report(Reply::Failed(format!("{e:#}")));
                e.downcast_ref::<cx::Refused>().is_some()
            }
        };
        // A login the server refused is not tried again, so as not to lock the account; a
        // changed one in the settings starts anew.
        let retry = async {
            if refused {
                std::future::pending::<()>().await;
            }
            tokio::time::sleep(RETRY).await;
        };
        tokio::select! {
            _ = retry => {}
            // Nothing can be set before the login is through.
            choice = wanted.recv() => if choice.is_none() { return },
        }
    };
    let reasons = client.reasons().await.unwrap_or_else(|e| {
        report(Reply::Failed(format!("{e:#}")));
        Reasons::default()
    });
    report(Reply::Ready { employee: employee.clone(), reasons, state: current.clone() });
    let agents = match client.team().await {
        Ok(team) => {
            let agents = team.members.iter().map(|m| m.agent.clone()).collect();
            report(Reply::Team(team));
            agents
        }
        Err(e) => {
            report(Reply::TeamFailed(format!("{e:#}")));
            Vec::new()
        }
    };

    let (changes_tx, mut changes) = mpsc::unbounded_channel();
    // Dropping `_stop` at the end of this function ends the events.
    let (_stop, stop_rx) = mpsc::channel(1);
    tokio::spawn(follow(client.clone(), employee.clone(), agents, changes_tx, stop_rx));
    loop {
        let mut refresh = false;
        let read_again = tokio::select! {
            Some(change) = changes.recv() => {
                match change {
                    Change::Own(state) => {
                        current = state;
                        report(Reply::State(current.clone()));
                    }
                    Change::Agent(member) => report(Reply::Member(member)),
                }
                false
            }
            choice = wanted.recv() => match choice {
                None => return,
                Some(choice) => {
                    if let Err(e) = client.set_state(&employee, &choice, current.mode).await {
                        report(Reply::Refused(format!("{e:#}")));
                    }
                    true
                }
            },
            _ = tokio::time::sleep(REFRESH) => {
                refresh = true;
                true
            }
        };
        if read_again && let Ok((_, state)) = client.me().await {
            current = state;
            report(Reply::State(current.clone()));
        }
        // A change of an agent that was missed, or one who joined or left the group.
        if refresh {
            match client.team().await {
                Ok(team) => report(Reply::Team(team)),
                Err(e) => report(Reply::TeamFailed(format!("{e:#}"))),
            }
        }
    }
}

/// Follows the changes the server pushes, and connects again when the line drops.
async fn follow(client: Arc<cx::Client>, employee: String, agents: Vec<String>, changes: mpsc::UnboundedSender<Change>, mut stop: mpsc::Receiver<()>) {
    loop {
        match client.follow(&employee, &agents, &changes, &mut stop).await {
            Ok(()) => return,
            // The state is still read now and then; the error does not reach the user.
            Err(e) => crate::console(&format!("{e:#}")),
        }
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(10)) => {}
            _ = stop.recv() => return,
        }
    }
}

/// Whether the agent is in the wrap-up time after a call.
pub fn wrapping_up(state: &AgentState) -> bool {
    state.mode == Mode::Busy && state.reason.as_deref().is_some_and(|r| r.eq_ignore_ascii_case("WorkTimer"))
}

/// The mark for a state and its name.
fn look(state: &AgentState) -> (Mark, &'static str) {
    match state.mode {
        Mode::Available => (Mark::Available, tr!("Verfügbar", "Available")),
        Mode::Pause => (Mark::Pause, "Pause"),
        Mode::DoNotDisturb => (Mark::DoNotDisturb, tr!("Nicht stören", "Do not disturb")),
        Mode::Offline => (Mark::Offline, "Offline"),
        Mode::Busy if wrapping_up(state) => (Mark::WrapUp, tr!("Nachbearbeitung", "Wrap-up")),
        Mode::Busy => (Mark::Busy, tr!("Im Gespräch", "In a call")),
        Mode::Unknown => (Mark::Unknown, tr!("Unbekannt", "Unknown")),
    }
}

/// The agent status as the window knows it, and the link to the task in the background.
pub struct Agent {
    /// Counts the starts, so that a report of a task that was stopped is left out.
    generation: u64,
    wanted: Option<mpsc::Sender<Wanted>>,
    results: (std_mpsc::Sender<Report>, std_mpsc::Receiver<Report>),
    pub state: Option<AgentState>,
    pub reasons: Reasons,
    /// Signed in at the server.
    pub ready: bool,
    /// Why signing in or reading failed, until it works again.
    pub problem: Option<String>,
    /// The id of the signed-in employee, to find the user among the team.
    pub employee: Option<String>,
    /// The user's agent groups with their agents; `None` until read.
    pub team: Option<Team>,
    /// Why the team could not be read, until it can.
    pub team_problem: Option<String>,
    /// Demo mode only: show the menu opened.
    pub demo_menu: bool,
}

impl Default for Agent {
    fn default() -> Agent {
        Agent { generation: 0, wanted: None, results: std_mpsc::channel(), state: None, reasons: Reasons::default(), ready: false, problem: None, employee: None, team: None, team_problem: None, demo_menu: false }
    }
}

impl Agent {
    /// Whether the button is shown.
    pub fn active(&self) -> bool {
        self.wanted.is_some() || self.demo_menu || self.state.is_some()
    }

    /// How the login went, as the settings say it; `None` if there was none.
    pub fn sign_in_state(&self) -> Option<String> {
        match (&self.problem, self.ready, self.active()) {
            (Some(problem), _, _) => Some(trf!("Fehler: {problem}", "Error: {problem}")),
            (None, true, _) => Some(tr!("Angemeldet.", "Signed in.").to_string()),
            (None, false, true) => Some(tr!("Anmeldung läuft ...", "Signing in ...").to_string()),
            (None, false, false) => None,
        }
    }

    /// Signs in with `login` and follows the state from now on.
    pub fn start(&mut self, runtime: &tokio::runtime::Runtime, ctx: &egui::Context, login: &CxLogin) {
        self.stop();
        self.generation += 1;
        let (tx, rx) = mpsc::channel(4);
        self.wanted = Some(tx);
        let (results, generation, ctx) = (self.results.0.clone(), self.generation, ctx.clone());
        let login = cx::Login { server: login.server.trim().to_string(), user: login.user.trim().to_string(), password: login.password.clone(), tls_insecure: false };
        runtime.spawn(run(
            login,
            move |reply| {
                let _ = results.send((generation, reply));
                ctx.request_repaint();
            },
            rx,
        ));
    }

    /// Ends the task in the background and forgets what it told.
    pub fn stop(&mut self) {
        let demo_menu = self.demo_menu;
        *self = Agent { generation: self.generation, results: std::mem::replace(&mut self.results, std_mpsc::channel()), demo_menu, ..Agent::default() };
    }

    /// Takes in what the task reported. Returns a text for the status line, if there is one.
    pub fn poll(&mut self) -> Option<String> {
        let mut line = None;
        while let Ok((generation, reply)) = self.results.1.try_recv() {
            if generation != self.generation || self.wanted.is_none() {
                continue;
            }
            match reply {
                Reply::Ready { employee, reasons, state } => {
                    (self.reasons, self.state, self.ready, self.problem) = (reasons, Some(state), true, None);
                    self.employee = Some(employee);
                    line = Some(tr!("Am CX-Server angemeldet.", "Signed in at the CX server.").to_string());
                }
                Reply::State(state) => {
                    self.state = Some(state);
                    self.problem = None;
                }
                Reply::Failed(error) => {
                    line = Some(trf!("CX: {error}", "CX: {error}"));
                    self.problem = Some(error);
                }
                Reply::Refused(error) => line = Some(trf!("CX: {error}", "CX: {error}")),
                Reply::Team(team) => (self.team, self.team_problem) = (Some(team), None),
                Reply::TeamFailed(error) => self.team_problem = Some(error),
                Reply::Member(member) => {
                    if let Some(team) = &mut self.team {
                        team.update(member);
                    }
                }
            }
        }
        line
    }

    /// Asks the server for another state. Until it answers, the button shows the choice.
    fn choose(&mut self, wanted: Wanted) {
        let Some(tx) = &self.wanted else { return };
        if tx.try_send(wanted.clone()).is_err() {
            return;
        }
        let shown = match &wanted {
            Wanted::Available => AgentState { mode: Mode::Available, reason: None },
            Wanted::Pause(id) => AgentState { mode: Mode::Pause, reason: self.reasons.pause.iter().find(|r| &r.id == id).map(|r| r.name.clone()) },
            Wanted::DoNotDisturb(id) => AgentState { mode: Mode::DoNotDisturb, reason: self.reasons.do_not_disturb.iter().find(|r| &r.id == id).map(|r| r.name.clone()) },
            Wanted::Offline => AgentState { mode: Mode::Offline, reason: None },
        };
        self.state = Some(shown);
    }

    /// The mark and the word for the state.
    fn look(&self) -> (Mark, String) {
        let Some(state) = &self.state else {
            let text = if self.problem.is_some() { "CX" } else { "CX …" };
            return (Mark::Unknown, text.to_string());
        };
        let (mark, kind) = look(state);
        let text = match state.mode {
            Mode::Pause => state.reason.clone().unwrap_or_else(|| kind.to_string()),
            _ => kind.to_string(),
        };
        (mark, text)
    }

    /// The button with the state: an agent with a headset in the colour of the state, in a
    /// thin square frame. The state itself is said when the mouse rests on it. A click opens
    /// the list of states to choose from. With `signs` the mark of the state is in the corner.
    pub fn button(&mut self, ui: &mut egui::Ui, signs: bool) {
        let palette = Palette::of(ui);
        let (mark, label) = self.look();
        let (rect, response) = ui.allocate_exact_size(egui::vec2(BUTTON, BUTTON), egui::Sense::click());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{}: {label}", tr!("Agentenstatus", "Agent status"))));
        // No background; the frame grows darker under the mouse instead.
        let frame = if response.hovered() || response.has_focus() { palette.soft } else { palette.control };
        ui.painter().rect_stroke(rect, theme::RADIUS, egui::Stroke::new(1.0, frame), egui::StrokeKind::Inside);
        theme::icon_at(ui, rect.center(), ICON_SUPPORT_AGENT, 20.0, mark.colour(palette));
        if signs {
            let centre = rect.right_bottom() - egui::Vec2::splat(4.0);
            ui.painter().circle_filled(centre, mark::RADIUS + 1.5, palette.chrome);
            mark.with_sign(ui, centre, mark::RADIUS);
        }

        let mut hover = format!("{} (CX)\n{label}", tr!("Agentenstatus", "Agent status"));
        if let Some(problem) = &self.problem {
            hover.push_str(&format!("\n{problem}"));
        } else if self.state.is_none() {
            hover.push_str(&format!("\n{}", tr!("Anmeldung läuft ...", "Signing in ...")));
        }
        let response = response.on_hover_text(hover).on_hover_cursor(egui::CursorIcon::PointingHand);

        let mut chosen = None;
        let mut menu = egui::Popup::menu(&response);
        if self.demo_menu {
            menu = menu.open(true);
        }
        menu.show(|ui| {
            ui.set_width(220.0);
            ui.label(theme::bold(tr!("Agentenstatus (CX)", "Agent status (CX)")));
            ui.separator();
            if let Some(problem) = &self.problem {
                ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| ui.label(egui::RichText::new(problem).weak().small()));
                ui.separator();
            }
            let mode = self.state.as_ref().map(|s| s.mode);
            let reason = self.state.as_ref().and_then(|s| s.reason.as_deref());
            let mut entry = |ui: &mut egui::Ui, selected: bool, text: &str, wanted: Wanted| {
                if ui.add_enabled(self.ready, egui::Button::selectable(selected, text)).clicked() {
                    if !selected {
                        chosen = Some(wanted);
                    }
                    ui.close();
                }
            };
            entry(ui, mode == Some(Mode::Available), tr!("Verfügbar", "Available"), Wanted::Available);
            if !self.reasons.pause.is_empty() {
                ui.label(egui::RichText::new("Pause").weak());
                ui.indent("pause_reasons", |ui| {
                    for r in &self.reasons.pause {
                        entry(ui, mode == Some(Mode::Pause) && reason == Some(r.name.as_str()), &r.name, Wanted::Pause(r.id.clone()));
                    }
                });
            }
            match self.reasons.do_not_disturb.as_slice() {
                [] => {}
                // One reason only, which the administrator often did not name for the user.
                [only] => entry(ui, mode == Some(Mode::DoNotDisturb), tr!("Nicht stören", "Do not disturb"), Wanted::DoNotDisturb(only.id.clone())),
                several => {
                    ui.label(egui::RichText::new(tr!("Nicht stören", "Do not disturb")).weak());
                    ui.indent("dnd_reasons", |ui| {
                        for r in several {
                            entry(ui, mode == Some(Mode::DoNotDisturb) && reason == Some(r.name.as_str()), &r.name, Wanted::DoNotDisturb(r.id.clone()));
                        }
                    });
                }
            }
            entry(ui, mode == Some(Mode::Offline), "Offline", Wanted::Offline);
        });
        if let Some(wanted) = chosen {
            self.choose(wanted);
        }
    }

    /// A sample for the demo mode.
    pub fn sample(open: bool) -> Agent {
        let reason = |id: &str, name: &str| cx::Reason { id: id.into(), name: name.into() };
        let reasons = Reasons {
            pause: vec![reason("p1", "Pause"), reason("p2", "Kundengespräch"), reason("p3", "Online Meeting"), reason("p4", "Erweiterte Nachbearbeitung")],
            do_not_disturb: vec![reason("d1", "No DND Reason Code")],
        };
        let member = |n: usize, first: &str, last: &str, current: &str, reason: &str, minutes: i64| Member {
            agent: format!("a{n}"),
            employee: format!("e{n}"),
            first_name: first.into(),
            last_name: last.into(),
            reporting: format!("100{n}"),
            state: AgentState::of_agent(&serde_json::json!({ "currentState": current, "reason": reason })),
            since: Some((chrono::Local::now() - chrono::Duration::minutes(minutes)).to_rfc3339()),
        };
        let team = Team {
            groups: vec!["Kundenservice".into()],
            members: vec![
                member(1, "Max", "Mustermann", "MakeBusy", "Online Meeting", 12),
                member(2, "Erika", "Muster", "Idle", "", 3),
                member(3, "Max", "Beispiel", "Acd", "", 5),
                member(4, "Anna", "Schmidt", "NonAcd", "Pause (System)", 1),
                member(5, "Jonas", "Weber", "WorkTimer", "", 0),
                member(6, "Petra", "Klein", "MakeBusy", "Pause", 48),
                member(7, "Tom", "Berger", "DoNotDisturb", "No DND Reason Code", 95),
                member(8, "Lena", "Hoffmann", "LoggedOut", "", 260),
                member(9, "Paul", "Neumann", "LoggedOut", "", 1440),
            ],
        };
        Agent { state: Some(AgentState { mode: Mode::Pause, reason: Some("Online Meeting".into()) }), reasons, ready: true, employee: Some("e1".into()), team: Some(team), demo_menu: open, ..Agent::default() }
    }
}

/// The login at the contact center as it is entered in the settings.
#[derive(Default)]
pub struct Form {
    pub server: String,
    pub user: String,
    pub password: String,
}

/// What the user did with the form.
#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    None,
    Save(CxLogin),
    Remove,
}

impl Form {
    pub fn of(login: &CxLogin) -> Form {
        Form { server: login.server.clone(), user: login.user.clone(), password: login.password.clone() }
    }

    fn login(&self) -> CxLogin {
        CxLogin { server: cx::host_of(&self.server), user: self.user.trim().to_string(), password: self.password.clone() }
    }

    /// The part of the settings with the login, below it how it went.
    pub fn show(&mut self, ui: &mut egui::Ui, saved: &CxLogin, agent: &Agent) -> Action {
        let mut action = Action::None;
        egui::Grid::new("cx_login").num_columns(2).spacing([8.0, 4.0]).show(ui, |ui| {
            ui.label("Server");
            ui.add(egui::TextEdit::singleline(&mut self.server).hint_text("cx.example.org").desired_width(200.0));
            ui.end_row();
            ui.label(tr!("Benutzername", "User name"));
            ui.add(egui::TextEdit::singleline(&mut self.user).desired_width(200.0));
            ui.end_row();
            ui.label(tr!("Kennwort", "Password"));
            ui.add(egui::TextEdit::singleline(&mut self.password).password(true).desired_width(200.0));
            ui.end_row();
        });
        let login = self.login();
        ui.horizontal(|ui| {
            let changed = login != *saved;
            if ui.add_enabled(changed && login.complete(), egui::Button::new(tr!("Übernehmen", "Apply"))).clicked() {
                action = Action::Save(login.clone());
            }
            if ui.add_enabled(!saved.server.is_empty(), egui::Button::new(tr!("Entfernen", "Remove"))).clicked() {
                *self = Form::default();
                action = Action::Remove;
            }
        });
        let about = tr!(
            "Zeigt den Agentenstatus aus CX Ignite als Button neben dem eigenen Namen: verfügbar, Pause mit Grund, nicht stören oder offline. Benutzername und Kennwort sind die von CX Ignite; das Kennwort wird verschlüsselt gespeichert.",
            "Shows the agent status of CX Ignite as a button beside your name: available, pause with a reason, do not disturb or offline. User name and password are those of CX Ignite; the password is stored encrypted."
        );
        ui.label(egui::RichText::new(about).weak().small());
        if let Some(how) = agent.sign_in_state().filter(|_| !saved.server.is_empty()) {
            ui.label(egui::RichText::new(how).weak().small());
        }
        action
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_form_cleans_up_what_is_typed() {
        let form = Form { server: " https://cx.example.org/ignite ".into(), user: " carol ".into(), password: " pw ".into() };
        assert_eq!(form.login(), CxLogin { server: "cx.example.org".into(), user: "carol".into(), password: " pw ".into() });
    }

    #[test]
    fn a_choice_is_shown_until_the_server_answers() {
        let mut agent = Agent::sample(false);
        let (tx, mut rx) = mpsc::channel(4);
        agent.wanted = Some(tx);
        agent.choose(Wanted::Pause("p2".into()));
        assert_eq!(rx.try_recv().unwrap(), Wanted::Pause("p2".into()));
        assert_eq!(agent.state, Some(AgentState { mode: Mode::Pause, reason: Some("Kundengespräch".into()) }));
        agent.choose(Wanted::Available);
        assert_eq!(agent.state.as_ref().map(|s| s.mode), Some(Mode::Available));
    }

    /// Draws the button with its menu and returns the texts shown and where they are.
    fn draw(ctx: &egui::Context, agent: &mut Agent, events: Vec<egui::Event>) -> Vec<(String, egui::Pos2)> {
        let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(400.0, 400.0))), events, ..Default::default() };
        let mut output = ctx.run_ui(input, |ui| agent.button(ui, true));
        output.textures_delta.clear();
        let text = |clipped: &egui::epaint::ClippedShape| if let egui::Shape::Text(text) = &clipped.shape { Some((text.galley.text().to_string(), text.visual_bounding_rect().center())) } else { None };
        output.shapes.iter().filter_map(text).collect()
    }

    #[test]
    fn the_menu_offers_the_reasons_and_passes_the_choice_on() {
        let ctx = egui::Context::default();
        let mut agent = Agent::sample(true);
        let (tx, mut rx) = mpsc::channel(4);
        agent.wanted = Some(tx);
        let mut texts = Vec::new();
        for _ in 0..3 {
            texts = draw(&ctx, &mut agent, vec![]);
        }
        let names: Vec<&str> = texts.iter().map(|(t, _)| t.as_str()).collect();
        for expected in ["Online Meeting", "Pause", "Kundengespräch", "Offline", tr!("Verfügbar", "Available"), tr!("Nicht stören", "Do not disturb")] {
            assert!(names.contains(&expected), "{expected} missing in {names:?}");
        }
        let at = texts.iter().find(|(t, _)| t == "Kundengespräch").unwrap().1;
        draw(&ctx, &mut agent, vec![egui::Event::PointerMoved(at)]);
        for pressed in [true, false] {
            draw(&ctx, &mut agent, vec![egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() }]);
        }
        assert_eq!(rx.try_recv().unwrap(), Wanted::Pause("p2".into()));
        assert_eq!(agent.state.and_then(|s| s.reason).as_deref(), Some("Kundengespräch"));
    }

    #[test]
    fn reports_of_a_stopped_task_are_left_out() {
        let mut agent = Agent::default();
        let (tx, _rx) = mpsc::channel(4);
        agent.wanted = Some(tx);
        agent.generation = 2;
        let state = AgentState { mode: Mode::Offline, reason: None };
        agent.results.0.send((1, Reply::State(state.clone()))).unwrap();
        assert_eq!(agent.poll(), None);
        assert_eq!(agent.state, None);
        agent.results.0.send((2, Reply::Ready { employee: "e1".into(), reasons: Reasons::default(), state: state.clone() })).unwrap();
        assert!(agent.poll().is_some());
        assert_eq!((agent.state, agent.ready), (Some(state), true));
    }
}
