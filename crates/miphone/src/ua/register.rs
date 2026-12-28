//! Registration and hotdesk subscription, whether the server still answers, and signing off.

use anyhow::{anyhow, Result};
use misip::message::{param, uri_of, Message};
use misip::random_hex;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::mpsc;
use tokio::time::{timeout, Duration, Instant};

use super::responses::reason;
use super::send::ALLOW;
use super::{Ua, FAR};
use crate::{tr, trf};

pub(super) struct Subscription {
    pub(super) call_id: String,
    pub(super) tag: String,
    pub(super) to_tag: Option<String>,
}

impl Subscription {
    pub(super) fn new() -> Self {
        Subscription { call_id: random_hex(16), tag: random_hex(10), to_tag: None }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Awaited {
    /// OPTIONS, which a server need not know.
    Ping,
    /// REGISTER, which it has to answer.
    Register,
}

impl<S: AsyncRead + AsyncWrite> Ua<'_, S> {
    pub(super) async fn send_register(&mut self, expires: u32) -> Result<()> {
        let (uri, aor, call_id) = (self.registrar(), self.aor(), self.reg_call_id.clone());
        let from = format!("{aor};tag={}", self.reg_tag);
        let mut m = self.base_request("REGISTER", &uri, &from, &aor, &call_id);
        m.add("Allow", ALLOW);
        m.add("Contact", format!("{};expires={}", self.contact(), expires));
        // Fallback in case no answer arrives; a 200 replaces this with the real refresh time.
        self.next_register = Instant::now() + Duration::from_secs(30);
        // An earlier one without an answer still counts.
        if !matches!(self.awaited, Some((Awaited::Register, _))) {
            self.await_answer(Awaited::Register);
        }
        self.send_request(m).await
    }

    // ----- watching the server ------------------------------------------------------------

    pub(super) fn await_answer(&mut self, what: Awaited) {
        self.awaited = self.watch.map(|w| (what, Instant::now() + w.answer));
    }

    /// When the server has to be looked after. During a call it is left alone: the call may
    /// go on without the server, but not without this connection.
    pub(super) fn watch_due(&self) -> Instant {
        let due = match self.awaited {
            _ if !self.calls.is_empty() => None,
            Some((_, due)) => Some(due),
            None => self.next_ping,
        };
        due.unwrap_or_else(|| Instant::now() + FAR)
    }

    pub(super) async fn on_watch_timer(&mut self) -> Result<()> {
        match self.awaited {
            None => self.send_ping().await,
            // It may just not know the request. A registration it has to answer.
            Some((Awaited::Ping, _)) => {
                self.next_ping = None;
                self.send_register(self.expires).await
            }
            Some((Awaited::Register, _)) => {
                self.useless = true;
                Err(anyhow!(tr!("Der Server antwortet nicht", "The server does not answer")))
            }
        }
    }

    /// Asks the server for a sign of life; any answer will do.
    async fn send_ping(&mut self) -> Result<()> {
        let uri = self.registrar();
        let from = format!("{};tag={}", self.aor(), random_hex(10));
        let mut m = self.base_request("OPTIONS", &uri, &from, &format!("<{uri}>"), &random_hex(16));
        m.add("Accept", "application/sdp");
        self.await_answer(Awaited::Ping);
        self.send_request(m).await
    }

    /// The server sent something, so it is alive.
    pub(super) fn on_sign_of_life(&mut self) {
        if matches!(self.awaited, Some((Awaited::Ping, _))) {
            self.awaited = None;
        }
        if let (Some(next), Some(_)) = (&mut self.next_ping, self.watch) {
            *next = Instant::now() + self.ping_interval;
        }
    }

    /// Subscribes to (or with `expires` 0 unsubscribes from) the hotdesk state of the account.
    async fn send_subscribe(&mut self, expires: u32) -> Result<()> {
        let (uri, aor, call_id) = (self.registrar(), self.aor(), self.sub.call_id.clone());
        let from = format!("{aor};tag={}", self.sub.tag);
        let to = match &self.sub.to_tag {
            Some(t) => format!("{aor};tag={t}"),
            None => aor,
        };
        let mut m = self.base_request("SUBSCRIBE", &uri, &from, &to, &call_id);
        m.add("Accept", "application/mihotdesk");
        m.add("Contact", self.contact());
        m.add("Event", "mihotdesk");
        m.add("Expires", expires.to_string());
        self.send_request(m).await
    }

    pub(super) async fn on_register_response(&mut self, rsp: &Message, code: u16) -> Result<()> {
        if self.unregistering {
            self.unregistered = true;
            return Ok(());
        }
        if !(200..300).contains(&code) {
            self.registered = false;
            // The server has a problem or sends us away. With wrong credentials another one
            // would not help, and a call is not to be cut off.
            if self.elsewhere && self.calls.is_empty() && matches!(code, 300..=399 | 408 | 500..=599) {
                self.useless = true;
                return Err(anyhow!(trf!("Registrierung abgelehnt: {code} {}", "Registration refused: {code} {}", reason(rsp))));
            }
            self.next_register = Instant::now() + Duration::from_secs(60);
            let hint = if code == 401 || code == 403 { tr!(" (Benutzername/Passwort pruefen)", " (check user name and password)") } else { "" };
            say!(self, "Registrierung fehlgeschlagen: {code} {}{hint}. Neuer Versuch in 60 s.", "Registration failed: {code} {}{hint}. Next attempt in 60 s.", reason(rsp));
            return Ok(());
        }
        let ours = self.contact_uri();
        let expires = rsp
            .headers_all("Contact")
            .find(|c| uri_of(c).eq_ignore_ascii_case(&ours))
            .and_then(|c| param(c, "expires"))
            .or(rsp.header("Expires"))
            .and_then(|e| e.parse::<u32>().ok())
            .unwrap_or(self.expires);
        // Refresh at half the granted lifetime, like the original client.
        self.next_register = Instant::now() + Duration::from_secs((expires / 2).max(15) as u64);
        if self.watch.is_some() && !self.accepted {
            self.ping_interval = ping_interval(rsp).unwrap_or(self.ping_interval);
            self.next_ping = Some(Instant::now() + self.ping_interval);
        }
        self.accepted = true;
        if !self.registered {
            self.registered = true;
            say!(self, "Registriert als {} (Gueltigkeit {expires} s)", "Registered as {} (valid for {expires} s)", self.cfg.user);
        }
        // Only hotdesk accounts have a hotdesk state to watch; the server marks them in its
        // answer. For other accounts the subscription would be refused every time.
        let hotdesk = rsp.header("P-Login").is_some_and(|v| v.to_ascii_lowercase().contains("mihotdesk"));
        if self.cfg.hotdesk_subscribe && hotdesk && !self.hotdesk_refused {
            self.send_subscribe(1800).await?;
        }
        Ok(())
    }

    /// Hotdesk state of the account, sent by the server after each (re)subscription and when
    /// the state changes. The Mitel client treats the causes -2, -1, 0 and 105 as "all fine",
    /// 103 as an error without consequences, and every other cause (the account was taken
    /// over or logged out) as the order to switch the softphone off.
    pub(super) fn on_hotdesk_notify(&mut self, req: &Message) {
        let body = req.body_str();
        let attr = |name: &str| {
            let start = body.find(&format!("{name}=\""))? + name.len() + 2;
            let len = body[start..].find('"')?;
            Some(&body[start..start + len])
        };
        let terminated = req.header("Subscription-State").is_some_and(|s| s.trim_start().starts_with("terminated"));
        if terminated {
            // A later refresh of the registration subscribes again.
            self.sub = Subscription::new();
        }
        if self.unregistering {
            return; // the server's farewell to our own sign-off
        }
        let cause = attr("cause").unwrap_or("");
        let text = attr("display").map(|d| format!(" \"{d}\"")).unwrap_or_default();
        match cause {
            "0" | "-1" | "-2" | "105" => {
                if !self.hotdesk_confirmed {
                    self.hotdesk_confirmed = true;
                    say!(self, "Hotdesk-Anmeldung vom Server bestaetigt.", "The server confirmed the hot desk login.");
                }
            }
            "103" => say!(self, "Hotdesk-Fehlermeldung vom Server (cause=103{text}); das Softphone bleibt angemeldet.", "Hot desk error from the server (cause=103{text}); the softphone stays signed in."),
            "" => {
                if self.verbose {
                    eprintln!("{}", tr!("Hotdesk-Meldung ohne cause-Angabe ignoriert.", "Ignored a hot desk message without a cause."));
                }
            }
            other => {
                say!(self, "Der Server hat die Hotdesk-Anmeldung dieses Softphones beendet (cause={other}{text}).", "The server ended the hot desk login of this softphone (cause={other}{text}).");
                self.evicted = true;
            }
        }
    }

    /// Ends all calls and removes the registration, waiting briefly for the server's answer.
    pub(super) async fn shutdown(&mut self, net_rx: &mut mpsc::Receiver<Message>) {
        for call in std::mem::take(&mut self.calls) {
            let _ = self.end_call(call).await;
        }
        if !self.registered {
            return;
        }
        self.unregistering = true;
        // Like the original: end the hotdesk subscription first, then remove the registration.
        if self.cfg.hotdesk_subscribe && self.sub.to_tag.is_some() && self.send_subscribe(0).await.is_err() {
            return;
        }
        if self.send_register(0).await.is_err() {
            return;
        }
        let wait = async {
            while !self.unregistered {
                match net_rx.recv().await {
                    Some(m) => {
                        if self.on_message(m).await.is_err() {
                            return;
                        }
                    }
                    None => return,
                }
            }
        };
        if timeout(Duration::from_secs(3), wait).await.is_ok() && self.unregistered {
            say!(self, "Abgemeldet.", "Signed off.");
        }
    }
}

/// How often the server wants to be asked whether it is there. A telephone system with a
/// standby names it with the address of each server: `<sip:...>;state=active;ping-interval=60`.
pub(super) fn ping_interval(rsp: &Message) -> Option<Duration> {
    let servers = rsp.header("P-Alternate-Server")?;
    let (_, value) = servers.split_once("ping-interval=")?;
    let digits = value.split(|c: char| !c.is_ascii_digit()).next()?;
    Some(Duration::from_secs(digits.parse::<u64>().ok()?.clamp(15, 600)))
}
