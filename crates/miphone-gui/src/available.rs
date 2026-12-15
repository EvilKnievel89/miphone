//! Finding out who is available among more contacts than the server lets a client watch at
//! the same time.

use std::collections::HashSet;

use miphone::wsp::MAX_WATCHED;

/// So many of the contacts found to be available stay watched, so that they leave the list
/// at once when they no longer are. The other places are for looking through the rest.
const KEPT: usize = 150;
/// Seconds the server gets to report a part of the contacts, the first time through.
const ROUND: f64 = 2.0;
/// The same once all have been looked at: it goes on to notice who becomes available.
const LATER_ROUND: f64 = 10.0;

/// Goes through contacts part by part; all at once if the server allows that many.
#[derive(Default)]
pub struct Scan {
    /// The presence identities of the contacts in question.
    all: Vec<String>,
    watched: Vec<String>,
    /// Where in `all` the next part begins.
    next: usize,
    /// How many the current part goes through, and how many the parts before it did.
    part: usize,
    checked: usize,
    since: f64,
}

impl Scan {
    /// The contacts to watch at this moment. `available` tells what is known of one so far.
    pub fn watch(&mut self, all: Vec<String>, now: f64, available: impl Fn(&str) -> bool) -> &[String] {
        if all != self.all {
            *self = Scan { all, ..Scan::default() };
            self.begin(now, available);
        } else if self.remaining(now).is_some_and(|rest| rest <= 0.0) {
            self.checked = self.all.len().min(self.checked + self.part);
            if self.all.len() > MAX_WATCHED {
                self.begin(now, available);
            }
        }
        &self.watched
    }

    fn begin(&mut self, now: f64, available: impl Fn(&str) -> bool) {
        self.since = now;
        let count = self.all.len();
        if count <= MAX_WATCHED {
            (self.watched, self.part) = (self.all.clone(), count);
            return;
        }
        let kept: HashSet<usize> = (0..count).filter(|index| available(&self.all[*index])).take(KEPT).collect();
        let mut chosen: Vec<usize> = kept.iter().copied().collect();
        self.part = 0;
        while chosen.len() < MAX_WATCHED && self.part < count {
            if !kept.contains(&self.next) {
                chosen.push(self.next);
            }
            self.next = (self.next + 1) % count;
            self.part += 1;
        }
        self.watched = chosen.into_iter().map(|index| self.all[index].clone()).collect();
    }

    /// Seconds until `watch` has something new to do; `None` if it has not.
    pub fn remaining(&self, now: f64) -> Option<f64> {
        let looking = self.progress().is_some();
        (looking || self.all.len() > MAX_WATCHED).then(|| self.since + if looking { ROUND } else { LATER_ROUND } - now)
    }

    /// How many have been looked at, and of how many; `None` once it was all of them.
    pub fn progress(&self) -> Option<(usize, usize)> {
        (self.checked < self.all.len()).then_some((self.checked, self.all.len()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn people(count: usize) -> Vec<String> {
        (0..count).map(|i| format!("user{i}")).collect()
    }

    #[test]
    fn watches_a_small_directory_as_a_whole() {
        let mut scan = Scan::default();
        assert_eq!(scan.watch(people(MAX_WATCHED), 5.0, |_| false).len(), MAX_WATCHED);
        assert_eq!(scan.progress(), Some((0, MAX_WATCHED)), "no answer yet");
        assert_eq!(scan.watch(people(MAX_WATCHED), 5.0 + ROUND, |_| true).len(), MAX_WATCHED);
        assert_eq!((scan.progress(), scan.remaining(99.0)), (None, None));
        // Another selection starts over.
        assert_eq!(scan.watch(people(3), 100.0, |_| false), people(3));
        assert_eq!(scan.progress(), Some((0, 3)));
        assert!(scan.watch(Vec::new(), 101.0, |_| false).is_empty());
        assert_eq!((scan.progress(), scan.remaining(101.0)), (None, None));
    }

    #[test]
    fn goes_through_a_large_directory() {
        for share in [0, 2, 5] {
            // Every second or fifth one is available, or nobody is.
            let here = |id: &str| share != 0 && id[4..].parse::<usize>().unwrap() % share == 0;
            let (mut scan, mut now, mut seen) = (Scan::default(), 0.0, HashSet::new());
            while now == 0.0 || scan.progress().is_some() {
                // Known is only who was watched already.
                let known = seen.clone();
                let watched = scan.watch(people(1256), now, |id| here(id) && known.contains(id)).to_vec();
                assert!(watched.len() <= MAX_WATCHED);
                assert_eq!(watched.iter().collect::<HashSet<_>>().len(), watched.len(), "nobody twice");
                seen.extend(watched);
                now += ROUND;
                assert!(now < 60.0, "does not get through");
            }
            assert_eq!(seen.len(), 1256, "everybody was asked for");
            // It goes on, slower, with the ones found still watched.
            let watched = scan.watch(people(1256), now + LATER_ROUND, here).to_vec();
            assert_eq!(watched.iter().filter(|id| here(id)).count() >= KEPT, share != 0);
            assert!(scan.remaining(now + LATER_ROUND).is_some_and(|rest| rest > ROUND));
        }
    }
}
