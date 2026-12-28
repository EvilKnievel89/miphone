//! Client for the MiCollab server's JSON-RPC interface (`/ucs/json/JsonServlet`), as far as
//! the softphone needs it: the user's presence statuses ("Im Büro", "Nicht stören", ...).
//!
//! Requests are authenticated with the user's own login (HTTP basic auth), like the
//! MiCollab client does.

use crate::{tr, trf};
use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::config::MicollabConfig;
use crate::provision::{find_key, percent_decode};

/// One of the user's statuses.
#[derive(Debug, Clone, PartialEq)]
pub struct Status {
    /// Identifier as the server sent it; passed back unchanged when selecting the status.
    pub id: Value,
    pub name: String,
    /// Chat state that goes with the status, e.g. `Idle`, `Away`, `Offline`.
    pub im_status: String,
    /// False if calls are not put through in this status (do not disturb).
    pub available_for_calls: bool,
    /// The status mirrors one of Microsoft Teams; the server sets it, not the user.
    pub from_teams: bool,
    /// The user's personal message; only up to date in the current status.
    pub message: Option<String>,
}

impl Status {
    fn parse(v: &Value) -> Option<Status> {
        let name = v.get("name")?.as_str()?.to_string();
        let id = v.get("id").filter(|id| !id.is_null())?.clone();
        // A list with one entry may arrive as a bare value instead of an array.
        let availabilities = v.get("availabilities").and_then(|a| a.get("availability"));
        let available_for_calls = match availabilities {
            Some(Value::Array(items)) => items.iter().any(|a| a.as_str() == Some("AvailableCall")),
            Some(Value::String(one)) => one == "AvailableCall",
            // Without the field we cannot tell; do not claim "do not disturb".
            _ => true,
        };
        Some(Status { id, name, im_status: v.get("imStatus").and_then(Value::as_str).unwrap_or("").to_string(), available_for_calls, from_teams: v.get("msTeamsStatus").and_then(Value::as_bool) == Some(true), message: v.get("imInlineText").and_then(Value::as_str).map(one_line) })
    }
}

/// A personal message without line breaks and the space around it.
pub fn one_line(text: &str) -> String {
    text.replace("\r\n", " ").replace(char::is_control, " ").trim().to_string()
}

/// JSON in ASCII only, as the MiCollab client sends it: the request does not name its
/// character set, and the server is not to guess.
fn ascii_json(value: &Value) -> String {
    let mut out = String::new();
    for c in value.to_string().chars() {
        if c.is_ascii() {
            out.push(c);
        } else {
            out.extend(c.encode_utf16(&mut [0; 2]).iter().map(|unit| format!("\\u{unit:04x}")));
        }
    }
    out
}

/// The name of a status that comes from Teams in the user's language. The server sends these
/// in English only; any other name is returned as it is.
pub fn teams_status_name(name: &str) -> &str {
    match name {
        "Available" => tr!("Verfügbar", "Available"),
        "Busy" => tr!("Beschäftigt", "Busy"),
        "Do not disturb" => tr!("Nicht stören", "Do not disturb"),
        "Be right back" => tr!("Bin gleich zurück", "Be right back"),
        "Away" => tr!("Abwesend", "Away"),
        other => other,
    }
}

/// A phone number of a contact with its label (e.g. "Work", "Mobile").
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Phone {
    pub number: String,
    pub label: String,
}

/// An entry of the corporate directory.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Contact {
    pub id: String,
    pub first_name: String,
    pub last_name: String,
    pub company: String,
    pub department: String,
    pub email: String,
    pub phones: Vec<Phone>,
    /// Identity on the event channel under which the contact's presence is reported.
    pub presence_id: Option<String>,
    /// Link to the contact's picture as the server gives it; `None` without a picture. It
    /// ends with the time of the picture, so it changes with it.
    pub picture: Option<String>,
}

impl Contact {
    /// "First Last", or whichever part exists.
    pub fn name(&self) -> String {
        format!("{} {}", self.first_name, self.last_name).trim().to_string()
    }

    /// "Last, First", or whichever part exists.
    pub fn name_last_first(&self) -> String {
        match (self.last_name.trim(), self.first_name.trim()) {
            ("", first) => first.to_string(),
            (last, "") => last.to_string(),
            (last, first) => format!("{last}, {first}"),
        }
    }

    fn parse(v: &Value) -> Option<Contact> {
        let text = |key: &str| v.get(key).and_then(Value::as_str).unwrap_or("").trim().to_string();
        let id = id_text(v.get("id")?)?;
        let mut phones: Vec<Phone> = Vec::new();
        for p in nested(v, "phones", "phone") {
            // Numbers the user did not publish are not for dialling.
            if p.get("published").and_then(Value::as_bool) == Some(false) {
                continue;
            }
            let number = p.get("number").and_then(Value::as_str).unwrap_or("").trim().to_string();
            if !number.is_empty() && !phones.iter().any(|known| known.number == number) {
                phones.push(Phone { number, label: p.get("name").and_then(Value::as_str).unwrap_or("").to_string() });
            }
        }
        let emails = nested(v, "emails", "email");
        let preferred = emails.iter().find(|e| e.get("preferred").and_then(Value::as_bool) == Some(true)).or(emails.first());
        let email = preferred.and_then(|e| e.get("address")).and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| text("primaryEmail"));
        let presence_id = nested(v, "presences", "presence").first().and_then(|p| p.get("login")).and_then(Value::as_str).map(str::to_string);
        let department = Some(text("departmentName")).filter(|d| !d.is_empty()).unwrap_or_else(|| text("department"));
        Some(Contact { id, first_name: text("firstName"), last_name: text("lastName"), company: text("companyName"), department, email, phones, presence_id, picture: Some(text("pictureUrl")).filter(|link| !link.is_empty()) })
    }
}

/// A picture larger than this is not loaded.
const MAX_PICTURE: usize = 4 * 1024 * 1024;

/// What changed in the directory since a point in time.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ContactChanges {
    /// Ids of new or changed contacts (all contacts when asked without a timestamp).
    pub modified: Vec<String>,
    pub deleted: Vec<String>,
    /// Marker to pass to the next request; opaque.
    pub timestamp: Value,
}

/// One of the user's contact groups (favourites and the like).
#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    pub id: Value,
    pub name: String,
}

/// An id as text, whether the server sent a string or a number.
fn id_text(v: &Value) -> Option<String> {
    match v {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// The server wraps lists as `{"outer": {"inner": [...]}}`, sometimes without the inner level,
/// and a list with one entry may be a bare object.
pub(crate) fn nested<'a>(v: &'a Value, outer: &str, inner: &str) -> Vec<&'a Value> {
    let list = match v.get(outer) {
        Some(o) => o.get(inner).unwrap_or(o),
        None => return Vec::new(),
    };
    match list {
        Value::Array(items) => items.iter().collect(),
        Value::Null => Vec::new(),
        one => vec![one],
    }
}

/// The first list of objects found anywhere in an answer. Used where only the element
/// fields are known, not the name of the list.
pub(crate) fn first_object_list(v: &Value) -> Vec<&Value> {
    match v {
        Value::Array(items) if items.iter().any(Value::is_object) => items.iter().filter(|i| i.is_object()).collect(),
        Value::Array(items) => items.iter().flat_map(first_object_list).collect(),
        Value::Object(map) => {
            // A bare object with an id stands for a list with one entry.
            if map.contains_key("id") {
                return vec![v];
            }
            map.values().map(first_object_list).find(|l| !l.is_empty()).unwrap_or_default()
        }
        _ => Vec::new(),
    }
}

/// What the event channel needs to know about the account.
#[derive(Debug, Clone, PartialEq)]
pub struct Account {
    /// Tenant the account belongs to, as the server sent it (may be absent).
    pub tenant: Value,
    pub contact_id: String,
    pub first_name: String,
    pub last_name: String,
    /// Identity under which the server reports our own presence (`sipUserID`). It ends in the
    /// server's internal name, which can differ from the name we connect to.
    pub presence_id: Option<String>,
}

pub struct Client {
    http: reqwest::Client,
    pub(crate) url: String,
    /// Folder with the pictures of the contacts.
    pictures_url: String,
    /// Address of the settings the administrator made for the user.
    admin_settings_url: String,
    /// Where to ask for something to be done with a call.
    calls_url: String,
    user: String,
    password: String,
}

impl Client {
    pub fn new(cfg: &MicollabConfig, password: &str) -> Result<Client> {
        let http = reqwest::Client::builder()
            .danger_accept_invalid_certs(cfg.tls_insecure)
            .timeout(std::time::Duration::from_secs(20))
            .user_agent(cfg.user_agent.clone().unwrap_or_else(|| crate::identity::HTTP_USER_AGENT.to_string()))
            .build()?;
        Ok(Client {
            http,
            url: format!("https://{}/ucs/json/JsonServlet", cfg.server),
            pictures_url: format!("https://{}/ucs/fs/contact", cfg.server),
            admin_settings_url: format!("https://{}/ucs/rest/api/v1/me/adminsettings", cfg.server),
            calls_url: format!("https://{}/ucs/rest/api/v1/call", cfg.server),
            user: cfg.user.clone(),
            password: password.to_string(),
        })
    }

    /// Calls the method named like the class, with a lower-case first letter.
    pub(crate) async fn rpc(&self, name: &str, req: Value) -> Result<Value> {
        let mut method = name.to_string();
        if let Some(first) = method.get_mut(..1) {
            first.make_ascii_lowercase();
        }
        self.rpc_as(name, &method, req).await
    }

    /// Calls one method and returns the `result` member of the answer.
    async fn rpc_as(&self, name: &str, method: &str, req: Value) -> Result<Value> {
        let body = json!({ "class": format!("com.mitel.ucs.ws.model.{name}"), "method": method, "req": req });
        let rsp = self
            .http
            .post(&self.url)
            .basic_auth(&self.user, Some(&self.password))
            .header("Content-type", "application/json")
            .body(ascii_json(&body))
            .send()
            .await
            .with_context(|| trf!("{name}: keine Verbindung zum MiCollab-Server", "{name}: no connection to the MiCollab server"))?;
        let status = rsp.status().as_u16();
        if status == 401 {
            bail!(trf!("{name}: Anmeldung am MiCollab-Server abgelehnt", "{name}: the MiCollab server refused the login"));
        }
        let text = rsp.text().await?;
        parse_answer(name, status, &text)
    }

    pub async fn account(&self) -> Result<Account> {
        let result = self.rpc("GetAccountInfo", json!({})).await?;
        let contact_id = match result.get("contactID") {
            Some(Value::String(s)) if !s.is_empty() => s.clone(),
            Some(Value::Number(n)) => n.to_string(),
            _ => bail!(tr!("GetAccountInfo: keine contactID in der Antwort", "GetAccountInfo: no contactID in the answer")),
        };
        let text = |key: &str| result.get(key).and_then(Value::as_str).unwrap_or("").trim().to_string();
        Ok(Account { tenant: result.get("tenant").cloned().unwrap_or(Value::Null), contact_id, first_name: text("firstName"), last_name: text("lastName"), presence_id: Some(text("sipUserID")).filter(|id| !id.is_empty()) })
    }

    /// Ids of the directory entries changed since `since`; without it, of all entries.
    pub async fn changed_contacts(&self, since: Option<&Value>) -> Result<ContactChanges> {
        let req = match since {
            Some(ts) if !ts.is_null() => json!({ "timeStamp": ts }),
            _ => json!({}),
        };
        let result = self.rpc_as("SynchronizeContacts", "synchronizeDirectoryContacts", req).await?;
        Ok(parse_changes(&result))
    }

    /// Loads directory entries by id. The server is asked for moderate batches only.
    pub async fn contacts(&self, ids: &[String]) -> Result<Vec<Contact>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let result = self.rpc("GetDirectoryContacts", json!({ "contactIds": { "contactId": ids } })).await?;
        Ok(parse_contacts(&result))
    }

    pub async fn groups(&self) -> Result<Vec<Group>> {
        let result = self.rpc("GetCorpContactGroups", json!({})).await?;
        Ok(parse_groups(&result))
    }

    /// Ids of the contacts in a group.
    pub async fn group_members(&self, group: &Value) -> Result<Vec<String>> {
        let result = self.rpc("GetCorpContactGroupMembers", json!({ "corpGroupId": group })).await?;
        Ok(first_object_list(&result).into_iter().filter_map(|m| id_text(m.get("contactId").or_else(|| m.get("id"))?)).collect())
    }

    pub async fn statuses(&self) -> Result<Vec<Status>> {
        let result = self.rpc("GetStatuses", json!({})).await?;
        Ok(parse_statuses(&result))
    }

    pub async fn current_status(&self) -> Result<Status> {
        let result = self.rpc("GetCurrentStatus", json!({})).await?;
        Status::parse(&result).ok_or_else(|| anyhow!(tr!("GetCurrentStatus: unerwartete Antwort", "GetCurrentStatus: unexpected answer")))
    }

    pub async fn set_status(&self, id: &Value) -> Result<()> {
        self.rpc("SetCurrentStatusId", json!({ "statusId": id })).await.map(|_| ())
    }

    /// Sets the user's personal message, which others see in their contact lists. An empty
    /// text deletes it. It can be changed even if the status comes from Teams.
    pub async fn set_message(&self, text: &str) -> Result<()> {
        self.rpc("SetCurrentStatusIMInlineText", json!({ "imInlineText": text })).await.map(|_| ())
    }

    /// The picture of a contact, as the file the server has. `None` if there is none.
    pub async fn picture(&self, contact: &str) -> Result<Option<Vec<u8>>> {
        let name = "image";
        // Asked for by the id as the MiCollab client does, so that the login goes to this
        // server only, wherever the link in the directory points.
        let rsp = self
            .http
            .get(picture_url(&self.pictures_url, contact)?)
            .basic_auth(&self.user, Some(&self.password))
            .send()
            .await
            .with_context(|| trf!("{name}: keine Verbindung zum MiCollab-Server", "{name}: no connection to the MiCollab server"))?;
        if rsp.status().as_u16() == 404 {
            return Ok(None);
        }
        let mut rsp = rsp.error_for_status()?;
        let mut data = Vec::new();
        while let Some(part) = rsp.chunk().await? {
            data.extend_from_slice(&part);
            if data.len() > MAX_PICTURE {
                bail!(trf!("{name}: Das Bild ist zu groß", "{name}: the picture is too large"));
            }
        }
        Ok(Some(data).filter(|data| !data.is_empty()))
    }

    /// Whether the administrator has the status taken from Microsoft Teams, so that the user
    /// cannot choose it here.
    pub async fn status_from_teams(&self) -> Result<bool> {
        let name = "adminsettings";
        let rsp = self
            .http
            .get(&self.admin_settings_url)
            .basic_auth(&self.user, Some(&self.password))
            .send()
            .await
            .with_context(|| trf!("{name}: keine Verbindung zum MiCollab-Server", "{name}: no connection to the MiCollab server"))?;
        let status = rsp.status().as_u16();
        // Servers before 9.3 have no such settings, and no connection to Teams either.
        if status == 404 {
            return Ok(false);
        }
        parse_status_from_teams(status, &rsp.text().await?)
    }

    /// Asks the telephone system to do something with a call, e.g. to transfer it. What comes
    /// of it, the event channel tells.
    pub async fn control_call(&self, request: &crate::cti::Request) -> Result<()> {
        let mut url = reqwest::Url::parse(&self.calls_url)?;
        url.path_segments_mut().map_err(|()| anyhow!("{}", self.calls_url))?.push(&request.session);
        let rsp = self
            .http
            .put(url)
            .basic_auth(&self.user, Some(&self.password))
            .header("Content-type", "application/json")
            .body(ascii_json(&request.body))
            .send()
            .await
            .context(tr!("keine Verbindung zum MiCollab-Server", "no connection to the MiCollab server"))?;
        match rsp.status().as_u16() {
            200..=299 => Ok(()),
            // The Mitel client takes these for a call that is over.
            404 | 409 | 410 => bail!(tr!("der Anruf besteht nicht mehr oder lässt das gerade nicht zu", "the call is over or does not allow it now")),
            status => bail!(trf!("der MiCollab-Server lehnt ab (Status {status})", "the MiCollab server refuses (status {status})")),
        }
    }
}

/// Where the picture of a contact is.
fn picture_url(base: &str, contact: &str) -> Result<reqwest::Url> {
    let mut url = reqwest::Url::parse(base)?;
    url.path_segments_mut().map_err(|()| anyhow!("{base}"))?.push(contact).push("image");
    Ok(url)
}

fn parse_answer(name: &str, status: u16, text: &str) -> Result<Value> {
    // Some servers answer URL-encoded.
    let decoded;
    let text = if text.starts_with('%') {
        decoded = percent_decode(text);
        decoded.as_str()
    } else {
        text
    };
    // Calls without a return value may answer with an empty body.
    if text.trim().is_empty() && (200..300).contains(&status) {
        return Ok(Value::Null);
    }
    let answer: Value = serde_json::from_str(text).map_err(|_| anyhow!(trf!("{name}: Antwort (Status {status}) ist kein JSON", "{name}: the answer (status {status}) is not JSON")))?;
    if let Some(err) = find_key(&answer, "apperror").or_else(|| find_key(&answer, "servererror")) {
        bail!(trf!("{name}: der MiCollab-Server meldet einen Fehler: {err}", "{name}: the MiCollab server reports an error: {err}"));
    }
    if answer.get("status").and_then(Value::as_str) == Some("Login failed") {
        bail!(trf!("{name}: Anmeldung am MiCollab-Server fehlgeschlagen", "{name}: the login to the MiCollab server failed"));
    }
    Ok(answer.get("result").cloned().unwrap_or(Value::Null))
}

fn parse_status_from_teams(status: u16, text: &str) -> Result<bool> {
    if !(200..300).contains(&status) {
        bail!(trf!("adminsettings: der MiCollab-Server antwortet mit Status {status}", "adminsettings: the MiCollab server answers with status {status}"));
    }
    let settings: Value = serde_json::from_str(text).context(tr!("adminsettings: Antwort ist kein JSON", "adminsettings: the answer is not JSON"))?;
    // Left out by servers that cannot take the status from Teams.
    Ok(settings.get("enableStatusPresenceIntegration").and_then(Value::as_bool) == Some(true))
}

fn parse_changes(result: &Value) -> ContactChanges {
    let ids = |key: &str| nested(result, key, "contactId").into_iter().filter_map(id_text).collect();
    ContactChanges { modified: ids("modified"), deleted: ids("deleted"), timestamp: result.get("timestamp").cloned().unwrap_or(Value::Null) }
}

fn parse_groups(result: &Value) -> Vec<Group> {
    first_object_list(result)
        .into_iter()
        // The server keeps a list for its own use among the groups; it is not one to show.
        .filter(|g| g.get("type").and_then(Value::as_str) != Some("LOGIN_NOTIFY"))
        .filter_map(|g| Some(Group { id: g.get("id").filter(|i| !i.is_null())?.clone(), name: g.get("name")?.as_str()?.to_string() }))
        .collect()
}

fn parse_contacts(result: &Value) -> Vec<Contact> {
    let list = match result.get("contact") {
        Some(Value::Array(items)) => items.iter().collect(),
        Some(one) if one.is_object() => vec![one],
        _ => Vec::new(),
    };
    list.into_iter().filter_map(Contact::parse).collect()
}

fn parse_statuses(result: &Value) -> Vec<Status> {
    match result.get("status") {
        Some(Value::Array(items)) => items.iter().filter_map(Status::parse).collect(),
        Some(one) => Status::parse(one).into_iter().collect(),
        None => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STATUSES: &str = r#"{"result":{"status":[
        {"id":11,"name":"Im Büro","alternateName":"","availabilities":{"availability":["AvailableCall","AvailableIM","AvailableVideo"]},"imStatus":"Idle","isEditable":false},
        {"id":12,"name":"Nicht stören","availabilities":{"availability":["AvailableIM"]},"imStatus":"Away"},
        {"id":13,"name":"Abwesend","availabilities":{"availability":"AvailableCall"},"imStatus":"Offline"},
        {"name":"ohne Kennung"}
    ]}}"#;

    #[test]
    fn parses_status_list() {
        let result = parse_answer("GetStatuses", 200, STATUSES).unwrap();
        let list = parse_statuses(&result);
        assert_eq!(list.len(), 3, "entries without id are skipped");
        assert_eq!((list[0].name.as_str(), list[0].id.clone(), list[0].available_for_calls), ("Im Büro", json!(11), true));
        assert_eq!((list[1].im_status.as_str(), list[1].available_for_calls), ("Away", false));
        assert!(list[2].available_for_calls, "single value instead of array");
    }

    #[test]
    fn parses_current_status_and_single_entry_list() {
        let result = parse_answer("GetCurrentStatus", 200, r#"{"result":{"id":"a-7","name":"Mobil"}}"#).unwrap();
        let s = Status::parse(&result).unwrap();
        assert_eq!((s.id, s.name.as_str(), s.available_for_calls), (json!("a-7"), "Mobil", true));
        let single = parse_answer("GetStatuses", 200, r#"{"result":{"status":{"id":1,"name":"Im Büro"}}}"#).unwrap();
        assert_eq!(parse_statuses(&single).len(), 1);
        assert!(parse_statuses(&Value::Null).is_empty());
    }

    #[test]
    fn reads_the_personal_message() {
        let message = |v: Value| Status::parse(&v).unwrap().message;
        assert_eq!(message(json!({"id":1,"name":"Im Büro","imInlineText":" Bis 12 Uhr\r\nim Termin\n"})).as_deref(), Some("Bis 12 Uhr im Termin"));
        assert_eq!(message(json!({"id":1,"name":"Im Büro","imInlineText":""})).as_deref(), Some(""));
        assert_eq!(message(json!({"id":1,"name":"Im Büro"})), None);
    }

    #[test]
    fn sends_ascii_only() {
        let value = json!({"imInlineText":"Grüße \"😀\" \\ €"});
        let text = ascii_json(&value);
        assert_eq!(text, r#"{"imInlineText":"Gr\u00fc\u00dfe \"\ud83d\ude00\" \\ \u20ac"}"#);
        assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), value);
    }

    #[test]
    fn recognises_a_status_from_teams() {
        let list = parse_statuses(&json!({"status":[{"id":1,"name":"Busy","msTeamsStatus":true},{"id":2,"name":"Im Büro","msTeamsStatus":false},{"id":3,"name":"Mobil"}]}));
        assert_eq!(list.iter().map(|s| s.from_teams).collect::<Vec<_>>(), [true, false, false]);
        assert!(parse_status_from_teams(200, r#"{"enableAddStatus":false,"enableStatusPresenceIntegration":true,"dialPadSetting":"Default"}"#).unwrap());
        assert!(!parse_status_from_teams(200, r#"{"enableStatusPresenceIntegration":false}"#).unwrap());
        assert!(!parse_status_from_teams(200, r#"{"enableAddStatus":true}"#).unwrap());
        // An error says nothing about the setting.
        assert!(parse_status_from_teams(500, "{}").is_err() && parse_status_from_teams(200, "<html>").is_err());
        assert_eq!((teams_status_name("Be right back"), teams_status_name("Im Büro")), ("Bin gleich zurück", "Im Büro"));
    }

    #[test]
    fn parses_directory_contacts() {
        let result = json!({"contact":[
            {"id":"c-1","firstName":"Erika","lastName":"Muster","companyName":"Beispiel GmbH","departmentName":"Vertrieb",
             "pictureUrl":"https://mc.example.org/ucs/fs/contact/c-1/image/display.jpg?1763973380000",
             "emails":{"email":[{"address":"alt@example.org","name":"Alt"},{"address":"erika@example.org","preferred":true}]},
             "phones":{"phone":[{"number":"1001","name":"Work"},{"number":"0170 1","name":"Mobile","published":false},{"number":"1001","name":"Softphone"},{"number":" ","name":"x"}]},
             "presences":{"presence":[{"login":"erika@example.org@mc.example.org","name":"IM"}]}},
            {"id":7,"firstName":null,"lastName":"Nur Nachname","pictureUrl":"","phones":{"phone":{"number":"+49 30 1","name":"Work"}},"primaryEmail":"n@example.org"},
            {"firstName":"ohne","lastName":"Id"}
        ]});
        let list = parse_contacts(&result);
        assert_eq!(list.len(), 2);
        let erika = &list[0];
        assert_eq!((erika.name().as_str(), erika.company.as_str(), erika.department.as_str(), erika.email.as_str()), ("Erika Muster", "Beispiel GmbH", "Vertrieb", "erika@example.org"));
        assert_eq!(erika.phones, vec![Phone { number: "1001".into(), label: "Work".into() }], "unpublished, duplicate and empty numbers are dropped");
        assert_eq!(erika.presence_id.as_deref(), Some("erika@example.org@mc.example.org"));
        assert_eq!((erika.picture.as_deref(), &list[1].picture), (Some("https://mc.example.org/ucs/fs/contact/c-1/image/display.jpg?1763973380000"), &None));
        assert_eq!((list[1].id.as_str(), list[1].name().as_str(), list[1].email.as_str()), ("7", "Nur Nachname", "n@example.org"));
        assert_eq!((erika.name_last_first().as_str(), list[1].name_last_first().as_str()), ("Muster, Erika", "Nur Nachname"));
        assert_eq!(list[1].phones[0].number, "+49 30 1");
        // A single contact may arrive without the array.
        assert_eq!(parse_contacts(&json!({"contact":{"id":"x","lastName":"Solo"}})).len(), 1);
        assert!(parse_contacts(&Value::Null).is_empty());
    }

    #[test]
    fn asks_for_pictures_by_the_contact() {
        let url = |id: &str| picture_url("https://mc.example.org/ucs/fs/contact", id).unwrap().to_string();
        assert_eq!(url("9a-1"), "https://mc.example.org/ucs/fs/contact/9a-1/image");
        // An id cannot lead to another place.
        assert_eq!(url("a/b?c"), "https://mc.example.org/ucs/fs/contact/a%2Fb%3Fc/image");
    }

    #[tokio::test]
    async fn asks_for_something_to_be_done_with_a_call() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let cfg = MicollabConfig { server: "mc.example.org".into(), user: "alice".into(), user_agent: None, number: None, teleworker: None, tls_insecure: false };
        let mut client = Client::new(&cfg, "pw").unwrap();
        assert_eq!(client.calls_url, "https://mc.example.org/ucs/rest/api/v1/call");
        client.calls_url = format!("http://{}/ucs/rest/api/v1/call", server.local_addr().unwrap());
        let body = json!({ "feature": "TransferCall", "eventCallId": "830" });
        let sent = ascii_json(&body);
        let length = sent.len();
        let serve = tokio::spawn(async move {
            let mut requests = Vec::new();
            for status in ["200 OK", "409 Conflict", "500 Error"] {
                let (mut socket, _) = server.accept().await.unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    request.push(socket.read_u8().await.unwrap());
                }
                let mut body = vec![0; length];
                socket.read_exact(&mut body).await.unwrap();
                socket.write_all(format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
                requests.push((String::from_utf8(request).unwrap(), String::from_utf8(body).unwrap()));
            }
            requests
        });
        let request = crate::cti::Request { session: "AA02_11000".into(), body };
        assert!(client.control_call(&request).await.is_ok());
        assert!(client.control_call(&request).await.is_err());
        assert!(client.control_call(&request).await.unwrap_err().to_string().contains("500"));
        let (head, body) = serve.await.unwrap().remove(0);
        assert!(head.starts_with("PUT /ucs/rest/api/v1/call/AA02_11000 HTTP/1.1"), "{head}");
        assert!(head.to_lowercase().contains("authorization: basic ywxpy2u6chc="), "{head}");
        assert_eq!(body, sent);
    }

    #[tokio::test]
    async fn loads_pictures() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let cfg = MicollabConfig { server: "mc.example.org".into(), user: "alice".into(), user_agent: None, number: None, teleworker: None, tls_insecure: false };
        let mut client = Client::new(&cfg, "pw").unwrap();
        assert_eq!(client.pictures_url, "https://mc.example.org/ucs/fs/contact");
        client.pictures_url = format!("http://{}/ucs/fs/contact", server.local_addr().unwrap());
        let large = format!("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{}", "x".repeat(MAX_PICTURE + 1));
        let answers = ["HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\nJPEG", "HTTP/1.1 404 Not Found\r\nContent-Length: 2\r\nConnection: close\r\n\r\nno", "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n", large.as_str()].map(str::to_string);
        let serve = tokio::spawn(async move {
            let mut first = String::new();
            for answer in answers {
                let (mut socket, _) = server.accept().await.unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    request.push(socket.read_u8().await.unwrap());
                }
                let _ = socket.write_all(answer.as_bytes()).await; // the client may have seen enough
                if first.is_empty() {
                    first = String::from_utf8(request).unwrap();
                }
            }
            first
        });
        assert_eq!(client.picture("c-1").await.unwrap().as_deref(), Some(&b"JPEG"[..]));
        assert_eq!(client.picture("c-2").await.unwrap(), None);
        assert!(client.picture("c-3").await.is_err());
        assert!(client.picture("c-4").await.is_err(), "too large");
        let request = serve.await.unwrap();
        assert!(request.starts_with("GET /ucs/fs/contact/c-1/image HTTP/1.1"), "{request}");
        assert!(request.to_lowercase().contains("authorization: basic ywxpy2u6chc="), "{request}");
    }

    #[test]
    fn parses_changes_and_lists() {
        let changes = parse_changes(&json!({"deletion":false,"modified":{"contactId":["a","b"]},"deleted":{"contactId":"z"},"timestamp":"2026-11-26T10:00:00.000Z"}));
        assert_eq!((changes.modified, changes.deleted, changes.timestamp), (vec!["a".to_string(), "b".into()], vec!["z".to_string()], json!("2026-11-26T10:00:00.000Z")));
        assert_eq!(parse_changes(&json!({})), ContactChanges::default());
        // Lists whose name we do not know: the first array of objects counts.
        let groups = json!({"corpContactGroup":[{"id":3,"name":"Favoriten"},{"id":4,"name":"Team"}]});
        assert_eq!(first_object_list(&groups).len(), 2);
        assert_eq!(first_object_list(&json!({"wrapper":{"member":{"id":"c-1"}}})).len(), 1);
        assert!(first_object_list(&json!({"count":0})).is_empty());
        let groups = json!({"corpContactGroup":[{"isEditable":true,"name":"LoginNotify","id":353,"type":"LOGIN_NOTIFY"},{"isEditable":true,"name":"Favorites","id":354,"type":"SUBSCRIBER"},{"id":4,"name":"Team"}]});
        assert_eq!(parse_groups(&groups).iter().map(|g| g.name.as_str()).collect::<Vec<_>>(), vec!["Favorites", "Team"]);
    }

    #[test]
    fn handles_errors_and_odd_answers() {
        assert!(parse_answer("X", 200, r#"{"apperror":"nope"}"#).unwrap_err().to_string().contains("nope"));
        assert!(parse_answer("X", 200, r#"{"status":"Login failed"}"#).is_err());
        assert!(parse_answer("X", 500, "<html>oops</html>").is_err());
        assert_eq!(parse_answer("SetCurrentStatusId", 200, "").unwrap(), Value::Null);
        assert_eq!(parse_answer("X", 200, "%7B%22result%22%3A+%7B%22a%22%3A1%7D%7D").unwrap(), json!({"a": 1}));
    }
}
