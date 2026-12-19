//! What the program calls itself towards the servers. Everything that names a client or its
//! version is here, so a new version has to be entered only once.
//!
//! The telephone system and the MiCollab server only serve clients they know, so there the
//! program presents itself like the MiCollab client for Windows. Everywhere else it uses its
//! own name.

/// Version of the MiCollab client the program presents itself as. A macro, because the
/// constants below can only be put together from literals.
macro_rules! client_version {
    () => {
        "10.3.8"
    };
}

/// Reported to the config server; profiles can depend on the client version.
pub const CLIENT_VERSION: &str = client_version!();

/// Client type reported on the event channel; the server knows its clients by this.
pub const CLIENT_TYPE: &str = concat!("UCA_Win10/", client_version!());

/// HTTP User-Agent under the program's own name.
pub const HTTP_USER_AGENT: &str = concat!("miphone/", env!("CARGO_PKG_VERSION"));

/// SIP User-Agent of the MiCollab softphone. An ACD agent is a single-line device.
pub fn sip_user_agent(acd: bool) -> String {
    let device = if acd { "Mitel-Single-Line-UC-Endpoint" } else { "Mitel-UC-Endpoint" };
    format!("{device} ({CLIENT_TYPE}/undefined/Microsoft Windows NT 10.0)")
}

/// `X-Aastra-Id` of the MiCollab softphone: device type, model, version and a device id.
pub fn aastra_id(device_id: &str) -> String {
    format!("type=\"32\" model=\"02\" version=\"{CLIENT_VERSION}.0\" mac=\"{device_id}\"")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Exactly what the MiCollab client sends. With a new version only this test changes.
    #[test]
    fn looks_like_the_micollab_client() {
        assert_eq!(CLIENT_VERSION, "10.3.8");
        assert_eq!(CLIENT_TYPE, "UCA_Win10/10.3.8");
        assert_eq!(sip_user_agent(false), "Mitel-UC-Endpoint (UCA_Win10/10.3.8/undefined/Microsoft Windows NT 10.0)");
        assert_eq!(sip_user_agent(true), "Mitel-Single-Line-UC-Endpoint (UCA_Win10/10.3.8/undefined/Microsoft Windows NT 10.0)");
        assert_eq!(aastra_id("001122334455"), "type=\"32\" model=\"02\" version=\"10.3.8.0\" mac=\"001122334455\"");
    }
}
