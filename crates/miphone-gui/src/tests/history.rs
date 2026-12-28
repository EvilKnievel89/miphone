//! The call history.

use std::time::Duration;

use miphone::store::CallRecord;

use crate::history::{format_duration, number_of, DayStats, HistoryEntry};

#[test]
fn history_entries_survive_storage() {
    let record = CallRecord { peer: "Erika Muster (1001)".into(), incoming: true, answered: true, forwarded: false, started: 1_800_000_000, duration_secs: Some(75) };
    let entry = HistoryEntry::from_record(record.clone());
    assert_eq!(entry.duration, Some(Duration::from_secs(75)));
    assert_eq!(entry.to_record(), record);
    let missed = CallRecord { answered: false, duration_secs: None, ..record };
    assert_eq!(HistoryEntry::from_record(missed.clone()).to_record(), missed);
}

#[test]
fn sums_up_the_calls_of_a_day() {
    use chrono::TimeZone;
    let at = |day, hour| chrono::Local.with_ymd_and_hms(2026, 11, day, hour, 0, 0).unwrap();
    let entry = |peer: &str, incoming, answered, started, secs| HistoryEntry { peer: peer.into(), incoming, answered, forwarded: false, started, duration: answered.then(|| Duration::from_secs(secs)) };
    let history = vec![
        entry("Erika Muster (1001)", true, true, at(28, 9), 3000),
        entry("1002", true, false, at(28, 23), 0),
        entry("Erika Muster (1001)", true, true, at(29, 8), 600),
        entry("1001", false, true, at(29, 9), 125),
        entry("+49 170 1234567", false, true, at(29, 10), 30),
        entry("0170 1234567", true, false, at(29, 11), 0),
        entry("1003", false, false, at(29, 12), 0),
        entry("1003", false, false, at(29, 13), 0),
    ];
    let today = DayStats::of(&history, at(29, 0).date_naive());
    assert_eq!(today, DayStats { talked: Duration::from_secs(755), missed: 1, unreached: 2, people: 2 });
    assert_eq!(DayStats::of(&history, at(28, 0).date_naive()), DayStats { talked: Duration::from_secs(3000), missed: 1, unreached: 0, people: 1 });
    assert_eq!(DayStats::of(&history, at(30, 0).date_naive()), DayStats::default());
}

#[test]
fn formats_durations() {
    assert_eq!(format_duration(Duration::from_secs(5)), "00:05");
    assert_eq!(format_duration(Duration::from_secs(725)), "12:05");
    assert_eq!(format_duration(Duration::from_secs(3725)), "1:02:05");
}

#[test]
fn extracts_number_for_redial() {
    assert_eq!(number_of("E.Muster (1014)"), "1014");
    assert_eq!(number_of("1027"), "1027");
    assert_eq!(number_of("Odd ) ( name"), "Odd ) ( name");
}
