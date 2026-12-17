//! Client for the agent status of a Mitel MiContact Center server (in the browser "CX Ignite"),
//! as far as the softphone needs it: signing in, reading and setting the own state
//! (available, pause with a reason, do not disturb, offline) and following its changes.
//!
//! The server has a REST interface under `/MiccSdk/api/v1`. It is used with a bearer token,
//! which `/AuthorizationServer/token` hands out for user name and password. Changes are pushed
//! over ASP.NET SignalR (version 2) under `/MiccSdk/signalr`; the token goes along there as the
//! query parameter `sessionid`.
//!
//! The user name and password are those of the contact center, which need not be the MiCollab
//! ones.

use crate::{tr, trf};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::sync::{mpsc, Mutex};
use tokio::time::{sleep_until, Instant};
use tokio_tungstenite::tungstenite::Message;

/// How the client names itself when it signs in; the server lists the sessions by it.
const IDENTIFIER: &str = "miphone";
/// The version of the SignalR protocol the server speaks, as its web client gives it.
const SIGNALR_PROTOCOL: &str = "2.1";
/// The SignalR hubs that report the state of employees and of agents.
const EMPLOYEE_HUB: &str = "employeehub";
const AGENT_HUB: &str = "agenthub";

/// Where the contact center is and who signs in there.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Login {
    pub server: String,
    pub user: String,
    pub password: String,
    /// Only for testing: accept invalid TLS certificates.
    pub tls_insecure: bool,
}

/// The host name of a server address as the user may type it: without `https://`, path and
/// spaces.
pub fn host_of(server: &str) -> String {
    let server = server.trim();
    let server = server.strip_prefix("https://").or_else(|| server.strip_prefix("http://")).unwrap_or(server);
    server.split('/').next().unwrap_or_default().trim().to_string()
}

/// What the agent is doing, as far as the button shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Ready for calls of the queues.
    Available,
    /// Not taking calls of the queues, for a reason ("make busy").
    Pause,
    DoNotDisturb,
    /// Signed off from the queues.
    Offline,
    /// In a call or in the wrap-up time after one.
    Busy,
    /// A state the program does not know.
    Unknown,
}

/// The agent's state with the reason the server gives, e.g. the name of a pause reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentState {
    pub mode: Mode,
    pub reason: Option<String>,
}

impl AgentState {
    /// Reads the state from an employee's state, as the server sends it in `employees/me`,
    /// `employees/{id}/state` and in `employeeStateChanged`: the member `presence.aggregate`.
    pub fn parse(employee_state: &Value) -> Option<AgentState> {
        let aggregate = employee_state.get("presence")?.get("aggregate")?;
        let text = |key: &str| aggregate.get(key).and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty());
        let state = text("state").unwrap_or_default();
        let acd_state = text("acdState").unwrap_or_default();
        let make_busy = aggregate.get("isMakeBusyReason").and_then(Value::as_bool) == Some(true);
        let reason = text("reason").map(str::to_string);
        let mode = if state.eq_ignore_ascii_case("Offline") || acd_state.eq_ignore_ascii_case("LoggedOut") {
            Mode::Offline
        } else if state.eq_ignore_ascii_case("DoNotDisturb") || acd_state.eq_ignore_ascii_case("DoNotDisturb") {
            Mode::DoNotDisturb
        } else if make_busy || acd_state.eq_ignore_ascii_case("MakeBusy") {
            Mode::Pause
        } else if state.eq_ignore_ascii_case("Available") {
            Mode::Available
        } else if state.eq_ignore_ascii_case("Busy") {
            Mode::Busy
        } else {
            Mode::Unknown
        };
        // "Idle", "LoggedOut" and the like only repeat the state; the button names it already.
        let reason = match mode {
            Mode::Pause | Mode::DoNotDisturb => reason,
            Mode::Busy => reason.or_else(|| Some(acd_state.to_string()).filter(|s| !s.is_empty())),
            _ => None,
        };
        Some(AgentState { mode, reason })
    }
}

/// A reason for a pause or for do not disturb, as the administrator set them up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reason {
    pub id: String,
    pub name: String,
}

/// The reasons the user may choose from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reasons {
    pub pause: Vec<Reason>,
    pub do_not_disturb: Vec<Reason>,
}

impl Reasons {
    /// Reads the answer of `employees/me/busyreasoncodes`.
    pub fn parse(answer: &Value) -> Reasons {
        let mut reasons = Reasons::default();
        let items = answer.get("_embedded").and_then(|e| e.get("items")).and_then(Value::as_array);
        for item in items.into_iter().flatten() {
            let text = |key: &str| item.get(key).and_then(Value::as_str).unwrap_or_default().trim().to_string();
            let (id, name, kind) = (text("id"), text("name"), text("type"));
            if id.is_empty() || name.is_empty() {
                continue;
            }
            match kind.as_str() {
                "Busy" => reasons.pause.push(Reason { id, name }),
                "Dnd" | "DoNotDisturb" => reasons.do_not_disturb.push(Reason { id, name }),
                _ => {}
            }
        }
        reasons
    }
}

impl AgentState {
    /// Reads the state of an agent as `agents/.../states` and `onAgentStateChanged` give it:
    /// `currentState` and `reason`.
    pub fn of_agent(agent: &Value) -> AgentState {
        let text = |key: &str| agent.get(key).and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty());
        let current = text("currentState").unwrap_or_default();
        let reason = text("reason").map(str::to_string);
        let mode = match current.to_ascii_lowercase().as_str() {
            "idle" => Mode::Available,
            "makebusy" => Mode::Pause,
            "donotdisturb" => Mode::DoNotDisturb,
            "loggedout" | "unknownloggedout" => Mode::Offline,
            "acd" | "nonacd" | "outbound" | "ringing" | "hold" | "holdacd" | "holdnonacd" | "holdoutbound" | "worktimer" | "busy" => Mode::Busy,
            _ => Mode::Unknown,
        };
        let reason = match mode {
            Mode::Pause | Mode::DoNotDisturb => reason,
            // What the agent does in a call; a pause reason that stays set meanwhile is not of interest.
            Mode::Busy => Some(current.to_string()),
            _ => None,
        };
        AgentState { mode, reason }
    }
}

/// An agent of the user's agent groups.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    /// The agent's id; changes are reported by it.
    pub agent: String,
    /// The id of the employee the agent belongs to.
    pub employee: String,
    pub first_name: String,
    pub last_name: String,
    /// The agent's number in the reports, usually the extension.
    pub reporting: String,
    pub state: AgentState,
    /// Since when the agent is in this state, as the server wrote it (ISO 8601).
    pub since: Option<String>,
}

impl Member {
    pub fn parse(agent: &Value) -> Option<Member> {
        let text = |key: &str| agent.get(key).and_then(Value::as_str).unwrap_or_default().trim().to_string();
        let id = text("id");
        if id.is_empty() {
            return None;
        }
        let since = Some(text("enteredStateOn")).filter(|s| !s.is_empty());
        Some(Member { agent: id, employee: text("employeeRefId"), first_name: text("firstName"), last_name: text("lastName"), reporting: text("reporting"), state: AgentState::of_agent(agent), since })
    }

    pub fn name(&self) -> String {
        format!("{} {}", self.first_name, self.last_name).trim().to_string()
    }
}

/// The user's agent groups and their agents.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Team {
    /// The names of the groups.
    pub groups: Vec<String>,
    /// Every agent once, also one who is in several of the groups.
    pub members: Vec<Member>,
}

impl Team {
    /// Takes in a changed agent. False if the agent is not one of the team.
    pub fn update(&mut self, changed: Member) -> bool {
        match self.members.iter_mut().find(|m| m.agent == changed.agent) {
            Some(member) => {
                *member = changed;
                true
            }
            None => false,
        }
    }
}

/// A change the server pushed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// The user's own state.
    Own(AgentState),
    /// The state of an agent of the team.
    Agent(Member),
}

/// The state the user chooses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Wanted {
    Available,
    /// A pause, with the id of its reason.
    Pause(String),
    /// Do not disturb, with the id of its reason.
    DoNotDisturb(String),
    Offline,
}

impl Wanted {
    /// What is sent to the server to get there from the state `now`. Coming from offline the
    /// agent signs in, as the web client does it.
    pub fn body(&self, now: Mode) -> Value {
        match self {
            Wanted::Available => {
                let why = if matches!(now, Mode::Offline | Mode::Unknown) { "Login" } else { "Available" };
                json!({ "state": "Available", "availableReason": why })
            }
            Wanted::Pause(reason) => json!({ "state": "Busy", "reason": reason }),
            Wanted::DoNotDisturb(reason) => json!({ "state": "DoNotDisturb", "reason": reason }),
            Wanted::Offline => json!({ "state": "Offline" }),
        }
    }
}

/// What one SignalR frame from the server holds for us.
#[derive(Debug, Default, PartialEq)]
struct Frame {
    /// The connection is set up; now it can be started.
    initialized: bool,
    /// The server asks the client to go away and connect anew.
    disconnect: bool,
    /// The own state and those of the team as they changed.
    changes: Vec<Change>,
    /// An error the server gave for one of our calls.
    error: Option<String>,
}

/// Reads a frame of the server. Changes of the state of other employees than `employee` are
/// left out; those of agents are all passed on.
fn read_frame(text: &str, employee: &str) -> Frame {
    let mut frame = Frame::default();
    let Ok(value) = serde_json::from_str::<Value>(text) else { return frame };
    frame.initialized = value.get("S").and_then(Value::as_i64) == Some(1);
    frame.disconnect = value.get("D").and_then(Value::as_i64) == Some(1);
    frame.error = value.get("E").and_then(Value::as_str).map(str::to_string);
    for message in value.get("M").and_then(Value::as_array).into_iter().flatten() {
        let method = message.get("M").and_then(Value::as_str).unwrap_or_default();
        let own = method.eq_ignore_ascii_case("employeeStateChanged");
        let agent = method.eq_ignore_ascii_case("onAgentStateChanged");
        for argument in message.get("A").and_then(Value::as_array).into_iter().flatten() {
            let id = argument.get("id").and_then(Value::as_str).unwrap_or_default();
            if own && id.eq_ignore_ascii_case(employee) && let Some(state) = AgentState::parse(argument) {
                frame.changes.push(Change::Own(state));
            } else if agent && let Some(member) = Member::parse(argument) {
                frame.changes.push(Change::Agent(member));
            }
        }
    }
    frame
}

/// A form or query in `application/x-www-form-urlencoded`.
fn form(pairs: &[(&str, &str)]) -> String {
    let mut url = reqwest::Url::parse("http://form/").expect("valid address");
    url.query_pairs_mut().extend_pairs(pairs);
    url.query().unwrap_or_default().to_string()
}

/// The server refused user name or password. Trying again with the same login would not
/// help and could lock the account.
#[derive(Debug)]
pub struct Refused(pub String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let why = &self.0;
        f.write_str(&trf!("Anmeldung am CX-Server abgelehnt: {why}", "The CX server refused the login: {why}"))
    }
}

impl std::error::Error for Refused {}

/// Why the server refused the login, from its answer (`error_description`, `error`).
fn refusal(text: &str) -> Option<String> {
    let value: Value = serde_json::from_str(text).ok()?;
    let text = |key: &str| value.get(key).and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty()).map(str::to_string);
    text("error_description").or_else(|| text("error"))
}

pub struct Client {
    http: reqwest::Client,
    host: String,
    login: Login,
    /// The bearer token of the current login; `None` until signed in or after it expired.
    token: Mutex<Option<String>>,
}

impl Client {
    pub fn new(login: &Login) -> Result<Client> {
        let host = host_of(&login.server);
        if host.is_empty() {
            bail!(tr!("Kein CX-Server angegeben", "No CX server given"));
        }
        let http = reqwest::Client::builder()
            .danger_accept_invalid_certs(login.tls_insecure)
            .timeout(Duration::from_secs(20))
            .user_agent(format!("miphone/{}", env!("CARGO_PKG_VERSION")))
            .build()?;
        Ok(Client { http, host, login: login.clone(), token: Mutex::new(None) })
    }

    fn url(&self, path: &str) -> String {
        format!("https://{}{path}", self.host)
    }

    /// Signs in and returns the new token.
    async fn sign_in(&self) -> Result<String> {
        let body = form(&[("username", self.login.user.trim()), ("password", &self.login.password), ("grant_type", "password"), ("Identifier", IDENTIFIER)]);
        let rsp = self
            .http
            .post(self.url("/AuthorizationServer/token"))
            .header("Content-Type", "application/x-www-form-urlencoded")
            .header("Accept", "application/json")
            .body(body)
            .send()
            .await
            .with_context(|| trf!("Keine Verbindung zum CX-Server {}", "No connection to the CX server {}", self.host))?;
        let status = rsp.status();
        let text = rsp.text().await.unwrap_or_default();
        if status.is_client_error() {
            return Err(Refused(refusal(&text).unwrap_or_else(|| status.to_string())).into());
        }
        if !status.is_success() {
            bail!(trf!("CX-Anmeldung: Server antwortet mit {status}", "CX sign-in: the server answered {status}"));
        }
        let value: Value = serde_json::from_str(&text).context(tr!("CX-Anmeldung: unerwartete Antwort", "CX sign-in: unexpected answer"))?;
        value.get("access_token").and_then(Value::as_str).filter(|t| !t.is_empty()).map(str::to_string).ok_or_else(|| anyhow!(tr!("CX-Anmeldung: kein Token in der Antwort", "CX sign-in: no token in the answer")))
    }

    /// The token of the current login; signs in if there is none.
    async fn token(&self) -> Result<String> {
        let mut token = self.token.lock().await;
        if let Some(t) = token.as_ref() {
            return Ok(t.clone());
        }
        let fresh = self.sign_in().await?;
        *token = Some(fresh.clone());
        Ok(fresh)
    }

    /// Signs in now, to find out whether the login is right.
    pub async fn check(&self) -> Result<()> {
        self.token().await.map(drop)
    }

    /// Sends a request to the REST interface. If the token has expired, it signs in again
    /// and tries once more.
    async fn call(&self, method: reqwest::Method, path: &str, body: Option<&Value>) -> Result<Value> {
        for attempt in 0..2 {
            let token = self.token().await?;
            let mut request = self.http.request(method.clone(), self.url(path)).bearer_auth(&token).header("Accept", "application/json");
            if let Some(body) = body {
                request = request.json(body);
            }
            let rsp = request.send().await.with_context(|| trf!("Keine Verbindung zum CX-Server {}", "No connection to the CX server {}", self.host))?;
            let status = rsp.status();
            if status == reqwest::StatusCode::UNAUTHORIZED && attempt == 0 {
                *self.token.lock().await = None;
                continue;
            }
            let text = rsp.text().await.unwrap_or_default();
            if !status.is_success() {
                let detail = serde_json::from_str::<Value>(&text).ok().and_then(|v| v.get("message").or_else(|| v.get("Message")).and_then(Value::as_str).map(str::to_string));
                let detail = detail.map(|d| format!(": {d}")).unwrap_or_default();
                bail!(trf!("CX-Server: {path} ergab {status}{detail}", "CX server: {path} gave {status}{detail}"));
            }
            if text.trim().is_empty() {
                return Ok(Value::Null);
            }
            return serde_json::from_str(&text).with_context(|| trf!("CX-Server: unerwartete Antwort auf {path}", "CX server: unexpected answer to {path}"));
        }
        bail!(tr!("Anmeldung am CX-Server abgelehnt", "The CX server refused the login"))
    }

    /// The id of the signed-in employee and their state.
    pub async fn me(&self) -> Result<(String, AgentState)> {
        let me = self.call(reqwest::Method::GET, "/MiccSdk/api/v1/employees/me?$expand=state", None).await?;
        let id = me.get("id").and_then(Value::as_str).filter(|id| !id.is_empty()).ok_or_else(|| anyhow!(tr!("CX-Server: keine Mitarbeiter-ID", "CX server: no employee id")))?;
        let state = me.get("_embedded").and_then(|e| e.get("state")).and_then(AgentState::parse).unwrap_or(AgentState { mode: Mode::Unknown, reason: None });
        Ok((id.to_string(), state))
    }

    /// The reasons for a pause and for do not disturb the user may choose.
    pub async fn reasons(&self) -> Result<Reasons> {
        let answer = self.call(reqwest::Method::GET, "/MiccSdk/api/v1/employees/me/busyreasoncodes", None).await?;
        Ok(Reasons::parse(&answer))
    }

    /// The user's agent groups with all their agents, and their states.
    pub async fn team(&self) -> Result<Team> {
        let groups = self.call(reqwest::Method::GET, "/MiccSdk/api/v1/employees/me/agentgroups", None).await?;
        let mut team = Team::default();
        for group in groups.get("_embedded").and_then(|e| e.get("items")).and_then(Value::as_array).into_iter().flatten() {
            let Some(id) = group.get("id").and_then(Value::as_str).filter(|id| !id.is_empty()) else { continue };
            team.groups.push(group.get("name").and_then(Value::as_str).unwrap_or(id).to_string());
            let states = self.call(reqwest::Method::GET, &format!("/MiccSdk/api/v1/agents/groups/{id}/states"), None).await?;
            for member in states.get("_embedded").and_then(|e| e.get("items")).and_then(Value::as_array).into_iter().flatten().filter_map(Member::parse) {
                if !team.members.iter().any(|m| m.agent == member.agent) {
                    team.members.push(member);
                }
            }
        }
        Ok(team)
    }

    /// Sets the state of the employee with the id `employee`, who is in the state `now`.
    pub async fn set_state(&self, employee: &str, wanted: &Wanted, now: Mode) -> Result<()> {
        self.call(reqwest::Method::PUT, &format!("/MiccSdk/api/v1/employees/{employee}/state"), Some(&wanted.body(now))).await.map(drop)
    }

    /// The query every SignalR request carries.
    fn signalr_query(&self, token: &str, extra: &[(&str, &str)]) -> String {
        let session = format!("Bearer {token}");
        let data = json!([{ "name": AGENT_HUB }, { "name": EMPLOYEE_HUB }]).to_string();
        let mut pairs = vec![("clientProtocol", SIGNALR_PROTOCOL), ("sessionid", session.as_str()), ("connectionData", data.as_str())];
        pairs.extend_from_slice(extra);
        form(&pairs)
    }

    /// Follows the state of the employee `employee` and of the agents `agents` over SignalR
    /// and passes every change to `changes`. Returns `Ok` when `stop` fires or its sender is
    /// dropped, and `Err` when the connection fails; the caller connects again.
    pub async fn follow(&self, employee: &str, agents: &[String], changes: &mpsc::UnboundedSender<Change>, stop: &mut mpsc::Receiver<()>) -> Result<()> {
        let token = self.token().await?;
        let negotiate = self.http.get(format!("{}?{}", self.url("/MiccSdk/signalr/negotiate"), self.signalr_query(&token, &[]))).send().await.context(tr!("CX-Ereignisse: keine Verbindung", "CX events: no connection"))?;
        if negotiate.status() == reqwest::StatusCode::UNAUTHORIZED {
            *self.token.lock().await = None;
            bail!(tr!("CX-Ereignisse: Anmeldung abgelaufen", "CX events: the login has expired"));
        }
        let negotiate: Value = negotiate.error_for_status().context(tr!("CX-Ereignisse", "CX events"))?.json().await.context(tr!("CX-Ereignisse: unerwartete Antwort", "CX events: unexpected answer"))?;
        let connection = negotiate.get("ConnectionToken").and_then(Value::as_str).ok_or_else(|| anyhow!(tr!("CX-Ereignisse: keine Verbindungskennung", "CX events: no connection token")))?.to_string();
        // The server sends something at least this often; silence for longer means the line is dead.
        let keep_alive = negotiate.get("KeepAliveTimeout").and_then(Value::as_f64).filter(|s| *s > 0.0).unwrap_or(20.0);
        let silence = Duration::from_secs_f64(keep_alive * 2.0);

        let url = format!("wss://{}/MiccSdk/signalr/connect?{}", self.host, self.signalr_query(&token, &[("transport", "webSockets"), ("connectionToken", &connection), ("tid", "1")]));
        let connector = if self.login.tls_insecure {
            let tls = native_tls::TlsConnector::builder().danger_accept_invalid_certs(true).danger_accept_invalid_hostnames(true).build()?;
            Some(tokio_tungstenite::Connector::NativeTls(tls))
        } else {
            None
        };
        let (mut ws, _) = tokio_tungstenite::connect_async_tls_with_config(url, None, false, connector).await.context(tr!("CX-Ereignisse: keine Verbindung", "CX events: no connection"))?;
        let mut started = false;
        let mut deadline = Instant::now() + silence;
        loop {
            tokio::select! {
                msg = ws.next() => {
                    let text = match msg {
                        Some(Ok(Message::Text(t))) => t.to_string(),
                        Some(Ok(Message::Close(_))) | None => bail!(tr!("CX-Ereignisse: vom Server geschlossen", "CX events: closed by the server")),
                        Some(Ok(_)) => continue,
                        Some(Err(e)) => return Err(e).context(tr!("CX-Ereignisse", "CX events")),
                    };
                    deadline = Instant::now() + silence;
                    let frame = read_frame(&text, employee);
                    if frame.disconnect {
                        bail!(tr!("CX-Ereignisse: vom Server beendet", "CX events: ended by the server"));
                    }
                    if let Some(error) = frame.error {
                        bail!(trf!("CX-Ereignisse: {error}", "CX events: {error}"));
                    }
                    if frame.initialized && !started {
                        started = true;
                        let start = format!("{}?{}", self.url("/MiccSdk/signalr/start"), self.signalr_query(&token, &[("transport", "webSockets"), ("connectionToken", &connection)]));
                        self.http.get(start).send().await.and_then(reqwest::Response::error_for_status).context(tr!("CX-Ereignisse: Start abgelehnt", "CX events: start refused"))?;
                        let monitor = json!({ "H": EMPLOYEE_HUB, "M": "addSelfMonitor", "A": [], "I": 0 });
                        ws.send(Message::text(monitor.to_string())).await?;
                        if !agents.is_empty() {
                            let monitor = json!({ "H": AGENT_HUB, "M": "addStateMonitor", "A": [agents], "I": 1 });
                            ws.send(Message::text(monitor.to_string())).await?;
                        }
                    }
                    for change in frame.changes {
                        let _ = changes.send(change);
                    }
                }
                _ = sleep_until(deadline) => bail!(tr!("CX-Ereignisse: keine Antwort mehr vom Server", "CX events: the server stopped answering")),
                _ = stop.recv() => {
                    let _ = ws.close(None).await;
                    let abort = format!("{}?{}", self.url("/MiccSdk/signalr/abort"), self.signalr_query(&token, &[("transport", "webSockets"), ("connectionToken", &connection)]));
                    let _ = self.http.post(abort).send().await;
                    return Ok(());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn employee_state(state: &str, reason: Option<&str>, acd: &str, make_busy: bool) -> Value {
        json!({ "id": "e1", "presence": { "aggregate": { "state": state, "reason": reason, "acdState": acd, "isMakeBusyReason": make_busy } } })
    }

    #[test]
    fn reads_the_states_the_server_sends() {
        let read = |v: Value| AgentState::parse(&v).unwrap();
        assert_eq!(read(employee_state("Available", Some("Idle"), "Idle", false)), AgentState { mode: Mode::Available, reason: None });
        assert_eq!(read(employee_state("Busy", Some("Pause (System)"), "MakeBusy", true)), AgentState { mode: Mode::Pause, reason: Some("Pause (System)".into()) });
        assert_eq!(read(employee_state("Offline", Some("LoggedOut"), "LoggedOut", false)), AgentState { mode: Mode::Offline, reason: None });
        assert_eq!(read(employee_state("DoNotDisturb", Some("Meeting"), "DoNotDisturb", false)), AgentState { mode: Mode::DoNotDisturb, reason: Some("Meeting".into()) });
        assert_eq!(read(employee_state("Busy", None, "Acd", false)), AgentState { mode: Mode::Busy, reason: Some("Acd".into()) });
        assert_eq!(read(employee_state("Strange", None, "", false)).mode, Mode::Unknown);
        assert_eq!(AgentState::parse(&json!({ "id": "e1" })), None);
    }

    #[test]
    fn reads_the_states_of_agents() {
        let state = |current: &str, reason: &str| AgentState::of_agent(&json!({ "currentState": current, "reason": reason }));
        assert_eq!(state("Idle", ""), AgentState { mode: Mode::Available, reason: None });
        assert_eq!(state("MakeBusy", "Pause (System)"), AgentState { mode: Mode::Pause, reason: Some("Pause (System)".into()) });
        assert_eq!(state("NonAcd", "Pause (System)"), AgentState { mode: Mode::Busy, reason: Some("NonAcd".into()) });
        assert_eq!(state("Outbound", "").mode, Mode::Busy);
        assert_eq!(state("WorkTimer", "").reason.as_deref(), Some("WorkTimer"));
        assert_eq!(state("DoNotDisturb", "No DND Reason Code").mode, Mode::DoNotDisturb);
        assert_eq!(state("LoggedOut", "").mode, Mode::Offline);
        assert_eq!(state("Whatever", "").mode, Mode::Unknown);
    }

    #[test]
    fn keeps_the_team_up_to_date() {
        let member = |id: &str, current: &str| Member::parse(&json!({ "id": id, "firstName": "A", "lastName": id, "currentState": current })).unwrap();
        let mut team = Team { groups: vec!["Support".into()], members: vec![member("a1", "Idle"), member("a2", "LoggedOut")] };
        assert!(team.update(member("a2", "MakeBusy")));
        assert_eq!(team.members[1].state.mode, Mode::Pause);
        assert!(!team.update(member("a9", "Idle")));
        assert_eq!(team.members.len(), 2);
        assert_eq!(Member::parse(&json!({ "firstName": "no id" })), None);
    }

    #[test]
    fn reads_the_reasons() {
        let answer = json!({ "count": 3, "_embedded": { "items": [
            { "id": "a", "name": "Pause", "reporting": "10", "type": "Busy" },
            { "id": "b", "name": "Online Meeting", "reporting": "12", "type": "Busy" },
            { "id": "c", "name": "No DND Reason Code", "reporting": "1", "type": "Dnd" },
            { "id": "", "name": "without id", "type": "Busy" }
        ] } });
        let reasons = Reasons::parse(&answer);
        assert_eq!(reasons.pause, vec![Reason { id: "a".into(), name: "Pause".into() }, Reason { id: "b".into(), name: "Online Meeting".into() }]);
        assert_eq!(reasons.do_not_disturb, vec![Reason { id: "c".into(), name: "No DND Reason Code".into() }]);
    }

    #[test]
    fn asks_for_a_state_like_the_web_client() {
        assert_eq!(Wanted::Available.body(Mode::Offline), json!({ "state": "Available", "availableReason": "Login" }));
        assert_eq!(Wanted::Available.body(Mode::Pause), json!({ "state": "Available", "availableReason": "Available" }));
        assert_eq!(Wanted::Pause("r1".into()).body(Mode::Available), json!({ "state": "Busy", "reason": "r1" }));
        assert_eq!(Wanted::DoNotDisturb("r2".into()).body(Mode::Available), json!({ "state": "DoNotDisturb", "reason": "r2" }));
        assert_eq!(Wanted::Offline.body(Mode::Available), json!({ "state": "Offline" }));
    }

    #[test]
    fn reads_signalr_frames() {
        assert!(read_frame(r#"{"C":"d-1,0|1","S":1,"M":[]}"#, "e1").initialized);
        assert!(read_frame(r#"{"D":1}"#, "e1").disconnect);
        assert_eq!(read_frame("{}", "e1"), Frame::default());
        let change = json!({ "C": "d-2", "M": [
            { "H": "employeeHub", "M": "employeeStateChanged", "A": [employee_state("Busy", Some("Pause"), "MakeBusy", true)] },
            { "H": "employeeHub", "M": "employeeStateChanged", "A": [{ "id": "other", "presence": { "aggregate": { "state": "Available" } } }] },
            { "H": "queueHub", "M": "onQueueStateChanged", "A": [{ "id": "e1" }] }
        ] });
        let frame = read_frame(&change.to_string(), "E1");
        assert_eq!(frame.changes, vec![Change::Own(AgentState { mode: Mode::Pause, reason: Some("Pause".into()) })]);
        let agent = json!({ "M": [{ "H": "agentHub", "M": "onAgentStateChanged", "A": [{ "id": "a7", "firstName": "Erika", "lastName": "Muster", "reporting": "1001", "employeeRefId": "e7", "currentState": "MakeBusy", "reason": "Pause", "enteredStateOn": "2026-12-17T09:14:30+01:00" }] }] });
        let Change::Agent(member) = &read_frame(&agent.to_string(), "e1").changes[0] else { panic!("no agent") };
        assert_eq!((member.agent.as_str(), member.name(), member.state.mode, member.since.as_deref()), ("a7", "Erika Muster".to_string(), Mode::Pause, Some("2026-12-17T09:14:30+01:00")));
        assert_eq!(read_frame(r#"{"I":"0","E":"no access"}"#, "e1").error.as_deref(), Some("no access"));
    }

    #[test]
    fn takes_the_host_from_what_the_user_types() {
        assert_eq!(host_of(" https://cx.example.org/ignite/ "), "cx.example.org");
        assert_eq!(host_of("cx.example.org"), "cx.example.org");
        assert_eq!(host_of("cx.example.org:8443"), "cx.example.org:8443");
        assert_eq!(host_of(""), "");
    }

    #[test]
    fn encodes_forms() {
        assert_eq!(form(&[("username", "a b@c.de"), ("password", "p&w=1")]), "username=a+b%40c.de&password=p%26w%3D1");
        assert_eq!(refusal(r#"{"error":"invalid_grant","error_description":"Wrong password"}"#).as_deref(), Some("Wrong password"));
        assert_eq!(refusal("<html>"), None);
    }
}
