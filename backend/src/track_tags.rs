//! Open Engine Lib's own fields of a track, kept in its comment (Engine's `Track.comment`),
//! as Mixed In Key keeps the key and energy there. Each field is an item of its own:
//!
//! ```text
//! item   = "{OEL " key ":" value [ "@" date ] "}"
//! key    = "energy" | "pos" | "vocal"
//! value  = 1*2DIGIT                          ; energy: 1 … 20
//!        | "warm" | "build" | "peak" | "close" ; pos
//!        | "yes" | "no"                      ; vocal
//! date   = 6DIGIT                            ; YYMMDD, the UTC day the field last changed
//! ```
//!
//! e.g. `{OEL energy:6@261216} {OEL pos:peak@261210} {OEL vocal:yes} Purchased at
//! Beatport.com`. Everything outside the items is someone else's and is never read or
//! changed. Keys and values are read in any case. An item whose key is not one of these
//! (a field of a later version) is kept as it is. An item of one of these keys with a value
//! or date that is not valid, or a second item of a key, is *broken*: it does not count, and
//! the next write of that key replaces it.
//!
//! Written, keys and values are in lower case. A field's item is replaced where it is; a
//! new one goes after the last item there is, or in front of the comment if there is none
//! (with a space between); a field that is cleared has its item taken out (with a space
//! next to it). A field that gets another value is dated with the day of the change; one
//! that keeps its value keeps its date.

use std::ops::Range;

use open_engine_api::ENERGY_MAX;

/// Where in a set a track belongs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetPosition {
    Warmup,
    Build,
    Peak,
    Closer,
}

impl SetPosition {
    /// The value written for it.
    pub fn word(self) -> &'static str {
        match self {
            SetPosition::Warmup => "warm",
            SetPosition::Build => "build",
            SetPosition::Peak => "peak",
            SetPosition::Closer => "close",
        }
    }

    fn from_word(word: &str) -> Option<Self> {
        Some(match word {
            "warm" => SetPosition::Warmup,
            "build" => SetPosition::Build,
            "peak" => SetPosition::Peak,
            "close" => SetPosition::Closer,
            _ => return None,
        })
    }
}

/// A field's value and the day it last changed, if the item says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Field<T> {
    pub value: T,
    pub changed: Option<Date>,
}

/// A day, as items write it (`YYMMDD`, the years 2000 to 2099).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Date {
    pub year: u16,
    pub month: u8,
    pub day: u8,
}

impl Date {
    /// `YYMMDD`, as in an item.
    fn parse(text: &str) -> Option<Self> {
        if text.len() != 6 || !text.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let number = |range: Range<usize>| text[range].parse::<u8>().ok();
        let date = Date {
            year: 2000 + u16::from(number(0..2)?),
            month: number(2..4)?,
            day: number(4..6)?,
        };
        ((1..=12).contains(&date.month) && (1..=31).contains(&date.day)).then_some(date)
    }

    /// From `YYYY-MM-DD` (what SQLite's `date('now')` gives).
    pub fn from_iso(text: &str) -> Option<Self> {
        let mut parts = text.trim().splitn(3, '-');
        let year: u16 = parts.next()?.parse().ok()?;
        let compact = format!(
            "{:02}{}{}",
            year.checked_sub(2000).filter(|year| *year < 100)?,
            parts.next()?,
            parts.next()?
        );
        Self::parse(&compact)
    }

    /// `YYYY-MM-DD`.
    pub fn iso(self) -> String {
        format!("{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }

    fn compact(self) -> String {
        format!("{:02}{:02}{:02}", self.year - 2000, self.month, self.day)
    }
}

/// The fields. `None` is a field that is not set.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TrackTags {
    /// 1 to `ENERGY_MAX`.
    pub energy: Option<Field<u8>>,
    pub position: Option<Field<SetPosition>>,
    /// `true` for a vocal track, `false` for an instrumental one.
    pub vocal: Option<Field<bool>>,
}

/// What a comment has.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Read {
    pub tags: TrackTags,
    /// It has an item of one of the keys that does not count (see the module).
    pub broken: bool,
}

/// A change of the fields: `None` leaves a field as it is, `Some(None)` clears it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TagEdit {
    pub energy: Option<Option<u8>>,
    pub position: Option<Option<SetPosition>>,
    pub vocal: Option<Option<bool>>,
}

impl TagEdit {
    /// The fields after the change made on `today`: a field that gets another value is dated
    /// `today`, one that keeps its value keeps its date. An energy outside 1 to `ENERGY_MAX`
    /// is an error.
    pub fn apply(&self, tags: TrackTags, today: Date) -> Result<TrackTags, String> {
        if let Some(Some(energy)) = self.energy
            && !(1..=ENERGY_MAX).contains(&energy)
        {
            return Err(format!("energy {energy} is not from 1 to {ENERGY_MAX}"));
        }
        Ok(TrackTags {
            energy: change(tags.energy, self.energy, today),
            position: change(tags.position, self.position, today),
            vocal: change(tags.vocal, self.vocal, today),
        })
    }
}

fn change<T: PartialEq + Copy>(
    field: Option<Field<T>>,
    edit: Option<Option<T>>,
    today: Date,
) -> Option<Field<T>> {
    match edit {
        None => field,
        Some(None) => None,
        Some(Some(value)) => match field {
            Some(field) if field.value == value => Some(field),
            _ => Some(Field {
                value,
                changed: Some(today),
            }),
        },
    }
}

/// The keys, in the order new items are written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Key {
    Energy,
    Position,
    Vocal,
}

const KEYS: [Key; 3] = [Key::Energy, Key::Position, Key::Vocal];

impl Key {
    fn word(self) -> &'static str {
        match self {
            Key::Energy => "energy",
            Key::Position => "pos",
            Key::Vocal => "vocal",
        }
    }
}

const OPEN: &str = "{OEL ";

/// An item found in a comment.
struct Item {
    /// From its `{` to its `}`, inclusive.
    range: Range<usize>,
    /// `None` for a key of another version.
    key: Option<Key>,
    /// What it says, if it is valid.
    value: Option<Value>,
}

#[derive(Clone, Copy)]
enum Value {
    Energy(Field<u8>),
    Position(Field<SetPosition>),
    Vocal(Field<bool>),
}

/// The items of `comment`, in order.
fn items(comment: &str) -> Vec<Item> {
    let upper = comment.to_ascii_uppercase();
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(offset) = upper[from..].find(OPEN) {
        let start = from + offset;
        let inner_start = start + OPEN.len();
        let Some(length) = comment[inner_start..].find('}') else {
            break;
        };
        let inner = &comment[inner_start..inner_start + length];
        let (key, value) = parse_item(inner);
        found.push(Item {
            range: start..inner_start + length + 1,
            key,
            value,
        });
        from = inner_start + length + 1;
    }
    found
}

/// The key of an item and, if the item is valid, what it says.
fn parse_item(inner: &str) -> (Option<Key>, Option<Value>) {
    let inner = inner.trim().to_ascii_lowercase();
    let Some((key, rest)) = inner.split_once(':') else {
        return (None, None);
    };
    let key = match key.trim() {
        "energy" => Key::Energy,
        "pos" => Key::Position,
        "vocal" => Key::Vocal,
        _ => return (None, None),
    };
    let (value, changed) = match rest.split_once('@') {
        Some((value, date)) => match Date::parse(date) {
            Some(date) => (value, Some(date)),
            None => return (Some(key), None),
        },
        None => (rest, None),
    };
    let value = match key {
        Key::Energy => (value.len() <= 2 && value.bytes().all(|b| b.is_ascii_digit()))
            .then(|| value.parse::<u8>().ok())
            .flatten()
            .filter(|energy| (1..=ENERGY_MAX).contains(energy))
            .map(|value| Value::Energy(Field { value, changed })),
        Key::Position => {
            SetPosition::from_word(value).map(|value| Value::Position(Field { value, changed }))
        }
        Key::Vocal => match value {
            "yes" => Some(true),
            "no" => Some(false),
            _ => None,
        }
        .map(|value| Value::Vocal(Field { value, changed })),
    };
    (Some(key), value)
}

/// The fields of `comment`.
pub fn read(comment: &str) -> Read {
    let mut read = Read::default();
    let mut seen: Vec<Key> = Vec::new();
    for item in items(comment) {
        let Some(key) = item.key else {
            continue;
        };
        if seen.contains(&key) {
            read.broken = true;
            continue;
        }
        seen.push(key);
        match item.value {
            Some(Value::Energy(field)) => read.tags.energy = Some(field),
            Some(Value::Position(field)) => read.tags.position = Some(field),
            Some(Value::Vocal(field)) => read.tags.vocal = Some(field),
            None => read.broken = true,
        }
    }
    read
}

/// The item for a key's field, or `None` if it is not set.
fn format_item(key: Key, tags: &TrackTags) -> Option<String> {
    fn item<T>(key: Key, field: &Option<Field<T>>, word: impl Fn(&T) -> String) -> Option<String> {
        field.as_ref().map(|field| {
            let date = field
                .changed
                .map(|date| format!("@{}", date.compact()))
                .unwrap_or_default();
            format!("{OPEN}{}:{}{date}}}", key.word(), word(&field.value))
        })
    }
    match key {
        Key::Energy => item(key, &tags.energy, |energy| energy.to_string()),
        Key::Position => item(key, &tags.position, |position| position.word().to_owned()),
        Key::Vocal => item(key, &tags.vocal, |vocal| {
            if *vocal { "yes" } else { "no" }.to_owned()
        }),
    }
}

/// `comment` with its fields set to `tags` (see the module for where items go). Items of
/// other keys and the rest of the comment stay as they are; a comment that already says
/// `tags` comes back unchanged.
pub fn write(comment: &str, tags: &TrackTags) -> String {
    // First the items there are: the first of a key gets its field (or goes), the others
    // of the key go.
    let found = items(comment);
    let mut edits: Vec<(Range<usize>, Option<String>)> = Vec::new();
    let mut missing = Vec::new();
    for key in KEYS {
        let new = format_item(key, tags);
        let mut of_key = found.iter().filter(|item| item.key == Some(key));
        match of_key.next() {
            Some(first) => {
                if new.as_deref() != Some(&comment[first.range.clone()]) {
                    edits.push((first.range.clone(), new));
                }
            }
            None => missing.extend(new),
        }
        edits.extend(of_key.map(|item| (item.range.clone(), None)));
    }
    edits.sort_by_key(|(range, _)| std::cmp::Reverse(range.start));
    let mut text = comment.to_owned();
    for (range, new) in edits {
        match new {
            Some(new) => text.replace_range(range, &new),
            None => {
                // The space next to it goes with it.
                let mut range = range;
                if text[range.end..].starts_with(' ') {
                    range.end += 1;
                } else if text[..range.start].ends_with(' ') {
                    range.start -= 1;
                }
                text.replace_range(range, "");
            }
        }
    }
    // Then the new ones: after the last item, or in front.
    if missing.is_empty() {
        return text;
    }
    let new = missing.join(" ");
    match items(&text).last() {
        Some(last) => {
            let end = last.range.end;
            format!("{} {new}{}", &text[..end], &text[end..])
        }
        None if text.is_empty() => new,
        None => format!("{new} {text}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: Date = Date {
        year: 2026,
        month: 12,
        day: 16,
    };
    const LATER: Date = Date {
        year: 2026,
        month: 12,
        day: 20,
    };

    fn field<T>(value: T, changed: Option<Date>) -> Option<Field<T>> {
        Some(Field { value, changed })
    }

    #[test]
    fn reads_the_items_wherever_they_are() {
        let read =
            read("Purchased {OEL energy:6@261216} at Beatport.com {oel POS:Peak} {OEL vocal:yes}");
        assert_eq!(
            read.tags,
            TrackTags {
                energy: field(6, Some(DAY)),
                position: field(SetPosition::Peak, None),
                vocal: field(true, None),
            }
        );
        assert!(!read.broken);
        let read = super::read("{OEL vocal:no@261220} {OEL pos:warm}").tags;
        assert_eq!(read.vocal, field(false, Some(LATER)));
        assert_eq!(read.position, field(SetPosition::Warmup, None));
        assert_eq!(read.energy, None);
        assert_eq!(
            super::read("{OEL pos:close}").tags.position,
            field(SetPosition::Closer, None)
        );
        assert_eq!(
            super::read("{OEL pos:build}").tags.position,
            field(SetPosition::Build, None)
        );
    }

    #[test]
    fn what_is_not_an_item_is_not_read() {
        for comment in [
            "",
            "E6",
            "8A - Energy 6",
            "{remix} by DJ X",
            "{OELX energy:6}",
            "{OEL energy:6",
            // A key of a later version.
            "{OEL mood:dark}",
            "{OEL something}",
        ] {
            assert_eq!(read(comment), Read::default(), "{comment:?}");
        }
    }

    #[test]
    fn an_item_that_breaks_the_grammar_does_not_count() {
        for comment in [
            "{OEL energy:21}",
            "{OEL energy:0}",
            "{OEL energy:+6}",
            "{OEL energy:006}",
            "{OEL energy:}",
            "{OEL pos:middle}",
            "{OEL vocal:maybe}",
            "{OEL energy:6@2612}",
            "{OEL energy:6@261316}",
            "{OEL energy:6@261200}",
            "{OEL energy:6@}",
        ] {
            let read = read(comment);
            assert!(read.broken, "{comment:?}");
            assert_eq!(read.tags, TrackTags::default(), "{comment:?}");
        }
        // A second one of a key does not count; the first does.
        let read = read("{OEL energy:6} {OEL energy:7}");
        assert!(read.broken);
        assert_eq!(read.tags.energy, field(6, None));
    }

    #[test]
    fn writes_in_place_after_the_items_or_in_front() {
        let tags = TrackTags {
            energy: field(6, Some(DAY)),
            position: field(SetPosition::Peak, Some(LATER)),
            vocal: field(true, None),
        };
        assert_eq!(
            write("", &tags),
            "{OEL energy:6@261216} {OEL pos:peak@261220} {OEL vocal:yes}"
        );
        assert_eq!(
            write("Purchased at Beatport.com", &tags),
            "{OEL energy:6@261216} {OEL pos:peak@261220} {OEL vocal:yes} Purchased at Beatport.com"
        );
        // In place; the new ones after the last item; the rest untouched.
        assert_eq!(
            write("8A - Energy 6 {OEL pos:build} (edit)", &tags),
            "8A - Energy 6 {OEL pos:peak@261220} {OEL energy:6@261216} {OEL vocal:yes} (edit)"
        );
        // A broken one and a second one of a key are replaced; a later version's key stays.
        assert_eq!(
            write("{OEL energy:21} {OEL mood:dark} {OEL energy:3} x", &tags),
            "{OEL energy:6@261216} {OEL mood:dark} {OEL pos:peak@261220} {OEL vocal:yes} x"
        );
        // What is cleared goes, with the space next to it.
        let none = TrackTags::default();
        assert_eq!(write("{OEL energy:6} Purchased", &none), "Purchased");
        assert_eq!(write("Purchased {OEL energy:6}", &none), "Purchased");
        assert_eq!(
            write("{OEL energy:6} {OEL pos:peak} {OEL vocal:no}", &none),
            ""
        );
        assert_eq!(write("Purchased", &none), "Purchased");
        assert_eq!(write("{OEL mood:dark} x", &none), "{OEL mood:dark} x");
        // An item in another case is written the usual way.
        let as_written = "x {oel ENERGY:6@261216} y";
        assert_eq!(
            write(
                as_written,
                &TrackTags {
                    energy: field(6, Some(DAY)),
                    ..TrackTags::default()
                }
            ),
            "x {OEL energy:6@261216} y"
        );
    }

    #[test]
    fn what_is_written_is_read_back() {
        for energy in [None, Some(1), Some(10), Some(ENERGY_MAX)] {
            for position in [
                None,
                Some(SetPosition::Warmup),
                Some(SetPosition::Build),
                Some(SetPosition::Peak),
                Some(SetPosition::Closer),
            ] {
                for vocal in [None, Some(true), Some(false)] {
                    for date in [None, Some(DAY)] {
                        let tags = TrackTags {
                            energy: energy.map(|value| Field {
                                value,
                                changed: date,
                            }),
                            position: position.map(|value| Field {
                                value,
                                changed: date,
                            }),
                            vocal: vocal.map(|value| Field {
                                value,
                                changed: date,
                            }),
                        };
                        let comment = write("note", &tags);
                        assert_eq!(
                            read(&comment),
                            Read {
                                tags,
                                broken: false
                            },
                            "{comment:?}"
                        );
                        assert_eq!(write(&comment, &tags), comment);
                        assert_eq!(write(&comment, &TrackTags::default()), "note");
                    }
                }
            }
        }
    }

    #[test]
    fn an_edit_dates_what_it_changes_and_keeps_the_rest() {
        let before = TrackTags {
            energy: field(4, Some(DAY)),
            position: field(SetPosition::Build, Some(DAY)),
            vocal: field(true, None),
        };
        let edit = TagEdit {
            energy: Some(Some(8)),
            position: Some(Some(SetPosition::Build)),
            vocal: Some(None),
        };
        assert_eq!(
            edit.apply(before, LATER).unwrap(),
            TrackTags {
                // Another value: dated today.
                energy: field(8, Some(LATER)),
                // The same value: its date stays.
                position: field(SetPosition::Build, Some(DAY)),
                // Cleared.
                vocal: None,
            }
        );
        // Not named: as it was.
        assert_eq!(TagEdit::default().apply(before, LATER).unwrap(), before);
        let too_high = TagEdit {
            energy: Some(Some(21)),
            ..TagEdit::default()
        };
        assert!(too_high.apply(before, LATER).is_err());
    }

    #[test]
    fn dates_go_both_ways() {
        assert_eq!(Date::from_iso("2026-12-16"), Some(DAY));
        assert_eq!(DAY.iso(), "2026-12-16");
        assert_eq!(Date::from_iso("1999-12-16"), None);
        assert_eq!(Date::from_iso("2026-13-01"), None);
    }
}
