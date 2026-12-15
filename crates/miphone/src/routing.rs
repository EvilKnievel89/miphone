//! Where calls go while one of the user's statuses applies: what the MiCollab client edits
//! under "Manage status". Read and written on the server, so it holds for every phone and
//! client of the user.

use crate::{tr, trf};
use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};

use crate::micollab::{first_object_list, nested, Client};

/// Leaves a forwarding to what is set in the telephone system.
pub const SYSTEM_DEFAULT: i64 = 0;
/// Leaves a forwarding to what is set in MiCollab for all statuses.
pub const CLIENT_DEFAULT: i64 = -1;

/// One of the user's phones or numbers that calls can go to. The server's entry also holds
/// the SIP password of the phone; it is not taken over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Destination {
    pub id: i64,
    pub label: String,
    pub number: String,
    /// One of the phones that ring together.
    pub ring_group: bool,
    /// Calls can be forwarded here when the user is busy or does not answer.
    pub forward: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendTo {
    /// One destination, or `SYSTEM_DEFAULT`.
    One(i64),
    /// These phones of the ring group, in ascending order.
    RingGroup(Vec<i64>),
}

/// The part of a status that can be changed here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Routing {
    pub send_to: SendTo,
    /// Where calls go while the user is on the phone.
    pub busy: i64,
    pub no_answer: i64,
}

impl Routing {
    /// Whether the server would take it: a ring group needs a phone that rings.
    pub fn complete(&self) -> bool {
        !matches!(&self.send_to, SendTo::RingGroup(phones) if phones.is_empty())
    }

    fn parse(status: &Value, destinations: &[Destination]) -> Routing {
        let ids: Vec<i64> = nested(status, "destinationIds", "destinationId").into_iter().filter_map(number).collect();
        let mut group: Vec<i64> = ids.iter().copied().filter(|id| destinations.iter().any(|d| d.id == *id && d.ring_group)).collect();
        group.sort_unstable();
        let forwards = nested(status, "forwardList", "forward");
        let forward = |kinds: [&str; 2]| {
            let of_kind = |f: &&&Value| f.get("type").and_then(Value::as_str).is_some_and(|t| kinds.contains(&t));
            forwards.iter().filter(of_kind).find_map(|f| number(f.get("destinationId")?)).unwrap_or(SYSTEM_DEFAULT)
        };
        Routing {
            send_to: if group.is_empty() { SendTo::One(ids.first().copied().unwrap_or(SYSTEM_DEFAULT)) } else { SendTo::RingGroup(group) },
            busy: forward(["ForwardBusyInt", "ForwardBusyExt"]),
            no_answer: forward(["ForwardNoAnsInt", "ForwardNoAnsExt"]),
        }
    }
}

/// A status with what applies in it.
#[derive(Debug, Clone, PartialEq)]
pub struct StatusSettings {
    pub id: Value,
    pub name: String,
    pub from_teams: bool,
    /// The status that applies at the moment.
    pub active: bool,
    /// False if only the administrator may change the status.
    pub editable: bool,
    /// Nothing is forwarded in this status, as calls do not get through.
    pub do_not_disturb: bool,
    pub routing: Routing,
}

impl StatusSettings {
    fn parse(v: &Value, destinations: &[Destination]) -> Option<StatusSettings> {
        let flag = |key: &str| v.get(key).and_then(Value::as_bool);
        Some(StatusSettings {
            id: v.get("id").filter(|id| !id.is_null())?.clone(),
            name: v.get("name")?.as_str()?.to_string(),
            from_teams: flag("msTeamsStatus") == Some(true),
            active: flag("active") == Some(true),
            editable: flag("isEditable") != Some(false),
            do_not_disturb: nested(v, "deviceSettings", "deviceSetting").into_iter().any(|s| s.as_str() == Some("DoNotDisturb")),
            routing: Routing::parse(v, destinations),
        })
    }
}

/// All statuses and the destinations to choose from.
#[derive(Debug, Clone, PartialEq)]
pub struct Overview {
    pub statuses: Vec<StatusSettings>,
    pub destinations: Vec<Destination>,
    /// False with telephone systems whose statuses hold more than is known here.
    pub supported: bool,
}

/// An id as a number, whether the server sent a number or a string.
fn number(v: &Value) -> Option<i64> {
    v.as_i64().or_else(|| v.as_str()?.trim().parse().ok())
}

fn parse_destination(v: &Value) -> Option<Destination> {
    let text = |key: &str| v.get(key).and_then(Value::as_str).unwrap_or("").trim().to_string();
    let kind = text("type");
    // The number people dial from outside is no phone.
    if kind == "DID" {
        return None;
    }
    let shared = nested(v, "destTypes", "attribute").into_iter().any(|a| a.as_str() == Some("mdug"));
    Some(Destination {
        id: number(v.get("id")?)?,
        label: text("label"),
        number: text("number"),
        ring_group: v.get("prgIndex").and_then(number).is_some_and(|index| index > 0),
        // A phone that shares its number with others cannot be told apart from them.
        forward: !shared && kind != "ctiDevice",
    })
}

/// The status as the server wants it back: the fields the MiCollab client sends, with the
/// given routing and everything else as it was.
fn edited(status: &Value, routing: &Routing) -> Value {
    let text = |key: &str| match status.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    };
    let list = |outer: &str, inner: &str| nested(status, outer, inner).into_iter().filter(|v| v.is_string()).cloned().collect::<Vec<Value>>();
    let name = text("name");
    let alternate_name = Some(text("alternateName")).filter(|n| !n.is_empty()).unwrap_or_else(|| name.clone());
    let mut availability = list("availabilities", "availability");
    if !availability.iter().any(|a| a.as_str() == Some("AvailableCall")) {
        availability.push(json!("AvailableCall")); // calls now have somewhere to go
    }
    let send_to = match &routing.send_to {
        SendTo::One(id) => vec![*id],
        SendTo::RingGroup(phones) => phones.clone(),
    };
    let forward = |id: i64, kind: &str| json!({ "destinationId": id, "type": kind });
    json!({
        "id": status.get("id"),
        "name": name,
        "alternateName": alternate_name,
        "numericId": 0,
        "description": text("description"),
        "customText": text("customText"),
        "imResponseText": text("imResponseText"),
        "cliNumber": text("cliNumber"),
        "cliNumberType": text("cliNumberType"),
        "callSourceId": Some(text("callSourceId")).filter(|id| !id.is_empty()).unwrap_or_else(|| "0".into()),
        "destinationNumber": "",
        "unconditionalCtiDeviceId": "",
        "deviceSettings": { "deviceSetting": list("deviceSettings", "deviceSetting") },
        "availabilities": { "availability": availability },
        "destinationIds": { "destinationId": send_to },
        "forwardList": { "forward": [
            forward(routing.busy, "ForwardBusyInt"),
            forward(routing.busy, "ForwardBusyExt"),
            forward(routing.no_answer, "ForwardNoAnsInt"),
            forward(routing.no_answer, "ForwardNoAnsExt"),
        ] },
    })
}

/// Whether the statuses of this account are built as known here.
fn supported(account: &Value) -> bool {
    let system = account.get("pbxType").and_then(Value::as_str).unwrap_or("");
    !system.starts_with("AASTRA_") && account.get("teamworkMode").and_then(Value::as_bool) != Some(true)
}

impl Client {
    /// The statuses with where calls go in them.
    pub async fn status_overview(&self) -> Result<Overview> {
        let account = self.rpc("GetAccountInfo", json!({})).await?;
        let answer = self.rpc("GetDestinations", json!({})).await?;
        let destinations: Vec<Destination> = first_object_list(&answer).into_iter().filter_map(parse_destination).collect();
        let answer = self.rpc("GetStatuses", json!({})).await?;
        let statuses = nested(&json!({ "statuses": answer }), "statuses", "status").into_iter().filter_map(|s| StatusSettings::parse(s, &destinations)).collect();
        Ok(Overview { statuses, destinations, supported: supported(&account) })
    }

    /// Changes where calls go in a status. Everything else in it is taken from the server
    /// right before, so that a change made elsewhere is not undone.
    pub async fn save_routing(&self, id: &Value, routing: &Routing) -> Result<()> {
        if !routing.complete() {
            bail!(tr!("Es ist kein Telefon ausgewählt", "No phone is selected"));
        }
        let answer = json!({ "statuses": self.rpc("GetStatuses", json!({})).await? });
        let status = nested(&answer, "statuses", "status")
            .into_iter()
            .find(|s| s.get("id") == Some(id))
            .ok_or_else(|| anyhow!(tr!("Den Status gibt es auf dem Server nicht mehr", "The status no longer exists on the server")))?;
        if status.get("isEditable").and_then(Value::as_bool) == Some(false) {
            bail!(trf!("„{}“ darf nur der Administrator ändern", "Only the administrator may change \"{}\"", status["name"].as_str().unwrap_or("")));
        }
        self.rpc("EditStatus", json!({ "status": edited(status, routing) })).await.map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn destinations() -> Vec<Destination> {
        let list = json!({"destination":[
            {"id":11,"label":"DeskPhone","number":"1001","type":"DeskPhone","prgIndex":1,"destTypes":{"attribute":["deskphone","prg","mdug"]},"sipPassword":"geheim"},
            {"id":12,"label":"SoftPhone","number":"8*1001","type":"SoftPhone","prgIndex":2,"destTypes":{"attribute":["softphone","prg","mdug"]}},
            {"id":13,"label":"Voicemail","number":"5500","type":"Voicemail","prgIndex":0,"destTypes":{"attribute":["voicemail"]}},
            {"id":14,"label":"Mobil","number":"+49 170 1234567","type":"Other","prgIndex":0,"destTypes":{"attribute":[]}},
            {"id":15,"label":"Durchwahl","number":"+49 30 1001","type":"DID","prgIndex":0}
        ]});
        first_object_list(&list).into_iter().filter_map(parse_destination).collect()
    }

    fn status() -> Value {
        json!({"id":21,"name":"Busy","alternateName":"Busy","active":true,"msTeamsStatus":true,"isEditable":true,"mode":"DeskPhone","externalPresence":"Busy",
            "callSourceId":12,"customText":"x","imResponseText":"Bin im Termin","availabilities":{"availability":["AvailableCall","AvailableIM"]},
            "deviceSettings":{"deviceSetting":[]},"destinationIds":{"destinationId":[12,11]},
            "forwardList":{"forward":[{"destinationId":13,"number":"5500","type":"ForwardBusyExt"},{"destinationId":-1,"type":"ForwardNoAnsInt"}]}})
    }

    #[test]
    fn reads_destinations() {
        let list = destinations();
        assert_eq!(list.iter().map(|d| (d.id, d.ring_group, d.forward)).collect::<Vec<_>>(), [(11, true, false), (12, true, false), (13, false, true), (14, false, true)]);
        assert!(!format!("{list:?}").contains("geheim"));
    }

    #[test]
    fn reads_where_calls_go() {
        let list = destinations();
        let read = StatusSettings::parse(&status(), &list).unwrap();
        assert_eq!((read.name.as_str(), read.from_teams, read.active, read.editable, read.do_not_disturb), ("Busy", true, true, true, false));
        assert_eq!(read.routing, Routing { send_to: SendTo::RingGroup(vec![11, 12]), busy: 13, no_answer: CLIENT_DEFAULT });
        // Nothing set: the telephone system decides.
        let plain = json!({"id":1,"name":"Frei","isEditable":false,"destinationIds":{"destinationId":[]},"forwardList":{"forward":[]},"deviceSettings":{"deviceSetting":["DoNotDisturb"]}});
        let read = StatusSettings::parse(&plain, &list).unwrap();
        assert_eq!(read.routing, Routing { send_to: SendTo::One(SYSTEM_DEFAULT), busy: SYSTEM_DEFAULT, no_answer: SYSTEM_DEFAULT });
        assert!(read.do_not_disturb && !read.editable);
        // All calls to the voicemail, which the server repeats as a forwarding.
        let voicemail = json!({"id":2,"name":"Weg","destinationIds":{"destinationId":13},"forwardList":{"forward":{"destinationId":13,"type":"ForwardImmediate"}}});
        assert_eq!(StatusSettings::parse(&voicemail, &list).unwrap().routing.send_to, SendTo::One(13));
    }

    #[test]
    fn changes_only_the_routing() {
        let list = destinations();
        let routing = Routing { send_to: SendTo::One(14), busy: 13, no_answer: SYSTEM_DEFAULT };
        let sent = edited(&status(), &routing);
        assert_eq!(Routing::parse(&sent, &list), routing);
        assert_eq!(sent["destinationIds"], json!({"destinationId":[14]}));
        assert_eq!(
            sent["forwardList"]["forward"],
            json!([{"destinationId":13,"type":"ForwardBusyInt"},{"destinationId":13,"type":"ForwardBusyExt"},{"destinationId":0,"type":"ForwardNoAnsInt"},{"destinationId":0,"type":"ForwardNoAnsExt"}])
        );
        for key in ["id", "name", "alternateName", "customText", "imResponseText", "availabilities", "deviceSettings"] {
            assert_eq!(sent[key], status()[key], "{key}");
        }
        assert_eq!(sent["callSourceId"], json!("12"));
        // Saved without a change, a status reads the same.
        let before = Routing::parse(&status(), &list);
        assert_eq!(Routing::parse(&edited(&status(), &before), &list), before);
        assert!(!Routing { send_to: SendTo::RingGroup(vec![]), ..before }.complete());
    }

    #[test]
    fn knows_which_systems_it_can_handle() {
        assert!(supported(&json!({"pbxType":"MITEL_3300","teamworkMode":false})) && supported(&json!({})));
        assert!(!supported(&json!({"pbxType":"AASTRA_MX_ONE"})) && !supported(&json!({"pbxType":"MITEL_3300","teamworkMode":true})));
    }
}
