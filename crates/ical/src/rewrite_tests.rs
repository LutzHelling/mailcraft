// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
use mailcraft_model::{Event, Freq, Origin, Recurrence};
use mailcraft_time::{Date, DateTime};

use crate::{EventRemoval, EventUpdate, RewriteError, WriteOptions, copy_series_resource, rewrite_resource};

const RAW: &str = "BEGIN:VCALENDAR\r\n\
VERSION:2.0\r\n\
X-CALENDAR-EXTENSION:preserve\r\n\
BEGIN:VEVENT\r\n\
UID:one@example.org\r\n\
DTSTAMP:20261001T000000Z\r\n\
DTSTART:20261102T100000Z\r\n\
DTEND:20261102T110000Z\r\n\
SUMMARY:Original\r\n\
X-VENDOR-PROPERTY:preserve\r\n\
ATTENDEE;CN=Owner;X-EXTRA=preserve:mailto:owner@example.org\r\n\
BEGIN:VALARM\r\n\
ACTION:DISPLAY\r\n\
DESCRIPTION:Reminder\r\n\
TRIGGER:-PT10M\r\n\
X-VENDOR-ALARM:preserve\r\n\
END:VALARM\r\n\
END:VEVENT\r\n\
BEGIN:VEVENT\r\n\
UID:two@example.org\r\n\
DTSTART:20261103T100000Z\r\n\
DTEND:20261103T110000Z\r\n\
SUMMARY:Other\r\n\
END:VEVENT\r\n\
BEGIN:VTODO\r\n\
UID:task@example.org\r\n\
SUMMARY:Keep this task\r\n\
END:VTODO\r\n\
END:VCALENDAR\r\n";

fn event(uid: &str, title: &str) -> Event {
    let date = Date::new(2026, 11, 2).unwrap();
    Event {
        uid: uid.to_string(),
        title: title.to_string(),
        start: DateTime::new(date, 10, 0, 0).unwrap(),
        end: DateTime::new(date, 11, 0, 0).unwrap(),
        origin: Origin { id: "https://dav.example.org/cal/work/a.ics".into(), change_key: "\"1\"".into(), account: 1, ..Default::default() },
        ..Default::default()
    }
}

fn options() -> WriteOptions {
    WriteOptions { method: String::new(), now: 1_798_905_600 }
}

fn series() -> Event {
    Event { recurrence: Some(Recurrence::every(Freq::Weekly)), ..event("series@example.org", "Standup") }
}

#[test]
fn copying_a_series_keeps_the_complete_ics_resource_verbatim() {
    let raw = "BEGIN:VCALENDAR\r\n\
VERSION:2.0\r\n\
X-CALENDAR-EXTENSION:preserve\r\n\
BEGIN:VEVENT\r\n\
UID:series@example.org\r\n\
DTSTART:20261102T100000Z\r\n\
DTEND:20261102T110000Z\r\n\
RRULE:FREQ=WEEKLY;COUNT=4\r\n\
EXDATE:20261116T100000Z\r\n\
SUMMARY:Standup\r\n\
X-VENDOR-PROPERTY:preserve\r\n\
END:VEVENT\r\n\
BEGIN:VEVENT\r\n\
UID:series@example.org\r\n\
RECURRENCE-ID:20261109T100000Z\r\n\
DTSTART:20261109T120000Z\r\n\
DTEND:20261109T130000Z\r\n\
SUMMARY:Moved occurrence\r\n\
X-EXCEPTION-PROPERTY:preserve\r\n\
END:VEVENT\r\n\
END:VCALENDAR\r\n";

    assert_eq!(copy_series_resource(raw, &series()), Ok(raw.to_string()));
}

#[test]
fn copying_a_series_refuses_other_events_and_malformed_series() {
    let event = series();
    let raw = "BEGIN:VCALENDAR\r\n\
BEGIN:VEVENT\r\nUID:series@example.org\r\nRRULE:FREQ=WEEKLY\r\nEND:VEVENT\r\n\
BEGIN:VEVENT\r\nUID:other@example.org\r\nEND:VEVENT\r\n\
END:VCALENDAR\r\n";
    assert_eq!(copy_series_resource(raw, &event), Err(RewriteError::Ambiguous));

    let no_recurrence = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:series@example.org\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    assert_eq!(copy_series_resource(no_recurrence, &event), Err(RewriteError::Invalid));
}

#[test]
fn an_edit_changes_only_modeled_properties_and_keeps_other_components() {
    let before = event("one@example.org", "Original");
    let mut after = before.clone();
    after.title = "Updated".into();
    after.reminder_minutes = Some(15);
    let rewritten = rewrite_resource(RAW, &[EventUpdate { before: &before, after: &after }], &[], &options(), None).unwrap().unwrap();

    assert!(rewritten.contains("SUMMARY:Updated"));
    assert!(!rewritten.contains("SUMMARY:Original"));
    assert!(rewritten.contains("X-VENDOR-PROPERTY:preserve"));
    assert!(rewritten.contains("ATTENDEE;CN=Owner;X-EXTRA=preserve:mailto:owner@example.org"));
    assert!(rewritten.contains("TRIGGER:-PT15M"));
    assert!(rewritten.contains("X-VENDOR-ALARM:preserve"));
    assert!(rewritten.contains("UID:two@example.org"));
    assert!(rewritten.contains("SUMMARY:Keep this task"));
    assert!(rewritten.contains("X-CALENDAR-EXTENSION:preserve"));
}

#[test]
fn deleting_an_event_keeps_other_events_and_tasks_in_the_resource() {
    let event = event("one@example.org", "Original");
    let rewritten = rewrite_resource(RAW, &[], &[EventRemoval { event: &event, series: false }], &options(), None).unwrap().unwrap();

    assert!(!rewritten.contains("UID:one@example.org"));
    assert!(rewritten.contains("UID:two@example.org"));
    assert!(rewritten.contains("UID:task@example.org"));
}

#[test]
fn deleting_the_last_event_allows_the_resource_to_be_deleted() {
    let event = event("one@example.org", "Original");
    let only_event = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:one@example.org\r\nSUMMARY:Original\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    assert_eq!(rewrite_resource(only_event, &[], &[EventRemoval { event: &event, series: false }], &options(), None).unwrap(), None);
}

#[test]
fn an_ambiguous_event_is_not_rewritten() {
    let before = event("one@example.org", "Original");
    let duplicate = RAW.replace("UID:two@example.org", "UID:one@example.org");
    let mut after = before.clone();
    after.title = "Updated".into();
    assert_eq!(rewrite_resource(&duplicate, &[EventUpdate { before: &before, after: &after }], &[], &options(), None), Err(RewriteError::Ambiguous));
}
