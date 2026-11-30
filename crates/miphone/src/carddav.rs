//! Reads the contacts of a phone book that a CardDAV server offers, with or without a login.
//!
//! The address given may be an address book, the folder that holds address books or the
//! server's `/.well-known/carddav`; the server is asked where its address books are. Each
//! of them is then downloaded in one request and its vCards become contacts. A server that
//! does not hand out a whole book that way (SOGo) is asked for the list of its cards and
//! then for the cards by name.

use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use reqwest::header::{CONTENT_TYPE, LOCATION};
use reqwest::{Method, Url};

use crate::micollab::{Contact, Phone};
use crate::{tr, trf};

/// Asks what a place is and where the address books are.
const PROPFIND: &str = r#"<?xml version="1.0" encoding="utf-8"?><d:propfind xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:carddav"><d:prop><d:resourcetype/><d:current-user-principal/><c:addressbook-home-set/></d:prop></d:propfind>"#;

/// Asks for every card of an address book.
const REPORT: &str = r#"<?xml version="1.0" encoding="utf-8"?><c:addressbook-query xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:carddav"><d:prop><d:getetag/><c:address-data/></d:prop><c:filter/></c:addressbook-query>"#;

/// Asks what an address book holds.
const LIST: &str = r#"<?xml version="1.0" encoding="utf-8"?><d:propfind xmlns:d="DAV:"><d:prop><d:resourcetype/><d:getetag/></d:prop></d:propfind>"#;

/// How many cards are asked for by name in one request.
const CARDS_PER_REQUEST: usize = 100;

/// Kinds of number as the contacts name them; the same names the user's own contacts are
/// stored with, so the front end shows both alike.
const WORK: &str = "Geschäftlich";
const MOBILE: &str = "Mobil";
const HOME: &str = "Privat";

/// The ids of contacts from a phone book start like this, so they cannot meet those of the
/// directory or of the user's own contacts and tell where a contact is from.
pub const ID_PREFIX: &str = "carddav:";

/// The connection to a server and what it is to be told about the user.
struct Access {
    http: reqwest::Client,
    /// User name and password for servers that ask for them (HTTP Basic, always over TLS).
    login: Option<(String, String)>,
    /// Where the login is meant for. A server that sends us on to another one does not
    /// make us hand the password to that one.
    start: Url,
}

/// Downloads all contacts of the address books found at `url`. `login` is the user name
/// and password of a server that asks for them.
pub async fn fetch(url: &str, login: Option<(&str, &str)>) -> Result<Vec<Contact>> {
    let start = Url::parse(url.trim()).map_err(|e| anyhow!(trf!("CardDAV: ungültige Adresse ({e})", "CardDAV: invalid address ({e})")))?;
    if start.scheme() != "https" {
        bail!(tr!("CardDAV: die Adresse muss mit https:// beginnen", "CardDAV: the address must start with https://"));
    }
    // Redirects are followed by hand: on its own the client would turn the request into a GET.
    let http = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).timeout(Duration::from_secs(60)).build()?;
    let login = login.filter(|(user, _)| !user.is_empty()).map(|(user, password)| (user.to_string(), password.to_string()));
    let http = &Access { http, login, start: start.clone() };
    let mut contacts: Vec<Contact> = Vec::new();
    // A book that cannot be read (one the server only lets the user search, say) does not
    // keep the others from being read.
    let (mut read, mut failure) = (false, None);
    for book in address_books(http, start).await? {
        match cards(http, book).await {
            Ok(answers) => {
                read = true;
                for data in answers.iter().flat_map(|answer| elements(answer, "address-data")) {
                    for contact in parse_cards(&unescape(data)) {
                        if !contacts.iter().any(|known| known.id == contact.id) {
                            contacts.push(contact);
                        }
                    }
                }
            }
            Err(error) => failure = failure.or(Some(error)),
        }
    }
    match failure {
        Some(error) if !read => Err(error),
        _ => Ok(contacts),
    }
}

/// The answers that hold the cards of an address book.
async fn cards(http: &Access, book: Url) -> Result<Vec<String>> {
    // Most servers hand out the whole book when asked for it.
    if let Ok((_, answer)) = dav(http, "REPORT", book.clone(), "1", REPORT.to_string()).await {
        if !elements(&answer, "address-data").is_empty() {
            return Ok(vec![answer]);
        }
    }
    // SOGo answers that with nothing: it wants to be asked for the cards by name.
    let (at, list) = dav(http, "PROPFIND", book, "1", LIST.to_string()).await?;
    let is_folder = |response: &str| elements(response, "resourcetype").iter().any(|kind| !elements(kind, "collection").is_empty());
    let paths: Vec<String> = elements(&list, "response")
        .into_iter()
        .filter(|response| !is_folder(response))
        .filter_map(|response| href(response, &at))
        .filter(|card| *card != at)
        .map(|card| card.path().to_string())
        .collect();
    let mut answers = Vec::new();
    for paths in paths.chunks(CARDS_PER_REQUEST) {
        answers.push(dav(http, "REPORT", at.clone(), "1", multiget(paths)).await?.1);
    }
    Ok(answers)
}

/// Asks for the cards at these paths.
fn multiget(paths: &[String]) -> String {
    let hrefs: String = paths.iter().map(|path| format!("<d:href>{}</d:href>", path.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;"))).collect();
    format!(r#"<?xml version="1.0" encoding="utf-8"?><c:addressbook-multiget xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:carddav"><d:prop><d:getetag/><c:address-data/></d:prop>{hrefs}</c:addressbook-multiget>"#)
}

/// Finds the address books at a place, or at the place the server points to from there.
async fn address_books(http: &Access, start: Url) -> Result<Vec<Url>> {
    let is_book = |response: &str| elements(response, "resourcetype").iter().any(|kind| !elements(kind, "addressbook").is_empty());
    let mut place = start;
    // At most: the address given, the user it stands for, the folder of that user's books.
    // Each is asked about itself only: a server need not list what is below its root.
    for _ in 0..3 {
        let (at, answer) = dav(http, "PROPFIND", place, "0", PROPFIND.to_string()).await?;
        let responses = elements(&answer, "response");
        if responses.iter().any(|response| is_book(response)) {
            return Ok(vec![at]);
        }
        let pointer = |name: &str| responses.iter().find_map(|response| elements(response, name).first().and_then(|inner| href(inner, &at)));
        let principal = pointer("current-user-principal").filter(|next| *next != at);
        // The folder of the books, or else the place itself if it points nowhere.
        let folder = match (pointer("addressbook-home-set"), principal) {
            (Some(home), _) => home,
            (None, Some(principal)) => {
                place = principal;
                continue;
            }
            (None, None) => at,
        };
        let (at, answer) = dav(http, "PROPFIND", folder, "1", PROPFIND.to_string()).await?;
        let books: Vec<Url> = elements(&answer, "response").iter().filter(|response| is_book(response)).filter_map(|response| href(response, &at)).collect();
        if !books.is_empty() {
            return Ok(books);
        }
        break;
    }
    bail!(tr!("CardDAV: unter der Adresse gibt es kein Adressbuch", "CardDAV: there is no address book at the address"))
}

/// Sends a WebDAV request and returns the answer with the address it finally came from.
async fn dav(access: &Access, method: &str, mut url: Url, depth: &'static str, body: String) -> Result<(Url, String)> {
    for _ in 0..5 {
        let mut request = access.http.request(Method::from_bytes(method.as_bytes())?, url.clone()).header("Depth", depth).header(CONTENT_TYPE, "application/xml; charset=utf-8").body(body.clone());
        if let Some((user, password)) = access.login.as_ref().filter(|_| url.origin() == access.start.origin()) {
            request = request.basic_auth(user, Some(password));
        }
        let host = url.host_str().unwrap_or_default().to_string();
        let answer = request.send().await.with_context(|| trf!("CardDAV: keine Verbindung zu {host}", "CardDAV: no connection to {host}"))?;
        let status = answer.status();
        if status.is_redirection() {
            let target = answer.headers().get(LOCATION).and_then(|value| value.to_str().ok()).and_then(|location| url.join(location).ok());
            match target {
                Some(target) if target.scheme() == "https" => url = target,
                _ => bail!(trf!("CardDAV: {host} leitet an eine unbrauchbare Adresse weiter", "CardDAV: {host} redirects to an unusable address")),
            }
            continue;
        }
        if status == reqwest::StatusCode::UNAUTHORIZED {
            if access.login.is_none() {
                bail!(trf!("CardDAV: {host} verlangt eine Anmeldung", "CardDAV: {host} asks for a login"));
            }
            bail!(trf!("CardDAV: {host} lehnt Benutzername oder Kennwort ab", "CardDAV: {host} refuses the user name or password"));
        }
        if !status.is_success() {
            bail!(trf!("CardDAV: {host} lehnt {method} ab (Status {})", "CardDAV: {host} refuses {method} (status {})", status.as_u16()));
        }
        let text = answer.text().await.with_context(|| trf!("CardDAV: Antwort von {host} unvollständig", "CardDAV: the answer of {host} is incomplete"))?;
        return Ok((url, text));
    }
    bail!(tr!("CardDAV: zu viele Weiterleitungen", "CardDAV: too many redirects"))
}

/// The address in the first `href` element, which may be relative to where it was read.
fn href(xml: &str, base: &Url) -> Option<Url> {
    let text = unescape(elements(xml, "href").first()?);
    base.join(text.trim()).ok()
}

/// The contents of every element of this name, whatever its namespace prefix. This is as
/// much XML as the answers of a WebDAV server need; an element inside another of the same
/// name is not expected.
fn elements<'a>(xml: &'a str, name: &str) -> Vec<&'a str> {
    let mut found = Vec::new();
    // Where the content of the element that is open starts.
    let mut open = None;
    let mut at = 0;
    while let Some(lt) = xml[at..].find('<').map(|i| at + i) {
        let rest = &xml[lt..];
        let skipped = [("<![CDATA[", "]]>"), ("<!--", "-->")].iter().find(|(start, _)| rest.starts_with(start));
        if let Some((_, end)) = skipped {
            at = rest.find(end).map_or(xml.len(), |i| lt + i + end.len());
            continue;
        }
        let Some(gt) = rest.find('>').map(|i| lt + i) else { break };
        let tag = &xml[lt + 1..gt];
        let full = tag.trim_start_matches('/').split(|c: char| c.is_whitespace() || c == '/').next().unwrap_or("");
        if full.rsplit(':').next() == Some(name) {
            match (tag.starts_with('/'), open) {
                (false, None) if tag.ends_with('/') => found.push(""),
                (false, None) => open = Some(gt + 1),
                (true, Some(start)) => {
                    found.push(&xml[start..lt]);
                    open = None;
                }
                _ => {}
            }
        }
        at = gt + 1;
    }
    found
}

/// The text of an element: without its CDATA wrapping, or with its entities resolved.
fn unescape(text: &str) -> String {
    if let Some(inner) = text.trim().strip_prefix("<![CDATA[").and_then(|t| t.strip_suffix("]]>")) {
        return inner.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp..];
        let entity = rest.find(';').filter(|end| *end <= 10).map(|end| &rest[1..end]);
        let character = entity.and_then(|entity| match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => {
                let number = entity.strip_prefix('#')?;
                let code = match number.strip_prefix(['x', 'X']) {
                    Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                    None => number.parse().ok()?,
                };
                char::from_u32(code)
            }
        });
        match (character, entity) {
            (Some(character), Some(entity)) => {
                out.push(character);
                rest = &rest[entity.len() + 2..];
            }
            _ => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// The contacts in a text of one or more vCards.
fn parse_cards(text: &str) -> Vec<Contact> {
    // A line that starts with a blank continues the one before.
    let unfolded = text.replace("\r\n", "\n").replace("\n ", "").replace("\n\t", "");
    let mut contacts = Vec::new();
    let mut card: Option<Vec<&str>> = None;
    for line in unfolded.lines().map(str::trim_end) {
        if line.eq_ignore_ascii_case("BEGIN:VCARD") {
            card = Some(Vec::new());
        } else if line.eq_ignore_ascii_case("END:VCARD") {
            contacts.extend(card.take().and_then(|lines| parse_card(&lines)));
        } else if let Some(lines) = &mut card {
            lines.push(line);
        }
    }
    contacts
}

/// One vCard as a contact; `None` if it names neither a person nor a number.
fn parse_card(lines: &[&str]) -> Option<Contact> {
    let mut contact = Contact::default();
    let (mut uid, mut full_name) = (String::new(), String::new());
    // Numbers with the group they stand in and their types; labels by group.
    let mut numbers: Vec<(String, Vec<String>, String)> = Vec::new();
    let mut labels: Vec<(String, String)> = Vec::new();
    for line in lines {
        let Some((head, value)) = line.split_once(':') else { continue };
        let mut params = head.split(';');
        let key = params.next().unwrap_or("");
        // `item1.TEL` ties the number to the `item1.X-ABLabel` that names it.
        let (group, name) = key.rsplit_once('.').unwrap_or(("", key));
        let group = group.to_ascii_lowercase();
        match name.to_ascii_uppercase().as_str() {
            "UID" => uid = value.trim().to_string(),
            "FN" => full_name = parts(value, false).concat(),
            "N" => {
                let mut name = parts(value, true).into_iter();
                contact.last_name = name.next().unwrap_or_default();
                contact.first_name = name.next().unwrap_or_default();
            }
            "ORG" => {
                let mut org = parts(value, true).into_iter();
                contact.company = org.next().unwrap_or_default();
                contact.department = org.next().unwrap_or_default();
            }
            "EMAIL" if contact.email.is_empty() => contact.email = parts(value, false).concat(),
            "TEL" => {
                // `TYPE=WORK,VOICE`, `TYPE="work,voice"` or, in old cards, just `WORK;VOICE`.
                let types = params
                    .map(|p| p.split_once('=').map_or(p, |(k, v)| if k.eq_ignore_ascii_case("TYPE") { v } else { "" }))
                    .flat_map(|types| types.split(','))
                    .map(|t| t.trim_matches('"').trim().to_ascii_uppercase())
                    .collect();
                let number = value.trim();
                let number = if number.len() >= 4 && number[..4].eq_ignore_ascii_case("tel:") { &number[4..] } else { number };
                numbers.push((group, types, number.trim().to_string()));
            }
            // Apple writes its own labels as `_$!<Work>!$_`.
            "X-ABLABEL" => labels.push((group, parts(value, false).concat().trim_start_matches("_$!<").trim_end_matches(">!$_").to_string())),
            _ => {}
        }
    }
    if contact.first_name.is_empty() && contact.last_name.is_empty() {
        contact.first_name = full_name;
    }
    for (group, types, number) in numbers {
        if number.is_empty() || contact.phones.iter().any(|known| known.number == number) {
            continue;
        }
        let named = labels.iter().find(|(of, label)| !group.is_empty() && *of == group && !label.is_empty()).map(|(_, label)| label.as_str());
        let is = |kind: &str| types.iter().any(|t| t == kind);
        let by_type = if is("CELL") {
            MOBILE
        } else if is("FAX") {
            "Fax"
        } else if is("HOME") {
            HOME
        } else if is("WORK") {
            WORK
        } else {
            ""
        };
        contact.phones.push(Phone { number, label: named.unwrap_or(by_type).to_string() });
    }
    if contact.name().is_empty() && contact.company.is_empty() && contact.phones.is_empty() {
        return None;
    }
    let key = if uid.is_empty() { format!("{}|{}", contact.name(), contact.phones.first().map_or("", |p| p.number.as_str())) } else { uid };
    contact.id = format!("{ID_PREFIX}{key}");
    Some(contact)
}

/// A value of a vCard with its escapes resolved; with `split` cut at the `;` that divide it.
fn parts(value: &str, split: bool) -> Vec<String> {
    let mut found = vec![String::new()];
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        let last = found.last_mut().expect("never empty");
        match c {
            '\\' => match chars.next() {
                Some('n' | 'N') => last.push(' '),
                Some(escaped) => last.push(escaped),
                None => {}
            },
            ';' if split => found.push(String::new()),
            c => last.push(c),
        }
    }
    found.into_iter().map(|part| part.trim().to_string()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANSWER: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<d:multistatus xmlns:d="DAV:" xmlns:card="urn:ietf:params:xml:ns:carddav">
<d:response><d:href>/dav/</d:href><d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype>
<card:addressbook-home-set><d:href>/dav/books/</d:href></card:addressbook-home-set></d:prop></d:propstat></d:response>
<!-- <d:response>not this one</d:response> -->
<d:response><d:href>/dav/books/a%20b/</d:href><d:propstat><d:prop><d:resourcetype><d:collection/><card:addressbook /></d:resourcetype></d:prop></d:propstat></d:response>
</d:multistatus>"#;

    #[test]
    fn reads_elements_of_any_prefix() {
        let responses = elements(ANSWER, "response");
        assert_eq!(responses.len(), 2);
        let base = Url::parse("https://example.org/.well-known/carddav").unwrap();
        assert_eq!(href(responses[0], &base).unwrap().as_str(), "https://example.org/dav/");
        assert_eq!(href(responses[1], &base).unwrap().as_str(), "https://example.org/dav/books/a%20b/");
        let is_book = |r: &str| elements(r, "resourcetype").iter().any(|kind| !elements(kind, "addressbook").is_empty());
        assert!(!is_book(responses[0]) && is_book(responses[1]));
        assert_eq!(elements(responses[0], "addressbook-home-set"), ["<d:href>/dav/books/</d:href>"]);
        assert!(elements("<a><b>open", "b").is_empty() && elements("", "b").is_empty());
    }

    #[test]
    fn asks_for_cards_by_name() {
        let body = multiget(&["/dav/books/a%20b/1.vcf".to_string(), "/dav/books/a%20b/x&y.vcf".to_string()]);
        assert_eq!(elements(&body, "href"), ["/dav/books/a%20b/1.vcf", "/dav/books/a%20b/x&amp;y.vcf"]);
    }

    #[test]
    fn resolves_entities() {
        assert_eq!(unescape("M&amp;M &lt;x&gt; &quot;a&apos; &#228;&#xD6;&#13;"), "M&M <x> \"a' äÖ\r");
        assert_eq!(unescape("AT&T & co; &unknown; &#x110000;"), "AT&T & co; &unknown; &#x110000;");
        assert_eq!(unescape(" <![CDATA[N:a&amp;b]]> "), "N:a&amp;b");
    }

    #[test]
    fn reads_cards() {
        let text = "BEGIN:VCARD\r\nVERSION:3.0\r\nUID:book-7\r\nN:Muster;Erika;;;\r\nFN:Erika Muster\r\nORG:Beispiel GmbH;Vertrieb\\, Inn\r\n en\r\n\
            EMAIL;TYPE=INTERNET,WORK:erika@example.org\r\nTEL;TYPE=WORK,VOICE:+49 30 1234567\r\nitem1.TEL:1001\r\nitem1.X-ABLabel:Kurzwahl\r\n\
            TEL;TYPE=CELL:0170 1234567\r\nTEL;TYPE=CELL:0170 1234567\r\nTEL;HOME;VOICE:030 55\r\nTEL;VALUE=uri;TYPE=\"fax,work\":tel:+49-30-99\r\nTEL:110\r\nEND:VCARD\r\n\
            BEGIN:VCARD\nFN:Zentrale\\nNord\nTEL:0\nEND:VCARD\nBEGIN:VCARD\nVERSION:3.0\nEND:VCARD\n";
        let contacts = parse_cards(text);
        assert_eq!(contacts.len(), 2, "a card without anything is left out");
        let erika = &contacts[0];
        assert_eq!((erika.id.as_str(), erika.name().as_str(), erika.email.as_str()), ("carddav:book-7", "Erika Muster", "erika@example.org"));
        assert_eq!((erika.company.as_str(), erika.department.as_str(), erika.presence_id.as_ref()), ("Beispiel GmbH", "Vertrieb, Innen", None));
        let phones: Vec<(&str, &str)> = erika.phones.iter().map(|p| (p.label.as_str(), p.number.as_str())).collect();
        assert_eq!(
            phones,
            [("Geschäftlich", "+49 30 1234567"), ("Kurzwahl", "1001"), ("Mobil", "0170 1234567"), ("Privat", "030 55"), ("Fax", "+49-30-99"), ("", "110")]
        );
        // Without N the full name is the name, and without UID name and number make the id.
        assert_eq!((contacts[1].name().as_str(), contacts[1].id.as_str()), ("Zentrale Nord", "carddav:Zentrale Nord|0"));
    }

    /// Reads a real phone book: `MIPHONE_CARDDAV_URL=https://... cargo test carddav -- --ignored --nocapture`
    /// With `MIPHONE_CARDDAV_USER` and `MIPHONE_CARDDAV_PASSWORD` for a server that asks for a login.
    #[tokio::test]
    #[ignore]
    async fn downloads_phone_book() {
        let url = std::env::var("MIPHONE_CARDDAV_URL").expect("MIPHONE_CARDDAV_URL");
        let (user, password) = (std::env::var("MIPHONE_CARDDAV_USER").unwrap_or_default(), std::env::var("MIPHONE_CARDDAV_PASSWORD").unwrap_or_default());
        let contacts = fetch(&url, Some((&user, &password))).await.unwrap();
        let with_number = contacts.iter().filter(|c| !c.phones.is_empty()).count();
        let named = contacts.iter().filter(|c| !c.name().is_empty()).count();
        println!("{} contacts, {named} with a name, {with_number} with a number", contacts.len());
        assert!(!contacts.is_empty());
    }
}
