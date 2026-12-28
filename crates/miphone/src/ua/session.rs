//! The session timer of a call, by which both sides notice that the other one is gone.

use anyhow::Result;
use misip::message::{param, Message};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::time::{Duration, Instant};

use super::call::CallState;
use super::Ua;

/// Session timer (RFC 4028): the call must be refreshed within `interval` seconds,
/// otherwise both sides consider it dead.
pub(super) struct SessionTimer {
    pub(super) interval: u32,
    pub(super) we_refresh: bool,
    /// When we have to act: refresh, or give up if the peer did not refresh.
    pub(super) due: Instant,
}

impl SessionTimer {
    pub(super) fn new(interval: u32, we_refresh: bool) -> Self {
        let secs = if we_refresh { interval / 2 } else { interval - (interval / 3).min(32) };
        SessionTimer { interval, we_refresh, due: Instant::now() + Duration::from_secs(secs.max(1) as u64) }
    }
}

impl<S: AsyncRead + AsyncWrite> Ua<'_, S> {
    pub(super) fn session_due(&self) -> Instant {
        self.calls
            .iter()
            .filter_map(|c| c.session.as_ref())
            .map(|s| s.due)
            .min()
            .unwrap_or_else(|| Instant::now() + Duration::from_secs(86400))
    }

    pub(super) async fn on_session_timer(&mut self) -> Result<()> {
        let next = self.calls.iter().filter_map(|c| Some((c.session.as_ref()?.due, c.id))).min();
        let Some(mut call) = next.and_then(|(_, id)| self.take_call(|c| c.id == id)) else { return Ok(()) };
        let Some((interval, we_refresh)) = call.session.as_ref().map(|s| (s.interval, s.we_refresh)) else { return Ok(()) };
        if !we_refresh {
            say!(self, "Die Gegenstelle hat das Gespraech nicht aufgefrischt; es wird beendet.", "The other side did not refresh the call; it is being ended.");
            let bye = self.dialog_request(&call, "BYE");
            return self.send_request(bye).await;
        }
        if call.reinvite.is_some() || call.state != CallState::Established {
            // Something else is being negotiated; try again shortly.
            call.session = Some(SessionTimer { interval, we_refresh, due: Instant::now() + Duration::from_secs(5) });
        } else {
            // Re-armed here in case the answer never comes; a 200 sets the real next time.
            call.session = Some(SessionTimer::new(interval, true));
            self.send_reinvite(&mut call).await?;
        }
        self.keep_call(call);
        Ok(())
    }
}

/// `Session-Expires` of a message: interval in seconds and the refresher role, if named.
pub(super) fn session_expires(m: &Message) -> Option<(u32, Option<String>)> {
    let v = m.header("Session-Expires").or_else(|| m.header("x"))?;
    let secs = v.split(';').next()?.trim().parse().ok()?;
    Some((secs, param(v, "refresher").map(str::to_ascii_lowercase)))
}

/// As the called side of a request: accepts the session timer it asks for (capped at 30 minutes
/// like the Mitel client), writes the headers into our 200 and returns the timer to run.
pub(super) fn accept_session_timer(req: &Message, rsp: &mut Message) -> Option<SessionTimer> {
    let (secs, refresher) = session_expires(req)?;
    let interval = secs.min(1800);
    let refresher = refresher.filter(|r| r == "uac").unwrap_or_else(|| "uas".to_string());
    rsp.add("Session-Expires", format!("{interval};refresher={refresher}"));
    rsp.add("Supported", "timer");
    Some(SessionTimer::new(interval, refresher == "uas"))
}

/// As the calling side: the timer the peer's 2xx established. Without a named refresher it is us.
pub(super) fn session_from_response(rsp: &Message) -> Option<SessionTimer> {
    let (secs, refresher) = session_expires(rsp)?;
    Some(SessionTimer::new(secs, refresher.as_deref() != Some("uas")))
}
