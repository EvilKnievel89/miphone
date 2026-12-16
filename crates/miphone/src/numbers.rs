//! The user's own telephone numbers: what the MiCollab client shows under "My numbers". They
//! are kept on the server; calls can be sent to them, and colleagues see those published.

use anyhow::{anyhow, bail, Error, Result};
use serde_json::{json, Value};

use crate::micollab::{first_object_list, nested, Client};
use crate::tr;

/// Who entered a number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// The user; only these can be changed here.
    Own,
    /// The comparison of the server with the company directory.
    Directory,
    /// The telephone system: phones and the voicemail.
    System,
}

/// What can be set about a number.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Entry {
    pub label: String,
    pub number: String,
    /// Colleagues see it.
    pub published: bool,
    /// The number people dial from outside ("DID"). Calls cannot be sent to it.
    pub from_outside: bool,
}

impl Entry {
    /// Ready to be sent: without what is only there for the eye. `None` if something is missing
    /// or the number has characters the telephone system does not take. The number as it was
    /// `before` may stay, as the server has it already.
    pub fn checked(&self, before: &str) -> Option<Entry> {
        let label = self.label.trim().to_string();
        if !label.is_empty() && !before.is_empty() && self.number.trim() == before {
            return Some(Entry { label, number: before.to_string(), ..*self });
        }
        let number: String = self.number.chars().filter(|c| !c.is_whitespace() && !"-/().".contains(*c)).collect();
        let dialled = !number.is_empty() && number.chars().all(|c| c.is_ascii_digit() || "#*".contains(c));
        (dialled && !label.is_empty()).then_some(Entry { label, number, ..*self })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Number {
    pub id: Value,
    /// Desk phone, softphone, ...; empty for other numbers.
    pub kind: String,
    pub origin: Origin,
    pub entry: Entry,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Numbers {
    pub list: Vec<Number>,
    /// False with telephone systems whose numbers hold more than is known here.
    pub supported: bool,
}

/// The server's entry also holds the SIP password of a phone; it is not taken over.
fn parse(v: &Value, voicemail: &str) -> Option<Number> {
    let text = |key: &str| v.get(key).and_then(Value::as_str).unwrap_or("").trim().to_string();
    let (kind, label, number) = (text("type"), text("label"), text("number"));
    let marked = |mark: &str| nested(v, "destTypes", "attribute").into_iter().any(|a| a.as_str() == Some(mark));
    // The voicemail may come as any other number does.
    let is_voicemail = marked("voicemail") || label.eq_ignore_ascii_case("voicemail") || (!voicemail.is_empty() && number == voicemail);
    let from_outside = kind == "DID";
    let origin = if marked("ldapSync") {
        Origin::Directory
    } else if (from_outside || kind == "Other") && !is_voicemail {
        Origin::Own
    } else {
        Origin::System
    };
    Some(Number {
        id: v.get("id").filter(|id| !id.is_null())?.clone(),
        kind: if from_outside || kind == "Other" { String::new() } else { kind },
        origin,
        entry: Entry { label, number, published: v.get("publish").and_then(Value::as_bool) == Some(true), from_outside },
    })
}

fn kind_of(entry: &Entry) -> &'static str {
    if entry.from_outside { "DID" } else { "Other" }
}

/// The entry as the server wants it back: as it was, with what was changed.
fn edited(v: &Value, entry: &Entry) -> Value {
    let mut v = v.clone();
    v["label"] = json!(entry.label);
    v["number"] = json!(entry.number);
    v["publish"] = json!(entry.published);
    v["type"] = json!(kind_of(entry));
    v
}

/// Says in plain words what the server objects to, where that is known.
fn explained(error: Error) -> Error {
    let text = format!("{error:#}");
    if text.contains("OBJECT_EXISTS") {
        anyhow!(tr!("Diese Nummer gibt es schon", "This number is there already"))
    } else if text.contains("DESTINATION_IN_USE") {
        anyhow!(tr!("Die Nummer wird noch verwendet, zum Beispiel als Ziel unter „Status verwalten“", "The number is still in use, for example as a destination under \"Manage status\""))
    } else if text.contains("OBJECT_NOT_FOUND") {
        gone()
    } else {
        error
    }
}

fn gone() -> Error {
    anyhow!(tr!("Die Nummer gibt es auf dem Server nicht mehr", "The number no longer exists on the server"))
}

impl Client {
    pub async fn numbers(&self) -> Result<Numbers> {
        let account = self.rpc("GetAccountInfo", json!({})).await?;
        let text = |key: &str| account.get(key).and_then(Value::as_str).unwrap_or("");
        let answer = self.rpc("GetDestinations", json!({})).await?;
        Ok(Numbers {
            list: first_object_list(&answer).into_iter().filter_map(|v| parse(v, text("voiceMailNumber"))).collect(),
            supported: !text("pbxType").starts_with("AASTRA_"),
        })
    }

    pub async fn add_number(&self, entry: &Entry) -> Result<()> {
        let destination = json!({
            "id": 0,
            "type": kind_of(entry),
            "label": entry.label,
            "number": entry.number,
            "publish": entry.published,
            "removable": false,
            "prgIndex": 0,
        });
        self.rpc("AddDestination", json!({ "destination": destination })).await.map(|_| ()).map_err(explained)
    }

    /// Changes one of the user's own numbers. Everything else about it is taken from the
    /// server right before.
    pub async fn edit_number(&self, id: &Value, entry: &Entry) -> Result<()> {
        let current = self.own_number(id).await?;
        self.rpc("EditDestination", json!({ "destination": [edited(&current, entry)] })).await.map(|_| ()).map_err(explained)
    }

    pub async fn delete_number(&self, id: &Value) -> Result<()> {
        self.own_number(id).await?;
        self.rpc("RemoveDestination", json!({ "destinationId": id })).await.map(|_| ()).map_err(explained)
    }

    /// The server's entry of a number, if it is there and the user's own.
    async fn own_number(&self, id: &Value) -> Result<Value> {
        let answer = self.rpc("GetDestinations", json!({})).await?;
        let found = first_object_list(&answer).into_iter().find(|v| v.get("id") == Some(id)).ok_or_else(gone)?;
        if parse(found, "").is_none_or(|number| number.origin != Origin::Own) {
            bail!(tr!("Diese Nummer ist vorgegeben", "This number is preset"));
        }
        Ok(found.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::MicollabConfig;

    fn destinations() -> Value {
        json!({"destination":[
            {"id":11,"label":"SoftPhone","number":"8*1001","type":"SoftPhone","prgIndex":2,"publish":true,"sipPassword":"geheim","destTypes":{"attribute":["softphone","prg"]}},
            {"id":12,"label":"Voicemail","number":"5500","type":"Other","publish":false,"removable":true,"destTypes":{"attribute":[]}},
            {"id":13,"label":"Mobile Phone 1","number":"+491701234567","type":"Other","publish":true,"removable":false,"destTypes":{"attribute":["ldapSync"]}},
            {"id":14,"label":"DID Number","number":"+49301001","type":"DID","publish":true,"removable":false,"destTypes":{"attribute":["ldapSync","did"]}},
            {"id":15,"label":"Ferienhaus","number":"0301112223","type":"Other","publish":false,"prgIndex":0,"pin":"x","destTypes":{"attribute":[]}},
            {"id":16,"label":"Zentrale","number":"0301112200","type":"DID","publish":true}
        ]})
    }

    fn entry(label: &str, number: &str) -> Entry {
        Entry { label: label.into(), number: number.into(), ..Entry::default() }
    }

    #[test]
    fn tells_own_numbers_from_preset_ones() {
        let list: Vec<Number> = first_object_list(&destinations()).into_iter().filter_map(|v| parse(v, "")).collect();
        let origins: Vec<Origin> = list.iter().map(|n| n.origin).collect();
        assert_eq!(origins, [Origin::System, Origin::System, Origin::Directory, Origin::Directory, Origin::Own, Origin::Own]);
        assert_eq!(list[4].entry, entry("Ferienhaus", "0301112223"));
        assert!(list[5].entry.from_outside && list[5].entry.published);
        assert_eq!((list[0].kind.as_str(), list[4].kind.as_str()), ("SoftPhone", ""));
        assert!(!format!("{list:?}").contains("geheim"));
        // The voicemail under another name is known by its number.
        let renamed = json!({"id":1,"label":"Mailbox","number":"5500","type":"Other"});
        assert_eq!(parse(&renamed, "5500").unwrap().origin, Origin::System);
        assert_eq!(parse(&renamed, "").unwrap().origin, Origin::Own);
    }

    #[test]
    fn checks_what_was_typed() {
        assert_eq!(entry(" Mobil ", "0170 / 123-45 (67)").checked(""), Some(entry("Mobil", "01701234567")));
        assert_eq!(entry("Code", "*21#").checked(""), Some(entry("Code", "*21#")));
        for (label, number) in [("Mobil", "+49170"), ("Mobil", ""), ("Mobil", "abc"), (" ", "0170")] {
            assert_eq!(entry(label, number).checked(""), None, "{label:?} {number:?}");
        }
        assert_eq!(entry("Mobil", "+49170").checked("+49170"), Some(entry("Mobil", "+49170")), "the server has it like that");
        assert_eq!(entry("", "+49170").checked("+49170"), None);
    }

    /// Answers these requests in turn and returns what was asked.
    async fn serve(answers: Vec<Value>) -> (Client, tokio::task::JoinHandle<Vec<Value>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let cfg = MicollabConfig { server: "mc.example.org".into(), user: "alice".into(), user_agent: None, number: None, teleworker: None, tls_insecure: false };
        let mut client = Client::new(&cfg, "pw").unwrap();
        client.url = format!("http://{}/", server.local_addr().unwrap());
        let asked = tokio::spawn(async move {
            let mut asked = Vec::new();
            for answer in answers {
                let (mut socket, _) = server.accept().await.unwrap();
                let mut head = Vec::new();
                while !head.ends_with(b"\r\n\r\n") {
                    head.push(socket.read_u8().await.unwrap());
                }
                let head = String::from_utf8(head).unwrap().to_lowercase();
                let length: usize = head.lines().find_map(|line| line.strip_prefix("content-length:")).unwrap().trim().parse().unwrap();
                let mut body = vec![0; length];
                socket.read_exact(&mut body).await.unwrap();
                asked.push(serde_json::from_slice(&body).unwrap());
                let answer = answer.to_string();
                socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}", answer.len()).as_bytes()).await.unwrap();
            }
            asked
        });
        (client, asked)
    }

    #[tokio::test]
    async fn loads_the_numbers() {
        let (client, asked) = serve(vec![json!({"result":{"pbxType":"MITEL_3300","voiceMailNumber":"5500"}}), json!({"result":destinations()})]).await;
        let numbers = client.numbers().await.unwrap();
        assert_eq!((numbers.list.len(), numbers.supported), (6, true));
        assert_eq!(asked.await.unwrap()[1]["method"], "getDestinations");
        let (client, _) = serve(vec![json!({"result":{"pbxType":"AASTRA_MX_ONE"}}), json!({"result":destinations()})]).await;
        assert!(!client.numbers().await.unwrap().supported);
    }

    #[tokio::test]
    async fn sets_the_personal_message() {
        let (client, asked) = serve(vec![json!({"result":{}}), json!({"apperror":{"code":"X"}})]).await;
        client.set_message("Bis 12 Uhr außer Haus").await.unwrap();
        assert!(client.set_message("").await.is_err());
        let asked = asked.await.unwrap();
        assert_eq!(asked[0], json!({"class":"com.mitel.ucs.ws.model.SetCurrentStatusIMInlineText","method":"setCurrentStatusIMInlineText","req":{"imInlineText":"Bis 12 Uhr außer Haus"}}));
        assert_eq!(asked[1]["req"]["imInlineText"], "");
    }

    #[tokio::test]
    async fn adds_changes_and_deletes_own_numbers() {
        let list = || json!({"result":destinations()});
        let (client, asked) = serve(vec![json!({"result":{"id":17}}), list(), json!({"result":{}}), list(), json!({"result":{}})]).await;
        client.add_number(&Entry { from_outside: true, ..entry("Büro", "030555") }).await.unwrap();
        client.edit_number(&json!(15), &Entry { published: true, ..entry("Haus", "030666") }).await.unwrap();
        client.delete_number(&json!(16)).await.unwrap();
        let asked = asked.await.unwrap();
        assert_eq!(asked[0]["class"], "com.mitel.ucs.ws.model.AddDestination");
        assert_eq!(asked[0]["req"]["destination"], json!({"id":0,"type":"DID","label":"Büro","number":"030555","publish":false,"removable":false,"prgIndex":0}));
        assert_eq!(asked[2]["method"], "editDestination");
        // What is not known here goes back as it came.
        assert_eq!(asked[2]["req"], json!({"destination":[{"id":15,"label":"Haus","number":"030666","type":"Other","publish":true,"prgIndex":0,"pin":"x","destTypes":{"attribute":[]}}]}));
        assert_eq!((&asked[4]["method"], &asked[4]["req"]), (&json!("removeDestination"), &json!({"destinationId":16})));
    }

    #[tokio::test]
    async fn leaves_preset_numbers_alone() {
        let list = || json!({"result":destinations()});
        let (client, asked) = serve(vec![list(), list(), list(), list()]).await;
        for id in [11, 12, 13] {
            assert!(client.delete_number(&json!(id)).await.is_err());
        }
        assert!(client.edit_number(&json!(99), &entry("x", "1")).await.is_err(), "not there");
        assert!(asked.await.unwrap().iter().all(|request| request["method"] == "getDestinations"));
    }

    #[tokio::test]
    async fn says_what_the_server_objects_to() {
        let refused = |code: &str| json!({"apperror":{"code":code}});
        let (client, _) = serve(vec![refused("OBJECT_EXISTS"), json!({"result":destinations()}), refused("DESTINATION_IN_USE"), refused("OTHER")]).await;
        assert_eq!(client.add_number(&entry("x", "1")).await.unwrap_err().to_string(), tr!("Diese Nummer gibt es schon", "This number is there already"));
        assert!(client.delete_number(&json!(15)).await.unwrap_err().to_string().contains(tr!("Status verwalten", "Manage status")));
        assert!(client.add_number(&entry("x", "1")).await.unwrap_err().to_string().contains("OTHER"));
    }
}
