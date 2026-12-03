//! Stands in where the headsets are not talked to yet: none are found and nothing is done.

use super::*;

pub fn run(shared: Arc<Shared>, _on_button: impl Fn(Button)) {
    while !shared.stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(200));
    }
}

pub fn describe() -> Vec<String> {
    Vec::new()
}
