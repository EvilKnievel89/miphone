//! The page with the agents of the user's agent groups in the contact center, grouped by
//! what they are doing.

use std::time::Duration;

use eframe::egui;
use miphone::cx::{AgentState, Member, Mode};
use miphone::{tr, trf};

use crate::agent::{self, Agent};
use crate::mark::{self, Mark};
use crate::theme::{self, Palette};

/// The sections of the page, in the order they are shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Section {
    Available,
    InCall,
    WrapUp,
    Pause,
    DoNotDisturb,
    Offline,
}

impl Section {
    const ALL: [Section; 6] = [Section::Available, Section::InCall, Section::WrapUp, Section::Pause, Section::DoNotDisturb, Section::Offline];

    pub fn of(state: &AgentState) -> Section {
        match state.mode {
            Mode::Available => Section::Available,
            Mode::Busy if agent::wrapping_up(state) => Section::WrapUp,
            Mode::Busy => Section::InCall,
            Mode::Pause => Section::Pause,
            Mode::DoNotDisturb => Section::DoNotDisturb,
            Mode::Offline | Mode::Unknown => Section::Offline,
        }
    }

    fn title(self) -> &'static str {
        match self {
            Section::Available => tr!("Verfügbar", "Available"),
            Section::InCall => tr!("Im Gespräch", "In a call"),
            Section::WrapUp => tr!("Nachbearbeitung", "Wrap-up"),
            Section::Pause => "Pause",
            Section::DoNotDisturb => tr!("Nicht stören", "Do not disturb"),
            Section::Offline => tr!("Abgemeldet", "Signed off"),
        }
    }

    fn mark(self) -> Mark {
        match self {
            Section::Available => Mark::Available,
            Section::InCall => Mark::Busy,
            Section::WrapUp => Mark::WrapUp,
            Section::Pause => Mark::Pause,
            Section::DoNotDisturb => Mark::DoNotDisturb,
            Section::Offline => Mark::Offline,
        }
    }
}

/// What is said about an agent besides the name: the reason of a pause or the kind of call.
pub fn detail(state: &AgentState) -> Option<String> {
    let reason = state.reason.as_deref()?;
    match state.mode {
        Mode::Pause | Mode::DoNotDisturb => Some(reason.to_string()),
        Mode::Busy => match reason.to_ascii_lowercase().as_str() {
            "acd" => Some(tr!("Anruf der Warteschlange", "Queue call").into()),
            "nonacd" => Some(tr!("Direkter Anruf", "Direct call").into()),
            "outbound" => Some(tr!("Ausgehender Anruf", "Outgoing call").into()),
            "ringing" => Some(tr!("Klingelt", "Ringing").into()),
            r if r.starts_with("hold") => Some(tr!("Gehalten", "On hold").into()),
            _ => None,
        },
        _ => None,
    }
}

/// How long the agent has been in the state, e.g. `12 min` or `3 h 05`; `None` if the server
/// gave no time.
pub fn duration(since: Option<&str>, now: chrono::DateTime<chrono::FixedOffset>) -> Option<String> {
    let since = chrono::DateTime::parse_from_rfc3339(since?).ok()?;
    let minutes = (now - since).num_minutes().max(0);
    Some(match minutes {
        m if m < 60 => format!("{m} min"),
        m if m < 24 * 60 => format!("{} h {:02}", m / 60, m % 60),
        m => trf!("{} Tg.", "{} d", m / (24 * 60)),
    })
}

/// The members of a section, sorted by name.
fn members_of(members: &[Member], section: Section, last_name_first: bool) -> Vec<&Member> {
    let mut list: Vec<&Member> = members.iter().filter(|m| Section::of(&m.state) == section).collect();
    let key = |m: &Member| if last_name_first { format!("{} {}", m.last_name, m.first_name) } else { m.name() }.to_lowercase();
    list.sort_by_key(|m| key(m));
    list
}

/// The page. With `signs` the sections are marked by signs, not by colours only.
pub fn page(ui: &mut egui::Ui, agent: &Agent, last_name_first: bool, signs: bool) {
    let palette = Palette::of(ui);
    ui.heading("Team");
    let Some(team) = &agent.team else {
        ui.add_space(8.0);
        match (&agent.team_problem, &agent.problem) {
            (Some(problem), _) | (None, Some(problem)) => ui.label(egui::RichText::new(problem).color(palette.danger)),
            (None, None) => ui.horizontal(|ui| {
                ui.spinner();
                ui.label(tr!("Lade die Agenten ...", "Loading the agents ..."));
            }).response,
        };
        return;
    };
    let groups = match team.groups.as_slice() {
        [] => tr!("Keine Agentengruppe", "No agent group").to_string(),
        [one] => trf!("Agentengruppe {one}", "Agent group {one}"),
        several => trf!("Agentengruppen {}", "Agent groups {}", several.join(", ")),
    };
    ui.label(egui::RichText::new(groups).color(palette.soft));
    if let Some(problem) = &agent.team_problem {
        ui.label(egui::RichText::new(problem).small().color(palette.danger));
    }
    // The durations go on.
    ui.ctx().request_repaint_after(Duration::from_secs(20));
    ui.add_space(8.0);

    let now = chrono::Local::now().fixed_offset();
    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        for section in Section::ALL {
            let members = members_of(&team.members, section, last_name_first);
            if members.is_empty() {
                continue;
            }
            ui.horizontal(|ui| {
                let width = if signs { 2.0 * mark::RADIUS } else { 10.0 };
                let (place, _) = ui.allocate_exact_size(egui::vec2(width, 16.0), egui::Sense::hover());
                if signs {
                    section.mark().with_sign(ui, place.center(), mark::RADIUS);
                } else {
                    section.mark().dot(ui, place.center(), 4.0);
                }
                ui.label(theme::bold(section.title()));
                ui.label(egui::RichText::new(members.len().to_string()).color(palette.muted));
            });
            for member in members {
                row(ui, palette, member, agent.employee.as_deref() == Some(member.employee.as_str()), now);
            }
            ui.add_space(10.0);
        }
    });
}

/// One agent: the name with the reason or kind of call below, on the right how long and the
/// extension.
fn row(ui: &mut egui::Ui, palette: &Palette, member: &Member, me: bool, now: chrono::DateTime<chrono::FixedOffset>) {
    let height = 36.0;
    let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), height), egui::Sense::hover());
    if response.hovered() {
        ui.painter().rect_filled(rect, theme::RADIUS, palette.surface_hovered);
    }
    let left = rect.left() + 18.0;
    let right = rect.right() - 6.0;
    // The right side first, so that the name knows how much room is left.
    let number = small(ui, egui::RichText::new(&member.reporting).monospace());
    let number_left = right - number.size().x;
    ui.painter().galley(egui::pos2(number_left, rect.center().y - number.size().y / 2.0), number, palette.soft);
    let mut text_right = number_left - 10.0;
    if let Some(time) = duration(member.since.as_deref(), now) {
        let time = small(ui, egui::RichText::new(time));
        text_right -= time.size().x;
        ui.painter().galley(egui::pos2(text_right, rect.center().y - time.size().y / 2.0), time.clone(), palette.muted);
        text_right -= 10.0;
    }
    let width = (text_right - left).max(20.0);
    let name = if me { trf!("{} (ich)", "{} (me)", member.name()) } else { member.name() };
    let name = if me { theme::bold(name) } else { egui::RichText::new(name) };
    let name = egui::WidgetText::from(name.size(13.0).color(palette.strong)).into_galley(ui, Some(egui::TextWrapMode::Truncate), width, egui::TextStyle::Body);
    match detail(&member.state) {
        Some(detail) => {
            let detail = egui::WidgetText::from(egui::RichText::new(detail).size(11.0).color(palette.muted)).into_galley(ui, Some(egui::TextWrapMode::Truncate), width, egui::TextStyle::Body);
            let top = rect.center().y - (name.size().y + detail.size().y) / 2.0;
            let below = top + name.size().y;
            ui.painter().galley(egui::pos2(left, top), name, palette.strong);
            ui.painter().galley(egui::pos2(left, below), detail, palette.muted);
        }
        None => {
            ui.painter().galley(egui::pos2(left, rect.center().y - name.size().y / 2.0), name, palette.strong);
        }
    }
}

/// A short text in the small size, laid out to be painted.
fn small(ui: &egui::Ui, text: egui::RichText) -> std::sync::Arc<egui::Galley> {
    egui::WidgetText::from(text.size(11.0)).into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Body)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(current: &str, reason: &str) -> AgentState {
        AgentState::of_agent(&serde_json::json!({ "currentState": current, "reason": reason }))
    }

    #[test]
    fn sorts_agents_into_sections() {
        assert_eq!(Section::of(&state("Idle", "")), Section::Available);
        assert_eq!(Section::of(&state("Acd", "")), Section::InCall);
        assert_eq!(Section::of(&state("NonAcd", "Pause (System)")), Section::InCall);
        assert_eq!(Section::of(&state("WorkTimer", "")), Section::WrapUp);
        assert_eq!(Section::of(&state("MakeBusy", "Pause")), Section::Pause);
        assert_eq!(Section::of(&state("DoNotDisturb", "")), Section::DoNotDisturb);
        assert_eq!(Section::of(&state("LoggedOut", "")), Section::Offline);
        assert_eq!(Section::of(&state("Strange", "")), Section::Offline);
    }

    #[test]
    fn says_what_the_agent_does() {
        assert_eq!(detail(&state("MakeBusy", "Online Meeting")).as_deref(), Some("Online Meeting"));
        assert_eq!(detail(&state("Acd", "")), Some(tr!("Anruf der Warteschlange", "Queue call").to_string()));
        assert_eq!(detail(&state("Idle", "")), None);
        assert_eq!(detail(&state("LoggedOut", "")), None);
    }

    #[test]
    fn tells_how_long() {
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-17T15:20:00+01:00").unwrap();
        assert_eq!(duration(Some("2026-12-17T15:08:00+01:00"), now).as_deref(), Some("12 min"));
        assert_eq!(duration(Some("2026-12-17T12:15:00+01:00"), now).as_deref(), Some("3 h 05"));
        assert_eq!(duration(Some("2026-12-17T14:20:00Z"), now).as_deref(), Some("0 min"));
        assert_eq!(duration(Some("2026-12-17T15:30:00+01:00"), now).as_deref(), Some("0 min"));
        assert!(duration(Some("2026-12-14T15:20:00+01:00"), now).is_some_and(|d| d.starts_with('3')));
        assert_eq!(duration(None, now), None);
        assert_eq!(duration(Some("gestern"), now), None);
    }

    #[test]
    fn sorts_by_the_name_shown_first() {
        let sample = Agent::sample(false);
        let members = &sample.team.as_ref().unwrap().members;
        let names = |last_first| members_of(members, Section::Offline, last_first).iter().map(|m| m.last_name.clone()).collect::<Vec<_>>();
        assert_eq!(names(false), ["Hoffmann", "Neumann"]);
        let pause = |last_first| members_of(members, Section::Pause, last_first).iter().map(|m| m.first_name.clone()).collect::<Vec<_>>();
        assert_eq!(pause(false), ["Max", "Petra"]);
        assert_eq!(pause(true), ["Petra", "Max"]);
    }
}
