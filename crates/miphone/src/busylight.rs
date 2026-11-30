//! Shows calls on a presence light (Kuando Busylight) by telling the program that drives the
//! light, "BusylightRust", what the softphone is doing.
//!
//! That program offers the named pipe `\\.\pipe\BusylightRust`. A client opens it for writing
//! and sends lines of text: `ringing`, `incall` or `idle`, and `name <text>` to say who it is.
//! The state holds only as long as the connection is open, so the light goes back to idle by
//! itself should this program end without saying so.
//!
//! The pipe is only opened while a call rings or is in progress. If the other program does not
//! run, nothing happens; it is looked for again every few seconds for as long as the call lasts,
//! so the light also comes on if that program is started or restarted during a call.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

const PIPE: &str = r"\\.\pipe\BusylightRust";

/// While a call is shown, the state is sent again this often. This is how a lost connection
/// is noticed and made anew.
const REPEAT: Duration = Duration::from_secs(2);

/// What the light is to show.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Light {
    #[default]
    Idle,
    /// A call rings here.
    Ringing,
    /// A call is being set up or in progress.
    InCall,
}

impl Light {
    fn line(self) -> &'static str {
        match self {
            Light::Idle => "idle\n",
            Light::Ringing => "ringing\n",
            Light::InCall => "incall\n",
        }
    }
}

#[derive(Default)]
struct Wanted {
    light: Light,
    stop: bool,
}

/// The connection to the program driving the light. Dropping it puts the light back to idle.
pub struct Busylight {
    wanted: Arc<(Mutex<Wanted>, Condvar)>,
}

impl Busylight {
    pub fn start() -> Self {
        let wanted = Arc::new((Mutex::new(Wanted::default()), Condvar::new()));
        let shared = wanted.clone();
        // Not joined on drop: should the other end ever stop reading, a write could block, and
        // that must not keep this program from closing. The thread ends by itself.
        let spawned = std::thread::Builder::new().name("busylight".into()).spawn(move || run(&shared, PIPE));
        if spawned.is_err() {
            wanted.0.lock().unwrap().stop = true;
        }
        Self { wanted }
    }

    /// Says what the light is to show. Returns at once; cheap to call with the same value again.
    pub fn set(&self, light: Light) {
        let mut wanted = self.wanted.0.lock().unwrap();
        if wanted.light != light {
            wanted.light = light;
            self.wanted.1.notify_all();
        }
    }
}

impl Drop for Busylight {
    fn drop(&mut self) {
        self.wanted.0.lock().unwrap().stop = true;
        self.wanted.1.notify_all();
    }
}

fn run(shared: &(Mutex<Wanted>, Condvar), pipe_name: &str) {
    let mut pipe: Option<File> = None;
    let mut shown = Light::Idle;
    loop {
        let light = {
            let wanted = shared.0.lock().unwrap();
            // Idle needs no repeating: wait until something changes.
            let wait = if shown == Light::Idle { Duration::MAX } else { REPEAT };
            let (wanted, _) = shared.1.wait_timeout_while(wanted, wait, |w| !w.stop && w.light == shown).unwrap();
            if wanted.stop {
                break;
            }
            wanted.light
        };
        shown = light;
        if light == Light::Idle {
            // Say so and close; closing alone would do, saying it is quicker for the other end.
            if let Some(mut pipe) = pipe.take() {
                let _ = pipe.write_all(light.line().as_bytes());
            }
        } else {
            send(&mut pipe, pipe_name, light);
        }
    }
    // Dropping the pipe here closes it, which the other end takes as idle.
}

/// Sends the state, over the open connection or a new one. Without the other program running
/// this does nothing; the next repeat tries again.
fn send(pipe: &mut Option<File>, pipe_name: &str, light: Light) {
    if let Some(open) = pipe {
        if open.write_all(light.line().as_bytes()).is_ok() {
            return;
        }
        // The other end is gone, perhaps restarted: try a new connection right away.
        *pipe = None;
    }
    let Some(mut fresh) = open(pipe_name) else { return };
    if fresh.write_all(format!("name miphone\n{}", light.line()).as_bytes()).is_ok() {
        *pipe = Some(fresh);
    }
}

/// Opens the pipe. It is busy for a moment whenever another program has just connected, which
/// is worth a few quick tries; any other failure means the program driving the light does not
/// run.
fn open(pipe_name: &str) -> Option<File> {
    const ERROR_PIPE_BUSY: i32 = 231;
    for _ in 0..10 {
        match OpenOptions::new().write(true).open(pipe_name) {
            Ok(pipe) => return Some(pipe),
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) => std::thread::sleep(Duration::from_millis(20)),
            Err(_) => return None,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An ordinary file stands in for the pipe: what would be sent ends up in it.
    fn sent(steps: impl FnOnce(&Busylight)) -> String {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pipe");
        std::fs::write(&path, "").unwrap();
        let name = path.to_str().unwrap().to_string();

        let wanted = Arc::new((Mutex::new(Wanted::default()), Condvar::new()));
        let shared = wanted.clone();
        let thread = std::thread::spawn(move || run(&shared, &name));
        let light = Busylight { wanted };
        steps(&light);
        drop(light);
        thread.join().unwrap();
        std::fs::read_to_string(&path).unwrap()
    }

    fn settle() {
        std::thread::sleep(Duration::from_millis(150));
    }

    #[test]
    fn a_call_from_ringing_to_its_end() {
        let text = sent(|light| {
            light.set(Light::Ringing);
            settle();
            light.set(Light::InCall);
            settle();
            light.set(Light::Idle);
            settle();
        });
        assert_eq!(text, "name miphone\nringing\nincall\nidle\n");
    }

    #[test]
    fn nothing_is_opened_without_a_call() {
        let text = sent(|light| {
            light.set(Light::Idle);
            settle();
        });
        assert_eq!(text, "");
    }

    #[test]
    fn a_missing_pipe_is_no_error() {
        let wanted = Arc::new((Mutex::new(Wanted::default()), Condvar::new()));
        let shared = wanted.clone();
        let thread = std::thread::spawn(move || run(&shared, r"\\.\pipe\miphone-test-not-there"));
        let light = Busylight { wanted };
        light.set(Light::InCall);
        settle();
        drop(light);
        thread.join().unwrap();
    }
}
