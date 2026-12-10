use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Serialize;
use serde_json::{Value, json};

use super::data::{self, Data, Day, MessageDay};
use super::{CachedGuild, Image, Snapshot, gzip, label};
use crate::channels::discord::{house, month};

const OTHER: &str = "Other channels";

pub(super) struct Person {
    pub(super) handle: String,
    pub(super) name: String,
    pub(super) avatar: String,
    pub(super) house: Option<String>,
}

impl Person {
    fn profile(&self) -> (&str, &str, Option<&str>) {
        (&self.name, &self.avatar, self.house.as_deref())
    }
}

pub(super) struct Channel {
    pub(super) slug: String,
    pub(super) name: String,
}

fn channels(entries: &[(u64, String)]) -> (Vec<Channel>, HashMap<u64, usize>) {
    let mut ordered: Vec<_> = entries
        .iter()
        .map(|(key, name)| (*key, label(name)))
        .collect();
    ordered.sort_unstable_by(|a, b| a.1.cmp(&b.1).then(a.0.cmp(&b.0)));
    let mut slugs = HashSet::new();
    let mut channels = Vec::new();
    let mut lookup = HashMap::new();
    for (key, name) in ordered {
        let base = slugify::slugify(&name, "", "-", Some(60));
        let base = if base.is_empty() || super::SNOWFLAKE.is_match(&base) {
            "channel"
        } else {
            &base
        };
        let mut slug = base.to_owned();
        let mut suffix = 1;
        while !slugs.insert(slug.clone()) {
            suffix += 1;
            slug = format!("{base}-{suffix}");
        }
        channels.push(Channel { slug, name });
        lookup.insert(key, channels.len());
    }
    (channels, lookup)
}

fn public_avatar(avatar: &str) -> &str {
    avatar
        .strip_prefix("https://cdn.discordapp.com/embed/avatars/")
        .and_then(|path| path.strip_suffix(".png"))
        .filter(|index| index.len() == 1 && index.bytes().all(|b| b.is_ascii_digit()))
        .map_or("", |_| avatar)
}

pub(super) fn people(
    guild: Vec<super::CachedPerson>,
    data: &Data,
    hidden: &HashSet<u64>,
) -> (BTreeMap<u64, Person>, HashMap<String, Image>) {
    let members: BTreeMap<_, _> = guild
        .into_iter()
        .filter(|person| person.user != 0 && !hidden.contains(&person.user))
        .map(|person| (person.user, person))
        .collect();
    let mut handles = super::housecup::handles_of(members.keys().copied());
    let mut portraits = HashMap::new();
    let mut people = BTreeMap::new();
    for (user, person) in members {
        let Some(handle) = handles.remove(&user) else {
            continue;
        };
        let house = data
            .houses
            .get(&user)
            .and_then(|key| house::house(key))
            .map(|house| label(&month::name_of(house)));
        let avatar = if let Some(image) = Image::new(&person.avatar, "avatars/") {
            portraits.insert(handle.clone(), image);
            format!("/stats/avatar/{handle}")
        } else {
            public_avatar(&person.avatar).to_owned()
        };
        let name = label(&person.name);
        let name = if name.is_empty() {
            "Member".to_owned()
        } else {
            name
        };
        people.insert(
            user,
            Person {
                handle,
                name,
                avatar,
                house,
            },
        );
    }
    (people, portraits)
}

#[derive(Clone, Copy, Default)]
struct Total {
    messages: u64,
    night: u64,
    voice: u64,
    partners: u64,
    points: i64,
}

const PERIODS: [&str; 4] = ["today", "7d", "30d", "all"];

fn periods(today: Day) -> [Day; 4] {
    [
        today,
        data::recent_start(today, 7),
        data::recent_start(today, 30),
        Day::MIN,
    ]
}

fn add_hours(to: &mut [u64; 24], from: &[u64; 24]) {
    to.iter_mut().zip(from).for_each(|(a, b)| *a += b);
}

fn add_message(to: &mut MessageDay, from: &MessageDay) {
    add_hours(&mut to.hours, &from.hours);
    for (&channel, hours) in &from.channels {
        add_hours(to.channels.entry(channel).or_default(), hours);
    }
}

#[derive(Default)]
struct PersonTotals {
    periods: [Total; 4],
    hours: [u64; 24],
    channels: HashMap<usize, u64>,
    besties: Vec<(u64, u64)>,
    partners: Vec<(u64, u64)>,
}

struct Aggregate {
    people: HashMap<u64, PersonTotals>,
    channels: [Vec<u64>; 4],
    messages: BTreeMap<Day, [u64; 24]>,
    other_messages: BTreeMap<Day, MessageDay>,
    voice: [u64; 4],
    active: usize,
    duos: [Duos; 2],
}

#[derive(Default)]
struct Duos {
    voice: Vec<(u64, u64, u64)>,
    replies: Vec<(u64, u64, u64)>,
}

fn aggregate(
    data: &Data,
    people: &BTreeMap<u64, Person>,
    today: Day,
    channels: usize,
) -> Aggregate {
    let from = periods(today);
    let mut out = Aggregate {
        people: people
            .keys()
            .map(|&user| (user, PersonTotals::default()))
            .collect(),
        channels: std::array::from_fn(|_| vec![0; channels + 1]),
        messages: BTreeMap::new(),
        other_messages: BTreeMap::new(),
        voice: [0; 4],
        active: 0,
        duos: Default::default(),
    };
    let mut active = HashSet::new();
    for (&user, days) in &data.messages {
        let mut person = out.people.get_mut(&user);
        for (&day, message) in days {
            if day == today {
                active.insert(user);
            }
            add_hours(out.messages.entry(day).or_default(), &message.hours);
            let count: u64 = message.hours.iter().sum();
            let public: u64 = message.channels.values().flatten().sum();
            for (index, _) in from.iter().enumerate().filter(|(_, since)| day >= **since) {
                out.channels[index][0] += count.saturating_sub(public);
                for (&channel, hours) in &message.channels {
                    out.channels[index][channel] += hours.iter().sum::<u64>();
                }
            }
            if let Some(person) = person.as_deref_mut() {
                let night: u64 = message.hours[..5].iter().sum();
                for (total, _) in person
                    .periods
                    .iter_mut()
                    .zip(from)
                    .filter(|(_, since)| day >= *since)
                {
                    total.messages += count;
                    total.night += night;
                }
                add_hours(&mut person.hours, &message.hours);
                for (&channel, hours) in &message.channels {
                    *person.channels.entry(channel).or_default() += hours.iter().sum::<u64>();
                }
            } else {
                add_message(out.other_messages.entry(day).or_default(), message);
            }
        }
    }
    for (&user, days) in &data.voice {
        for (&day, &seconds) in days {
            if day == today {
                active.insert(user);
            }
            for (index, _) in from.iter().enumerate().filter(|(_, since)| day >= **since) {
                out.voice[index] += seconds;
                if let Some(totals) = out.people.get_mut(&user) {
                    totals.periods[index].voice += seconds;
                }
            }
        }
    }
    out.active = active.len();

    for (&user, days) in &data.points {
        if let Some(totals) = out.people.get_mut(&user) {
            for (&day, points) in days {
                for (total, _) in totals
                    .periods
                    .iter_mut()
                    .zip(from)
                    .filter(|(_, since)| day >= *since)
                {
                    total.points += points;
                }
            }
        }
    }
    for (&(a, b), days) in &data.pairs {
        if !people.contains_key(&a) || !people.contains_key(&b) {
            continue;
        }
        let mut contacts = [0; 4];
        let mut voice = [0; 2];
        let mut replies = [[0; 2]; 2];
        for (&day, pair) in days {
            let interactions: u64 = pair.replies.into_iter().chain(pair.mentions).sum();
            for (count, _) in contacts
                .iter_mut()
                .zip(from)
                .filter(|(_, since)| day >= *since)
            {
                *count += interactions;
            }
            for (index, _) in from[2..]
                .iter()
                .enumerate()
                .filter(|(_, since)| day >= **since)
            {
                voice[index] += pair.voice;
                replies[index][0] += pair.replies[0];
                replies[index][1] += pair.replies[1];
            }
        }
        for (me, them) in [(a, b), (b, a)] {
            if let Some(totals) = out.people.get_mut(&me) {
                for (total, count) in totals.periods.iter_mut().zip(contacts) {
                    total.partners += u64::from(count > 0);
                }
                if voice[1] > 0 {
                    totals.besties.push((them, voice[1]));
                }
                if contacts[3] > 0 {
                    totals.partners.push((them, contacts[3]));
                }
            }
        }
        for (index, duo) in out.duos.iter_mut().enumerate() {
            if voice[index] > 0 {
                duo.voice.push((a, b, voice[index]));
            }
            if replies[index][0] > 0 && replies[index][1] > 0 {
                duo.replies.push((a, b, replies[index].iter().sum()));
            }
        }
    }
    out
}

fn hours(seconds: u64) -> f64 {
    (seconds as f64 / 36.0).round() / 100.0
}

fn top<T, R, K: Ord>(
    rows: impl IntoIterator<Item = T>,
    limit: usize,
    key: impl FnMut(&T) -> K,
    map: impl FnMut(T) -> R,
) -> Vec<R> {
    let mut rows: Vec<_> = rows.into_iter().collect();
    rows.sort_unstable_by_key(key);
    rows.into_iter().take(limit).map(map).collect()
}

fn board<'a, T: Copy + PartialOrd + Serialize>(
    totals: &HashMap<u64, PersonTotals>,
    people: &'a BTreeMap<u64, Person>,
    period: usize,
    value: impl Fn(Total) -> Option<T>,
) -> Vec<(&'a str, T)> {
    let mut rows: Vec<_> = totals
        .iter()
        .filter_map(|(&user, totals)| {
            Some((
                people.get(&user)?.handle.as_str(),
                value(totals.periods[period])?,
            ))
        })
        .collect();
    rows.sort_unstable_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.0.cmp(b.0))
    });
    rows.truncate(25);
    rows
}

fn ranked(
    totals: &HashMap<u64, PersonTotals>,
    own: &PersonTotals,
    period: usize,
    value: impl Fn(Total) -> u64,
) -> (u64, usize, u64) {
    let count = value(own.periods[period]);
    let better = totals
        .values()
        .filter(|total| value(total.periods[period]) > count)
        .count();
    let percentile = ((totals.len() - better) as f64 * 100.0 / totals.len() as f64).round() as u64;
    (count, better + 1, percentile)
}

fn overview(
    guild: (&str, u64, &str),
    data: &Data,
    totals: &Aggregate,
    people: &BTreeMap<u64, Person>,
    channels: &[Channel],
    now: i64,
) -> Value {
    use std::cmp::Reverse;
    let today = data::today(now);
    let week = data::recent_start(today, 7);
    let daily = |day| {
        totals
            .messages
            .get(&day)
            .map_or(0, |row| row.iter().sum::<u64>())
    };
    let days: Vec<_> = (data::recent_start(today, 90)..=today)
        .map(|day| {
            let moving = (data::recent_start(day, 7)..=day).map(daily).sum::<u64>() as f64 / 7.0;
            (
                data::day_label(day),
                daily(day),
                (moving * 10.0).round() / 10.0,
            )
        })
        .collect();
    let mut heat = [[0u64; 24]; 7];
    for (&day, hourly) in &totals.messages {
        add_hours(&mut heat[data::weekday(day)], hourly);
    }
    let peak = totals
        .messages
        .keys()
        .map(|&day| (daily(day), day))
        .max_by_key(|&(count, day)| (count, Reverse(day)))
        .map(|(count, day)| (data::day_label(day), count));

    let channel_boards: BTreeMap<_, _> = PERIODS
        .into_iter()
        .zip(totals.channels.each_ref())
        .map(|(period, values)| {
            let entries = values
                .iter()
                .copied()
                .enumerate()
                .skip(1)
                .filter(|(_, count)| *count > 0);
            let mut sorted = top(
                entries,
                10,
                |&(channel, n)| (Reverse(n), channel),
                |(channel, n)| (channels[channel - 1].name.as_str(), n),
            );
            if values[0] > 0 {
                sorted.push((OTHER, values[0]));
            }
            (period, sorted)
        })
        .collect();
    let boards: BTreeMap<_, _> = PERIODS.into_iter().enumerate().map(|(index, period)| {
        let messages = board(&totals.people, people, index, |total| (total.messages > 0).then_some(total.messages));
        let voice = board(&totals.people, people, index, |total| (total.voice > 0).then_some(total.voice));
        let voice: Vec<_> = voice.into_iter().map(|(handle, seconds)| (handle, hours(seconds))).collect();
        let partners = board(&totals.people, people, index, |total| (total.partners > 0).then_some(total.partners));
        let night = board(&totals.people, people, index, |total| {
            (total.messages >= 300 && total.night > 0).then(|| 100.0 * total.night as f64 / total.messages as f64)
        });
        let night: Vec<_> = night.into_iter().map(|(handle, share)| (handle, (share * 100.0).round() / 100.0)).collect();
        let points = board(&totals.people, people, index, |total| (total.points != 0).then_some(total.points));
        (period, json!({"messages": messages, "voice": voice, "people": partners, "night": night, "points": points}))
    }).collect();
    let pairs = |entries: &[(u64, u64, u64)]| {
        top(
            entries.iter().copied(),
            10,
            |&(a, b, value)| (Reverse(value), a, b),
            |(a, b, value)| (&people[&a].handle, &people[&b].handle, value),
        )
    };
    let duos: BTreeMap<_, _> = ["30d", "all"]
        .into_iter()
        .zip(&totals.duos)
        .map(|(period, duos)| {
            let voice: Vec<_> = pairs(&duos.voice)
                .into_iter()
                .map(|(a, b, seconds)| (a, b, hours(seconds)))
                .collect();
            (
                period,
                json!({"voice":voice,"replies":pairs(&duos.replies)}),
            )
        })
        .collect();

    let monday = data::week_start(today) - 25 * 7;
    let membership: Vec<_> = (0..26)
        .map(|index| {
            let start = monday + index * 7;
            let (mut joins, mut leaves) = (0, 0);
            for (_, &[joined, left]) in data.members.range(start..start + 7) {
                joins += joined;
                leaves += left;
            }
            // The join log has only each account's latest timestamp for leaving.
            (data::day_label(start), joins, leaves, None::<u64>)
        })
        .collect();
    let houses = top(
        house::HOUSES.iter().map(|house| {
            (
                label(&month::name_of(house)),
                data.standings.get(house.key).copied().unwrap_or(0),
            )
        }),
        4,
        |(name, points)| (Reverse(*points), name.clone()),
        |row| row,
    );
    let sources = top(
        data.sources.iter().map(|(&name, &count)| (name, count)),
        10,
        |&(name, points)| (Reverse(points), name),
        |row| row,
    );
    let directory: BTreeMap<_, _> = people
        .values()
        .map(|person| (&person.handle, person.profile()))
        .collect();
    let (name, members, icon) = guild;

    json!({
        "updated": now, "today": data::day_label(today), "server":{"name":name,"icon":icon},
        "tiles": {"members":members,"today":daily(today),
            "week":totals.messages.range(week..).flat_map(|(_, row)| row).sum::<u64>(),
            "all":totals.messages.values().flatten().sum::<u64>(),
            "voiceWeek":hours(totals.voice[1]),"voiceAll":hours(totals.voice[3]),"active":totals.active,
            "joins":data.members.range(week..).map(|(_, row)| row[0]).sum::<u64>() },
        "activity":{"days":days,"heat":heat,"peak":peak},
        "channels":channel_boards,"boards":boards,"people":directory,"duos":duos,
        "membership":membership,"houses":houses,"sources":sources,
    })
}

fn person_body(
    data: &Data,
    totals: &Aggregate,
    people: &BTreeMap<u64, Person>,
    channels: &[Channel],
    user: u64,
    now: i64,
) -> Value {
    use std::cmp::Reverse;
    let me = &people[&user];
    let own = &totals.people[&user];
    let today = data::today(now);
    let days: Vec<_> = (data::recent_start(today, 90)..=today)
        .map(|day| {
            let count = data
                .messages
                .get(&user)
                .and_then(|series| series.get(&day))
                .map_or(0, |row| row.hours.iter().sum::<u64>());
            (data::day_label(day), count)
        })
        .collect();
    let message = |period| ranked(&totals.people, own, period, |total| total.messages);
    let voice = |period| {
        let (seconds, rank, percentile) = ranked(&totals.people, own, period, |total| total.voice);
        (hours(seconds), rank, percentile)
    };
    let channels = top(
        own.channels
            .iter()
            .map(|(&channel, &count)| (channel, count)),
        5,
        |&(channel, n)| (Reverse(n), channel),
        |(channel, n)| (&channels[channel - 1].name, n),
    );
    let partners = |entries: &[(u64, u64)]| {
        top(
            entries.iter().copied(),
            5,
            |&(user, n)| (Reverse(n), user),
            |(user, value)| (&people[&user].handle, &people[&user].name, value),
        )
    };
    let besties: Vec<_> = partners(&own.besties)
        .into_iter()
        .map(|(handle, name, seconds)| (handle, name, hours(seconds)))
        .collect();

    json!({
        "updated":now, "person":me.profile(), "handle":me.handle,
        "messages":{"all":message(3),"30d":message(2),"7d":message(1)},
        "voice":{"all":voice(3),"30d":voice(2)}, "days":days, "hours":own.hours,
        "channels":channels,"besties":besties,"partners":partners(&own.partners),"points":own.periods[3].points,
    })
}

pub(super) enum Leaves {
    Sqlite,
    Filesystem(Vec<super::super::left::JoinRow>),
}

pub(super) fn build(
    guild: CachedGuild,
    workspace: &str,
    leaves: Leaves,
    now: i64,
    hidden: &HashSet<u64>,
    doomsday_enabled: bool,
) -> anyhow::Result<Snapshot> {
    let (channels, lookup) = channels(&guild.channels);
    let mut data = Data::read(workspace, now, hidden, &lookup)?;
    match leaves {
        Leaves::Sqlite => data.read_sqlite_leaves(workspace, now, hidden)?,
        Leaves::Filesystem(leaves) => data.add_leaves(&leaves, now, hidden),
    }
    assemble(guild, &data, &channels, now, hidden, doomsday_enabled)
}

fn pack_explore(plain: Vec<u8>, budget: usize) -> anyhow::Result<Vec<u8>> {
    if plain.len() <= budget {
        return Ok(plain);
    }
    // Preserve exact history when the sparse series alone exceed the budget.
    let packed = serde_json::to_vec(&json!({"packed": STANDARD.encode(gzip(&plain)?)}))?;
    Ok(if packed.len() < plain.len() {
        packed
    } else {
        plain
    })
}

fn assemble(
    guild: CachedGuild,
    data: &Data,
    channels: &[Channel],
    now: i64,
    hidden: &HashSet<u64>,
    doomsday_enabled: bool,
) -> anyhow::Result<Snapshot> {
    let CachedGuild {
        name,
        members,
        icon,
        people: cached,
        ..
    } = guild;
    let members = members.saturating_sub(
        cached
            .iter()
            .filter(|person| hidden.contains(&person.user))
            .count() as u64,
    );
    let icon = icon.as_deref().and_then(|url| Image::new(url, "icons/"));
    let (people, avatars) = people(cached, data, hidden);
    let icon_path = if icon.is_some() { "/stats/icon" } else { "" };
    let totals = aggregate(data, &people, data::today(now), channels.len());
    let mut overview = overview(
        (&label(&name), members, icon_path),
        data,
        &totals,
        &people,
        channels,
        now,
    );
    overview["doomsday"] = json!(doomsday_enabled);
    let overview = serde_json::to_vec(&overview)?.into();
    let explore = super::explore::payload(
        data,
        &people,
        channels,
        &totals.messages,
        &totals.other_messages,
        now,
    )?;
    let explore = pack_explore(explore, 1_500_000)?;
    if explore.len() > 1_500_000 {
        tracing::warn!(
            bytes = explore.len(),
            "stats: Explore snapshot exceeds the payload target"
        );
    }
    let explore_gzip = gzip(&explore)?;
    let bodies = people
        .iter()
        .map(|(&user, person)| -> serde_json::Result<_> {
            Ok((
                person.handle.clone(),
                serde_json::to_vec(&person_body(data, &totals, &people, channels, user, now))?
                    .into(),
            ))
        })
        .collect::<serde_json::Result<_>>()?;
    Ok(Snapshot {
        overview,
        explore: explore.into(),
        explore_gzip,
        people: bodies,
        avatars,
        icon,
    })
}

pub(super) fn observed_days(data: &Data) -> BTreeSet<Day> {
    data.messages
        .values()
        .flat_map(|rows| rows.keys())
        .copied()
        .chain(data.voice.values().flat_map(|rows| rows.keys()).copied())
        .chain(data.points.values().flat_map(|rows| rows.keys()).copied())
        .chain(data.pairs.values().flat_map(|rows| rows.keys()).copied())
        .chain(data.members.keys().copied())
        .collect()
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use rusqlite::{Connection, params};

    use super::*;
    use crate::channels::discord::control::web::stats::{
        CachedPerson, DoomsdaySnapshot, SNOWFLAKE, handle_shaped,
    };
    use crate::channels::discord::doomsday::{self, score, squad};

    const ADA: u64 = 123_456_789_012_345_678;
    const BEA: u64 = 234_567_890_123_456_789;
    const HIDDEN: u64 = 345_678_901_234_567_890;

    fn walk(body: &Value, key: &str) {
        static WORDS: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| regex::Regex::new(r"([a-z])([A-Z])").unwrap());
        let key_lower = WORDS.replace_all(key, "${1}_${2}").to_ascii_lowercase();
        let parts = key_lower.split(['_', '-', ' ']);
        assert!(!SNOWFLAKE.is_match(key), "snowflake property: {key}");
        assert!(
            (!key_lower.ends_with("id") || key_lower.ends_with("_raid"))
                && !parts.clone().any(|part| {
                    matches!(
                        part,
                        "id" | "user_id" | "content" | "text" | "message" | "email"
                    )
                }),
            "forbidden property: {key}"
        );
        match body {
            Value::Object(fields) => {
                for (key, value) in fields {
                    walk(value, key);
                }
            }
            Value::Array(values) => {
                for value in values {
                    walk(value, "");
                }
            }
            Value::Number(number) => {
                assert!(
                    !SNOWFLAKE.is_match(&number.to_string()),
                    "snowflake number: {number}"
                );
            }
            Value::String(value) => {
                assert!(!SNOWFLAKE.is_match(value), "snowflake string: {value}");
                if key == "handle" {
                    assert!(handle_shaped(value) && value.parse::<u64>().is_err());
                }
                if key == "packed" {
                    let raw = STANDARD.decode(value).unwrap();
                    let next: Value =
                        serde_json::from_reader(flate2::read::GzDecoder::new(raw.as_slice()))
                            .unwrap();
                    walk(&next, "");
                }
            }
            _ => {}
        }
    }

    #[tokio::test]
    async fn stats_finished_public_bodies_keep_snowflakes_and_hidden_people_out_including_doomsday()
    {
        let dir = tempfile::tempdir().unwrap();
        let runtime = dir.path().join(".runtime");
        std::fs::create_dir(&runtime).unwrap();
        let db = Connection::open(runtime.join("stats.db")).unwrap();
        db.execute_batch(
            "CREATE TABLE msg_counts(user_id,channel_id,day,hour,count);
             CREATE TABLE voice_events(msg_id,user_id,action,channel_id,ts);",
        )
        .unwrap();

        let now = 1_797_200_000;
        let day = data::day_label(data::today(now));
        let public = 456_789_012_345_678_901u64;
        let private = 567_890_123_456_789_012u64;
        let restored = 678_901_234_567_890_123u64;
        for (user, channel, count) in [
            (ADA, public, 7),
            (ADA, private, 3),
            (BEA, public, 5),
            (HIDDEN, private, 100),
        ] {
            db.execute(
                "INSERT INTO msg_counts VALUES (?1,?2,?3,3,?4)",
                params![user as i64, channel as i64, day, count],
            )
            .unwrap();
        }
        for (user, offset) in [(ADA, 0), (BEA, 300), (HIDDEN, 600)] {
            db.execute(
                "INSERT INTO voice_events VALUES (1,?1,'joined',?2,?3)",
                params![user as i64, private as i64, now - 3600 + offset],
            )
            .unwrap();
        }
        let mut event_db = Connection::open(runtime.join("doomsday.db")).unwrap();
        doomsday::init(&event_db).unwrap();
        let squad = squad::create(&mut event_db, ADA, &format!("Nova {BEA}"), now - 300).unwrap();
        let invite = squad::invite(&mut event_db, ADA, HIDDEN, 5, now - 300).unwrap();
        squad::respond(&mut event_db, HIDDEN, invite, true, 5, now - 299).unwrap();
        for (user, squad_id, points) in [
            (ADA, Some(squad.id), 35),
            (BEA, None, 25),
            (HIDDEN, Some(squad.id), 1_000),
        ] {
            score::add(
                &event_db,
                user,
                squad_id,
                score::Kind::Damage,
                points,
                now - 1,
                &user.to_string(),
            )
            .unwrap();
        }
        event_db
            .execute(
                "INSERT INTO dd_stone_holding (stone, holder) VALUES ('space', ?1), ('mind', ?2)",
                params![ADA as i64, HIDDEN as i64],
            )
            .unwrap();
        event_db
            .execute(
                "INSERT INTO dd_cards (user_id, card, got_ts, drop_id, used_ts)
             VALUES (?1, 'chai_break', ?3, ?4, NULL), (?2, 'mummy_ka_phone', ?3, ?5, NULL),
                    (?1, 'jio_network_down', ?3-5, ?4-1, ?3-2)",
                params![
                    ADA as i64,
                    HIDDEN as i64,
                    now - 1,
                    BEA as i64,
                    HIDDEN as i64
                ],
            )
            .unwrap();
        event_db
            .execute(
                "INSERT INTO dd_stone_round
                 (channel_id, stone, riddle, started_at, closed_at, challenger, holder, winner)
                 VALUES (?1, 'space', 'staff-room secret', ?2-40, ?2-4, ?3, ?4, ?3)",
                params![private as i64, now, ADA as i64, HIDDEN as i64],
            )
            .unwrap();
        event_db
            .execute(
                "INSERT INTO dd_snaps (user_id, ts) VALUES (?1, ?3), (?2, ?3)",
                params![ADA as i64, HIDDEN as i64, now - 1],
            )
            .unwrap();
        event_db.execute(
            "INSERT INTO dd_raid_takeovers (raid_id, guild_id, channel_id, state, old_name, locked_name, taken_at)
             VALUES (1, 1, ?1, 'held', 'general', 'doom-general', ?4),
                    (2, 1, ?2, 'held', 'staff-room', 'doom-staff-room', ?4),
                    (3, 1, ?3, 'restored', 'restored-room', 'doom-restored-room', ?4)",
            params![public as i64, private as i64, restored as i64, now - 1],
        ).unwrap();
        event_db.execute(
            "INSERT INTO dd_raids (id, slot, guild_id, channel_id, created_at, launch_by, ends_at,
                                   finished_at, state, max_hp, hp, final_battle, message_id)
             VALUES (1, 1, 1, ?1, ?2-60, ?2-55, ?2, ?2, 'won', 60, 0, 1, NULL),
                    (2, 2, 1, ?1, ?2-60, ?2-55, ?2, ?2, 'lost', 50, 30, 0, NULL),
                    (3, 3, 1, ?1, ?2-60, ?2-55, ?2+60, NULL, 'open', 100, 80, 0, ?3)",
            params![private as i64, now - 1, restored as i64],
        ).unwrap();
        for (user, name, damage) in [(ADA, "Ada", 35), (HIDDEN, "Hidden Resident", 25)] {
            event_db
                .execute(
                    "INSERT INTO dd_raid_hitters (raid_id, user_id, name, damage, power_used)
                     VALUES (1, ?1, ?2, ?3, 0)",
                    params![user as i64, name, damage],
                )
                .unwrap();
        }
        event_db
            .execute(
                "INSERT INTO dd_raid_hitters (raid_id, user_id, name, damage, power_used)
                 VALUES (2, ?1, 'Bea', 20, 0)",
                params![BEA as i64],
            )
            .unwrap();
        std::fs::write(runtime.join("msglog.db"), "This file must never be opened.").unwrap();
        let hidden = HashSet::from([HIDDEN]);
        let curated = |user, name: String| CachedPerson {
            user,
            name,
            avatar: format!("https://cdn.discordapp.com/avatars/{user}/portrait.png"),
        };
        let guild = || CachedGuild {
            name: format!("Server {ADA}"),
            members: 3,
            icon: Some(format!(
                "https://cdn.discordapp.com/icons/{public}/icon.png"
            )),
            people: vec![
                curated(ADA, format!("Ada {BEA}")),
                curated(BEA, "Bea".into()),
                curated(HIDDEN, "Hidden Resident".into()),
            ],
            channels: vec![
                (public, format!("general-{private}")),
                (restored, "restored-room".to_owned()),
            ],
        };
        let workspace = dir.path().to_str().unwrap();
        let window = (now - 300)..(now + 300);
        let snapshot = build(guild(), workspace, Leaves::Sqlite, now, &hidden, true).unwrap();
        let live = DoomsdaySnapshot::build(guild(), workspace, window, now, &hidden, true)
            .unwrap()
            .unwrap();
        let response = live.response();
        assert_eq!(response.status(), axum::http::StatusCode::OK);
        assert_eq!(
            response.headers()[axum::http::header::CACHE_CONTROL],
            "no-store"
        );
        let live_body = axum::body::to_bytes(response.into_body(), 1_000_000)
            .await
            .unwrap();
        let mut decoded = Vec::new();
        flate2::read::GzDecoder::new(snapshot.explore_gzip.as_ref())
            .read_to_end(&mut decoded)
            .unwrap();
        assert_eq!(decoded, snapshot.explore.as_ref());

        let overview: Value = serde_json::from_slice(&snapshot.overview).unwrap();
        let explore: Value = serde_json::from_slice(&decoded).unwrap();
        walk(&overview, "");
        walk(&explore, "");
        for bytes in snapshot.people.values() {
            let body: Value = serde_json::from_slice(bytes).unwrap();
            walk(&body, "");
        }
        for key in overview["people"]
            .as_object()
            .unwrap()
            .keys()
            .chain(snapshot.people.keys())
        {
            assert!(handle_shaped(key) && key.parse::<u64>().is_err());
        }
        for row in explore["people"].as_array().unwrap() {
            let handle = row[0].as_str().unwrap();
            assert!(handle_shaped(handle) && handle.parse::<u64>().is_err());
            assert!(snapshot.people.contains_key(handle));
            assert!(row[2].as_str().unwrap().starts_with("/stats/avatar/"));
        }
        assert_eq!(overview["server"]["icon"], "/stats/icon");
        assert_eq!(overview["tiles"]["members"], 2);
        assert_eq!(overview["tiles"]["all"], 15);
        assert_eq!(
            overview["channels"]["all"],
            json!([["general-…", 12], ["Other channels", 3]])
        );
        assert_eq!(snapshot.people.len(), 2);
        assert_eq!(overview["doomsday"], true);
        let event: Value = serde_json::from_slice(&live_body).unwrap();
        walk(&event, "");
        let leader = event["leaders"][0]["handle"].as_str().unwrap();
        let details = live
            .person(leader, &snapshot.people[leader])
            .unwrap()
            .unwrap();
        let details: Value = serde_json::from_slice(&details).unwrap();
        walk(&details, "");
        assert_eq!(details["doomsday"]["cards"][0]["name"], "Chai Break");
        assert_eq!(details["doomsday"]["cards"].as_array().unwrap().len(), 1);
        assert_eq!(details["doomsday"]["snapper"], true);
        assert_eq!(details["doomsday"]["stones"][0]["name"], "Space Stone");
        let player = live.player(leader).unwrap().unwrap();
        let player: Value = serde_json::from_slice(&player).unwrap();
        walk(&player, "");
        assert_eq!(player["rank"], 1);
        assert_eq!(player["snaps"], 1);
        assert_eq!(player["cards"][0]["used"], false);
        assert_eq!(player["cards"][1]["used"], true);
        assert_eq!(player["recent"][0]["kind"], "raid_hit");
        assert_eq!(player["recent"][1]["kind"], "stone_steal");
        assert!(!player.to_string().contains("staff-room"));
        assert!(!player.to_string().contains("Hidden Resident"));
        let hidden_handle = super::super::housecup::handle(HIDDEN);
        assert!(!player.to_string().contains(&hidden_handle));
        assert!(live.player(&hidden_handle).unwrap().is_none());
        assert!(live.player(&ADA.to_string()).unwrap().is_none());
        for handle in event["people"].as_object().unwrap().keys() {
            assert!(handle_shaped(handle) && handle.parse::<u64>().is_err());
        }
        assert!(
            overview["people"][leader][0]
                .as_str()
                .unwrap()
                .starts_with("Ada")
        );
        assert!(
            overview["people"][leader][1]
                .as_str()
                .unwrap()
                .starts_with("/stats/avatar/")
        );
        assert_eq!(event["people"][leader][0], overview["people"][leader][0]);
        let squad_key = event["squads"][0]["key"].as_str().unwrap();
        assert_eq!(event["leaders"][0]["squad"], squad_key);
        assert!(event["leaders"][1]["squad"].is_null());
        assert_eq!(event["leaders"].as_array().unwrap().len(), 2);
        assert_eq!(event["stones"][0]["name"], "Space Stone");
        assert_eq!(event["stones"][0]["color"], "#2f7bff");
        assert_eq!(event["stones"][0]["holder"], leader);
        assert!(event["stones"][1]["holder"].is_null());
        assert_eq!(event["channels"], json!(["general-…"]));
        assert_eq!(event["squads"][0]["name"], "Nova …");
        assert_eq!(event["squads"][0]["score"], 35);
        assert_eq!(event["live_raid"]["hp"], 80);
        let other = event["leaders"][1]["handle"].as_str().unwrap();
        assert_eq!(
            event["raids"],
            json!([
                {"time":now-1,"won":false,"damage":20,"hitters":1,"final":false,
                    "top_hitters":[{"handle":other,"damage":20}]},
                {"time":now-1,"won":true,"damage":35,"hitters":1,"final":true,
                    "top_hitters":[{"handle":leader,"damage":35}]},
            ])
        );
        assert!(!event.to_string().contains("Hidden Resident"));
        assert!(!event.to_string().contains("staff-room"));
        assert!(
            !event
                .to_string()
                .contains(&super::super::housecup::handle(HIDDEN))
        );
        assert!(
            !snapshot
                .people
                .contains_key(&super::super::housecup::handle(HIDDEN))
        );
        assert!(
            !snapshot
                .avatars
                .contains_key(&super::super::housecup::handle(HIDDEN))
        );
        assert_eq!(explore["people"].as_array().unwrap().len(), 2);
        assert_eq!(explore["pairs"].as_array().unwrap().len(), 1);
        let packed = pack_explore(decoded.clone(), 1).unwrap();
        assert!(packed.len() < decoded.len());
        let compact: Value = serde_json::from_slice(&packed).unwrap();
        assert!(compact["packed"].is_string());
        walk(&compact, "");
        assert!(
            !String::from_utf8(decoded)
                .unwrap()
                .contains("Hidden Resident")
        );
    }
}
