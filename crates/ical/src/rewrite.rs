// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Change modeled events in a CalDAV resource without discarding properties MailCraft does not
//! understand.

use std::collections::{BTreeMap, HashMap, HashSet};

use mailcraft_model::Event;
use mailcraft_time::Zone;

use crate::lines::{ContentLine, Lines, fold};
use crate::values::unescape_text;
use crate::{WriteOptions, write_in};

const MAX_LINES: usize = 100_000;
const MAX_DEPTH: usize = 64;

/// One event changed in a resource.
pub struct EventUpdate<'a> {
    pub before: &'a Event,
    pub after: &'a Event,
}

/// One event removed from a resource. Removing a series removes each of its components.
pub struct EventRemoval<'a> {
    pub event: &'a Event,
    pub series: bool,
}

/// Why a CalDAV resource could not safely be rewritten.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RewriteError {
    Invalid,
    Missing,
    Ambiguous,
    TooLarge,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct EventKey {
    uid: String,
    recurrence_id: Option<String>,
}

#[derive(Clone)]
struct Block {
    name: String,
    start: usize,
    end: usize,
}

/// Rewrites only the event properties changed between `before` and `after`, preserving
/// unrecognized properties and other components of the resource. `None` means no event or task
/// remains in the resource, so the caller may delete it instead.
pub fn rewrite_resource(
    raw: &str,
    updates: &[EventUpdate<'_>],
    removals: &[EventRemoval<'_>],
    options: &WriteOptions,
    zone: Option<Zone>,
) -> Result<Option<String>, RewriteError> {
    if raw.len() > mailcraft_model::dav_down::MAX_RAW {
        return Err(RewriteError::TooLarge);
    }
    let lines: Vec<String> = Lines::new(raw).collect();
    if lines.len() > MAX_LINES
        || !lines.first().is_some_and(|line| is_component_line(line, "BEGIN", "VCALENDAR"))
        || !lines.last().is_some_and(|line| is_component_line(line, "END", "VCALENDAR"))
    {
        return Err(RewriteError::Invalid);
    }
    let components = children(&lines, "VCALENDAR")?;
    let mut removed = HashSet::new();
    for removal in removals {
        let key = event_key(removal.event)?;
        let matching: Vec<&Block> = components
            .iter()
            .filter(|component| {
                component.name == "VEVENT"
                    && component_key(&lines, (*component).clone())
                        .is_ok_and(|identity| if removal.series { identity.uid == key.uid } else { identity == key })
            })
            .collect();
        if key.uid.is_empty() && matching.len() > 1 {
            return Err(RewriteError::Ambiguous);
        }
        for component in matching {
            removed.insert(component.start);
        }
    }

    let mut replacements = HashMap::new();
    let mut used = HashSet::new();
    let mut new_zones: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for update in updates {
        let key = event_key(update.before)?;
        let matching: Vec<Block> = components
            .iter()
            .filter(|component| component.name == "VEVENT" && component_key(&lines, (*component).clone()).is_ok_and(|found| found == key))
            .cloned()
            .collect();
        if matching.is_empty() {
            return Err(RewriteError::Missing);
        }
        if matching.len() != 1 || !used.insert(matching[0].start) || removed.contains(&matching[0].start) {
            return Err(RewriteError::Ambiguous);
        }
        let generated = write_event(update.after, &key.uid, options, zone);
        let generated_blocks = children(&generated, "VCALENDAR")?;
        let Some(event_block) = generated_blocks.iter().find(|block| block.name == "VEVENT") else {
            return Err(RewriteError::Invalid);
        };
        for block in generated_blocks.iter().filter(|block| block.name == "VTIMEZONE") {
            let zone = generated.get(block.start..=block.end).ok_or(RewriteError::Invalid)?.to_vec();
            if let Some(tzid) = timezone_id(&zone) {
                new_zones.entry(tzid).or_insert(zone);
            }
        }
        let original = lines.get(matching[0].start..=matching[0].end).ok_or(RewriteError::Invalid)?;
        let replacement = merge_component(
            original,
            generated.get(event_block.start..=event_block.end).ok_or(RewriteError::Invalid)?,
            &managed_properties(update.before, update.after),
            update.before.reminder_minutes != update.after.reminder_minutes,
        )?;
        replacements.insert(matching[0].start, replacement);
    }

    let mut output = Vec::with_capacity(lines.len());
    let mut index = 0;
    let mut seen_zones: HashSet<String> = components
        .iter()
        .filter(|component| component.name == "VTIMEZONE")
        .filter_map(|component| lines.get(component.start..=component.end).and_then(timezone_id))
        .collect();
    let mut inserted_new_zones = false;
    while index < lines.len() {
        if index > 0 && index + 1 < lines.len() {
            if let Some(component) = components.iter().find(|component| component.start == index) {
                if component.name == "VTIMEZONE" {
                    let old_zone = lines.get(component.start..=component.end).ok_or(RewriteError::Invalid)?;
                    if let Some(tzid) = timezone_id(old_zone) {
                        seen_zones.insert(tzid);
                    }
                }
                if component.name == "VEVENT" && !inserted_new_zones {
                    for (tzid, new_zone) in &new_zones {
                        if !seen_zones.contains(tzid) {
                            output.extend(new_zone.iter().cloned());
                            seen_zones.insert(tzid.clone());
                        }
                    }
                    inserted_new_zones = true;
                }
                if removed.contains(&component.start) {
                    index = component.end.saturating_add(1);
                    continue;
                }
                if let Some(replacement) = replacements.get(&component.start) {
                    output.extend(replacement.iter().cloned());
                } else {
                    output.extend(lines.get(component.start..=component.end).ok_or(RewriteError::Invalid)?.iter().cloned());
                }
                index = component.end.saturating_add(1);
                continue;
            }
        }
        output.push(lines.get(index).cloned().ok_or(RewriteError::Invalid)?);
        index += 1;
    }
    if !inserted_new_zones {
        if let Some(end) = output.len().checked_sub(1) {
            let mut insertion = end;
            for (tzid, new_zone) in &new_zones {
                if !seen_zones.contains(tzid) {
                    output.splice(insertion..insertion, new_zone.iter().cloned());
                    insertion = insertion.saturating_add(new_zone.len());
                    seen_zones.insert(tzid.clone());
                }
            }
        }
    }
    if children(&output, "VCALENDAR")?.iter().all(|component| component.name == "VTIMEZONE") {
        return Ok(None);
    }
    let mut text = String::new();
    for line in output {
        fold(&mut text, &line);
    }
    if text.len() > mailcraft_model::dav_down::MAX_RAW {
        return Err(RewriteError::TooLarge);
    }
    Ok(Some(text))
}

/// Returns a complete CalDAV resource containing only `event`'s recurring series.
///
/// The resource is kept byte-for-byte: moved occurrences, skipped dates, alarms, and properties
/// MailCraft does not model must all arrive in the destination calendar together.
pub fn copy_series_resource(raw: &str, event: &Event) -> Result<String, RewriteError> {
    if raw.len() > mailcraft_model::dav_down::MAX_RAW {
        return Err(RewriteError::TooLarge);
    }
    let lines: Vec<String> = Lines::new(raw).collect();
    if lines.len() > MAX_LINES
        || !lines.first().is_some_and(|line| is_component_line(line, "BEGIN", "VCALENDAR"))
        || !lines.last().is_some_and(|line| is_component_line(line, "END", "VCALENDAR"))
    {
        return Err(RewriteError::Invalid);
    }
    let components = children(&lines, "VCALENDAR")?;
    let master = event_key(event)?;
    if event.recurrence.is_none() || master.uid.is_empty() || master.recurrence_id.is_some() {
        return Err(RewriteError::Invalid);
    }

    let mut keys = HashSet::new();
    let mut found_master = false;
    for component in components {
        match component.name.as_str() {
            "VEVENT" => {
                let key = component_key(&lines, component.clone())?;
                if key.uid != master.uid || !keys.insert(key.clone()) {
                    return Err(RewriteError::Ambiguous);
                }
                if key.recurrence_id.is_none() {
                    if found_master {
                        return Err(RewriteError::Ambiguous);
                    }
                    found_master = true;
                    let has_recurrence = lines
                        .get(component.start.saturating_add(1)..component.end)
                        .ok_or(RewriteError::Invalid)?
                        .iter()
                        .filter_map(|line| ContentLine::parse(line))
                        .any(|property| matches!(property.name.as_str(), "RRULE" | "RDATE"));
                    if !has_recurrence {
                        return Err(RewriteError::Invalid);
                    }
                }
            }
            "VTIMEZONE" => {}
            _ => return Err(RewriteError::Ambiguous),
        }
    }
    if !found_master {
        return Err(RewriteError::Missing);
    }
    Ok(raw.to_string())
}

fn write_event(event: &Event, uid: &str, options: &WriteOptions, zone: Option<Zone>) -> Vec<String> {
    let mut event = event.clone();
    event.uid = uid.to_string();
    Lines::new(&write_in(&[&event], &[], options, zone)).collect()
}

fn event_key(event: &Event) -> Result<EventKey, RewriteError> {
    if event.origin.id.contains('#') {
        let (uid, recurrence_id) = event.uid.split_once('#').ok_or(RewriteError::Invalid)?;
        if uid.is_empty() || recurrence_id.is_empty() {
            return Err(RewriteError::Invalid);
        }
        Ok(EventKey { uid: uid.to_string(), recurrence_id: Some(recurrence_id.to_string()) })
    } else {
        Ok(EventKey { uid: event.uid.clone(), recurrence_id: None })
    }
}

fn component_key(lines: &[String], component: Block) -> Result<EventKey, RewriteError> {
    let mut uid = None;
    let mut recurrence_id = None;
    for line in lines.get(component.start.saturating_add(1)..component.end).ok_or(RewriteError::Invalid)? {
        let Some(property) = ContentLine::parse(line) else { continue };
        match property.name.as_str() {
            "UID" if uid.is_none() => uid = Some(unescape_text(&property.value).trim().to_string()),
            "RECURRENCE-ID" if recurrence_id.is_none() => recurrence_id = Some(property.value.trim().to_string()),
            _ => {}
        }
    }
    Ok(EventKey { uid: uid.unwrap_or_default(), recurrence_id })
}

fn children(lines: &[String], root: &str) -> Result<Vec<Block>, RewriteError> {
    if lines.len() < 2 || !is_component_line(lines.first().ok_or(RewriteError::Invalid)?, "BEGIN", root) {
        return Err(RewriteError::Invalid);
    }
    let mut stack = vec![root.to_ascii_uppercase()];
    let mut child_start = None;
    let mut blocks = Vec::new();
    for (index, line) in lines.iter().enumerate().skip(1).take(lines.len().saturating_sub(2)) {
        if let Some(name) = component_name(line, "BEGIN") {
            if stack.len() >= MAX_DEPTH {
                return Err(RewriteError::Invalid);
            }
            if stack.len() == 1 {
                child_start = Some(index);
            }
            stack.push(name.to_ascii_uppercase());
        } else if let Some(name) = component_name(line, "END") {
            if stack.last().is_none_or(|open| !open.eq_ignore_ascii_case(&name)) {
                return Err(RewriteError::Invalid);
            }
            stack.pop();
            if stack.len() == 1 {
                let start = child_start.take().ok_or(RewriteError::Invalid)?;
                blocks.push(Block { name: name.to_ascii_uppercase(), start, end: index });
            }
        }
    }
    if stack.len() != 1 || !is_component_line(lines.last().ok_or(RewriteError::Invalid)?, "END", root) {
        return Err(RewriteError::Invalid);
    }
    Ok(blocks)
}

fn component_name(line: &str, property: &str) -> Option<String> {
    let parsed = ContentLine::parse(line)?;
    parsed.name.eq_ignore_ascii_case(property).then(|| parsed.value.trim().to_string())
}

fn is_component_line(line: &str, property: &str, component: &str) -> bool {
    component_name(line, property).is_some_and(|name| name.eq_ignore_ascii_case(component))
}

fn timezone_id(lines: &[String]) -> Option<String> {
    lines.iter().find_map(|line| {
        let property = ContentLine::parse(line)?;
        (property.name == "TZID").then(|| property.value.trim().to_string())
    })
}

fn managed_properties(before: &Event, after: &Event) -> HashSet<&'static str> {
    let mut managed = HashSet::from(["DTSTAMP"]);
    if (before.start, before.end, before.all_day, &before.start_zone, &before.end_zone)
        != (after.start, after.end, after.all_day, &after.start_zone, &after.end_zone)
    {
        managed.extend(["DTSTART", "DTEND", "DURATION"]);
    }
    if before.all_day != after.all_day {
        managed.insert("X-MICROSOFT-CDO-ALLDAYEVENT");
    }
    if before.recurrence != after.recurrence || before.exceptions != after.exceptions || before.start != after.start {
        managed.extend(["RRULE", "EXDATE"]);
    }
    if before.title != after.title {
        managed.insert("SUMMARY");
    }
    if before.location != after.location {
        managed.insert("LOCATION");
    }
    if before.description != after.description {
        managed.insert("DESCRIPTION");
    }
    if before.categories != after.categories {
        managed.insert("CATEGORIES");
    }
    if before.private != after.private {
        managed.insert("CLASS");
    }
    if before.cancelled != after.cancelled {
        managed.insert("STATUS");
    }
    if before.show_as != after.show_as {
        managed.extend(["TRANSP", "X-MICROSOFT-CDO-BUSYSTATUS"]);
    }
    if before.importance != after.importance {
        managed.insert("PRIORITY");
    }
    if before.response_options.allow_proposals != after.response_options.allow_proposals {
        managed.insert("X-MICROSOFT-DISALLOW-COUNTER");
    }
    if before.online != after.online {
        managed.extend(["CONFERENCE", "X-MICROSOFT-SKYPETEAMSMEETINGURL"]);
    }
    if before.organizer != after.organizer {
        managed.insert("ORGANIZER");
    }
    if before.attendees != after.attendees || before.response_options.request_responses != after.response_options.request_responses {
        managed.insert("ATTENDEE");
    }
    managed
}

fn merge_component(
    original: &[String],
    generated: &[String],
    managed: &HashSet<&'static str>,
    alarms_changed: bool,
) -> Result<Vec<String>, RewriteError> {
    let old_name = component_name(original.first().ok_or(RewriteError::Invalid)?, "BEGIN").ok_or(RewriteError::Invalid)?;
    if !component_name(original.last().ok_or(RewriteError::Invalid)?, "END").is_some_and(|name| name.eq_ignore_ascii_case(&old_name)) {
        return Err(RewriteError::Invalid);
    }
    let old_children = children(original, &old_name)?;
    let new_children = children(generated, &old_name)?;
    let new_alarms: Vec<Vec<String>> = new_children
        .iter()
        .filter(|block| block.name == "VALARM")
        .map(|block| generated.get(block.start..=block.end).map(<[String]>::to_vec).ok_or(RewriteError::Invalid))
        .collect::<Result<_, _>>()?;
    let mut generated_properties: HashMap<String, Vec<String>> = HashMap::new();
    let mut property_order = Vec::new();
    let mut new_child_at = HashMap::new();
    for block in &new_children {
        new_child_at.insert(block.start, block.clone());
    }
    let mut index = 1;
    while index + 1 < generated.len() {
        if let Some(block) = new_child_at.get(&index) {
            index = block.end.saturating_add(1);
            continue;
        }
        let line = generated.get(index).ok_or(RewriteError::Invalid)?;
        let Some(property) = ContentLine::parse(line) else {
            index += 1;
            continue;
        };
        if managed.contains(property.name.as_str()) {
            if !generated_properties.contains_key(&property.name) {
                property_order.push(property.name.clone());
            }
            generated_properties.entry(property.name).or_default().push(line.clone());
        }
        index += 1;
    }
    let mut output = vec![original.first().cloned().ok_or(RewriteError::Invalid)?];
    let mut emitted = HashSet::new();
    let mut emitted_alarm = false;
    let mut child_at = HashMap::new();
    for block in &old_children {
        child_at.insert(block.start, block.clone());
    }
    let mut index = 1;
    while index + 1 < original.len() {
        if let Some(block) = child_at.get(&index).cloned() {
            if block.name == "VALARM" && alarms_changed {
                if !emitted_alarm {
                    if let Some(alarm) = new_alarms.first() {
                        output.extend(merge_alarm(original.get(block.start..=block.end).ok_or(RewriteError::Invalid)?, alarm)?);
                    }
                    emitted_alarm = true;
                }
                index = block.end.saturating_add(1);
                continue;
            }
            output.extend(original.get(block.start..=block.end).ok_or(RewriteError::Invalid)?.iter().cloned());
            index = block.end.saturating_add(1);
            continue;
        }
        let line = original.get(index).ok_or(RewriteError::Invalid)?;
        if let Some(property) = ContentLine::parse(line)
            && managed.contains(property.name.as_str())
        {
            if emitted.insert(property.name.clone()) {
                if let Some(lines) = generated_properties.get(&property.name) {
                    output.extend(lines.iter().cloned());
                }
            }
        } else {
            output.push(line.clone());
        }
        index += 1;
    }
    for name in property_order {
        if emitted.insert(name.clone())
            && let Some(lines) = generated_properties.get(&name)
        {
            output.extend(lines.iter().cloned());
        }
    }
    if alarms_changed && !emitted_alarm {
        if let Some(alarm) = new_alarms.first() {
            output.extend(alarm.iter().cloned());
        }
    }
    output.push(original.last().cloned().ok_or(RewriteError::Invalid)?);
    Ok(output)
}

fn merge_alarm(original: &[String], generated: &[String]) -> Result<Vec<String>, RewriteError> {
    let managed = HashSet::from(["ACTION", "DESCRIPTION", "TRIGGER"]);
    merge_component(original, generated, &managed, false)
}
