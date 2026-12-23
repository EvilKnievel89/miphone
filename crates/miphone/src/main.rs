use anyhow::Result;
use miphone::ua::{CallPhase, Command, Event};
use miphone::{config, lang, media, provision, tr, trf, ua};
use tokio::sync::mpsc;

fn help() -> &'static str {
    tr!(
        "Befehle:
  call <nummer>   Anruf aufbauen
  answer          eingehenden Anruf annehmen
  hangup          auflegen / abweisen / Aufbau abbrechen
  hold | resume   Gespraech halten / fortsetzen
  transfer <nr>   Gespraech an eine Nummer vermitteln
  dtmf <ziffern>  Tonwahl im Gespraech senden
  mute | unmute   Mikrofon stumm schalten
  quit            abmelden und beenden",
        "Commands:
  call <number>   place a call
  answer          take an incoming call
  hangup          hang up / reject / stop dialling
  hold | resume   put the call on hold / resume it
  transfer <no>   transfer the call to a number
  dtmf <digits>   send DTMF tones in the call
  mute | unmute   mute the microphone
  quit            sign off and exit"
    )
}

fn parse_command(line: &str) -> Option<Command> {
    let line = line.trim();
    let (cmd, arg) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    let arg = arg.trim();
    match cmd.to_ascii_lowercase().as_str() {
        "call" | "c" if !arg.is_empty() => Some(Command::Call(arg.to_string())),
        "answer" | "a" => Some(Command::Answer),
        "hangup" | "h" => Some(Command::Hangup),
        "dtmf" | "d" if !arg.is_empty() => Some(Command::Dtmf(arg.to_string())),
        "hold" => Some(Command::Hold),
        "resume" => Some(Command::Resume),
        "transfer" | "t" if !arg.is_empty() => Some(Command::Transfer(arg.to_string())),
        "mute" => Some(Command::Mute(true)),
        "unmute" => Some(Command::Mute(false)),
        "quit" | "q" | "exit" => Some(Command::Quit),
        _ => None,
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    lang::init();
    let mut config_path = "config.toml".to_string();
    let mut verbose = false;
    let mut provision_only = false;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "-c" | "--config" => config_path = args.next().ok_or_else(|| anyhow::anyhow!(tr!("--config braucht einen Pfad", "--config needs a path")))?,
            "-v" | "--verbose" => verbose = true,
            "--provision-only" => provision_only = true,
            _ => {
                println!(
                    "{}\n\n{}",
                    tr!(
                        "miphone [--config <datei>] [--verbose] [--provision-only]\n\n  --provision-only  nur das SIP-Konto vom MiCollab-Server abrufen und anzeigen, nicht registrieren",
                        "miphone [--config <file>] [--verbose] [--provision-only]\n\n  --provision-only  only fetch the SIP account from the MiCollab server and show it, do not register"
                    ),
                    help()
                );
                return Ok(());
            }
        }
    }
    let config = config::Config::load(&config_path)?;
    let mut cfg = config.sip;
    let mut password = cfg.password();
    if let Some(mc) = config.micollab.as_ref().filter(|_| password.is_none() || provision_only) {
        // The MiCollab password is only held in memory for the download.
        let login = match std::env::var("MIPHONE_MICOLLAB_PASSWORD") {
            Ok(p) if !p.is_empty() => p,
            _ => rpassword::prompt_password(trf!("Kennwort fuer {} am MiCollab-Server {}: ", "Password for {} at the MiCollab server {}: ", mc.user, mc.server))?,
        };
        println!("{}", trf!("Rufe Bereitstellung von {} ab ...", "Fetching the deployment from {} ...", mc.server));
        let profile = provision::fetch(mc, &login, verbose).await?;
        println!(
            "{}: {} @ {}:{}{} ({}{}{}{})",
            tr!("SIP-Konto", "SIP account"),
            profile.account.user,
            profile.account.server,
            profile.account.port,
            profile.account.outbound_proxy.as_ref().map(|(host, port)| trf!(" ueber {host}:{port}", " via {host}:{port}")).unwrap_or_default(),
            if profile.teleworker { tr!("Teleworker, ueber MBG", "teleworker, via MBG") } else { tr!("direkt an der Anlage", "directly at the PBX") },
            if profile.acd { tr!(", ACD-Agent", ", ACD agent") } else { "" },
            profile.number.as_ref().map(|n| trf!(", Nummer {n}", ", number {n}")).unwrap_or_default(),
            match &profile.other {
                Some(other) => trf!("; umschaltbar mit micollab.teleworker = {} auf {}", "; micollab.teleworker = {} switches to {}", !profile.teleworker, other.server),
                None => String::new(),
            }
        );
        // Explicit [sip] settings win over the downloaded profile.
        let account = profile.account;
        if cfg.server.is_empty() {
            cfg.server = account.server;
            cfg.port = cfg.port.or(Some(account.port));
            if let (None, Some((host, port))) = (&cfg.outbound_proxy, account.outbound_proxy) {
                cfg.outbound_proxy = Some(host);
                cfg.outbound_proxy_port = Some(port);
            }
        }
        if cfg.user.is_empty() {
            cfg.user = account.user;
        }
        cfg.acd = cfg.acd || profile.acd;
        cfg.tls_ca_chain = cfg.tls_ca_chain.or(account.ca_chain);
        // Like the Mitel client, the codecs the profile prefers, unless sip.codecs says otherwise.
        if let (false, Some(codecs)) = (cfg.codecs_configured, account.codecs) {
            cfg.codecs = codecs;
        }
        println!("{}", trf!("Codecs: {}", "Codecs: {}", cfg.codecs.join(", ")));
        password = password.or(Some(account.password));
    }
    if provision_only {
        println!("{}", trf!("SIP-Kennwort erhalten: {}", "Received a SIP password: {}", if password.is_some() { tr!("ja", "yes") } else { tr!("nein", "no") }));
        return Ok(());
    }
    let password = password
        .ok_or_else(|| anyhow::anyhow!(tr!("Kein SIP-Kennwort: [micollab] angeben, sip.password setzen oder MIPHONE_SIP_PASSWORD verwenden", "No SIP password: give [micollab], set sip.password or use MIPHONE_SIP_PASSWORD")))?;
    if cfg.server.is_empty() || cfg.user.is_empty() {
        anyhow::bail!(tr!("SIP-Server und SIP-Benutzer sind nicht bekannt", "SIP server and SIP user are not known"));
    }
    let (tx, mut rx) = mpsc::channel::<Command>(16);
    std::thread::spawn(move || {
        for line in std::io::stdin().lines() {
            let Ok(line) = line else { break };
            if line.trim().is_empty() {
                continue;
            }
            match parse_command(&line) {
                Some(cmd) => {
                    if tx.blocking_send(cmd).is_err() {
                        break;
                    }
                }
                None => println!("{}", help()),
            }
        }
        // End of input: tx is dropped here, which ends the program like `quit`.
    });

    println!("{}\n", help());
    let (events, mut log) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut ringing = false;
        while let Some(event) = log.recv().await {
            match event {
                Event::Log(line) => println!("{line}"),
                Event::State(state) => {
                    let rings = state.call.is_some_and(|call| call.phase == CallPhase::Incoming);
                    if rings && !ringing {
                        // With the bell of the console.
                        println!("\x07{}", tr!("Mit 'answer' annehmen, mit 'hangup' abweisen.", "Take it with 'answer', reject it with 'hangup'."));
                    }
                    ringing = rings;
                }
            }
        }
    });
    let audio = media::AudioSettings::default();
    audio.lock().unwrap().compressor = config.audio.compressor;
    loop {
        match ua::run(&cfg, &password, verbose, Some(audio.clone()), &events, &mut rx).await {
            Ok(_) => return Ok(()),
            Err(e) => {
                eprintln!("{}", trf!("Verbindung verloren: {e:#}. Neuer Versuch in 5 s.", "Connection lost: {e:#}. Next attempt in 5 s."));
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_commands() {
        assert!(matches!(parse_command("call 1027"), Some(Command::Call(n)) if n == "1027"));
        assert!(matches!(parse_command("  A "), Some(Command::Answer)));
        assert!(matches!(parse_command("dtmf 12#"), Some(Command::Dtmf(d)) if d == "12#"));
        assert!(matches!(parse_command("unmute"), Some(Command::Mute(false))));
        assert!(parse_command("call").is_none());
        assert!(parse_command("foo").is_none());
    }
}
