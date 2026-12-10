//! Sparse series use unsigned LEB128 integers, day deltas, and bit masks for
//! nonzero cells. The browser reads the same format without a library.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Serialize;

use super::data::{self, Data, Day, MessageDay};
use super::snapshot::{Channel, Person, observed_days};

fn integer(bytes: &mut Vec<u8>, mut value: u64) {
    while value >= 128 {
        bytes.push((value as u8 & 127) | 128);
        value >>= 7;
    }
    bytes.push(value as u8);
}

fn cells(bytes: &mut Vec<u8>, values: &[u64]) {
    let mask = values.iter().enumerate().fold(0, |mask, (index, &count)| {
        mask | (u64::from(count > 0) << index)
    });
    integer(bytes, mask);
    for &count in values.iter().filter(|&&count| count > 0) {
        integer(bytes, count);
    }
}

fn series<T>(
    start: Day,
    rows: impl IntoIterator<Item = (Day, T)>,
    mut row: impl FnMut(&mut Vec<u8>, T),
) -> String {
    let mut last = start;
    let mut bytes = Vec::new();
    for (day, value) in rows {
        integer(&mut bytes, (day - last) as u64);
        last = day;
        row(&mut bytes, value);
    }
    STANDARD.encode(bytes)
}

fn messages(start: Day, days: Option<&BTreeMap<Day, MessageDay>>) -> String {
    series(
        start,
        days.into_iter().flatten().map(|(&day, row)| (day, row)),
        |bytes, row| {
            let mut other = row.hours;
            let mut groups: Vec<_> = row
                .channels
                .iter()
                .map(|(&channel, hourly)| {
                    for (total, public) in other.iter_mut().zip(hourly) {
                        *total = total.saturating_sub(*public);
                    }
                    (channel, hourly)
                })
                .collect();
            if other.iter().any(|&n| n > 0) {
                groups.push((0, &other));
            }
            groups.sort_unstable_by_key(|(channel, _)| *channel);
            integer(bytes, groups.len() as u64);
            let mut last = 0;
            for (channel, hourly) in groups {
                integer(bytes, (channel - last) as u64);
                last = channel;
                cells(bytes, hourly);
            }
        },
    )
}

fn scalar<T: Copy>(
    start: Day,
    rows: Option<&BTreeMap<Day, T>>,
    encode: impl Fn(T) -> u64,
) -> String {
    series(
        start,
        rows.into_iter().flatten().map(|(&day, &row)| (day, row)),
        |bytes, row| {
            integer(bytes, encode(row));
        },
    )
}

fn zigzag(value: i64) -> u64 {
    ((value as u64) << 1) ^ ((value >> 63) as u64)
}

fn anonymous<T: Copy + Default + std::ops::AddAssign>(
    rows: &HashMap<u64, BTreeMap<Day, T>>,
    people: &BTreeMap<u64, Person>,
) -> BTreeMap<Day, T> {
    let mut totals = BTreeMap::<Day, T>::new();
    for (_, days) in rows.iter().filter(|(user, _)| !people.contains_key(user)) {
        for (&day, &value) in days {
            *totals.entry(day).or_default() += value;
        }
    }
    totals
}

struct Pairs {
    rows: Vec<(usize, usize, String)>,
    featured_replies: Vec<(usize, usize)>,
}

fn pairs(data: &Data, people: &BTreeMap<u64, Person>, start: Day) -> Pairs {
    let offsets: HashMap<_, _> = people
        .keys()
        .enumerate()
        .map(|(index, &user)| (user, index))
        .collect();
    let eligible = |a, b| offsets.contains_key(&a) && offsets.contains_key(&b);
    let mut most_voice = Vec::new();
    let mut most_replies = Vec::new();
    for (&(a, b), days) in &data.pairs {
        if eligible(a, b) {
            let seconds = days.values().map(|row| row.voice).sum::<u64>();
            let replies = days.values().flat_map(|row| row.replies).sum::<u64>();
            if seconds >= 60 {
                most_voice.push((Reverse(seconds), a, b));
            }
            if replies >= 2 {
                most_replies.push((Reverse(replies), offsets[&a], offsets[&b]));
            }
        }
    }
    most_voice.sort_unstable();
    most_replies.sort_unstable();
    let most_voice: HashSet<_> = most_voice
        .into_iter()
        .take(500)
        .map(|(_, a, b)| (a, b))
        .collect();
    let mut rows: Vec<_> = data
        .pairs
        .iter()
        .filter_map(|(&(a, b), days)| {
            let (&ai, &bi) = (offsets.get(&a)?, offsets.get(&b)?);
            let with_voice = most_voice.contains(&(a, b));
            let detail = days.iter().filter_map(|(&day, row)| {
                let values = [
                    if with_voice { row.voice } else { 0 },
                    row.replies[0],
                    row.replies[1],
                    row.mentions[0],
                    row.mentions[1],
                ];
                values.iter().any(|&n| n != 0).then_some((day, values))
            });
            let encoded = series(start, detail, |bytes, values| cells(bytes, &values));
            (!encoded.is_empty()).then_some((ai, bi, encoded))
        })
        .collect();
    rows.sort_unstable_by_key(|(a, b, _)| (*a, *b));
    let featured_replies = most_replies
        .into_iter()
        .take(500)
        .map(|(_, a, b)| (a, b))
        .collect();
    Pairs {
        rows,
        featured_replies,
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Explore<'a> {
    updated: i64,
    today: String,
    start: String,
    months: BTreeSet<String>,
    people: Vec<(&'a str, &'a str, &'a str, Option<&'a str>)>,
    channels: Vec<(&'a str, &'a str)>,
    messages: Vec<String>,
    voice: Vec<String>,
    points: Vec<String>,
    pairs: Vec<(usize, usize, String)>,
    reply_pairs: Vec<(usize, usize)>,
    server_hours: String,
    other_messages: String,
    other_voice: String,
    other_points: String,
    person_hours: Vec<[u64; 24]>,
    person_weekdays: Vec<[u64; 7]>,
    membership: Vec<(Day, u64, u64)>,
}

pub(super) fn payload(
    data: &Data,
    people: &BTreeMap<u64, Person>,
    channels: &[Channel],
    all: &BTreeMap<Day, [u64; 24]>,
    other: &BTreeMap<Day, MessageDay>,
    now: i64,
) -> serde_json::Result<Vec<u8>> {
    let today = data::today(now);
    let observed = observed_days(data);
    let start = observed.first().copied().unwrap_or(today);
    let months = observed
        .iter()
        .map(|&day| {
            data::day_label(data::first_of_month(day))
                .chars()
                .take(7)
                .collect()
        })
        .collect();
    let pairs = pairs(data, people, start);
    let mut explore = Explore {
        updated: now,
        today: data::day_label(today),
        start: data::day_label(start),
        months,
        people: Vec::new(),
        channels: channels
            .iter()
            .map(|channel| (channel.slug.as_str(), channel.name.as_str()))
            .collect(),
        messages: Vec::new(),
        voice: Vec::new(),
        points: Vec::new(),
        pairs: pairs.rows,
        reply_pairs: pairs.featured_replies,
        server_hours: series(
            start,
            all.iter().map(|(&day, hours)| (day, hours)),
            |bytes, hours| cells(bytes, hours),
        ),
        other_messages: messages(start, Some(other)),
        other_voice: scalar(start, Some(&anonymous(&data.voice, people)), |seconds| {
            seconds
        }),
        other_points: scalar(start, Some(&anonymous(&data.points, people)), zigzag),
        person_hours: Vec::new(),
        person_weekdays: Vec::new(),
        membership: data
            .members
            .iter()
            .map(|(&day, &[joins, leaves])| (day - start, joins, leaves))
            .collect(),
    };
    for (&user, person) in people {
        explore.people.push((
            &person.handle,
            &person.name,
            &person.avatar,
            person.house.as_deref(),
        ));
        let message_days = data.messages.get(&user);
        explore.messages.push(messages(start, message_days));
        explore
            .voice
            .push(scalar(start, data.voice.get(&user), |seconds| seconds));
        explore
            .points
            .push(scalar(start, data.points.get(&user), zigzag));

        let mut hours = [0; 24];
        let mut weekdays = [0; 7];
        for (&day, row) in message_days.into_iter().flatten() {
            for (hour, count) in hours.iter_mut().zip(row.hours) {
                *hour += count;
            }
            weekdays[data::weekday(day)] += row.hours.iter().sum::<u64>();
        }
        explore.person_hours.push(hours);
        explore.person_weekdays.push(weekdays);
    }
    serde_json::to_vec(&explore)
}
