//! The panel's server against a fake Discord: sign-in, the guards on every
//! call, validation and the reminders round trip. `demo_server` (ignored) serves
//! the same fake with a signed-in session so the UI can be looked at.

use std::sync::{Arc, OnceLock};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use tower::ServiceExt;

use super::super::catalog::{Command, Kind, Section, Setting};
use super::*;

// --- the fake server --------------------------------------------------------------

pub const ADMIN: u64 = 1001;
pub const ADMIN_TWO: u64 = 1002;
pub const MEMBER: u64 = 1003;

pub struct FakeData;

fn avatar(name: &str, hue: u32) -> String {
    let letter = name.chars().next().unwrap_or('?');
    let svg = format!(
        "<svg xmlns='http://www.w3.org/2000/svg' width='64' height='64'><rect width='64' height='64' fill='hsl({},55%,45%)'/>\
         <text x='32' y='42' font-family='Arial' font-size='28' font-weight='700' fill='white' text-anchor='middle'>{}</text></svg>",
        hue, letter
    );
    format!("data:image/svg+xml;base64,{}", base64::engine::general_purpose::STANDARD.encode(svg))
}

use base64::Engine as _;

const PEOPLE: &[(u64, &str, &str, u32)] = &[
    (ADMIN, "Kabir", "kabir.exe", 210),
    (ADMIN_TWO, "Meera", "meera_07", 330),
    (MEMBER, "Rohan", "rohanplays", 25),
    (1004, "Zoya", "zoya.z", 280),
    (1005, "Arjun", "arjun_k", 150),
    (1006, "Ishita", "ishita", 0),
    (1007, "Dev", "devdoesdev", 190),
    (1008, "Tanvi", "tanvi.t", 45),
    (1009, "Sameer", "sam_eer", 95),
];

fn person(p: &(u64, &str, &str, u32)) -> MemberInfo {
    MemberInfo { id: p.0.to_string(), name: p.1.into(), username: p.2.into(), avatar: avatar(p.1, p.3), bot: false }
}

fn ch(id: u64, name: &str, kind: ChannelKind, category: Option<(&str, i64)>, position: i64) -> ChannelInfo {
    ChannelInfo {
        id: id.to_string(),
        name: name.into(),
        kind,
        stage: false,
        category: category.map(|c| c.0.to_string()),
        category_position: category.map(|c| c.1).unwrap_or(-1),
        position,
    }
}

#[async_trait::async_trait]
impl PanelData for FakeData {
    fn guild(&self) -> Option<GuildInfo> {
        Some(GuildInfo { id: "900".into(), name: "MLCI".into(), icon: Some(avatar("M", 260)), members: 1284 })
    }

    fn channels(&self) -> Vec<ChannelInfo> {
        use ChannelKind::*;
        let info = Some(("Information", 0));
        let chat = Some(("Chat", 1));
        let games = Some(("Games", 2));
        let voice = Some(("Voice", 3));
        vec![
            ch(10, "Information", Category, None, 0),
            ch(11, "welcome", Text, info, 0),
            ch(12, "rules", Text, info, 1),
            ch(13, "announcements", Text, info, 2),
            ch(20, "Chat", Category, None, 1),
            ch(21, "general", Text, chat, 0),
            ch(22, "memes", Text, chat, 1),
            ch(23, "desi-banter", Text, chat, 2),
            ch(24, "music", Text, chat, 3),
            ch(30, "Games", Category, None, 2),
            ch(31, "fight-fight-fight", Text, games, 0),
            ch(32, "quiz", Text, games, 1),
            ch(33, "houses", Text, games, 2),
            ch(34, "bot-log", Text, games, 3),
            ch(40, "Voice", Category, None, 3),
            ch(41, "Lounge", Voice, voice, 0),
            ch(42, "Gaming", Voice, voice, 1),
            ch(43, "AFK", Voice, voice, 2),
            ChannelInfo { stage: true, ..ch(44, "Stage", Voice, voice, 3) },
            ch(SAFE, "safe-corner", Text, chat, 4),
        ]
    }

    fn roles(&self) -> Vec<RoleInfo> {
        let role = |id: u64, name: &str, color: Option<&str>, position: i64, managed: bool| RoleInfo {
            id: id.to_string(),
            name: name.into(),
            color: color.map(String::from),
            position,
            managed,
        };
        vec![
            role(50, "Admin", Some("#e5534b"), 9, false),
            role(51, "Moderator", Some("#e0a43a"), 8, false),
            role(52, "Loduchand", Some("#8b93ff"), 7, true),
            role(53, "House Captain", Some("#c28b2c"), 6, false),
            role(54, "Gryffindor", Some("#9b1b1b"), 5, false),
            role(55, "Slytherin", Some("#1a6b4a"), 4, false),
            role(56, "Ravenclaw", Some("#1f4e8c"), 3, false),
            role(57, "Hufflepuff", Some("#d6a318"), 2, false),
            role(58, "Muggles", None, 1, false),
        ]
    }

    async fn search_members(&self, query: &str, limit: usize) -> Vec<MemberInfo> {
        let q = query.to_lowercase();
        let people = PEOPLE.iter().filter(|p| q.is_empty() || p.1.to_lowercase().contains(&q) || p.2.contains(&q)).map(person);
        let roster = (0..ROSTER.len() as u64).filter_map(|i| self.cached_member(2000 + i)).filter(|m| !q.is_empty() && m.name.to_lowercase().contains(&q));
        people.chain(roster).take(limit).collect()
    }

    async fn member(&self, id: u64) -> Option<MemberInfo> {
        self.cached_member(id)
    }

    fn admins(&self) -> Vec<u64> {
        vec![ADMIN, ADMIN_TWO]
    }

    fn restart(&self) {}

    fn emojis(&self) -> Vec<EmojiInfo> {
        ["pog", "kekw", "bhai_kya_kar_raha_hai", "doge_cool", "mlci_heart", "salute"]
            .iter()
            .enumerate()
            .map(|(i, name)| EmojiInfo {
                id: (912_345_678_901_234_000u64 + i as u64).to_string(),
                name: name.to_string(),
                animated: i == 1,
                url: avatar(name, (i as u32) * 57),
            })
            .collect()
    }

    fn cached_member(&self, id: u64) -> Option<MemberInfo> {
        if let Some(p) = PEOPLE.iter().find(|p| p.0 == id) {
            return Some(person(p));
        }
        let i = id.checked_sub(2000)? as usize;
        let name = ROSTER.get(i)?;
        Some(MemberInfo { id: id.to_string(), name: name.to_string(), username: name.to_lowercase(), avatar: avatar(name, (i as u32) * 37 % 360), bot: false })
    }

    fn house_cup(&self, period: super::houses::Period, now: i64) -> Option<super::houses::HouseCup> {
        let conn = fake_ledger(now).lock();
        let optouts = [2043u64].into_iter().collect();
        let captains = HOUSES_KEYS.iter().enumerate().map(|(i, k)| (*k, Some(2000 + i as u64))).collect();
        let counts = HOUSES_KEYS.iter().zip([312, 298, 287, 301]).map(|(k, n)| (*k, n)).collect();
        super::houses::read(&conn, period, now, &optouts, &captains, &counts).ok()
    }

    fn housecup(&self, now: i64) -> Option<super::housecup::Cup> {
        // The frog store is read and let go of before the ledger is locked, the
        // same way round as the live one.
        let (types, held) = {
            let frog = fake_cards().lock();
            (super::housecup::types_in_play(&frog), super::housecup::owned(&frog))
        };
        let conn = fake_ledger(now).lock();
        super::housecup::assemble(&conn, now, &[2043u64].into_iter().collect(), types, &held).ok()
    }

    async fn agent_settings(&self) -> Option<super::agent::AgentSettings> {
        Some(FAKE_AGENT.lock().clone())
    }

    async fn save_agent_settings(&self, settings: &super::agent::AgentSettings) -> anyhow::Result<()> {
        *FAKE_AGENT.lock() = settings.clone();
        Ok(())
    }

    async fn member_detail(&self, id: u64) -> Option<super::members::MemberDetail> {
        let info = self.cached_member(id)?;
        let roles = match id % 4 {
            0 => vec!["54", "53"],
            1 => vec!["55", "51"],
            2 => vec!["56"],
            _ => vec!["57"],
        };
        let mut role_ids: Vec<String> = roles.into_iter().map(String::from).collect();
        if id == ADMIN || id == ADMIN_TWO {
            role_ids.push("50".into());
        }
        Some(super::members::MemberDetail {
            info,
            joined_at: Some(1_700_000_000 + (id as i64 % 97) * 86_400 * 3),
            created_at: 1_560_000_000 + (id as i64 % 53) * 86_400 * 11,
            role_ids,
        })
    }

    async fn member_stats(&self, id: u64, now: i64) -> super::members::MemberStats {
        use super::members::{JoinSummary, MemberStats};
        if self.cached_member(id).is_none() {
            // Someone who left: Discord knows nothing, but the join log and the
            // old numbers are still here, which is what their profile shows.
            let Some(log) = fake_joinlog(now).into_iter().find(|r| r.id == id) else {
                return MemberStats { hours: vec![0; 24], ..Default::default() };
            };
            let stats = self.left_stats(vec![id], now).await.remove(&id).unwrap_or_default();
            return MemberStats {
                house: self.member_house(id).map(|h| h.key.to_string()),
                muggle: stats.muggle,
                all_time: stats.points,
                messages_30d: stats.messages_30d,
                hours: vec![0; 24],
                joins: Some(JoinSummary {
                    joins: log.joins,
                    leaves: log.leaves,
                    first_join: log.first_join,
                    last_join: log.last_join,
                    last_leave: log.last_leave,
                }),
                ..Default::default()
            };
        }
        let (today_rows, month_rows, all_time) = {
            let conn = fake_ledger(now).lock();
            let sums = |since: i64| -> Vec<(String, i64)> {
                let mut stmt = conn
                    .prepare("SELECT source, SUM(points) FROM ledger WHERE user_id = ?1 AND ts >= ?2 GROUP BY source ORDER BY 2 DESC")
                    .unwrap();
                stmt.query_map(rusqlite::params![id as i64, since], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().flatten().collect()
            };
            let today = super::scorers::day_bounds(now, 0).0;
            (sums(today), sums(super::super::super::points::month_start(now)), sums(0).iter().map(|(_, n)| n).sum::<i64>())
        };
        let seed = id % 97;
        let house = if id >= 2000 { Some(HOUSES_KEYS[((id - 2000) % 4) as usize].to_string()) } else { Some(HOUSES_KEYS[(id % 4) as usize].to_string()) };
        let hours: Vec<i64> = (0..24).map(|h: i64| {
            let evening = (h - 21).abs().min((h + 3).abs());
            ((12 - evening.min(12)) * (3 + seed as i64 % 5) + if (10..14).contains(&h) { 9 } else { 0 }).max(0)
        }).collect();
        MemberStats {
            house,
            captain: id == 2000 || id == 2002,
            muggle: id == 2043,
            today: today_rows,
            month: month_rows,
            all_time: all_time + 140,
            house_rank: Some((1 + (seed % 7) as usize, 38)),
            weekly_this_week: 3,
            messages_today: 17 + seed as i64 % 9,
            chat_counted_today: 14 + seed as i64 % 9,
            messages_7d: 164 + seed as i64 * 2,
            messages_30d: 712 + seed as i64 * 9,
            top_channels: vec![(21, 318), (23, 201), (22, 96), (32, 61), (24, 36)],
            hours,
            voice_today_secs: 42 * 60,
            voice_points_today_secs: 42 * 60,
            voice_7d_secs: 385 * 60,
            quiz_all: 214,
            quiz_month: 37,
            fights: 58,
            wins: 34,
            crowns: 2,
            snitch_month: 5,
            joins: Some(JoinSummary {
                joins: 3,
                leaves: 2,
                first_join: Some("2023-02-11T18:04:00+00:00".into()),
                last_join: Some("2026-06-02T15:40:00+00:00".into()),
                last_leave: Some("2026-05-28T09:12:00+00:00".into()),
            }),
        }
    }

    async fn member_seen(&self, id: u64, now: i64) -> Vec<super::members::SeenMessage> {
        let lines = [
            ("chat", 21, "Loduchand bhai, who's winning the house cup this month? Ravenclaw again?"),
            ("silent_read", 23, "bro that last quiz question about Sholay was criminal, nobody got it"),
            ("silent_read", 21, "chai break, back in 10"),
            ("chat", 32, "can you give me a hint for the koto today? not the answer, just a hint"),
            ("silent_read", 22, "this meme is literally Dev every Monday 💀"),
            ("chat", 21, "roast Arjun's fantasy team please, he picked 4 bowlers"),
            ("silent_read", 23, "RCB will win this year, I'm not taking questions"),
        ];
        let _ = id;
        lines
            .iter()
            .enumerate()
            .map(|(i, (kind, ch, text))| super::members::SeenMessage {
                ts: now - 1300 - (i as i64) * 5_400,
                channel_id: Some(*ch),
                kind: kind.to_string(),
                text: text.to_string(),
            })
            .collect()
    }

    async fn memories(&self) -> Vec<super::members::MemoryEntry> {
        let now = chrono::Utc::now().timestamp();
        let m = |slug: &str, title: &str, content: &str, days: i64, tags: &[&str]| super::members::MemoryEntry {
            slug: slug.into(),
            title: title.into(),
            content: content.into(),
            ts: now - days * 86_400,
            tags: tags.iter().map(|t| t.to_string()).collect(),
            keywords: vec![],
        };
        vec![
            m("people-sameer", "Sameer", "Sameer (DiscordId: 2012) is a Gryffindor who never misses quiz night. Supports RCB loudly and takes roasts about it well. Asked the bot to stop calling him 'Sam'.", 3, &["people"]),
            m("running-jokes", "Running jokes", "Dev and his Monday memes. Sameer's RCB prediction every April. Zoya disappears for a month every exam season.", 12, &["jokes"]),
            m("quiz-night", "Quiz night", "Every Friday at 9 PM in #quiz. Kabir hosts. Sameer and Yash usually top the board.", 20, &["events"]),
            m("snitch-rules", "Snitch rules", "Drops land in general, memes and desi-banter. Nobody may camp a channel.", 30, &["games"]),
        ]
    }

    async fn activity(&self, now: i64) -> Vec<super::super::profiles::Activity> {
        let conn = fake_ledger(now).lock();
        let mut points = std::collections::HashMap::new();
        let _ = super::profiles::ledger_points(&conn, now - 30 * 86_400, &mut |u, _, n| {
            points.insert(u, n);
        });
        (0..ROSTER.len() as u64)
            .map(|i| super::super::profiles::Activity {
                user_id: 2000 + i,
                messages: ((i * 37 + 11) % 97) as i64 * 9,
                voice_secs: ((i * 53 + 7) % 41) as i64 * 1_500,
                points: points.get(&(2000 + i)).copied().unwrap_or(0),
                house: Some(HOUSES_KEYS[(i % 4) as usize].to_string()),
                muggle: i == 43,
            })
            .collect()
    }

    async fn member_messages(&self, id: u64, now: i64) -> Vec<super::super::profiles::RawMessage> {
        let m = |ago: i64, channel: u64, dm: bool, text: &str| super::super::profiles::RawMessage {
            ts: now - ago,
            channel_id: Some(channel),
            parent_id: None,
            is_dm: dm,
            text: text.to_string(),
        };
        let chatter = [
            (21, "gm gm, chai ready? ☕"),
            (23, "RCB this year for sure, write it down"),
            (32, "koto today was brutal, took me 6 tries"),
            (22, "this meme is Dev every monday 💀"),
            (21, "Loduchand who is winning the house cup"),
            (24, "Arijit on loop again"),
            (32, "quiz night friday? I'm in"),
            (23, "bhai <@2010> your fantasy team has 4 bowlers https://fantasy.example.com/team/9"),
        ];
        let mut out: Vec<_> = (0..48).map(|i| {
            let (c, t) = chatter[i % chatter.len()];
            m(3_000 + i as i64 * 40_000, c, false, t)
        }).collect();
        out.push(m(5_000, SAFE, false, "SECRET-SAFE I've been struggling a lot lately"));
        out.push(m(6_000, 77, false, "SECRET-THREAD in a thread under safe corner"));
        out.push(m(7_000, 5_000, true, "SECRET-DM just between you and me"));
        out.push(m(8_000, 999, false, "SECRET-UNKNOWN somewhere private"));
        out.push(m(9_000, 21, false, "[replying to @Dev: \"SECRET-QUOTE someone else's words\"]\nlol same"));
        let _ = id;
        out
    }

    fn thread_parent(&self, channel: u64) -> Option<u64> {
        match channel {
            77 => Some(SAFE),
            78 => Some(21),
            _ => None,
        }
    }

    async fn search_window(&self, filter: super::search::Filter) -> anyhow::Result<super::search::Window> {
        let conn = fake_history().lock();
        Ok(super::search::read_window(&conn, "lodu", &filter)?)
    }

    async fn msglog_said(&self, filter: super::super::super::msglog::SaidFilter) -> anyhow::Result<super::super::super::msglog::Said> {
        Ok(super::super::super::msglog::list_said(fake_log().store.lock().conn(), &filter)?)
    }

    async fn kalesh_authors(&self, people: Vec<u64>, since_ms: i64, until_ms: i64, channel: Option<u64>) -> anyhow::Result<Vec<super::super::super::msglog::SaidRow>> {
        super::kalesh::fake::authors(people, since_ms, until_ms, channel)
    }

    async fn kalesh_picture(&self, message: u64, n: usize) -> Option<super::super::super::msglog::Picture> {
        super::kalesh::fake::picture(message, n)
    }

    /// The Deep dive reads the same log the Messages page does, not the Kalesh
    /// fixture, so a dive and a look at someone's messages agree.
    async fn deepdive_messages(&self, member: u64, since_ms: i64, until_ms: i64) -> anyhow::Result<Vec<super::super::super::msglog::SaidRow>> {
        let limit = super::super::super::deepdive::MAX_ROWS + 1;
        Ok(super::super::super::kalesh::authors_between(fake_log().store.lock().conn(), &[member], since_ms, until_ms, None, limit)?)
    }

    async fn kalesh_channel(&self, channel: u64, since_ms: i64, until_ms: i64) -> anyhow::Result<Vec<super::super::super::msglog::SaidRow>> {
        super::kalesh::fake::channel(channel, since_ms, until_ms)
    }

    async fn kalesh_summarise(&self, prompt: String) -> anyhow::Result<super::super::super::kalesh::Reply> {
        super::kalesh::fake::summarise(prompt)
    }

    async fn msglog_coverage(&self) -> Option<super::super::super::msglog::Coverage> {
        super::super::super::msglog::coverage(fake_log().store.lock().conn()).ok()
    }

    async fn msglog_authors(&self, sensitive: Vec<u64>) -> Vec<super::super::super::msglog::Author> {
        super::super::super::msglog::authors(fake_log().store.lock().conn(), &sensitive).unwrap_or_default()
    }

    async fn msglog_deleted(&self, filter: super::super::super::msglog::ListFilter) -> anyhow::Result<super::super::super::msglog::Page<super::super::super::msglog::DeletedRow>> {
        Ok(super::super::super::msglog::list_deleted(fake_log().store.lock().conn(), &filter)?)
    }

    async fn msglog_edited(&self, filter: super::super::super::msglog::ListFilter) -> anyhow::Result<super::super::super::msglog::Page<super::super::super::msglog::EditedRow>> {
        Ok(super::super::super::msglog::list_edited(fake_log().store.lock().conn(), &filter)?)
    }

    async fn msglog_blocked(&self, filter: super::super::super::msglog::ListFilter) -> anyhow::Result<super::super::super::msglog::Page<super::super::super::msglog::BlockedRow>> {
        Ok(super::super::super::msglog::list_blocked(fake_log().store.lock().conn(), &filter)?)
    }

    async fn msglog_file(&self, message: u64, n: usize) -> Option<(Vec<u8>, &'static str)> {
        let store = fake_log().store.lock();
        super::super::super::msglog::deleted_file(store.conn(), store.root(), message, n)
    }

    // Automatic moderation reads its own store, which `store()` seeds.
    async fn automod_flags(&self, filter: super::super::super::automod_store::ListFilter) -> Option<super::super::super::automod_store::Page> {
        automod::read(move |conn| super::super::super::automod_store::list(conn, &filter).ok()).await.flatten()
    }

    async fn automod_totals(&self, since: i64) -> Option<super::super::super::automod_store::Totals> {
        automod::read(move |conn| super::super::super::automod_store::totals(conn, since).ok()).await.flatten()
    }

    async fn automod_by_member(&self, since: i64, limit: usize) -> Option<Vec<super::super::super::automod_store::MemberCount>> {
        automod::read(move |conn| super::super::super::automod_store::by_member(conn, since, limit).ok()).await.flatten()
    }

    fn member_house(&self, id: u64) -> Option<&'static super::super::super::house::House> {
        // Some of those who left still have their row in the house store.
        if (3000..3100).contains(&id) {
            return (id % 3 != 0).then(|| super::super::super::house::house(HOUSES_KEYS[(id % 4) as usize])).flatten();
        }
        self.cached_member(id)?;
        let key = if id >= 2000 { HOUSES_KEYS[((id - 2000) % 4) as usize] } else { HOUSES_KEYS[(id % 4) as usize] };
        super::super::super::house::house(key)
    }

    async fn join_logs(&self) -> Vec<super::left::JoinRow> {
        fake_joinlog(chrono::Utc::now().timestamp())
    }

    async fn left_stats(&self, ids: Vec<u64>, now: i64) -> std::collections::HashMap<u64, super::left::LeftStats> {
        let conn = fake_ledger(now).lock();
        ids.into_iter()
            .map(|id| {
                // 3009 is someone the databases never recorded at all.
                if id == 3009 {
                    return (id, super::left::LeftStats::default());
                }
                let seed = id % 89;
                let points: i64 = conn
                    .query_row("SELECT COALESCE(SUM(points), 0) FROM ledger WHERE user_id = ?1", rusqlite::params![id as i64], |r| r.get(0))
                    .unwrap_or(0);
                let all = 40 + (seed as i64 * 37) % 4_000;
                (
                    id,
                    super::left::LeftStats {
                        points: points + (seed as i64 * 11) % 300,
                        messages_30d: if seed % 5 == 0 { 0 } else { (seed as i64 * 3) % 120 },
                        messages_all: all,
                        voice_30d_secs: ((seed as i64 * 17) % 400) * 60,
                        last_message_day: Some(super::super::super::points::ist_day(now - ((seed as i64 * 3) % 90) * 86_400)),
                        muggle: id == 3004,
                    },
                )
            })
            .collect()
    }

    fn duels(&self, since: i64) -> Vec<(u64, u64, i64)> {
        let now = chrono::Utc::now().timestamp();
        let pairs = [(2012u64, 2010u64, 9usize, 5usize), (2004, 2016, 6, 6), (2023, 2001, 7, 2), (2008, 2020, 3, 4), (2030, 2005, 4, 1)];
        let mut out = Vec::new();
        for (i, (a, b, wa, wb)) in pairs.iter().enumerate() {
            for k in 0..(*wa + *wb) {
                let ts = now - ((k * 7 + i * 3) as i64 % 28) * 86_400 - (k as i64 * 3_600);
                out.push(if k < *wa { (*a, *b, ts) } else { (*b, *a, ts) });
            }
        }
        out.into_iter().filter(|d| d.2 >= since).collect()
    }

    /// Voice stretches for the Deep dive: three rooms over the last few days,
    /// some of them shared, and one for a member who has since left.
    fn voice_stays(&self, start: i64, end: i64, _now: i64) -> Vec<super::super::super::deepdive::VoiceStay> {
        let now = chrono::Utc::now().timestamp();
        let (hour, day) = (3_600i64, 86_400i64);
        let raw: &[(u64, u64, i64, i64)] = &[
            // Lounge last night: Sameer for two hours, Dev for most of it, Riya briefly.
            (2012, 41, now - 20 * hour, now - 18 * hour),
            (2010, 41, now - 20 * hour, now - 19 * hour),
            (2013, 41, now - 19 * hour, now - 19 * hour + 30),
            // Gaming, two days ago, Sameer and Dev again.
            (2012, 42, now - 2 * day, now - 2 * day + hour),
            (2010, 42, now - 2 * day, now - 2 * day + hour),
            // Sameer alone, five days ago.
            (2012, 41, now - 5 * day, now - 5 * day + 40 * 60),
            // Someone who has since left, on their last night here.
            (3003, 41, now - 3 * day, now - 3 * day + 90 * 60),
            (2010, 41, now - 3 * day, now - 3 * day + 45 * 60),
        ];
        raw.iter()
            .filter(|(_, _, s, e)| *e > start && *s < end)
            .map(|(user_id, channel_id, s, e)| super::super::super::deepdive::VoiceStay {
                user_id: *user_id,
                channel_id: *channel_id,
                start: *s,
                end: *e,
            })
            .collect()
    }

    async fn points_between(&self, id: u64, from: i64, to: i64) -> Vec<(String, i64)> {
        let conn = fake_ledger(chrono::Utc::now().timestamp()).lock();
        let mut stmt = match conn.prepare("SELECT source, SUM(points) FROM ledger WHERE user_id = ?1 AND ts >= ?2 AND ts < ?3 GROUP BY source") {
            Ok(stmt) => stmt,
            Err(_) => return Vec::new(),
        };
        let mut out: Vec<(String, i64)> = stmt
            .query_map(rusqlite::params![id as i64, from, to], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
            .map(|rows| rows.flatten().filter(|(_, n)| *n != 0).collect())
            .unwrap_or_default();
        out.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        out
    }

    fn hour_counts(&self, _since_day: &str) -> Vec<(u64, i64, i64, i64)> {
        (0..ROSTER.len() as u64)
            .map(|i| {
                let total = 150 + ((i * 97) % 900) as i64;
                let night = total * ((i * 13) % 37) as i64 / 100;
                let early = total * ((i * 29) % 23) as i64 / 100;
                (2000 + i, night, early, total)
            })
            .collect()
    }

    async fn history_requests(
        &self,
        since: i64,
        progress: Arc<dyn Fn(usize) + Send + Sync>,
    ) -> anyhow::Result<Vec<super::super::insights::StoredRequest>> {
        use super::super::insights::StoredRequest;
        let base = since.max(chrono::Utc::now().timestamp() - 86_400);
        let r = |ts: i64, author: u64, id: u64, channel: u64, replied: Option<u64>| StoredRequest {
            ts: base + ts,
            author,
            message_id: id,
            channel_id: Some(channel),
            is_dm: false,
            replied_message_id: replied,
            mentions: vec![],
        };
        progress(5);
        Ok(vec![
            r(10, 3101, 910_001, 21, None),
            r(20, 3102, 910_002, 21, Some(910_001)),
            r(30, 3101, 910_003, 21, Some(910_002)),
            r(40, 3102, 910_004, SAFE, Some(910_003)),
            r(50, 3103, 910_005, 21, Some(999_999_999)),
        ])
    }

    async fn ask_model(&self, prompt: String) -> anyhow::Result<(String, String)> {
        use std::sync::atomic::Ordering;
        PROMPTS.lock().push(prompt);
        let call = MODEL_CALLS.fetch_add(1, Ordering::SeqCst);
        let delay = MODEL_DELAY_MS.load(Ordering::SeqCst);
        if delay > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
        }
        let bad = match MODEL_MODE.load(Ordering::SeqCst) {
            0 => false,
            1 => {
                MODEL_MODE.store(0, Ordering::SeqCst);
                true
            }
            _ => true,
        };
        let _ = call;
        if bad {
            return Ok(("Sorry, I can't help with that.".into(), "fake/model-1".into()));
        }
        if PROMPTS.lock().last().is_some_and(|p| p.contains("writing one scheduled post")) {
            return Ok((
                "\"Chai or coffee, and what's your go-to order at the tapri? ☕ Bonus points if it's as dramatic as <@2010>'s. @everyone answer below!\"".into(),
                "fake/model-1".into(),
            ));
        }
        Ok((
            json!({
                "summary": "Shows up most evenings in #general and #desi-banter with cricket takes and quiz chatter. Plays Koto and quiz nights regularly, often teasing <@2010> about fantasy picks. Friendly, fast replies. See https://example.com",
                "interests": ["cricket (RCB)", "quiz nights", "Koto", "memes", "Arijit songs"],
                "style": "Short Hinglish messages, lots of 💀 and ☕, jokes more than arguments.",
                "games": "Regular in quiz and Koto; wins some fights, caught a few Snitches.",
                "vibe_with_bot": "Asks the bot for standings and hints; playful.",
                "suggested_tone": "light_roast",
                "tone_reason": "Enjoys banter and dishes it out himself.",
                "roast_material": ["six tries at Koto on a good day", "the annual RCB prediction"],
                "avoid": ["exam results"]
            })
            .to_string(),
            "fake/model-1".into(),
        ))
    }

    fn house_standings(&self, now: i64) -> Vec<super::super::posts::Standing> {
        let conn = fake_ledger(now).lock();
        let points = |f: fn(&rusqlite::Connection, i64) -> rusqlite::Result<std::collections::HashMap<&'static str, i64>>| f(&conn, super::super::super::points::month_start(now)).unwrap_or_default();
        super::super::posts::standings_from(&points(super::super::super::points::house_totals))
    }

    async fn send_test_post(&self, reminder: &Reminder) -> Result<(), String> {
        TEST_POSTS.lock().push(reminder.id);
        Ok(())
    }

    async fn join_summary(&self, id: u64) -> Option<super::members::JoinSummary> {
        use super::members::JoinSummary;
        let at = |t: &str| Some(t.to_string());
        match id {
            LUCKY => Some(JoinSummary { joins: 2, leaves: 2, first_join: at("2024-03-02T10:00:00+00:00"), last_join: at("2025-11-20T18:30:00+00:00"), last_leave: at("2026-09-07T09:54:54+00:00") }),
            1007 => Some(JoinSummary { joins: 6, leaves: 6, first_join: at("2023-01-05T12:00:00+00:00"), last_join: at("2026-09-11T20:10:00+00:00"), last_leave: at("2026-09-12T08:00:00+00:00") }),
            _ if self.cached_member(id).is_some() => Some(JoinSummary { joins: 3, leaves: 2, first_join: at("2023-02-11T18:04:00+00:00"), last_join: at("2026-06-02T15:40:00+00:00"), last_leave: at("2026-05-28T09:12:00+00:00") }),
            _ => None,
        }
    }

    async fn user(&self, id: u64) -> Option<MemberInfo> {
        OUTSIDERS.iter().find(|p| p.0 == id).map(person).or_else(|| self.cached_member(id))
    }

    async fn send_unpinged(&self, channel: u64, text: String) -> Result<(), String> {
        UNPINGED_POSTS.lock().push((channel, text));
        Ok(())
    }

    async fn cancel_trade(&self, id: i64, by: u64) -> Result<super::super::super::frog_trade::Trade, String> {
        let db = super::super::super::frog_store::db().ok_or("The frog store isn't open.")?;
        let closed = super::super::super::frog_trade::close(&db.lock(), id, "cancelled", Some(by), chrono::Utc::now().timestamp()).map_err(|e| e.to_string())?;
        closed.ok_or_else(|| "That offer isn't open any more.".to_string())
    }

    /// A frog opened straight in the store, as if Discord took the post.
    async fn drop_frog(&self, channel: u64, by: u64) -> Result<super::super::super::frog_store::Drop, String> {
        use super::super::super::frog_store as store;
        let db = store::db().ok_or("The frog store isn't open.")?;
        let conn = db.lock();
        if store::channel_busy(&conn, channel) {
            return Err("A frog is already hopping about in that channel.".into());
        }
        let wizard = store::pick_wizard(&conn, 0.1, 0.6).ok_or("No wizard is switched on.")?;
        let riddle = store::pick_riddle(&conn, wizard.rarity.difficulty(), 0.0).ok_or("The riddle bank is empty.")?;
        let now = chrono::Utc::now().timestamp();
        let pending = store::start_drop(&conn, channel, &wizard, &riddle, now, Some(by)).map_err(|e| e.to_string())?;
        store::mark_open(&conn, pending.id, 1_300_000_000_000_000_000 + pending.id as u64, now, 300)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "The frog vanished.".to_string())
    }

    /// The real decisions - the claim on the arena, the minutes, who is tagged -
    /// but nothing is posted: a test must never call a melee for real.
    async fn start_battle(
        &self,
        minutes: Option<i64>,
        ping: Option<&str>,
    ) -> Result<super::super::super::battle::StartedBattle, String> {
        super::super::super::battle::start_plan_for_tests(FIGHT_CHANNEL, minutes, ping)
    }

    fn scorers(&self, days_back: i64, now: i64) -> Option<Vec<super::scorers::ScorerData>> {
        let (start, end) = super::scorers::day_bounds(now, days_back);
        let conn = fake_ledger(now).lock();
        let ledger = super::scorers::read_ledger(&conn, start, end).ok()?;
        let members: std::collections::HashMap<u64, String> =
            (0..ROSTER.len() as u64).map(|i| (2000 + i, HOUSES_KEYS[(i % 4) as usize].to_string())).collect();
        let messages = (0..ROSTER.len() as u64).map(|i| (2000 + i, ((i * 7 + days_back as u64 * 3) % 31) as i64)).collect();
        let voice = (0..ROSTER.len() as u64).map(|i| (2000 + i, (((i * 13) % 75) * 60) as i64)).collect();
        let optouts = [2043u64].into_iter().collect();
        Some(super::scorers::assemble(ledger, &members, &messages, &voice, &optouts, 20, 3600))
    }
}

pub const SAFE: u64 = 1543162777642868736;
/// #fight-fight-fight in the fake server: the arena a battle would open in.
const FIGHT_CHANNEL: u64 = 31;

/// Lucky, whose special welcome is seeded, and the two who missed him: Discord
/// knows them, the fake server's member list doesn't.
const LUCKY: u64 = 459076776266694670;
const OUTSIDERS: &[(u64, &str, &str, u32)] = &[
    (LUCKY, "Lucky", "lucky.exe", 40),
    (302861753409208322, "Def Not Kohli", "defnotkohli", 205),
    (1453059765692272765, "MahoganyDesk", "mahoganydesk", 20),
];
static UNPINGED_POSTS: std::sync::LazyLock<parking_lot::Mutex<Vec<(u64, String)>>> = std::sync::LazyLock::new(|| parking_lot::Mutex::new(Vec::new()));

/// How the fake model answers: 0 well, 1 badly once then well, 2 always badly.
static MODEL_MODE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
static MODEL_CALLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static MODEL_DELAY_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static TEST_POSTS: std::sync::LazyLock<parking_lot::Mutex<Vec<i64>>> = std::sync::LazyLock::new(|| parking_lot::Mutex::new(Vec::new()));
static PROMPTS: std::sync::LazyLock<parking_lot::Mutex<Vec<String>>> = std::sync::LazyLock::new(|| parking_lot::Mutex::new(Vec::new()));

const HOUSES_KEYS: [&str; 4] = ["gryffindor", "slytherin", "ravenclaw", "hufflepuff"];

/// Members of the fake houses, ids 2000 and up; the member at `id % 4` picks the house.
const ROSTER: &[&str] = &[
    "Aarav", "Diya", "Kabir", "Meera", "Vihaan", "Anaya", "Rohan", "Zoya", "Arjun", "Ishita", "Dev", "Tanvi",
    "Sameer", "Riya", "Yash", "Nisha", "Aditya", "Pooja", "Karan", "Sana", "Nikhil", "Aisha", "Rahul", "Kavya",
    "Varun", "Myra", "Siddharth", "Neha", "Harsh", "Ira", "Kunal", "Mehak", "Parth", "Simran", "Aman", "Tara",
    "Om", "Jiya", "Vivek", "Anika", "Rudra", "Pari", "Laksh", "Muggle Mike",
];

static FAKE_AGENT: std::sync::LazyLock<parking_lot::Mutex<super::agent::AgentSettings>> = std::sync::LazyLock::new(|| {
    parking_lot::Mutex::new(super::agent::AgentSettings {
        name: "Loduchand".into(),
        description: "the resident bot of the MLCI Discord server".into(),
        system_prompt: "You are Loduchand, the bot of the MLCI server: a community of friends who chat about films, \
            games, cricket and life.\n\nSpeak like a friend in the group chat, not a customer-service agent. Keep \
            replies short unless someone asks for detail. Mix English and Hindi the way the members do.\n\nNever \
            share anyone's personal information, and stay out of arguments in #safe-corner."
            .into(),
        core: "# CORE\n\n## People\n- Kabir runs the quiz nights.\n- Meera prefers replies without emoji.\n\n\
            ## Running jokes\n- The Snitch always lands in #memes when nobody is around.\n"
            .into(),
        model: "openrouter/google/gemini-2.5-flash".into(),
        thinking_depth: 8,
        silent_read_initiative_chance: 0.04,
        max_tokens: Some(1200),
    })
});

/// The join log behind the "Left the server" page: id, the name the bot stored,
/// joins, leaves, hours since they last went, and days they were here before
/// that. A negative "hours" means they came back an hour after that leave.
const JOINLOG: &[(u64, &str, u32, u32, i64, i64)] = &[
    (3001, "ofcadeath", 4, 4, 3, 84),
    (3002, "kritika_x", 1, 1, 26, 412),
    (3003, "notyourbhai", 2, 2, 50, 9),
    (2019, "Sana", 1, 1, 96, 620),
    (3004, "quietkid", 1, 1, 220, 47),
    (3005, "aarav.dev", 3, 3, 400, 150),
    (3006, "meme_lord_99", 1, 1, 620, 5),
    (2031, "Mehak", 2, 2, 24 * 44, 300),
    (3007, "sleepyhead", 1, 1, 24 * 70, 210),
    (3008, "raghav", 1, 1, 24 * 88, 33),
    (3009, "ghost_account", 1, 1, 24 * 200, 2),
    (3010, "old_timer", 5, 5, 24 * 400, 900),
    // Gone for good, but the bot never saw them join: seeded from the old Dyno log.
    (3011, "dyno_only", 0, 1, 24 * 12, -1),
    // Left and came back: never in the list.
    (3012, "wapas_aagaya", 4, 3, -30, 260),
    // Never left at all.
    (3013, "still_here", 1, 0, 0, 500),
];

/// [`JOINLOG`] as the panel reads it.
fn fake_joinlog(now: i64) -> Vec<super::left::JoinRow> {
    let stamp = |ts: i64| chrono::DateTime::from_timestamp(ts, 0).unwrap().to_rfc3339();
    JOINLOG
        .iter()
        .map(|(id, name, joins, leaves, hours, here_days)| {
            let left = now - hours.abs() * 3600;
            let first = (*here_days >= 0).then(|| stamp(left - here_days * 86_400));
            super::left::JoinRow {
                id: *id,
                name: (*name).to_string(),
                joins: *joins,
                leaves: *leaves,
                first_join: first.clone(),
                // Someone who came back joined after they left; everyone else, before.
                last_join: first.as_ref().map(|_| if *hours < 0 { stamp(left + 3600) } else { stamp(left - 3600) }),
                last_leave: (*leaves > 0).then(|| stamp(left)),
            }
        })
        .collect()
}

/// A house ledger with about six weeks of made-up points, the busiest in the last day.
fn fake_ledger(now: i64) -> &'static parking_lot::Mutex<rusqlite::Connection> {
    static LEDGER: OnceLock<parking_lot::Mutex<rusqlite::Connection>> = OnceLock::new();
    LEDGER.get_or_init(|| {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(super::super::super::points::SCHEMA).unwrap();
        // Who is in which house, as house.db keeps it: the scoreboard page needs
        // it to know whose cards belong where.
        conn.execute_batch(
            "CREATE TABLE members (user_id INTEGER PRIMARY KEY, house TEXT NOT NULL, sorted_by TEXT NOT NULL DEFAULT 'hat', ts INTEGER NOT NULL DEFAULT 0);",
        )
        .unwrap();
        for i in 0..ROSTER.len() as u64 {
            conn.execute(
                "INSERT INTO members (user_id, house) VALUES (?1, ?2)",
                rusqlite::params![(2000 + i) as i64, HOUSES_KEYS[(i % 4) as usize]],
            )
            .unwrap();
        }
        let mut seed: u64 = 0x5eed_cafe;
        let mut roll = |n: u64| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) % n
        };
        let sources: &[(&str, i64, &str, u64)] = &[
            ("chat", 1, "Daily chat points", 30),
            ("voice", 1, "Time in voice", 18),
            ("quiz", 3, "Quiz round: 3 right", 14),
            ("koto", 2, "Solved today's Koto", 6),
            ("anagram", 2, "Anagram: PLANET", 6),
            ("cat", 1, "Caught a cat", 5),
            ("arena", 3, "Won a 1v1", 8),
            ("royale", 10, "Battle royale champion", 1),
            ("snitch", 5, "Caught the Snitch", 6),
            ("golden_snitch", 25, "Caught the Golden Snitch", 1),
            ("weekly", 3, "A post in #safe-corner about a rough week", 3),
            ("mod", 15, "Meme contest winner", 2),
        ];
        let weights: u64 = sources.iter().map(|s| s.3).sum();
        for i in 0..1400u64 {
            // Most rows are old; the last 200 fall in the past day.
            let age = if i >= 1200 { (1400 - i) * 420 + roll(300) } else { 86_400 + roll(40 * 86_400) };
            let mut pick = roll(weights);
            let source = sources.iter().find(|s| if pick < s.3 { true } else { pick -= s.3; false }).unwrap();
            let user = 2000 + roll(ROSTER.len() as u64);
            // Gryffindor and Ravenclaw are a little busier this month.
            let house = if roll(10) < 2 { [0usize, 2][roll(2) as usize] } else { ((user - 2000) % 4) as usize };
            let user = if house as u64 == (user - 2000) % 4 { user } else { 2000 + (house as u64) + (roll(10) * 4) % 40 };
            let points = source.1 + roll(source.1 as u64 + 1) as i64;
            let ts = now - age as i64;
            conn.execute(
                "INSERT INTO ledger (user_id, house, source, points, reason, day, ts) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                rusqlite::params![
                    if source.0 == "mod" { None } else { Some(user as i64) },
                    HOUSES_KEYS[house],
                    source.0,
                    points,
                    source.2,
                    super::super::super::points::ist_day(ts),
                    ts
                ],
            )
            .unwrap();
        }
        parking_lot::Mutex::new(conn)
    })
}

/// Cards for the fake server: the ten in play, spread over the roster so the
/// scoreboard has something to draw. Fixed, so it looks the same every run.
/// Aarav (2000) holds all ten, which is what marks a full set on the page.
fn fake_cards() -> &'static parking_lot::Mutex<rusqlite::Connection> {
    static CARDS: OnceLock<parking_lot::Mutex<rusqlite::Connection>> = OnceLock::new();
    CARDS.get_or_init(|| {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        super::super::super::frog_store::init(&conn).unwrap();
        let wizards: Vec<i64> = super::super::super::frog_store::wizards(&conn).iter().map(|w| w.id).collect();
        let mut seed: u64 = 0xc0ff_ee11;
        let mut roll = |n: u64| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) % n
        };
        let mut serial = 1i64;
        let mut give = |conn: &rusqlite::Connection, serial: &mut i64, user: u64, wizard: i64| {
            conn.execute(
                "INSERT INTO cards (serial, user_id, wizard_id, edition, ts, original_owner) VALUES (?1, ?2, ?3, ?1, 0, ?2)",
                rusqlite::params![*serial, user as i64, wizard],
            )
            .unwrap();
            *serial += 1;
        };
        for wizard in &wizards {
            give(&conn, &mut serial, 2000, *wizard);
        }
        for i in 1..ROSTER.len() as u64 {
            // The commoner cards are held more often than the rare ones, and a
            // good third of the roster holds nothing at all.
            let how_many = match roll(10) {
                0..=3 => 0,
                4..=7 => 1 + roll(3),
                _ => 3 + roll(6),
            };
            for _ in 0..how_many {
                let pick = (roll(100) * wizards.len() as u64 / 100) as usize;
                give(&conn, &mut serial, 2000 + i, wizards[pick.min(wizards.len() - 1)]);
            }
        }
        parking_lot::Mutex::new(conn)
    })
}

/// A stored-history table like vizier.db's, with a month of member chatter and
/// the bot's answers, plus the rows the message-search tests look for.
fn fake_history() -> &'static parking_lot::Mutex<rusqlite::Connection> {
    static HISTORY: OnceLock<parking_lot::Mutex<rusqlite::Connection>> = OnceLock::new();
    HISTORY.get_or_init(|| {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE session_history (uid TEXT PRIMARY KEY, agent_id TEXT NOT NULL, channel TEXT NOT NULL, topic TEXT,
                 timestamp INTEGER NOT NULL, content_type TEXT NOT NULL, data TEXT NOT NULL);
             CREATE INDEX idx_sh_agent_time ON session_history(agent_id, timestamp);",
        )
        .unwrap();
        let now_ms = chrono::Utc::now().timestamp_millis();
        let mut n = 0u64;
        let mut add = |ago_ms: i64, column: &str, ctype: &str, who: (u64, &str), text: &str, meta: Value| {
            n += 1;
            let data = json!({ "uid": format!("u{n}"), "content": { ctype: {
                "timestamp": "2026-09-14T10:00:00Z",
                "user": format!("@{} (DiscordId: {})", who.1, who.0),
                "content": { if n % 5 == 0 { "chat" } else { "silent_read" }: text },
                "metadata": meta,
                "attachments": [],
            }}})
            .to_string();
            conn.execute(
                "INSERT INTO session_history VALUES (?1, 'lodu', ?2, NULL, ?3, ?4, ?5)",
                rusqlite::params![format!("u{n}"), column, now_ms - ago_ms, ctype, data],
            )
            .unwrap();
            // Another agent's copy never shows.
            if n % 50 == 0 {
                conn.execute("INSERT INTO session_history VALUES (?1, 'other', ?2, NULL, ?3, 'Request', ?4)", rusqlite::params![format!("o{n}"), column, now_ms - ago_ms, data]).unwrap();
            }
        };
        let meta = |channel: u64, id: Option<u64>, reply: Option<(&str, &str)>| {
            json!({
                "discord_channel_id": channel.to_string(), "is_dm": false, "message_id": id.map(|i| i.to_string()),
                "is_reply_message": reply.is_some(), "replied_message_author": reply.map(|r| r.0), "replied_message_content": reply.map(|r| r.1),
                "sent_at": "2026-09-14 10:00:00 UTC",
            })
        };
        let chatter: &[(u64, &str)] = &[
            (32, "koto today was brutal, took me 6 tries"),
            (21, "gm gm, chai ready? ☕"),
            (23, "RCB this year for sure, write it down"),
            (32, "who solved koto in 3?? teach me"),
            (22, "this meme is Dev every monday 💀"),
            (24, "Arijit on loop again, no regrets"),
            (32, "bhai koto ka answer mat batana abhi, I'm still on try 4"),
            (21, "Loduchand who is winning the house cup this month?"),
            (31, "anyone up for a 1v1 in the arena?"),
            (22, "the snitch just dropped in memes and I missed it AGAIN"),
            (21, "chai break, back in 10"),
            (32, "that Sholay question in the quiz was criminal, nobody got it"),
            (32, "koto streak 14 days, don't jinx it"),
            (21, "who's on voice tonight? lounge at 10"),
            (23, "my fantasy team has 4 bowlers, send help"),
            (32, "quiz night friday? I'm in, Kabir better go easy"),
        ];
        let replies = [("Zoya", "who's playing koto today?"), ("Dev", "RCB will choke again, watch"), ("Meera", "quiz starts in 5, get in")];
        for i in 0..520u64 {
            let (channel, text) = chatter[(i as usize * 7) % chatter.len()];
            let who = 2000 + (i * 13) % 43;
            let ago = 40 * 60_000 + i as i64 * 4_700_000 + ((i * 977) % 600_000) as i64;
            let reply = (i % 6 == 2).then(|| replies[(i as usize / 6) % replies.len()]);
            add(ago, &format!("discord__{channel}"), "Request", (who, ROSTER[(who - 2000) as usize]), text, meta(channel, Some(1_300_000_000_000_000_000 + i), reply));
            if i % 2 == 0 {
                add(ago - 4_000, &format!("discord__{channel}"), "Response", (0, "Loduchand"), "koto hint: think of a fruit 🍋", json!({}));
            }
        }
        // What the search tests look for.
        let day = 86_400_000i64;
        add(2 * 3_600_000, "discord__21", "Request", (2012, "Sameer"), "Anyone seen the ZEBRAFISH meme?", meta(21, Some(7001), Some(("Dev", "which meme are you on about"))));
        add(2 * 3_600_000 + 10, "discord__5000", "Request", (2007, "Zoya"), "zebrafish secret in a DM", json!({ "discord_channel_id": "5000", "is_dm": true, "message_id": "7002" }));
        add(2 * 3_600_000 + 20, &format!("discord__{SAFE}"), "Request", (2012, "Sameer"), "zebrafish SECRET-SAFE", meta(SAFE, Some(7003), None));
        add(2 * 3_600_000 + 30, "discord__77", "Request", (2012, "Sameer"), "zebrafish SECRET-THREAD", meta(77, Some(7004), None));
        add(2 * 3_600_000 + 40, "discord__999", "Request", (2012, "Sameer"), "zebrafish SECRET-UNKNOWN", meta(999, Some(7005), None));
        add(3 * day, "discord__22", "Request", (2010, "Dev"), "zebrafish again lol", json!({ "discord_channel_id": "22", "is_dm": false }));
        add(3 * day + 10, "discord__21", "Request", (MEMBER, "Rohan"), "[replying to @Dev: \"zebrafish SECRET-QUOTE?\"]\nyes", meta(21, Some(7007), Some(("Dev", "zebrafish SECRET-QUOTE?"))));
        add(3 * day + 20, "discord__21", "Request", (2004, "Vihaan"), "[Private notes from the server mods about people in this message. zebrafish SECRET-NOTES]\n- @Vihaan: fine\n[End of notes]\nhello there", meta(21, Some(7008), None));
        add(3 * day + 30, "discord__21", "Response", (0, "Loduchand"), "zebrafish SECRET-BOT", json!({}));
        add(4 * day, "discord__78", "Request", (2008, "Arjun"), "zebrafish in a thread under general", meta(78, Some(7010), None));
        add(4 * day + 10, "discord__21__koto", "Request", (2008, "Arjun"), "zebrafish with a topic", meta(21, Some(7011), None));
        add(5 * day, "discord__21", "Request", (20_120, "Imposter"), "zebrafish from someone else", meta(21, Some(7012), None));
        add(60 * day, "discord__21", "Request", (2012, "Sameer"), "zebrafish from long ago", meta(21, Some(7013), None));
        add(2 * day, "discord__23", "Request", (2023, "Kavya"), &format!("{} So yes, the zebrafish thing was real. {}",
            "Okay long story. We went to the aquarium on Saturday because the metro was shut, and the whole group decided it was a good idea to argue about which fish would win a 1v1 in the arena. Dev said shark, obviously, Zoya said octopus because of the eight arms, and Nikhil kept saying the tiny striped one in the corner tank.",
            "The guide told us they can regrow parts of their heart, which honestly is more than I can say for RCB fans every April. Anyway, if anyone wants to go again next weekend, I'm in, but Nikhil is not choosing the snacks this time."), meta(23, Some(7019), Some(("Nikhil", "wait what happened at the aquarium"))));
        add(1 * day, "discord__23", "Request", (2003, "Meera"), "ÉCLAIR au café, anyone?", meta(23, Some(7014), None));
        add(1 * day + 10, "discord__23", "Request", (2003, "Meera"), "this is 100% real", meta(23, Some(7015), None));
        add(1 * day + 20, "discord__23", "Request", (2003, "Meera"), "this is 1000 real", meta(23, Some(7016), None));
        add(1 * day + 30, "discord__23", "Request", (2003, "Meera"), "snake a_b case", meta(23, Some(7017), None));
        add(1 * day + 40, "discord__23", "Request", (2003, "Meera"), "snake aXb case", meta(23, Some(7018), None));
        for i in 0..7i64 {
            add(6 * day + i * 3_600_000, "discord__24", "Request", (2011, "Tanvi"), &format!("pagetoken number {}", i + 1), meta(24, Some(7100 + i as u64), None));
        }
        add(29 * day + 20 * 3_600_000, "discord__21", "Request", (2012, "Sameer"), "the oldtoken is here", meta(21, Some(7200), None));
        parking_lot::Mutex::new(conn)
    })
}

// --- the fake message log ----------------------------------------------------------------

/// A message id sent at `ms`.
fn snowflake(ms: i64, seq: u64) -> u64 {
    (((ms - 1_420_070_400_000) as u64) << 22) | (seq & 0x3f_ffff)
}

/// A made-up picture: a gradient with a few shapes, as PNG bytes.
pub fn fake_png(w: u32, h: u32, hue: f32) -> Vec<u8> {
    use tiny_skia::{Color, FillRule, GradientStop, LinearGradient, Paint, PathBuilder, Pixmap, Point, Rect, SpreadMode, Transform};
    let rgb = |hue: f32, s: f32, l: f32| {
        let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
        let hp = (hue.rem_euclid(360.0)) / 60.0;
        let x = c * (1.0 - (hp % 2.0 - 1.0).abs());
        let (r, g, b) = match hp as u32 { 0 => (c, x, 0.0), 1 => (x, c, 0.0), 2 => (0.0, c, x), 3 => (0.0, x, c), 4 => (x, 0.0, c), _ => (c, 0.0, x) };
        let m = l - c / 2.0;
        Color::from_rgba(r + m, g + m, b + m, 1.0).unwrap()
    };
    let mut px = Pixmap::new(w, h).unwrap();
    let (wf, hf) = (w as f32, h as f32);
    let mut paint = Paint::default();
    paint.shader = LinearGradient::new(
        Point::from_xy(0.0, 0.0),
        Point::from_xy(wf, hf),
        vec![GradientStop::new(0.0, rgb(hue, 0.65, 0.58)), GradientStop::new(1.0, rgb(hue + 70.0, 0.6, 0.32))],
        SpreadMode::Pad,
        Transform::identity(),
    )
    .unwrap();
    px.fill_rect(Rect::from_xywh(0.0, 0.0, wf, hf).unwrap(), &paint, Transform::identity(), None);
    let mut dot = Paint::default();
    dot.anti_alias = true;
    for (i, (cx, cy, r)) in [(0.72, 0.38, 0.22), (0.28, 0.62, 0.14), (0.52, 0.8, 0.09), (0.15, 0.22, 0.06)].iter().enumerate() {
        let c = rgb(hue + 180.0 + i as f32 * 25.0, 0.7, 0.7);
        dot.set_color_rgba8((c.red() * 255.0) as u8, (c.green() * 255.0) as u8, (c.blue() * 255.0) as u8, 200);
        if let Some(path) = PathBuilder::from_circle(cx * wf, cy * hf, r * hf) {
            px.fill_path(&path, &dot, FillRule::Winding, Transform::identity(), None);
        }
    }
    let mut bar = Paint::default();
    bar.set_color_rgba8(255, 255, 255, 230);
    for (y, width) in [(0.07, 0.62), (0.86, 0.44)] {
        px.fill_rect(Rect::from_xywh(wf * 0.06, hf * y, wf * width, hf * 0.06).unwrap(), &bar, Transform::identity(), None);
    }
    px.encode_png().unwrap()
}

pub struct FakeLog {
    _dir: tempfile::TempDir,
    pub store: parking_lot::Mutex<super::super::super::msglog::Store>,
    /// A message nobody deleted, with a saved picture.
    pub kept: u64,
    /// A deleted message whose stored picture paths try to leave the folder.
    pub evil: u64,
    /// Zoya's deleted meme, with one picture.
    pub meme: u64,
}

/// The message log with a month of deletions and edits, pictures included.
fn fake_log() -> &'static FakeLog {
    static LOG: OnceLock<FakeLog> = OnceLock::new();
    LOG.get_or_init(|| {
        use super::super::super::msglog::{Attachment, Deletion, NewMessage, Place, Store, StoredFile, day_folder};
        let dir = tempfile::tempdir().unwrap();
        let now = chrono::Utc::now().timestamp_millis();
        let (min, hour, day) = (60_000i64, 3_600_000i64, 86_400_000i64);
        let mut store = Store::open(&dir.path().join("msglog.db"), dir.path().join("msglog"), now - 20 * day).unwrap();
        let mut seq = 0u64;
        let mut next_id = |ms: i64| {
            seq += 1;
            snowflake(ms, seq)
        };
        let at = |c: u64, name: &str, parent: Option<u64>| Place { channel_id: c, parent_id: parent, channel_name: name.into() };
        // The roster, plus the names the join log kept for people who have left.
        let name_of = |uid: u64| match uid {
            MEMBER => "Rohan".to_string(),
            _ => match JOINLOG.iter().find(|p| p.0 == uid) {
                Some((_, name, ..)) => (*name).to_string(),
                None => uid.checked_sub(2000).and_then(|i| ROSTER.get(i as usize)).map(|n| n.to_string()).unwrap_or_else(|| format!("member {}", uid)),
            },
        };
        let att = |id: u64, name: &str, kind: Option<&str>, size: u64| Attachment { id, filename: name.into(), content_type: kind.map(String::from), size, url: String::new() };
        fn keep(store: &mut Store, m: &NewMessage, pics: &[Vec<u8>]) {
            store.insert_new(m).unwrap();
            for (n, bytes) in pics.iter().enumerate() {
                let rel = format!("{}/{}_{}.png", day_folder(m.created_ms), m.message_id, n);
                let path = store.root().join(&rel);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(&path, bytes).unwrap();
                store.saved(m.message_id, StoredFile { n, path: rel, bytes: bytes.len() as u64, name: m.attachments[n].filename.clone() }).unwrap();
            }
        }
        let mut msg = |sent: i64, uid: u64, place: Place, text: &str, attachments: Vec<Attachment>| NewMessage {
            message_id: next_id(sent),
            place,
            guild_id: 900,
            author_id: uid,
            author_name: name_of(uid),
            avatar: String::new(),
            content: text.into(),
            created_ms: sent,
            reply_to: None,
            reply_author: None,
            reply_text: None,
            attachments,
        };
        let gone = |store: &mut Store, ids: Vec<u64>, place: Place, when: i64, bulk: bool| {
            store.delete(&Deletion { ids, place, ts_ms: when, bulk }, 7).unwrap();
        };
        // Who the audit log says deleted them: a mod, a bot, or nobody on record (their own).
        let deleted_by = |store: &mut Store, ids: &[u64], author: u64, channel: u64, when: i64, bulk: bool, who: Option<(u64, &str, bool)>| {
            use super::super::super::msglog::{AuditDelete, Removal};
            let removals: Vec<Removal> = ids.iter().map(|id| Removal { message_id: *id, author_id: author, channel_id: channel, ts_ms: when, bulk }).collect();
            let entries: Vec<AuditDelete> = who
                .map(|(id, name, bot)| AuditDelete {
                    id: snowflake(when + 700, 99),
                    executor: id,
                    executor_name: name.into(),
                    executor_bot: bot,
                    target: Some(if bulk { channel } else { author }),
                    channel: (!bulk).then_some(channel),
                    count: ids.len() as u64,
                    bulk,
                })
                .into_iter()
                .collect();
            store.record_deleters(&removals, Some(&entries)).unwrap();
        };

        // Older than the longest period: never listed, but its pictures are asked for.
        let evil = msg(now - 40 * day, 2036, at(24, "music", None), "old", vec![]);
        keep(&mut store, &evil, &[]);
        gone(&mut store, vec![evil.message_id], at(24, "music", None), now - 40 * day + min, false);
        let paths = json!([{ "n": 0, "path": "../msglog.db", "bytes": 1, "name": "a.png" }, { "n": 1, "path": "deleted/../../msglog.db", "bytes": 1, "name": "b.png" }, { "n": 2, "path": "/etc/hosts", "bytes": 1, "name": "c.png" }]);
        store.conn().execute("UPDATE deleted SET stored_files_json = ?1 WHERE message_id = ?2", rusqlite::params![paths.to_string(), evil.message_id as i64]).unwrap();

        // Edits and deletions, oldest first.
        let tanvi = msg(now - 26 * day, 2011, at(23, "desi-banter", None), "unpopular opinion: filter coffee > chai", vec![]);
        keep(&mut store, &tanvi, &[]);
        gone(&mut store, vec![tanvi.message_id], at(23, "desi-banter", None), now - 26 * day + 3 * min, false);
        let tanvi2 = msg(now - 25 * day - hour, 2011, at(23, "desi-banter", None), "chai is overated", vec![]);
        keep(&mut store, &tanvi2, &[]);
        store.edit(tanvi2.message_id, "chai is overrated, fight me", now - 25 * day).unwrap();
        gone(&mut store, vec![snowflake(now - 25 * day, 7)], at(21, "general", None), now - 12 * day, false);
        let arjun = msg(now - 6 * day - 10 * min, 2008, at(32, "quiz", None), "koto was ez today", vec![]);
        keep(&mut store, &arjun, &[]);
        store.edit(arjun.message_id, "koto was hard ngl, took 7 tries", now - 6 * day).unwrap();
        let spam: Vec<NewMessage> = (0..3)
            .map(|i| msg(now - 5 * day + i * 2_000, 2042, at(22, "memes", None), &format!("FREE NITRO 🎁 claim yours before it's gone → discord-gift.example/{}", ["claim", "nitro", "free"][i as usize]), vec![]))
            .collect();
        for m in &spam {
            keep(&mut store, m, &[]);
        }
        gone(&mut store, spam.iter().map(|m| m.message_id).collect(), at(22, "memes", None), now - 5 * day + 2 * min, true);
        deleted_by(&mut store, &spam.iter().map(|m| m.message_id).collect::<Vec<_>>(), 2042, 22, now - 5 * day + 2 * min, true, Some((9001, "Wick", true)));
        let dev = msg(now - 2 * day - 5 * hour, 2010, at(21, "general", None), "RCB will win it this year, screenshot this", vec![]);
        keep(&mut store, &dev, &[]);
        store.edit(dev.message_id, "RCB will win it this year (probably), screenshot this", now - 2 * day - 5 * hour + min).unwrap();
        let mut meme = msg(now - 2 * day, 2007, at(22, "memes", None), "ok this one is too good 💀", vec![att(1, "rcb-every-april.png", Some("image/png"), 40_000)]);
        meme.reply_to = Some(dev.message_id);
        keep(&mut store, &meme, &[fake_png(640, 420, 210.0)]);
        gone(&mut store, vec![meme.message_id], at(22, "memes", None), now - 2 * day + 40 * min, false);
        deleted_by(&mut store, &[meme.message_id], 2007, 22, now - 2 * day + 40 * min, false, Some((9002, "Dyno", true)));
        let meera = msg(now - 26 * hour - 5 * min, 2003, at(21, "general", None), "quiz at 9 tonight", vec![]);
        keep(&mut store, &meera, &[]);
        store.edit(meera.message_id, "quiz at 9:30 tonight, not 9 - sorry!", now - 26 * hour).unwrap();
        let kavya = msg(now - 20 * hour, 2023, at(78, "koto-spoilers", Some(21)), "koto spoiler: today's word is PLANET", vec![]);
        keep(&mut store, &kavya, &[]);
        gone(&mut store, vec![kavya.message_id], at(78, "koto-spoilers", Some(21)), now - 20 * hour + min, false);
        deleted_by(&mut store, &[kavya.message_id], 2023, 78, now - 20 * hour + min, false, Some((2003, "Meera", false)));
        let nikhil = msg(now - 7 * hour - 2 * min, 2020, at(23, "desi-banter", None), "that zebra meme was mine", vec![]);
        keep(&mut store, &nikhil, &[]);
        store.edit(nikhil.message_id, "that zebrafish meme was mine", now - 7 * hour).unwrap();
        let nikhil2 = msg(now - 6 * hour, 2020, at(23, "desi-banter", None), "the ZEBRAFISH meme was mine actually, ask Dev", vec![]);
        keep(&mut store, &nikhil2, &[]);
        gone(&mut store, vec![nikhil2.message_id], at(23, "desi-banter", None), now - 6 * hour + 5 * min, false);
        deleted_by(&mut store, &[nikhil2.message_id], 2020, 23, now - 6 * hour + 5 * min, false, None);
        // What Discord's AutoMod blocked: filed where they tried to post.
        {
            use super::super::super::msglog::{Alert, Blocked};
            let blocked = |store: &mut Store, at_ms: i64, uid: u64, place: Place, text: &str, rule: &str, keyword: &str, matched: &str| {
                let id = snowflake(at_ms, 55);
                store
                    .insert_blocked(&Blocked {
                        message_id: id,
                        place,
                        author_id: uid,
                        author_name: name_of(uid),
                        avatar: String::new(),
                        created_ms: at_ms,
                        alert: Alert {
                            content: text.into(),
                            rule_name: Some(rule.into()),
                            channel_id: None,
                            decision_id: Some("1419000000000000077".into()),
                            keyword: (!keyword.is_empty()).then(|| keyword.to_string()),
                            matched: Some(matched.into()),
                            outcome: Some("blocked".into()),
                        },
                        alert_channel: 1_516_779_799_865_987_101,
                    })
                    .unwrap();
            };
            blocked(&mut store, now - 2 * hour - 7 * min, 2020, at(23, "desi-banter", None), "tu ekdum chutiya hai, college waali", "Block slurs", "*chutiya*", "chutiya");
            blocked(&mut store, now - 30 * hour, 2014, at(21, "general", None), "free nitro here → discord-gift.example/claim", "Block scam links", "*discord-gift*", "discord-gift");
            blocked(&mut store, now - 3 * min, 2012, at(SAFE, "safe-corner", None), "SECRET-SAFE blocked words", "Block slurs", "", "x");
        }
        let zoya = msg(now - 5 * hour - 3 * min, 2007, at(78, "koto-spoilers", Some(21)), "see you in lounge at 10", vec![]);
        keep(&mut store, &zoya, &[]);
        store.edit(zoya.message_id, "see you in lounge at 10:30", now - 5 * hour).unwrap();
        let rohan = msg(now - 3 * hour, MEMBER, at(41, "Lounge", None), "who took my seat in lounge 😤", vec![att(2, "seating-plan.pdf", Some("application/pdf"), 182_000), att(3, "screen-recording.png", Some("image/png"), 12 * 1024 * 1024)]);
        keep(&mut store, &rohan, &[]);
        gone(&mut store, vec![rohan.message_id], at(41, "Lounge", None), now - 3 * hour + 2 * min, false);
        let riya = msg(now - hour, 2013, at(21, "general", None), "look at this sunset", vec![att(4, "sunset.png", Some("image/png"), 9_000)]);
        keep(&mut store, &riya, &[fake_png(320, 200, 20.0)]);
        let arjun2 = msg(now - 90 * min, 2008, at(4400, "Kutiya ke dost 🎮", None), "brb, pizza", vec![]);
        keep(&mut store, &arjun2, &[]);
        gone(&mut store, vec![arjun2.message_id], at(4400, "Kutiya ke dost 🎮", None), now - 90 * min + 30_000, false);
        let sameer = msg(now - 55 * min, 2012, at(22, "memes", None), "Okay so here's the thing about the snitch drop, it landed in memes while everyone was in voice and nobody saw it for twenty minutes", vec![]);
        keep(&mut store, &sameer, &[]);
        store.edit(sameer.message_id, "Okay so here's the thing about the snitch drop, it landed in memes while everyone was in voice and nobody saw it for twenty-five minutes, and then Dev caught it anyway 🙄", now - 50 * min).unwrap();
        let pics = msg(now - 40 * min, 2012, at(21, "general", None), "", vec![att(5, "IMG_2041.png", Some("image/png"), 30_000), att(6, "IMG_2042.png", None, 31_000)]);
        keep(&mut store, &pics, &[fake_png(480, 360, 140.0), fake_png(480, 360, 290.0)]);
        gone(&mut store, vec![pics.message_id], at(21, "general", None), now - 31 * min, false);
        gone(&mut store, vec![snowflake(now - 30 * min, 9)], at(22, "memes", None), now - 10 * min, false);

        // Never captured, but written straight in: the page must still leave them out.
        for (channel, parent, name) in [(SAFE, None, "safe-corner"), (77, Some(SAFE), "vent")] {
            store
                .conn()
                .execute(
                    "INSERT INTO deleted (message_id, channel_id, parent_id, channel_name, author_id, author_name, content, created_ts, deleted_ts)
                     VALUES (?1, ?2, ?3, ?4, 2012, 'Sameer', 'SECRET-SAFE deleted words', ?5, ?5)",
                    rusqlite::params![snowflake(now - 5 * min, channel % 1000) as i64, channel as i64, parent.map(|p: u64| p as i64), name, now - 5 * min],
                )
                .unwrap();
        }
        store
            .conn()
            .execute(
                "INSERT INTO edited (message_id, channel_id, parent_id, channel_name, author_id, author_name, before, after, created_ts, edited_ts)
                 VALUES (1, ?1, NULL, 'safe-corner', 2012, 'Sameer', 'SECRET-SAFE before', 'SECRET-SAFE after', ?2, ?2)",
                rusqlite::params![SAFE as i64, now - 4 * min],
            )
            .unwrap();
        // What the Messages page reads: kept messages nobody deleted, across every
        // channel the bot sees, including ones the AI's own history never covers.
        let said: &[(i64, u64, u64, Option<u64>, &str, &str)] = &[
            (34 * hour, 2003, 33, None, "houses", "houseparty on saturday, every house sends two people"),
            (33 * hour, 2010, 33, None, "houses", "gryffindor is not winning the houseparty, screenshot this"),
            (32 * hour, 2023, 33, None, "houses", "who is counting points for the houseparty though"),
            (31 * hour, 2007, 21, None, "general", "gm gm, chai ready ☕"),
            (30 * hour, 2011, 23, None, "desi-banter", "filter coffee is still better and I will die on this hill"),
            (29 * hour, 2020, 22, None, "memes", "the zebrafish one is peak, no notes"),
            (28 * hour, 2008, 32, None, "quiz", "koto in four today, my streak lives"),
            (27 * hour, 2013, 24, None, "music", "Arijit on loop again, no regrets"),
            (26 * hour, 2010, 21, None, "general", "who's on voice tonight? lounge at 10"),
            (25 * hour, 2023, 78, Some(21), "koto-spoilers", "don't say the word yet, Nikhil is on try 5"),
            (24 * hour, 2012, 22, None, "memes", "snitch dropped while everyone was in voice AGAIN"),
            (23 * hour, 2003, 21, None, "general", "quiz at 9:30 tonight, not 9"),
            (22 * hour, 2007, 4400, None, "Kutiya ke dost 🎮", "brb pizza, don't start without me"),
            (21 * hour, 2020, 23, None, "desi-banter", "RCB will win it this year, screenshot this"),
            (20 * hour, 2008, 32, None, "quiz", "that Sholay question was criminal, nobody got it"),
            (19 * hour, 2013, 41, None, "Lounge", "who took my seat in lounge 😤"),
            (18 * hour, 2011, 24, None, "music", "adding everything to the shared playlist, fight me"),
            (17 * hour, 2023, 33, None, "houses", "ravenclaw needs one more for the houseparty team"),
            (16 * hour, 2010, 22, None, "memes", "Dev every monday morning 💀"),
            (15 * hour, MEMBER, 21, None, "general", "chai break, back in 10"),
            (14 * hour, 2003, 32, None, "quiz", "koto streak 14 days, don't jinx it"),
            (13 * hour, 2007, 23, None, "desi-banter", "my fantasy team has four bowlers, send help"),
            (12 * hour, 2012, 21, None, "general", "Loduchand who is winning the house cup this month?"),
            (11 * hour, 2020, 78, Some(21), "koto-spoilers", "okay I got it in six, that word was unfair"),
            (10 * hour, 2008, 22, None, "memes", "posting this before someone else does"),
            (9 * hour, 2013, 24, None, "music", "ÉCLAIR au café, anyone? asking for a friend"),
            (8 * hour, 2011, 33, None, "houses", "houseparty scores are up on the board"),
            (7 * hour, MEMBER, 32, None, "quiz", "quiz night friday? I'm in, Kabir better go easy"),
            (6 * hour, 2023, 21, None, "general", "anyone up for a 1v1 in the arena?"),
            (5 * hour, 2010, 23, None, "desi-banter", "the aquarium trip is happening, Nikhil is not choosing snacks"),
            (4 * hour, 2003, 22, None, "memes", "this one is too good, I'm crying"),
            (3 * hour + 30 * min, 2012, 41, None, "Lounge", "vc is open, come through"),
            (2 * hour + 45 * min, 2007, 21, None, "general", "did anyone finish the koto today or is it just me"),
            (2 * hour, 2020, 32, None, "quiz", "six tries and I still got it wrong, unbelievable"),
            (95 * min, 2013, 33, None, "houses", "hufflepuff is quietly winning and nobody noticed"),
            (75 * min, 2011, 24, None, "music", "new album drops friday, clearing my evening"),
            (45 * min, 2008, 23, None, "desi-banter", "chai is overrated, fight me"),
            (25 * min, MEMBER, 21, None, "general", "back, that took longer than ten minutes"),
            (12 * min, 2023, 22, None, "memes", "last one I promise 💀"),
            (4 * min, 2003, 21, None, "general", "goodnight everyone, quiz was fun"),
        ];
        for (ago, uid, channel, parent, name, text) in said {
            let m = msg(now - ago, *uid, at(*channel, name, *parent), text, vec![]);
            keep(&mut store, &m, &[]);
        }
        // Longer stretches of one member, so "load more" has something to load.
        for i in 0..70i64 {
            let m = msg(now - 36 * hour - i * 17 * min, 2013, at(21, "general", None), &format!("thinking out loud number {}", 70 - i), vec![]);
            keep(&mut store, &m, &[]);
        }
        // People who have since left. Discord knows nothing about them, but the
        // log still holds what they said, which is what makes them findable.
        let leavers: &[(i64, u64, &str, u64, Option<u64>, &str, &str)] = &[
            (9 * hour, 3003, "notyourbhai", 21, None, "general", "bhai this server is peak, don't let it die"),
            (8 * hour, 3003, "notyourbhai", 23, None, "desi-banter", "okay last one from me, see you all"),
            (7 * hour, 3002, "kritika_x", 22, None, "memes", "posting this and leaving, bye"),
            // Gone, and never in the join log: the message log is all there is of them.
            // She shares a name with Riya, who is still here and must rank first.
            (5 * hour, 3021, "Riya", 21, None, "general", "different Riya, hello"),
            // Someone who only ever posted in #safe-corner: never findable at all.
            (6 * hour, 3020, "vent_only", SAFE, None, "safe-corner", "SECRET-SAFE words from someone who left"),
            (4 * hour, 3020, "vent_only", 77, Some(SAFE), "vent", "SECRET-SAFE more of the same"),
            // Long gone: a deep dive has to move its window back to find these.
            (100 * 24 * hour, 3010, "old_timer", 21, None, "general", "signing off for good, it was fun"),
            (100 * 24 * hour + hour, 3010, "old_timer", 21, None, "general", "who is taking over the quiz nights"),
        ];
        for (ago, uid, who, channel, parent, name, text) in leavers {
            let mut m = msg(now - ago, *uid, at(*channel, name, *parent), text, vec![]);
            m.author_name = (*who).to_string();
            keep(&mut store, &m, &[]);
        }
        // Written straight in, as if the channel were listed later: never shown.
        for (channel, parent, name) in [(SAFE, None, "safe-corner"), (77, Some(SAFE), "vent")] {
            let m = msg(now - 6 * min, 2012, at(channel, name, parent), "SECRET-SAFE kept words", vec![]);
            keep(&mut store, &m, &[]);
        }

        FakeLog { kept: riya.message_id, evil: evil.message_id, meme: meme.message_id, store: parking_lot::Mutex::new(store), _dir: dir }
    })
}

pub fn fake_catalog() -> Vec<Section> {
    let s = |key, label, help, kind, default, live| Setting { key, label, help, kind, default, live };
    let c = |name, who, usage, what| Command { name, who, usage, what };
    vec![
        Section {
            id: "arena",
            title: "Arena",
            icon: "⚔️",
            about: "1v1 fights with /fight and battle royales with /battle. Fighters pick a type, the bot tells the \
                    fight round by round, and the winner takes points for their house.",
            settings: vec![
                s("PANEL_TEST_ARENA", "Arena", "Switches fights and battle royales on or off for everyone.", Kind::Toggle, "on", true),
                s("VIZIER_FIGHT_CHANNEL", "Fight channel", "Where challenges and fights are posted. If empty, a channel named fight-fight-fight is used.", Kind::Channel, "", true),
                s("PANEL_TEST_FIGHT_POINTS", "Points for a win", "House points the winner of a 1v1 takes home.", Kind::Number { min: 0, max: 500, unit: "points" }, "10", true),
                s("PANEL_TEST_ROYALE_MAX", "Royale size limit", "The most fighters a battle royale takes before the bracket closes.", Kind::Number { min: 4, max: 64, unit: "fighters" }, "32", true),
                s("PANEL_TEST_FIGHT_STYLE", "Fight style", "How rounds are shown in the channel.", Kind::Choice { options: &[("cards", "Image cards"), ("text", "Plain text")] }, "cards", false),
            ],
            commands: vec![
                c("fight", "Everyone", "/fight @someone type:", "Challenge someone to a 1v1."),
                c("battle", "Admins", "/battle size:", "Open a battle royale and draw the bracket when it fills."),
                c("warrior", "Everyone", "/warrior", "Your fighter card: wins, losses and favourite type."),
                c("fightboard", "Everyone", "/fightboard", "The top fighters this season."),
                c("battle_stop", "Admins", "/battle_stop", "Stop the battle royale that's running."),
            ],
        },
        Section {
            id: "snitch",
            title: "Snitch",
            icon: "✨",
            about: "The Golden Snitch drops into a chat channel at random times. The first to catch it wins points \
                    for their house, so busy channels get lively.",
            settings: vec![
                s("PANEL_TEST_SNITCH", "Snitch drops", "Scheduled drops. /snitch still works for admins when this is off.", Kind::Toggle, "on", true),
                s("PANEL_TEST_SNITCH_CHANNELS", "Drop channels", "Where drops land and how often: weight 3 gets three times the drops of weight 1.", Kind::WeightedChannels, "", true),
                s("PANEL_TEST_SNITCH_PER_DAY", "Drops a day", "About how many drops to spread across a day.", Kind::Number { min: 0, max: 48, unit: "drops" }, "6", true),
                s("PANEL_TEST_SNITCH_QUIET_FROM", "Quiet from", "No drops from this time (India time)…", Kind::Time, "01:00", true),
                s("PANEL_TEST_SNITCH_QUIET_TO", "Quiet until", "…until this time.", Kind::Time, "08:00", true),
            ],
            commands: vec![c("snitch", "Admins", "/snitch", "Drop a Snitch right now in a random drop channel.")],
        },
        Section {
            id: "houses",
            title: "Houses",
            icon: "🏰",
            about: "Four houses compete all season. Chat, voice time, fights, quizzes and Snitch catches all add \
                    points; standings post every hour in the houses channel.",
            settings: vec![
                s("PANEL_TEST_HOUSE_CHANNEL", "Houses channel", "Where standings and sorting announcements go.", Kind::Channel, "", true),
                s("PANEL_TEST_MUGGLE_ROLE", "Muggles role", "Given to members who step out of the house cup.", Kind::Role, "", true),
                s("PANEL_TEST_HOUSE_CAPTAINS", "Captains", "Members who can give and take points with /housepoints.", Kind::Users, "", true),
                s("PANEL_TEST_CHAT_RATE", "Chat points", "Points a message earns, before the daily cap.", Kind::Decimal { min: 0.0, max: 5.0, unit: "per message" }, "0.2", true),
                s("PANEL_TEST_AFK", "AFK channel", "Time spent here doesn't count as voice time.", Kind::VoiceChannel, "", false),
            ],
            commands: vec![
                c("housepoints", "House captains", "/housepoints house: points: reason:", "Give or take points, with a reason everyone sees."),
                c("mypoints", "Everyone", "/mypoints", "Your points this season and where they came from."),
                c("housetop", "Everyone", "/housetop", "The top five of each house."),
                c("sort", "Admins", "/sort", "Sort everyone without a house into one."),
                c("captain", "Admins", "/captain house: @member", "Make someone captain of a house."),
            ],
        },
        Section {
            id: "quiz",
            title: "Quiz",
            icon: "🧠",
            about: "Timed trivia rounds in the quiz channel. Players vote on a genre, answer with buttons and the \
                    top three of each round get points.",
            settings: vec![
                s("PANEL_TEST_QUIZ", "Quiz", "Lets members start rounds with /quiz.", Kind::Toggle, "on", true),
                s("PANEL_TEST_QUIZ_CHANNEL", "Quiz channel", "The only channel rounds run in.", Kind::Channel, "", true),
                s("PANEL_TEST_QUIZ_TIMEOUT", "Time to answer", "How long each question stays open.", Kind::Number { min: 10, max: 120, unit: "seconds" }, "30", true),
                s("PANEL_TEST_QUIZ_DIFFICULTY", "Difficulty", "Which questions a round draws from.", Kind::Choice { options: &[("easy", "Easy"), ("mixed", "Mixed"), ("hard", "Hard")] }, "mixed", true),
                s("PANEL_TEST_QUIZ_FEEDS", "News feeds", "RSS feeds for current-affairs questions, comma-separated.", Kind::Text, "", false),
            ],
            commands: vec![
                c("quiz", "Everyone", "/quiz", "Start a round: vote a genre, then ten questions."),
                c("quizboard", "Everyone", "/quizboard", "The season's quiz leaderboard."),
                c("quiz_add", "Admins", "/quiz_add question: answer:", "Add a question to the bank."),
                c("quiz_stop", "Admins", "/quiz_stop", "End the running round."),
            ],
        },
        Section {
            id: "autoreplies",
            title: "Auto-responses",
            icon: "💬",
            about: "Rules made on the Auto-responses page that react to or answer messages containing set words.",
            settings: vec![s("VIZIER_AUTOREPLIES", "Auto-responses on", "Master switch for every auto-response rule.", Kind::Toggle, "on", true)],
            commands: vec![],
        },
    ]
}

/// The demo's catalog: the fake sections plus the real Chocolate Frogs one.
fn demo_catalog() -> Vec<Section> {
    let mut sections = fake_catalog();
    sections.extend(super::super::catalog::sections().into_iter().filter(|s| s.id == "frogs" || s.id == "msglog"));
    sections
}

fn demo_panel() -> Router {
    store();
    router(Panel::new(Arc::new(FakeData), demo_catalog))
}

static STORE: OnceLock<tempfile::TempDir> = OnceLock::new();

/// Opens control.db once for the whole test binary.
pub fn store() {
    STORE.get_or_init(|| {
        let dir = tempfile::tempdir().expect("temp dir");
        super::super::open(dir.path().to_str().unwrap()).expect("control store");
        // A small riddle bank for the Chocolate Frog page.
        let bank = dir.path().join("riddlebank/ai");
        std::fs::create_dir_all(&bank).unwrap();
        let riddles = [
            ("t-001", "easy", "I have keys but open no locks. What am I?", "keyboard"),
            ("t-002", "easy", "The more you take, the more you leave behind. What are they?", "footsteps"),
            ("t-003", "easy", "What has a neck but no head?", "bottle"),
            ("t-004", "medium", "I speak without a mouth and hear without ears. What am I?", "echo"),
            ("t-005", "hard", "The more of me there is, the less you see. What am I?", "darkness"),
        ];
        let lines: Vec<String> = riddles
            .iter()
            .map(|(id, d, r, a)| json!({ "id": id, "topic": "test", "difficulty": d, "riddle": r, "answers": [a], "lang": "en" }).to_string())
            .collect();
        std::fs::write(bank.join("test.jsonl"), lines.join("\n")).unwrap();
        super::super::super::frog_store::open(dir.path().to_str().unwrap()).expect("frog store");
        // The houses' own database: empty of members here, but it is where the
        // public scoreboard page keeps its address.
        super::super::super::house::open(dir.path().to_str().unwrap()).expect("house store");
        // One puzzle of each difficulty, for the public sudoku page.
        super::super::super::puzzle_store::open(dir.path().to_str().unwrap()).expect("puzzle store");
        super::super::super::sudoku_store::open(dir.path().to_str().unwrap()).expect("sudoku store");
        if let Some(db) = super::super::super::sudoku_store::db() {
            use super::super::super::sudoku_gen::{Level, Rng, generate};
            let conn = db.lock();
            for (level, points) in [(Level::Easy, 2i64), (Level::Medium, 4), (Level::Hard, 6)] {
                let puzzle = generate(level, &mut Rng::seeded(2_026 + points as u64));
                super::super::super::sudoku_store::add_puzzle(&conn, &puzzle, points, 31, 1_700_000_000).expect("puzzle");
            }
        }
        super::super::super::chess_store::open(dir.path().to_str().unwrap()).expect("chess store");
        // Letter Duel: its own store, and the dictionary it plays with — the
        // real one from the checkout when there is one, so the words a test
        // plays are the words the server would take.
        super::super::super::duel_store::open(dir.path().to_str().unwrap()).expect("duel store");
        let wordbank = dir.path().join("wordbank");
        std::fs::create_dir_all(&wordbank).unwrap();
        let shipped = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("wordbank/dictionary.txt");
        match std::fs::read_to_string(&shipped) {
            Ok(words) => std::fs::write(wordbank.join("dictionary.txt"), words).unwrap(),
            Err(_) => std::fs::write(
                wordbank.join("dictionary.txt"),
                super::super::super::duel_words::tests::DICTIONARY,
            )
            .unwrap(),
        }
        super::super::super::duel_words::open(dir.path().to_str().unwrap());
        // Automatic moderation, with a few flags to draw the Moderation page.
        super::super::super::automod_store::start(dir.path().to_str().unwrap()).expect("automod store");
        super::super::super::modcmd_store::open(dir.path().to_str().unwrap()).expect("mod cases store");
        // The Kalesh page's detections and summaries.
        super::super::super::kalesh_store::open(dir.path().to_str().unwrap()).expect("kalesh store");
        // Invite tracking, with three weeks of joins to draw the Invites page.
        super::super::super::invites_store::open(dir.path().to_str().unwrap()).expect("invites store");
        if let Some(db) = super::super::super::invites_store::db() {
            super::invites::seed(&db.lock(), chrono::Utc::now().timestamp());
        }
        // The sign-up sheet, with a few answers to draw the Sign-ups page.
        super::super::super::signup_store::open(dir.path().to_str().unwrap()).expect("signup store");
        if let Some(db) = super::super::super::signup_store::db() {
            super::signups::seed(&db.lock(), chrono::Utc::now().timestamp());
        }
        // The confessions record, with a few to draw the Confessions page.
        super::super::super::confess_store::open(dir.path().to_str().unwrap()).expect("confess store");
        if let Some(db) = super::super::super::confess_store::db() {
            super::confessions::seed(&mut db.lock(), chrono::Utc::now().timestamp());
        }
        seed_automod();
        dir
    });
}

/// A spam removal, two AI flags (one of them dismissed by a moderator) and one
/// old flag outside the shortest period.
fn seed_automod() {
    use super::super::super::automod_store::{Kind, ModelSay, NewFlag, Outcome, add_flag, db, decide};
    let Some(store) = db() else { return };
    let conn = store.lock();
    let now = chrono::Utc::now().timestamp();
    let flag = |kind: Kind, rule: &str, member: u64, name: &str, message: u64, ago: i64, text: &str| NewFlag {
        kind,
        rule: rule.into(),
        member_id: member,
        member_name: name.into(),
        channel_id: 21,
        channel_name: "general".into(),
        guild_id: 900,
        message_id: message,
        ts: now - ago,
        text: text.into(),
        messages: 1,
        score: None,
        reasons: vec![],
        model: None,
        model_asked: false,
        had_baseline: false,
        outcome: Outcome::Untouched,
    };
    // Oldest first, as they really arrive.
    let old = flag(Kind::Spam, "invite", MEMBER, "Rohan", 70_004, 60 * 86_400, "discord.gg/somewhere");
    let _ = add_flag(&conn, &old);

    let mut wrong = flag(Kind::Ai, "ai", 1005, "Arjun", 70_003, 9000, "Respected seniors, I would like to bring to your kind attention...");
    wrong.score = Some(0.66);
    wrong.reasons = vec!["no comparison with their usual writing: the bot hasn't seen enough of it yet".into()];
    if let Ok(Some(id)) = add_flag(&conn, &wrong) {
        let _ = decide(&conn, id, Outcome::Dismissed, ADMIN, now - 8000);
    }

    let mut ai = flag(Kind::Ai, "ai", 1004, "Zoya", 70_002, 7200, "Moreover, it is worth noting that this is a multifaceted issue.");
    ai.score = Some(0.78);
    ai.had_baseline = true;
    ai.reasons = vec!["headings and a bulleted list — the shape of a document, not of chat".into()];
    ai.model = Some(ModelSay { model: "google/gemini-2.5-flash-lite".into(), confidence: 0.66, reasons: "Uniform register.".into(), unjudgeable: false });
    let _ = add_flag(&conn, &ai);

    let mut spam = flag(Kind::Spam, "repeat", MEMBER, "Rohan", 70_001, 3600, "FREE NITRO claim yours before it's gone");
    spam.messages = 3;
    spam.outcome = Outcome::Deleted;
    spam.reasons = vec!["The same message over and over — 3 near-identical messages in 47 seconds, across 3 channels".into()];
    let _ = add_flag(&conn, &spam);
}

pub fn panel() -> Router {
    store();
    router(Panel::new(Arc::new(FakeData), fake_catalog))
}

/// A `Panel` over the fake Discord, for pages whose builders are tested
/// directly rather than through the router.
pub fn fake_panel() -> Panel {
    store();
    Panel::new(Arc::new(FakeData), fake_catalog)
}

pub fn session_for(user: u64) -> String {
    store();
    let link = super::super::create_link(user).expect("link");
    super::super::redeem_link(&link).expect("session").0
}

async fn call(app: &Router, method: &str, path: &str, session: Option<&str>, body: Option<Value>, header: bool) -> (StatusCode, Value, axum::http::HeaderMap) {
    let mut req = Request::builder().method(method).uri(path);
    if let Some(s) = session {
        req = req.header("cookie", format!("other=1; mlci_panel={}", s));
    }
    if header {
        req = req.header("x-panel", "1");
    }
    let req = match body {
        Some(b) => req.header("content-type", "application/json").body(Body::from(b.to_string())).unwrap(),
        None => req.body(Body::empty()).unwrap(),
    };
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let bytes = axum::body::to_bytes(res.into_body(), 10 << 20).await.unwrap();
    let value = serde_json::from_slice(&bytes).unwrap_or(Value::String(String::from_utf8_lossy(&bytes).into()));
    (status, value, headers)
}

// --- sign-in -------------------------------------------------------------------------

#[tokio::test]
async fn login_swaps_a_link_for_a_session_once() {
    let app = panel();
    let link = super::super::create_link(ADMIN).unwrap();
    let (status, body, headers) = call(&app, "POST", "/api/login", None, Some(json!({ "token": link })), true).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["id"], "1001");
    assert_eq!(body["name"], "Kabir");
    let cookie = headers.get("set-cookie").unwrap().to_str().unwrap().to_string();
    for part in ["mlci_panel=", "HttpOnly", "Secure", "SameSite=Strict", "Path=/", "Max-Age=604800"] {
        assert!(cookie.contains(part), "cookie lacks {part}: {cookie}");
    }
    let session = cookie.trim_start_matches("mlci_panel=").split(';').next().unwrap().to_string();
    let (status, me, _) = call(&app, "GET", "/api/me", Some(&session), None, false).await;
    assert_eq!(status, StatusCode::OK);
    assert!(me["session_expires"].as_i64().unwrap() > chrono::Utc::now().timestamp());

    // The same link a second time.
    let (status, body, _) = call(&app, "POST", "/api/login", None, Some(json!({ "token": link })), true).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body["error"].as_str().unwrap().contains("expired or was already used"));

    // Signing out ends the session.
    let (status, _, headers) = call(&app, "POST", "/api/logout", Some(&session), None, true).await;
    assert_eq!(status, StatusCode::OK);
    assert!(headers.get("set-cookie").unwrap().to_str().unwrap().contains("Max-Age=0"));
    let (status, _, _) = call(&app, "GET", "/api/me", Some(&session), None, false).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn bad_and_expired_links_are_refused() {
    let app = panel();
    let (status, _, _) = call(&app, "POST", "/api/login", None, Some(json!({ "token": "nonsense" })), true).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _, _) = call(&app, "POST", "/api/login", None, Some(json!({ "nope": 1 })), true).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let link = super::super::create_link(ADMIN).unwrap();
    super::super::DB
        .get()
        .unwrap()
        .lock()
        .execute("UPDATE links SET expires = 0 WHERE token_hash = ?1", rusqlite::params![super::super::hash(&link)])
        .unwrap();
    let (status, body, _) = call(&app, "POST", "/api/login", None, Some(json!({ "token": link })), true).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body["error"].as_str().unwrap().contains("expired"));
}

#[tokio::test]
async fn a_non_admin_cannot_sign_in_or_use_a_session() {
    let app = panel();
    let link = super::super::create_link(MEMBER).unwrap();
    let (status, _, headers) = call(&app, "POST", "/api/login", None, Some(json!({ "token": link })), true).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(headers.get("set-cookie").is_none());

    let session = session_for(MEMBER);
    for path in ["/api/me", "/api/status", "/api/catalog", "/api/reminders", "/api/audit"] {
        let (status, _, _) = call(&app, "GET", path, Some(&session), None, false).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
    }
}

#[tokio::test]
async fn login_is_rate_limited_per_address() {
    let app = panel();
    let mut limited = false;
    for _ in 0..12 {
        let req = Request::builder()
            .method("POST")
            .uri("/api/login")
            .header("x-panel", "1")
            .header("x-forwarded-for", "10.0.0.1, 203.0.113.9")
            .body(Body::from(json!({ "token": "wrong" }).to_string()))
            .unwrap();
        if app.clone().oneshot(req).await.unwrap().status() == StatusCode::TOO_MANY_REQUESTS {
            limited = true;
        }
    }
    assert!(limited);
}

#[tokio::test]
async fn everything_needs_a_session() {
    let app = panel();
    for (method, path) in [
        ("GET", "/api/me"),
        ("GET", "/api/status"),
        ("GET", "/api/catalog"),
        ("GET", "/api/discord/channels"),
        ("GET", "/api/discord/members?q=ka"),
        ("GET", "/api/reminders"),
        ("GET", "/api/audit"),
        ("PUT", "/api/settings/PANEL_TEST_ARENA"),
        ("POST", "/api/restart"),
        // The pages that say what members have been talking about and who has
        // been dived into are as private as anything else here.
        ("GET", "/api/deepdives"),
        // Who signed up for next month is a moderators' list like any other.
        ("GET", "/api/signups"),
        // The month, and the hatch, which is the one write that cannot be undone.
        ("GET", "/api/month"),
        // And the confessions are the most private list of the lot: there is no
        // public corner of this page and no session-less way in.
        ("GET", "/api/confessions"),
        ("GET", "/api/confessions?q=wordle"),
        ("GET", "/api/confessions?status=pending"),
        ("GET", "/api/topics?member=1"),
        ("GET", "/api/topics/week"),
    ] {
        let (status, _, _) = call(&app, method, path, None, Some(json!({ "value": "off" })), true).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path}");
        let (status, _, _) = call(&app, method, path, Some("made-up"), Some(json!({ "value": "off" })), true).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path} with a made-up session");
    }
}

#[tokio::test]
async fn changes_need_the_panel_header() {
    let app = panel();
    let session = session_for(ADMIN);
    let (status, _, _) = call(&app, "PUT", "/api/settings/PANEL_TEST_FIGHT_POINTS", Some(&session), Some(json!({ "value": "20" })), false).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _, _) = call(&app, "POST", "/api/restart", Some(&session), None, false).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _, _) = call(&app, "POST", "/api/login", None, Some(json!({ "token": "x" })), false).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    // Reading doesn't.
    let (status, _, _) = call(&app, "GET", "/api/catalog", Some(&session), None, false).await;
    assert_eq!(status, StatusCode::OK);
}

// --- settings -------------------------------------------------------------------------

#[tokio::test]
async fn secrets_are_never_readable_or_writable() {
    let app = panel();
    let session = session_for(ADMIN);
    for key in ["DISCORD_TOKEN", "VIZIER_DISCORD_ADMIN_IDS", "OPENAI_API_KEY", "PATH", "HOME"] {
        let (status, _, _) = call(&app, "PUT", &format!("/api/settings/{key}"), Some(&session), Some(json!({ "value": "x" })), true).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{key}");
        assert_eq!(super::super::var(key).as_deref() == Some("x"), false);
    }
    let (_, catalog, _) = call(&app, "GET", "/api/catalog", Some(&session), None, false).await;
    let text = catalog.to_string();
    assert!(!text.contains("DISCORD_TOKEN") && !text.contains("\"HOME\"") && !text.contains("PATH\""));
    let home = std::env::var("HOME").unwrap_or_default();
    assert!(home.is_empty() || !text.contains(&home));
    // Unknown API paths are a JSON 404, not the page.
    let (status, body, _) = call(&app, "GET", "/api/settings/DISCORD_TOKEN", Some(&session), None, false).await;
    assert!(status == StatusCode::NOT_FOUND || status == StatusCode::METHOD_NOT_ALLOWED, "{status} {body}");
}

#[tokio::test]
async fn settings_are_checked_by_kind() {
    let app = panel();
    let session = session_for(ADMIN);
    let put = |key: &'static str, value: Value| {
        let app = app.clone();
        let session = session.clone();
        async move { call(&app, "PUT", &format!("/api/settings/{key}"), Some(&session), Some(json!({ "value": value })), true).await }
    };
    let bad = [
        ("PANEL_TEST_FIGHT_POINTS", json!("501")),
        ("PANEL_TEST_FIGHT_POINTS", json!("ten")),
        ("PANEL_TEST_FIGHT_POINTS", json!("")),
        ("PANEL_TEST_ARENA", json!("maybe")),
        ("PANEL_TEST_FIGHT_STYLE", json!("gif")),
        ("PANEL_TEST_SNITCH_QUIET_FROM", json!("25:00")),
        ("PANEL_TEST_SNITCH_QUIET_FROM", json!("9.30")),
        ("VIZIER_FIGHT_CHANNEL", json!("999")),
        ("VIZIER_FIGHT_CHANNEL", json!("41")),
        ("VIZIER_FIGHT_CHANNEL", json!("general")),
        ("PANEL_TEST_AFK", json!("21")),
        ("PANEL_TEST_MUGGLE_ROLE", json!("12345")),
        ("PANEL_TEST_HOUSE_CAPTAINS", json!("1001,4242")),
        ("PANEL_TEST_SNITCH_CHANNELS", json!("21:3,22:zero")),
        ("PANEL_TEST_SNITCH_CHANNELS", json!("21:0")),
        ("PANEL_TEST_SNITCH_CHANNELS", json!("21:1,21:2")),
        ("PANEL_TEST_CHAT_RATE", json!("5.5")),
        ("PANEL_TEST_CHAT_RATE", json!("NaN")),
        ("PANEL_TEST_ARENA", json!([1])),
    ];
    for (key, value) in bad {
        let (status, body, _) = put(key, value.clone()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{key}={value} gave {body}");
        assert!(body["error"].is_string());
    }

    let good = [
        ("PANEL_TEST_FIGHT_POINTS", json!(" 25 "), "25"),
        ("PANEL_TEST_ARENA", json!("true"), "on"),
        ("PANEL_TEST_ARENA", json!(false), "off"),
        ("PANEL_TEST_SNITCH_QUIET_FROM", json!("7:05"), "07:05"),
        ("VIZIER_FIGHT_CHANNEL", json!("31"), "31"),
        ("PANEL_TEST_AFK", json!("43"), "43"),
        ("PANEL_TEST_MUGGLE_ROLE", json!("58"), "58"),
        ("PANEL_TEST_HOUSE_CAPTAINS", json!("1001, 1004,1001"), "1001,1004"),
        ("PANEL_TEST_SNITCH_CHANNELS", json!("21:3, 22"), "21:3,22:1"),
        ("PANEL_TEST_CHAT_RATE", json!("0.25"), "0.25"),
        ("PANEL_TEST_FIGHT_STYLE", json!("text"), "text"),
        ("PANEL_TEST_QUIZ_FEEDS", json!(""), ""),
    ];
    for (key, value, stored) in good {
        let (status, body, _) = put(key, value.clone()).await;
        assert_eq!(status, StatusCode::OK, "{key}={value} gave {body}");
        assert_eq!(body["origin"], "panel");
        assert_eq!(super::super::VALUES.read().get(key).map(String::as_str), Some(stored), "{key}");
    }

    // null goes back to the environment.
    let (status, body, _) = put("PANEL_TEST_FIGHT_POINTS", Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["origin"], "default");
    assert!(body["value"].is_null());

    let (_, audit, _) = call(&app, "GET", "/api/audit?limit=500", Some(&session), None, false).await;
    let entry = audit.as_array().unwrap().iter().find(|e| e["key"] == "PANEL_TEST_FIGHT_POINTS").unwrap();
    assert_eq!(entry["label"], "Points for a win");
    assert_eq!(entry["user_name"], "Kabir");
    assert_eq!(entry["section"]["id"], "arena");
}

#[tokio::test]
async fn temp_voice_settings_validate_channel_and_role_types() {
    let panel = Panel::new(Arc::new(FakeData), catalog::sections);
    let (section, hubs) = panel.find("VIZIER_TEMPVC_HUBS").unwrap();
    assert_eq!(section.commands[0].name, "vc");
    assert_eq!(section.settings[0].default, "off");
    assert_eq!(validate(&panel, &hubs, "41, 42, 41").await.unwrap(), "41,42");
    assert!(validate(&panel, &hubs, "41, 21").await.is_err());
    assert!(validate(&panel, &hubs, "44").await.is_err());

    let (_, category) = panel.find("VIZIER_TEMPVC_CATEGORY").unwrap();
    assert_eq!(validate(&panel, &category, "40").await.unwrap(), "40");
    assert_eq!(validate(&panel, &category, "").await.unwrap(), "");
    assert!(validate(&panel, &category, "41").await.is_err());

    let (_, roles) = panel.find("VIZIER_TEMPVC_STAFF_ROLES").unwrap();
    assert_eq!(validate(&panel, &roles, "50, 51,50").await.unwrap(), "50,51");
    assert_eq!(validate(&panel, &roles, "").await.unwrap(), "");
    assert!(validate(&panel, &roles, "50, 99").await.is_err());
}

#[tokio::test]
async fn status_and_catalog_describe_the_sections() {
    let app = panel();
    let session = session_for(ADMIN_TWO);
    let (status, body, headers) = call(&app, "GET", "/api/status", Some(&session), None, false).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers.get("cache-control").unwrap(), "no-store");
    assert_eq!(body["bot"]["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(body["guild"]["name"], "MLCI");
    let sections = body["sections"].as_array().unwrap();
    assert_eq!(sections.len(), 5);
    assert!(sections.iter().find(|s| s["id"] == "houses").unwrap()["enabled"].is_null());
    assert!(sections.iter().find(|s| s["id"] == "quiz").unwrap()["enabled"].is_boolean());

    let (_, catalog, _) = call(&app, "GET", "/api/catalog", Some(&session), None, false).await;
    let first = &catalog["sections"][0]["settings"][0];
    assert_eq!(first["kind"]["type"], "toggle");
    assert!(first.get("env_value").is_some() && first.get("origin").is_some());

    let (_, channels, _) = call(&app, "GET", "/api/discord/channels", Some(&session), None, false).await;
    assert_eq!(channels[0]["name"], "Information");
    let (_, members, _) = call(&app, "GET", "/api/discord/members?q=ME", Some(&session), None, false).await;
    assert_eq!(members[0]["name"], "Meera");
    let (status, _, _) = call(&app, "GET", "/api/discord/members/4242", Some(&session), None, false).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn pages_carry_security_headers() {
    let app = panel();
    for path in ["/", "/login", "/assets/app.js", "/assets/app.css"] {
        let (status, _, headers) = call(&app, "GET", path, None, None, false).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        assert!(headers.get("content-security-policy").unwrap().to_str().unwrap().starts_with("default-src 'self'"));
        assert_eq!(headers.get("x-frame-options").unwrap(), "DENY");
        assert_eq!(headers.get("referrer-policy").unwrap(), "no-referrer");
        assert!(headers.get("access-control-allow-origin").is_none());
    }
    let (status, _, _) = call(&app, "GET", "/.env", None, None, false).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// A panel file can be replaced on the server without a rebuild or a restart:
/// a copy in the runtime directory's `ui/` is served in place of the one built
/// into the binary, and taking it away puts the built-in one back. The favicon
/// stands in for every page here; the rules themselves are in `control::ui`.
#[tokio::test]
async fn a_ui_file_on_disk_is_served_in_place_of_the_built_in_one() {
    let app = panel();
    let (status, built_in, _) = call(&app, "GET", "/assets/favicon.svg", None, None, false).await;
    assert_eq!(status, StatusCode::OK);

    let dir = STORE.get().expect("store").path().join(".runtime").join("ui");
    std::fs::create_dir_all(&dir).unwrap();
    let pushed = Value::String("<svg id='from-disk'></svg>".into());
    std::fs::write(dir.join("favicon.svg"), pushed.as_str().unwrap()).unwrap();

    // Not a disk read per request, so the change lands once the cache looks again.
    let settled = |want: Value| {
        let app = app.clone();
        async move {
            let mut body = Value::Null;
            for _ in 0..40 {
                let (_, served, _) = call(&app, "GET", "/assets/favicon.svg", None, None, false).await;
                body = served;
                if body == want {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            body
        }
    };
    assert_eq!(settled(pushed.clone()).await, pushed, "the pushed file is served");

    std::fs::remove_file(dir.join("favicon.svg")).unwrap();
    assert_eq!(settled(built_in.clone()).await, built_in, "and the built-in copy comes back");
}

// --- reminders -------------------------------------------------------------------------

fn sample_reminder() -> Value {
    json!({
        "name": "Missing Zoya",
        "enabled": true,
        "channel_id": "21",
        "lines": ["{mention}, it's been {days} days.", "  ", "Come back {name}!"],
        "order": "rotate",
        "schedule": { "kind": "daily", "times": ["21:00", "9:00", "09:00"] },
        "active_from": "",
        "active_to": "",
        "user_id": "1004",
        "user_name": "Zoya",
        "since": "2026-09-01T10:00:00+05:30",
        "stop_when_back": true,
        "welcome_line": "She's back!",
        "ends": "",
        "sent_count": 999
    })
}

#[tokio::test]
async fn reminders_round_trip() {
    let app = panel();
    let session = session_for(ADMIN);
    let (status, created, _) = call(&app, "POST", "/api/reminders", Some(&session), Some(sample_reminder()), true).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = created["id"].as_i64().unwrap();
    assert!(id > 0);
    assert_eq!(created["lines"].as_array().unwrap().len(), 2);
    assert_eq!(created["schedule"]["times"], json!(["09:00", "21:00"]));
    assert_eq!(created["sent_count"], 0);

    let (_, list, _) = call(&app, "GET", "/api/reminders", Some(&session), None, false).await;
    assert!(list.as_array().unwrap().iter().any(|r| r["id"] == id));

    let mut edited = created.clone();
    edited["name"] = json!("Missing Zoya (weekly)");
    edited["schedule"] = json!({ "kind": "every", "minutes": 10080 });
    edited["active_from"] = json!("10:00");
    edited["active_to"] = json!("22:00");
    let (status, updated, _) = call(&app, "PUT", &format!("/api/reminders/{id}"), Some(&session), Some(edited), true).await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["name"], "Missing Zoya (weekly)");
    assert_eq!(updated["schedule"]["minutes"], 10080);

    let (status, toggled, _) = call(&app, "POST", &format!("/api/reminders/{id}/toggle"), Some(&session), None, true).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(toggled["enabled"], false);

    let (_, audit, _) = call(&app, "GET", "/api/audit?limit=1000", Some(&session), None, false).await;
    let mine: Vec<&Value> = audit.as_array().unwrap().iter().filter(|e| e["key"] == format!("reminder:{id}")).collect();
    assert_eq!(mine[0]["change"], "Switched off");
    assert_eq!(mine[0]["label"], "Reminder “Missing Zoya (weekly)”");
    assert!(mine[0]["new"].is_null(), "reminder bodies are summarised, not dumped");

    let (status, _, _) = call(&app, "DELETE", &format!("/api/reminders/{id}"), Some(&session), None, true).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = call(&app, "GET", &format!("/api/reminders/{id}"), Some(&session), None, false).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, _) = call(&app, "DELETE", &format!("/api/reminders/{id}"), Some(&session), None, true).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn reminders_are_validated() {
    let app = panel();
    let session = session_for(ADMIN);
    let cases: Vec<(&str, Value)> = vec![
        ("name", json!("  ")),
        ("channel_id", json!("")),
        ("channel_id", json!("41")),
        ("channel_id", json!("777")),
        ("lines", json!(["", " "])),
        ("lines", json!(["x".repeat(1801)])),
        ("schedule", json!({ "kind": "every", "minutes": 4 })),
        ("schedule", json!({ "kind": "every", "minutes": 10081 })),
        ("schedule", json!({ "kind": "daily", "times": [] })),
        ("schedule", json!({ "kind": "daily", "times": ["24:00"] })),
        ("schedule", json!({ "kind": "weekly" })),
        ("active_from", json!("10:00")),
        ("since", json!("yesterday")),
        ("user_id", json!("")),
    ];
    for (field, value) in cases {
        let mut r = sample_reminder();
        r[field] = value.clone();
        let (status, body, _) = call(&app, "POST", "/api/reminders", Some(&session), Some(r), true).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{field}={value} gave {body}");
    }
    let (status, _, _) = call(&app, "PUT", "/api/reminders/987654", Some(&session), Some(sample_reminder()), true).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

// --- auto-responses ------------------------------------------------------------------

fn sample_rule() -> Value {
    json!({
        "name": "Good morning",
        "enabled": true,
        "triggers": ["gm", " good morning ", "gm"],
        "match_mode": "whole_word",
        "case_sensitive": false,
        "channels": ["21", "22"],
        "exclude_channels": [],
        "replies": ["gm {user} ☀️", "  "],
        "as_reply": true,
        "reactions": ["☀️", "<:pog:912345678901234000>"],
        "chance": 100,
        "cooldown_secs": 60,
        "hits": 500
    })
}

#[tokio::test]
async fn autoreplies_round_trip() {
    let app = panel();
    let session = session_for(ADMIN);
    let (status, created, _) = call(&app, "POST", "/api/autoreplies", Some(&session), Some(sample_rule()), true).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = created["id"].as_i64().unwrap();
    assert_eq!(created["triggers"], json!(["gm", "good morning"]));
    assert_eq!(created["replies"], json!(["gm {user} ☀️"]));
    assert_eq!(created["hits"], 0, "counts can't be set from the page");

    let mut edited = created.clone();
    edited["match_mode"] = json!("exact");
    edited["hits"] = json!(99);
    let (status, updated, _) = call(&app, "PUT", &format!("/api/autoreplies/{id}"), Some(&session), Some(edited), true).await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["match_mode"], "exact");
    assert_eq!(updated["hits"], 0);

    let (status, toggled, _) = call(&app, "POST", &format!("/api/autoreplies/{id}/toggle"), Some(&session), None, true).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(toggled["enabled"], false);

    let (_, audit, _) = call(&app, "GET", "/api/audit?limit=1000", Some(&session), None, false).await;
    let mine: Vec<&Value> = audit.as_array().unwrap().iter().filter(|e| e["key"] == format!("autoreply:{id}")).collect();
    assert_eq!(mine[0]["change"], "Switched off");
    assert_eq!(mine[0]["label"], "Auto-response “Good morning”");
    assert_eq!(mine[0]["section"]["id"], "autoreplies");
    assert!(mine[0]["new"].is_null());

    let (status, _, _) = call(&app, "DELETE", &format!("/api/autoreplies/{id}"), Some(&session), None, true).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = call(&app, "GET", &format!("/api/autoreplies/{id}"), Some(&session), None, false).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, _) = call(&app, "POST", "/api/autoreplies", None, Some(sample_rule()), true).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _, _) = call(&app, "POST", "/api/autoreplies", Some(&session), Some(sample_rule()), false).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn autoreplies_are_validated() {
    let app = panel();
    let session = session_for(ADMIN);
    let cases: Vec<(&str, Value, &str)> = vec![
        ("name", json!(" "), "name"),
        ("triggers", json!(["", "  "]), "trigger"),
        ("replies", json!([]), ""),
        ("channels", json!(["41"]), "text channel"),
        ("channels", json!(["999"]), "no channel"),
        ("exclude_channels", json!(["21"]), "both"),
        ("match_mode", json!("pattern"), ""),
        ("reactions", json!(["fire"]), "emoji"),
        ("chance", json!(0), "Chance"),
        ("cooldown_secs", json!(700000), "7 days"),
        ("replies", json!(["x".repeat(1801)]), "1800"),
    ];
    for (field, value, needle) in cases {
        let mut r = sample_rule();
        r[field] = value.clone();
        if field == "replies" && value == json!([]) {
            r["reactions"] = json!([]);
        }
        if field == "match_mode" {
            r["triggers"] = json!(["(unclosed"]);
        }
        let (status, body, _) = call(&app, "POST", "/api/autoreplies", Some(&session), Some(r), true).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{field}={value} gave {body}");
        assert!(body["error"].as_str().unwrap().contains(needle), "{field}: {body}");
    }
}

#[tokio::test]
async fn the_rule_tester_explains_itself() {
    let app = panel();
    let session = session_for(ADMIN);
    let try_it = |text: &'static str, channel: Option<&'static str>, rule: Value| {
        let app = app.clone();
        let session = session.clone();
        async move {
            let body = json!({ "rule": rule, "text": text, "channel_id": channel });
            call(&app, "POST", "/api/autoreplies/test", Some(&session), Some(body), true).await
        }
    };
    let (status, r, _) = try_it("GM guys", None, sample_rule()).await;
    assert_eq!(status, StatusCode::OK, "{r}");
    assert_eq!(r["fires"], true);
    assert_eq!(r["trigger"], "gm");
    let (_, r, _) = try_it("programming", None, sample_rule()).await;
    assert_eq!(r["fires"], false);
    let (_, r, _) = try_it("gm", Some("23"), sample_rule()).await;
    assert_eq!(r["fires"], false);
    assert!(r["why"].as_str().unwrap().contains("channel"));
    let mut off = sample_rule();
    off["enabled"] = json!(false);
    let (_, r, _) = try_it("gm", Some("21"), off).await;
    assert_eq!((r["fires"].clone(), r["matches"].clone()), (json!(false), json!(true)));
    let mut bad = sample_rule();
    bad["match_mode"] = json!("pattern");
    bad["triggers"] = json!(["("]);
    let (status, r, _) = try_it("gm", None, bad).await;
    assert_eq!(status, StatusCode::OK);
    assert!(r["why"].as_str().unwrap().contains("pattern"));
    let (_, emojis, _) = call(&app, "GET", "/api/discord/emojis", Some(&session), None, false).await;
    assert_eq!(emojis[0]["name"], "pog");
}

// --- house cup ----------------------------------------------------------------------------

#[tokio::test]
async fn house_cup_names_people_and_hides_weekly_reasons() {
    let app = panel();
    let session = session_for(ADMIN);
    let (status, cup, _) = call(&app, "GET", "/api/houses?period=month", Some(&session), None, false).await;
    assert_eq!(status, StatusCode::OK, "{cup}");
    let houses = cup["houses"].as_array().unwrap();
    assert_eq!(houses.len(), 4);
    let leader = houses.iter().find(|h| h["rank"] == 1).unwrap();
    assert_eq!(leader["gap"], 0);
    for h in houses {
        assert!(h["top"].as_array().unwrap().len() <= 10);
        assert!(h["top"].as_array().unwrap().iter().all(|t| t["id"] != "2043"), "Muggles aren't top scorers");
        assert!(h["captain"]["name"].is_string());
        assert!(h["colour"].as_str().unwrap().starts_with('#'));
    }
    let feed = cup["feed"].as_array().unwrap();
    assert_eq!(feed.len(), 50);
    for row in feed.iter().filter(|r| r["source"] == "weekly") {
        assert_eq!(row["reason"], "weekly posts award");
    }
    assert!(!cup.to_string().contains("rough week"), "weekly reasons never leave the server");
    for period in ["today", "week", "last_month", "all"] {
        let (status, _, _) = call(&app, "GET", &format!("/api/houses?period={period}"), Some(&session), None, false).await;
        assert_eq!(status, StatusCode::OK, "{period}");
    }
    let (status, _, _) = call(&app, "GET", "/api/houses?period=forever", Some(&session), None, false).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _, _) = call(&app, "GET", "/api/houses", None, None, false).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

// --- bot behaviour -------------------------------------------------------------------------

#[tokio::test]
async fn agent_settings_are_limited_checked_and_audited() {
    let app = panel();
    let session = session_for(ADMIN_TWO);
    let (status, got, _) = call(&app, "GET", "/api/agent", Some(&session), None, false).await;
    assert_eq!(status, StatusCode::OK);
    let keys: Vec<&String> = got["settings"].as_object().unwrap().keys().collect();
    assert_eq!(keys.len(), 8, "only the safe fields: {keys:?}");
    assert_eq!(got["live"]["system_prompt"], false);

    for bad in [json!({ "provider": "openai" }), json!({ "tools": {} }), json!({ "silent_read_initiative_chance": 2 }), json!([1])] {
        let (status, body, _) = call(&app, "PUT", "/api/agent", Some(&session), Some(bad.clone()), true).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad} gave {body}");
    }

    let core = got["settings"]["core"].as_str().unwrap().to_string();
    let (status, body, _) = call(
        &app,
        "PUT",
        "/api/agent",
        Some(&session),
        Some(json!({ "core": "# CORE\nsomething else", "base": { "core": "an older version" } })),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");

    let patch = json!({ "silent_read_initiative_chance": 0.1, "core": format!("{core}\n- Likes cricket."), "base": { "core": core } });
    let (status, body, _) = call(&app, "PUT", "/api/agent", Some(&session), Some(patch), true).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["restart_needed"], true);
    assert_eq!(body["changed"], json!(["core", "silent_read_initiative_chance"]));

    let (_, audit, _) = call(&app, "GET", "/api/audit?limit=1000", Some(&session), None, false).await;
    let chance = audit.as_array().unwrap().iter().find(|e| e["key"] == "agent:silent_read_initiative_chance").unwrap();
    assert_eq!(chance["new"], "10%");
    assert_eq!(chance["section"]["id"], "agent");
    let core_entry = audit.as_array().unwrap().iter().find(|e| e["key"] == "agent:core").unwrap();
    assert!(core_entry["change"].as_str().unwrap().contains("characters"));

    // Saving the same values again changes nothing.
    let (_, body, _) = call(&app, "PUT", "/api/agent", Some(&session), Some(json!({ "silent_read_initiative_chance": 0.1 })), true).await;
    assert_eq!(body["restart_needed"], false);
    let (status, _, _) = call(&app, "PUT", "/api/agent", Some(&session), Some(json!({ "name": "x" })), false).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

// --- members -------------------------------------------------------------------------

#[tokio::test]
async fn member_notes_round_trip_with_preview_and_audit() {
    let app = panel();
    let session = session_for(ADMIN);
    const ZOYA: &str = "/api/members/1004";
    let (status, _, _) = call(&app, "PUT", &format!("{ZOYA}/note"), Some(&session), Some(json!({ "tone": "roast", "notes": "RCB fan" })), false).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "changes need the panel header");
    let (status, _, _) = call(&app, "PUT", &format!("{ZOYA}/note"), None, Some(json!({ "tone": "roast" })), true).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    for (body, want) in [
        (json!({ "tone": "savage", "notes": "x" }), StatusCode::BAD_REQUEST),
        (json!({ "tone": "normal", "notes": "   " }), StatusCode::BAD_REQUEST),
        (json!({ "notes": "x".repeat(1001) }), StatusCode::BAD_REQUEST),
    ] {
        let (status, got, _) = call(&app, "PUT", &format!("{ZOYA}/note"), Some(&session), Some(body.clone()), true).await;
        assert_eq!(status, want, "{body} gave {got}");
    }
    let (status, _, _) = call(&app, "PUT", "/api/members/4242/note", Some(&session), Some(json!({ "notes": "who?" })), true).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, draft, _) = call(&app, "POST", &format!("{ZOYA}/note/preview"), Some(&session), Some(json!({ "tone": "light_roast", "notes": "Disappears in exam season." })), true).await;
    assert_eq!(status, StatusCode::OK);
    assert!(draft["text"].as_str().unwrap().contains("- @Zoya (light friendly teasing"));
    let (_, empty, _) = call(&app, "GET", &format!("{ZOYA}/note/preview"), Some(&session), None, false).await;
    assert!(empty["text"].is_null(), "nothing saved yet");

    let (status, saved, _) = call(&app, "PUT", &format!("{ZOYA}/note"), Some(&session), Some(json!({ "tone": "roast", "notes": "RCB fan.\r\nTakes roasts well.", "use_in_replies": true })), true).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["note"]["name"], "Zoya");
    assert_eq!(saved["note"]["updated_by"], ADMIN.to_string());
    let (_, preview, _) = call(&app, "GET", &format!("{ZOYA}/note/preview"), Some(&session), None, false).await;
    let text = preview["text"].as_str().unwrap();
    assert!(text.contains("they enjoy being roasted") && text.contains("RCB fan. Takes roasts well.") && text.contains("never quote, reveal"));

    let (_, found, _) = call(&app, "GET", "/api/members?q=zoy", Some(&session), None, false).await;
    assert_eq!(found[0]["has_note"], true);
    let (_, listed, _) = call(&app, "GET", "/api/members/notes", Some(&session), None, false).await;
    assert!(listed.as_array().unwrap().iter().any(|n| n["user_id"] == "1004" && n["tone"] == "roast"));

    call(&app, "PUT", &format!("{ZOYA}/note"), Some(&session), Some(json!({ "tone": "roast", "notes": "RCB fan.\nTakes roasts well.", "use_in_replies": false })), true).await;
    let (_, preview, _) = call(&app, "GET", &format!("{ZOYA}/note/preview"), Some(&session), None, false).await;
    assert!(preview["text"].is_null(), "switched off: the AI gets nothing");

    let (_, audit, _) = call(&app, "GET", "/api/audit?limit=1000", Some(&session), None, false).await;
    let mine: Vec<&Value> = audit.as_array().unwrap().iter().filter(|e| e["key"] == "member:1004").collect();
    assert_eq!(mine[0]["label"], "Notes for @Zoya");
    assert_eq!(mine[0]["change"], "Switched off");
    assert_eq!(mine[0]["section"]["id"], "members");
    assert!(mine[0]["new"].is_null(), "note bodies are summarised, not dumped");

    let (status, _, _) = call(&app, "DELETE", &format!("{ZOYA}/note"), Some(&session), None, true).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = call(&app, "DELETE", &format!("{ZOYA}/note"), Some(&session), None, true).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn member_profiles_bring_everything_together() {
    let app = panel();
    let session = session_for(ADMIN);
    let (status, p, _) = call(&app, "GET", "/api/members/2012", Some(&session), None, false).await;
    assert_eq!(status, StatusCode::OK, "{p}");
    assert_eq!(p["name"], "Sameer");
    assert_eq!(p["house"]["key"], "gryffindor");
    assert!(p["roles"].as_array().unwrap().iter().any(|r| r["name"] == "Gryffindor" && r["color"] == "#9b1b1b"));
    assert_eq!(p["activity"]["hours"].as_array().unwrap().len(), 24);
    assert_eq!(p["activity"]["top_channels"][0]["name"], "general");
    let chips = p["points"]["activities"].as_array().unwrap();
    assert_eq!(chips[0]["key"], "chat");
    let quiz = chips.iter().find(|c| c["key"] == "quiz").unwrap();
    assert_eq!(quiz["cap"], 6, "caps come from the live settings");
    assert!(p["tones"].as_array().unwrap().len() == 6);
    assert_eq!(p["joins"]["joins"], 3);

    let (_, seen, _) = call(&app, "GET", "/api/members/2012/seen", Some(&session), None, false).await;
    let first = &seen["messages"][0];
    assert_eq!(first["channel"], "general");
    assert!(first["kind"] == "chat" || first["kind"] == "silent_read");

    let (_, mem, _) = call(&app, "GET", "/api/members/2012/memories", Some(&session), None, false).await;
    let titles: Vec<&str> = mem["memories"].as_array().unwrap().iter().map(|m| m["title"].as_str().unwrap()).collect();
    assert!(titles.contains(&"Sameer") && titles.contains(&"Running jokes") && titles.contains(&"Quiz night"));
    assert!(!titles.contains(&"Snitch rules"));
    assert!(mem["memories"][0]["snippet"].as_str().unwrap().to_lowercase().contains("sameer"));

    let (status, _, _) = call(&app, "GET", "/api/members/424242", Some(&session), None, false).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, _) = call(&app, "GET", "/api/members/abc", Some(&session), None, false).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _, _) = call(&app, "GET", "/api/members/2012", Some(&session_for(MEMBER)), None, false).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

/// Discord tells a bot nothing about someone who has left, so the search folds
/// in the people the bot knows from its own records: the message log's authors
/// and the join log. They are marked, and they rank behind anyone still here.
#[tokio::test]
async fn member_search_finds_people_who_have_left() {
    let app = panel();
    let session = session_for(ADMIN);

    // By the name the bot stored with their messages.
    let (status, found, _) = call(&app, "GET", "/api/members?q=notyourbhai", Some(&session), None, false).await;
    assert_eq!(status, StatusCode::OK, "{found}");
    assert_eq!(found[0]["id"], "3003", "{found}");
    assert_eq!(found[0]["name"], "notyourbhai");
    assert_eq!(found[0]["in_server"], false, "the mark the picker shows \u{201c}left\u{201d} by");

    // By a pasted id, which Discord's own name search can never answer.
    let (_, found, _) = call(&app, "GET", "/api/members?q=3003", Some(&session), None, false).await;
    assert_eq!(found[0]["id"], "3003", "{found}");
    assert_eq!(found[0]["in_server"], false);

    // Someone the message log never kept a word from, but the join log names.
    let (_, found, _) = call(&app, "GET", "/api/members?q=ghost_account", Some(&session), None, false).await;
    assert_eq!(found[0]["id"], "3009", "{found}");
    assert_eq!(found[0]["in_server"], false);

    // Two people of one name: the one still here comes first.
    let (_, found, _) = call(&app, "GET", "/api/members?q=riya", Some(&session), None, false).await;
    let ids: Vec<&str> = found.as_array().unwrap().iter().map(|m| m["id"].as_str().unwrap()).collect();
    assert_eq!(ids[0], "2013", "the Riya who is still here leads: {found}");
    assert_eq!(found[0]["in_server"], true);
    assert!(ids.contains(&"3021"), "and the one who left is still offered: {found}");

    // #safe-corner is never searchable: posting only there names nobody.
    for q in ["vent_only", "3020"] {
        let (_, found, _) = call(&app, "GET", &format!("/api/members?q={q}"), Some(&session), None, false).await;
        assert!(found.as_array().unwrap().is_empty(), "\u{201c}{q}\u{201d} found somebody: {found}");
    }

    // The picker every other page uses answers the same way.
    let (_, picked, _) = call(&app, "GET", "/api/discord/members?q=notyourbhai", Some(&session), None, false).await;
    assert_eq!(picked[0]["id"], "3003", "{picked}");
    assert_eq!(picked[0]["in_server"], false);
    let (_, here, _) = call(&app, "GET", "/api/discord/members?q=zoy", Some(&session), None, false).await;
    assert_eq!(here[0]["in_server"], true, "{here}");

    // And a chip names them instead of saying "unknown member".
    let (status, one, _) = call(&app, "GET", "/api/discord/members/3003", Some(&session), None, false).await;
    assert_eq!(status, StatusCode::OK, "{one}");
    assert_eq!((one["name"].as_str(), one["in_server"].as_bool()), (Some("notyourbhai"), Some(false)));
    let (status, _, _) = call(&app, "GET", "/api/discord/members/424242", Some(&session), None, false).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "somebody nothing knows is still nobody");
}

/// Picking someone who has left works through to the page: their messages come
/// back, their profile opens, and a note can still be written about them.
#[tokio::test]
async fn pages_take_a_member_who_has_left() {
    let app = panel();
    let session = session_for(ADMIN);

    let (status, page, _) = call(&app, "GET", "/api/messages?member=3003&days=30", Some(&session), None, false).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(page["member"]["name"], "notyourbhai", "named from what the bot kept, not the bare id");
    let rows = page["results"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "{page}");
    assert!(rows.iter().all(|r| r["member"]["id"] == "3003" && r["member"]["in_server"] == false), "{page}");
    assert!(rows.iter().any(|r| r["text"].as_str().unwrap().contains("this server is peak")), "{page}");

    // Nothing of theirs from #safe-corner, for them or for anybody.
    let (_, safe, _) = call(&app, "GET", "/api/messages?member=3020&days=30", Some(&session), None, false).await;
    assert!(safe["results"].as_array().unwrap().is_empty(), "{safe}");

    // Their profile opens instead of 404ing, and says they are gone.
    let (status, p, _) = call(&app, "GET", "/api/members/3021", Some(&session), None, false).await;
    assert_eq!(status, StatusCode::OK, "{p}");
    assert_eq!(p["name"], "Riya");
    assert_eq!(p["in_server"], false);

    // A note about them is the one thing a mod can still set for later.
    let (status, saved, _) =
        call(&app, "PUT", "/api/members/3003/note", Some(&session), Some(json!({ "tone": "gentle", "notes": "Left in September. Was fine." })), true).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["note"]["name"], "notyourbhai");
    call(&app, "DELETE", "/api/members/3003/note", Some(&session), None, true).await;

    // The look is written down exactly as any other look is.
    let (_, audit, _) = call(&app, "GET", "/api/audit?limit=1000", Some(&session), None, false).await;
    let looked = audit
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["key"] == "messages:look" && e["change"].as_str().is_some_and(|c| c.contains("@notyourbhai")));
    assert!(looked, "the look at a member who left is in the activity log");
}

/// The Deep dive: one member, one window, everything the bot kept about them.
#[tokio::test]
async fn a_deep_dive_reads_one_member_over_a_period() {
    let app = panel();
    let session = session_for(ADMIN);

    let (status, dive, _) = call(&app, "GET", "/api/deepdive?member=2012&days=30", Some(&session), None, false).await;
    assert_eq!(status, StatusCode::OK, "{dive}");
    assert_eq!(dive["member"]["name"], "Sameer");
    assert_eq!(dive["member"]["in_server"], true);
    assert_eq!(dive["period"]["days"], "30");
    assert_eq!(dive["period"]["shifted"], false);
    assert_eq!(dive["period"]["words"], "last 30 days");

    // Their messages, oldest first, numbered, each with where it was said.
    let msgs = dive["messages"].as_array().unwrap();
    assert!(msgs.len() >= 4, "{dive}");
    assert_eq!(msgs[0]["n"], 1);
    assert!(msgs.windows(2).all(|w| w[0]["ts_ms"].as_i64() <= w[1]["ts_ms"].as_i64()), "in time order");
    assert!(msgs.iter().all(|m| m["member"]["id"] == "2012"), "only theirs");
    assert!(msgs.iter().all(|m| m["channel"]["name"].is_string()), "the channel is on every one");
    assert!(msgs.iter().any(|m| m["text"].as_str().unwrap().contains("snitch drop")), "{dive}");
    // A deleted one is back in its place, marked, with no link to jump to.
    let deleted = msgs.iter().find(|m| m["gone"]["kind"] == "deleted").expect("a deleted message of theirs");
    assert!(deleted["url"].is_null(), "a deleted message is not in Discord any more");
    // Pictures come back as thumbnails the panel serves.
    assert!(msgs.iter().any(|m| m["images"].as_array().is_some_and(|i| !i.is_empty())), "{dive}");

    // #safe-corner is not in it, whatever was written straight into the log.
    assert!(!dive.to_string().contains("SECRET-SAFE"), "something from a channel that is never shown got out");

    // Voice: the rooms they sat in, and who was in there with them.
    let voice = &dive["voice"];
    let sessions = voice["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 3, "{voice}");
    let lounge = sessions.iter().find(|s| s["secs"] == 7_200).expect("last night in the Lounge");
    assert_eq!(lounge["channel"]["name"], "Lounge");
    assert_eq!(lounge["words"], "2h");
    let with: Vec<&str> = lounge["with"].as_array().unwrap().iter().map(|w| w["name"].as_str().unwrap()).collect();
    assert_eq!(with, vec!["Dev"], "half an hour counts as company; thirty seconds does not");
    assert_eq!(voice["partners"][0]["name"], "Dev");
    assert_eq!(voice["total_secs"], 7_200 + 3_600 + 2_400);

    // The plain shape of their days: no model anywhere near it.
    let shape = &dive["shape"];
    assert_eq!(shape["messages"], msgs.len());
    assert_eq!(shape["per_day"].as_array().unwrap().len(), 31, "a row for every day of the window");
    assert_eq!(shape["hours"].as_array().unwrap().len(), 24);
    assert!(shape["channels"].as_array().unwrap().iter().any(|c| c["name"] == "memes"), "{shape}");
    assert!(shape["deleted"].as_i64().unwrap() >= 1);
    assert!(shape["ship_sheet"].is_object() || shape["ship_sheet"].is_null());

    // The summary is not written until it is asked for, and the page carries
    // the same "read the messages first" note the Kalesh page does.
    assert!(dive["summary"].is_null() || dive["summary"]["model"].is_string());
    assert!(dive["read_first"].as_str().unwrap().contains("Read the messages"));

    // The look is one line in the activity log, naming who was looked at.
    let (_, audit, _) = call(&app, "GET", "/api/audit?limit=1000", Some(&session), None, false).await;
    let entry = audit
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["key"] == "deepdive:look" && e["change"] == "@Sameer · last 30 days")
        .expect("this dive is in the log");
    assert_eq!(entry["label"], "Deep dive into a member");
    assert_eq!(entry["section"]["id"], "deepdive");
    assert!(entry["new"].is_null(), "what was read never goes in the log");

    // Guards: a member nobody has ever seen, a period that isn't offered, nobody at all.
    for (path, want) in [
        ("/api/deepdive?member=424242&days=7", StatusCode::NOT_FOUND),
        ("/api/deepdive?member=2012&days=9", StatusCode::BAD_REQUEST),
        ("/api/deepdive?days=7", StatusCode::BAD_REQUEST),
    ] {
        let (status, body, _) = call(&app, "GET", path, Some(&session), None, false).await;
        assert_eq!(status, want, "{path} gave {body}");
    }
    let (status, _, _) = call(&app, "GET", "/api/deepdive?member=2012", Some(&session_for(MEMBER)), None, false).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "mods only, like every page");
}

/// A member who has left: the window moves back to their last days here rather
/// than showing an empty one, and everything else works as it does for anyone.
#[tokio::test]
async fn a_deep_dive_follows_a_member_who_has_left() {
    let app = panel();
    let session = session_for(ADMIN);

    // Gone two days ago, still inside the plain window: nothing moves.
    let (status, recent, _) = call(&app, "GET", "/api/deepdive?member=3003&days=7", Some(&session), None, false).await;
    assert_eq!(status, StatusCode::OK, "{recent}");
    assert_eq!(recent["member"]["name"], "notyourbhai");
    assert_eq!(recent["member"]["in_server"], false, "the page can say they are gone");
    assert!(recent["member"]["left_ts"].as_i64().is_some(), "and when: {recent}");
    assert_eq!(recent["period"]["shifted"], false);
    assert_eq!(recent["messages"].as_array().unwrap().len(), 2, "{recent}");
    // Their last night in voice is there too, with who was in with them.
    assert_eq!(recent["voice"]["sessions"][0]["with"][0]["name"], "Dev", "{}", recent["voice"]);

    // Gone a hundred days ago: the plain week would be empty, so it moves.
    let (status, old, _) = call(&app, "GET", "/api/deepdive?member=3010&days=7", Some(&session), None, false).await;
    assert_eq!(status, StatusCode::OK, "{old}");
    assert_eq!(old["member"]["name"], "old_timer");
    assert_eq!(old["period"]["shifted"], true, "it moved back to them: {}", old["period"]);
    assert_eq!(old["period"]["to"].as_i64().unwrap() - old["period"]["from"].as_i64().unwrap(), 7 * 86_400);
    let texts: Vec<&str> = old["messages"].as_array().unwrap().iter().map(|m| m["text"].as_str().unwrap()).collect();
    assert_eq!(texts.len(), 2, "their last days here, not an empty week: {old}");
    assert!(texts.iter().any(|t| t.contains("signing off for good")));
    assert!(old["period"]["words"].as_str().unwrap().contains(" to "), "a moved window says its dates");

    // Two dates of a mod's own are taken as given and never moved.
    let now = chrono::Utc::now().timestamp();
    let (from, to) = (now - 3 * 86_400, now);
    let (status, ranged, _) =
        call(&app, "GET", &format!("/api/deepdive?member=3003&from={from}&to={to}"), Some(&session), None, false).await;
    assert_eq!(status, StatusCode::OK, "{ranged}");
    assert_eq!(ranged["period"]["custom"], true);
    assert_eq!(ranged["period"]["shifted"], false);
    assert_eq!((ranged["period"]["from"].as_i64(), ranged["period"]["to"].as_i64()), (Some(from), Some(to)));

    // Somebody who only ever posted in #safe-corner is nobody as far as the
    // panel is concerned: there is no dive to open, and nothing leaks saying so.
    let (status, quiet, _) = call(&app, "GET", "/api/deepdive?member=3020&days=30", Some(&session), None, false).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{quiet}");
    assert!(!quiet.to_string().contains("SECRET-SAFE") && !quiet.to_string().contains("vent_only"));
}

/// The summary: written once by the model, stored, and handed back the second
/// time. A model that won't answer reaches the page as words, not an empty box.
#[tokio::test]
async fn a_deep_dive_summary_is_written_once_and_kept() {
    let app = panel();
    let session = session_for(ADMIN);
    let ask = |member: &str| json!({ "member": member, "days": "30" });

    let before = super::kalesh::fake::PROMPTS.lock().len();
    let (status, first, _) = call(&app, "POST", "/api/deepdive/summarise", Some(&session), Some(ask("2012")), true).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(first["reused"], false);
    let s = &first["summary"];
    assert!(s["summary"]["overview"].as_str().unwrap().contains("#general"), "{s}");
    assert_eq!(s["summary"]["watch"], json!([]), "nothing to raise, and nothing invented");
    assert_eq!(s["summary"]["interpretation"].as_array().unwrap().len(), 1);
    assert_eq!(s["model"], "fake/main-model");
    assert!(s["input_tokens"].as_u64().unwrap() > 0 && s["messages"].as_u64().unwrap() > 0);

    // What the model was actually sent: their messages, no #safe-corner, and
    // the voice rooms with no word of what was said in them.
    let prompt = super::kalesh::fake::PROMPTS.lock().last().cloned().unwrap();
    assert!(prompt.contains("The member: Sameer."), "{prompt}");
    assert!(prompt.contains("Voice: 3 sessions"), "the voice rooms are in it");
    assert!(prompt.contains("with Dev"), "and the company");
    assert!(!prompt.contains("SECRET-SAFE"), "#safe-corner never reaches a model");
    assert!(prompt.contains("do not diagnose") || prompt.contains("Describe; do not diagnose"));

    // Asked again, the stored one comes back and the model is not called.
    let calls = super::kalesh::fake::PROMPTS.lock().len();
    let (status, again, _) = call(&app, "POST", "/api/deepdive/summarise", Some(&session), Some(ask("2012")), true).await;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_eq!(again["reused"], true, "the same window is never paid for twice");
    assert_eq!(again["summary"]["id"], first["summary"]["id"]);
    assert_eq!(super::kalesh::fake::PROMPTS.lock().len(), calls, "the model was not asked again");
    assert!(calls > before);

    // A model that will not answer reaches the page as words, after the tries.
    let (status, failed, _) = call(&app, "POST", "/api/deepdive/summarise", Some(&session), Some(ask("3002")), true).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{failed}");
    let says = failed["error"].as_str().or_else(|| failed.as_str()).unwrap_or_default().to_string() + &failed.to_string();
    assert!(says.contains("network error"), "it says why: {failed}");
    assert!(says.contains("Try again"), "and what to do: {failed}");

    // Nothing to summarise is said plainly rather than sent to a model. 3009
    // is in the join log but the message log never kept a word from them.
    let (status, empty, _) =
        call(&app, "POST", "/api/deepdive/summarise", Some(&session), Some(json!({ "member": "3009", "days": "30" })), true).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{empty}");
    assert!(empty.to_string().contains("nothing to summarise"), "{empty}");

    // The summary is in the activity log, told apart from a plain look.
    let (_, audit, _) = call(&app, "GET", "/api/audit?limit=1000", Some(&session), None, false).await;
    let entry = audit.as_array().unwrap().iter().find(|e| e["key"] == "deepdive:summary").expect("the summary is logged");
    assert_eq!(entry["label"], "Summarised a deep dive");
    assert!(entry["change"].as_str().unwrap().contains("@Sameer"));
}

#[tokio::test]
async fn scorers_show_caps_and_leave_out_muggles() {
    let app = panel();
    let session = session_for(ADMIN);
    let (status, today, _) = call(&app, "GET", "/api/houses/scorers?day=today", Some(&session), None, false).await;
    assert_eq!(status, StatusCode::OK, "{today}");
    let rows = today["rows"].as_array().unwrap();
    assert!(!rows.is_empty() && rows.len() <= 300);
    assert!(rows.windows(2).all(|w| w[0]["total"].as_i64() >= w[1]["total"].as_i64()), "biggest total first");
    assert!(rows.iter().all(|r| r["id"] != "2043"), "Muggles are left out");
    for r in rows {
        for chip in r["activities"].as_array().unwrap() {
            if chip["kind"] == "capped" {
                if let (Some(pts), Some(cap)) = (chip["points"].as_i64(), chip["cap"].as_i64()) {
                    assert_eq!(chip["reached"].as_bool().unwrap(), pts >= cap);
                }
            }
        }
    }
    assert_eq!(today["chat_bar"], 20);
    let (_, g, _) = call(&app, "GET", "/api/houses/scorers?day=yesterday&house=gryffindor", Some(&session), None, false).await;
    assert!(g["rows"].as_array().unwrap().iter().all(|r| r["house"] == "gryffindor"));
    assert_eq!(g["which"], "yesterday");
    let (status, _, _) = call(&app, "GET", "/api/houses/scorers?day=tomorrow", Some(&session), None, false).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _, _) = call(&app, "GET", "/api/houses/scorers?house=durmstrang", Some(&session), None, false).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

// --- member analyses -------------------------------------------------------------------

async fn wait_for_job(app: &Router, session: &str) -> Value {
    for _ in 0..400 {
        let (_, job, _) = call(app, "GET", "/api/profiles/job", Some(session), None, false).await;
        if job["job"]["running"] == false {
            return job;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("the job never finished");
}

/// The analysis job and the fake model are shared: tests using them take turns.
static JOB_TESTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn member_analyses_end_to_end() {
    use std::sync::atomic::Ordering;
    let _turn = JOB_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    let app = panel();
    let session = session_for(ADMIN);
    const SAMEER: &str = "2012";

    // Most active: shares per category, overall is their mean.
    let (status, active, _) = call(&app, "GET", "/api/profiles/active?by=overall&limit=100", Some(&session), None, false).await;
    assert_eq!(status, StatusCode::OK, "{active}");
    assert_eq!(active["window_days"], 30);
    let rows = active["rows"].as_array().unwrap();
    assert!(rows.windows(2).all(|w| w[0]["score"].as_f64() >= w[1]["score"].as_f64()));
    let sum: f64 = rows.iter().map(|r| r["shares"]["chat"].as_f64().unwrap()).sum();
    assert!((sum - 1.0).abs() < 1e-6, "chat shares add up to the whole server");
    let r0 = &rows[0];
    let mean = (r0["shares"]["chat"].as_f64().unwrap() + r0["shares"]["voice"].as_f64().unwrap() + r0["shares"]["games"].as_f64().unwrap()) / 3.0;
    assert!((r0["score"].as_f64().unwrap() - mean).abs() < 1e-9);
    assert!(rows.iter().any(|r| r["muggle"] == true), "Muggles are listed and marked");
    let (_, by_voice, _) = call(&app, "GET", "/api/profiles/active?by=voice", Some(&session), None, false).await;
    let v = by_voice["rows"].as_array().unwrap();
    assert!(v.windows(2).all(|w| w[0]["voice_min"].as_i64() >= w[1]["voice_min"].as_i64()));
    let (status, _, _) = call(&app, "GET", "/api/profiles/active?by=karma", Some(&session), None, false).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // What would be sent: no safe-corner, thread, DM, unknown channel or quoted words.
    let (_, prompt, _) = call(&app, "GET", &format!("/api/profiles/{SAMEER}/prompt"), Some(&session), None, false).await;
    let text = prompt["prompt"].as_str().unwrap();
    assert!(!text.contains("SECRET"), "sensitive text reached the prompt");
    assert!(text.contains("NEVER infer") && text.contains("lol same") && text.contains("@Dev your fantasy team") && text.contains("[link]"));
    assert!(!text.contains("safe-corner"));
    assert_eq!(prompt["messages"], 49);

    // Analyse one member.
    MODEL_MODE.store(0, Ordering::SeqCst);
    let (status, started, _) = call(&app, "POST", "/api/profiles/analyse", Some(&session), Some(json!({ "user_ids": [SAMEER], "force": true })), true).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{started}");
    let job = wait_for_job(&app, &session).await;
    assert_eq!(job["job"]["items"][0]["status"], "done", "{job}");
    assert!(PROMPTS.lock().iter().all(|p| !p.contains("SECRET")));
    let (_, got, _) = call(&app, "GET", &format!("/api/profiles/{SAMEER}"), Some(&session), None, false).await;
    let p = &got["profile"];
    assert_eq!(p["status"], "draft");
    let summary = p["fields"]["summary"]["value"].as_str().unwrap();
    assert!(!summary.contains("<@") && !summary.contains("https"), "{summary}");
    assert_eq!(p["fields"]["suggested_tone"]["value"], "light_roast");
    assert_eq!(p["messages_analysed"], 49);

    // Skipped when fresh, unless forced.
    call(&app, "POST", "/api/profiles/analyse", Some(&session), Some(json!({ "user_ids": [SAMEER] })), true).await;
    let job = wait_for_job(&app, &session).await;
    assert_eq!(job["job"]["items"][0]["status"], "skipped");

    // An unreadable answer is asked again once; twice fails.
    MODEL_MODE.store(1, Ordering::SeqCst);
    let before = MODEL_CALLS.load(Ordering::SeqCst);
    call(&app, "POST", "/api/profiles/analyse", Some(&session), Some(json!({ "user_ids": ["2010"], "force": true })), true).await;
    let job = wait_for_job(&app, &session).await;
    assert_eq!(job["job"]["items"][0]["status"], "done");
    assert_eq!(MODEL_CALLS.load(Ordering::SeqCst) - before, 2);
    MODEL_MODE.store(2, Ordering::SeqCst);
    call(&app, "POST", "/api/profiles/analyse", Some(&session), Some(json!({ "user_ids": ["2011"], "force": true })), true).await;
    let job = wait_for_job(&app, &session).await;
    assert_eq!(job["job"]["items"][0]["status"], "failed");
    MODEL_MODE.store(0, Ordering::SeqCst);

    // One job at a time, and it can be cancelled.
    MODEL_DELAY_MS.store(150, Ordering::SeqCst);
    let (status, _, _) = call(&app, "POST", "/api/profiles/analyse", Some(&session), Some(json!({ "top": 5, "force": true })), true).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let (status, _, _) = call(&app, "POST", "/api/profiles/analyse", Some(&session), Some(json!({ "top": 2 })), true).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _, _) = call(&app, "DELETE", "/api/profiles/job", Some(&session), None, true).await;
    assert_eq!(status, StatusCode::OK);
    let job = wait_for_job(&app, &session).await;
    MODEL_DELAY_MS.store(0, Ordering::SeqCst);
    assert!(job["job"]["items"].as_array().unwrap().iter().any(|i| i["status"] == "cancelled"), "{job}");
    let (status, _, _) = call(&app, "DELETE", "/api/profiles/job", Some(&session), None, true).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    for bad in [json!({ "top": 51 }), json!({}), json!({ "user_ids": ["abc"] })] {
        let (status, _, _) = call(&app, "POST", "/api/profiles/analyse", Some(&session), Some(bad), true).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    // Editing keeps the AI's original.
    let edit = json!({ "edits": { "summary": "Evening regular: cricket, quiz nights and Koto.", "avoid": ["exam results", "his job"] } });
    let (status, edited, _) = call(&app, "PUT", &format!("/api/profiles/{SAMEER}"), Some(&session), Some(edit), true).await;
    assert_eq!(status, StatusCode::OK, "{edited}");
    let f = &edited["profile"]["fields"]["summary"];
    assert_eq!(f["edited"], true);
    assert!(f["original"].as_str().unwrap().starts_with("Shows up most evenings"));
    for bad in [json!({ "edits": { "suggested_tone": "savage" } }), json!({ "edits": { "interests": vec!["x"; 7] } }), json!({ "edits": { "provider": "x" } })] {
        let (status, _, _) = call(&app, "PUT", &format!("/api/profiles/{SAMEER}"), Some(&session), Some(bad.clone()), true).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
    }
    let (_, reviewed, _) = call(&app, "PUT", &format!("/api/profiles/{SAMEER}"), Some(&session), Some(json!({ "status": "reviewed" })), true).await;
    assert_eq!(reviewed["profile"]["status"], "reviewed");

    // Adding to notes: preview, then write; refused when too long.
    super::super::members::delete(2012, ADMIN).ok();
    let pick = json!({ "fields": ["summary", "avoid"], "tone": true });
    let (_, preview, _) = call(&app, "POST", &format!("/api/profiles/{SAMEER}/apply/preview"), Some(&session), Some(pick.clone()), true).await;
    assert_eq!(preview["fits"], true);
    assert!(preview["note"].as_str().unwrap().starts_with("From the analysis:\nSummary: Evening regular"));
    assert!(preview["context_block"].as_str().unwrap().contains("light friendly teasing"));
    let (status, applied, _) = call(&app, "POST", &format!("/api/profiles/{SAMEER}/apply"), Some(&session), Some(pick.clone()), true).await;
    assert_eq!(status, StatusCode::OK, "{applied}");
    let note = super::super::members::get(2012).unwrap();
    assert_eq!(note.tone, super::super::members::Tone::LightRoast);
    assert!(note.notes.contains("Avoid: exam results; his job"));
    let long = super::super::members::MemberNote { notes: "x".repeat(950), ..note.clone() };
    super::super::members::save(&long, ADMIN).unwrap();
    let (status, err, _) = call(&app, "POST", &format!("/api/profiles/{SAMEER}/apply"), Some(&session), Some(pick), true).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(err["error"].as_str().unwrap().contains("characters over"));
    let (status, _, _) = call(&app, "POST", &format!("/api/profiles/{SAMEER}/apply"), Some(&session), Some(json!({ "fields": ["provider"] })), true).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // The log names actions, not text.
    let (_, audit, _) = call(&app, "GET", "/api/audit?limit=1000", Some(&session), None, false).await;
    let changes: Vec<String> = audit.as_array().unwrap().iter().filter(|e| e["key"] == "profile:2012").map(|e| e["change"].as_str().unwrap().to_string()).collect();
    for want in ["Generated", "Edited: Summary, Avoid", "Marked reviewed", "Added to notes: Summary, Avoid, Suggested tone"] {
        assert!(changes.iter().any(|c| c == want), "{want} missing from {changes:?}");
    }
    assert!(!audit.to_string().contains("Evening regular"), "no analysis text in the log");

    // Delete; auth and header like everything else.
    let (status, _, _) = call(&app, "DELETE", &format!("/api/profiles/{SAMEER}"), Some(&session), None, true).await;
    assert_eq!(status, StatusCode::OK);
    let (_, gone, _) = call(&app, "GET", &format!("/api/profiles/{SAMEER}"), Some(&session), None, false).await;
    assert!(gone["profile"].is_null());
    let (status, _, _) = call(&app, "GET", "/api/profiles/active", None, None, false).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _, _) = call(&app, "POST", "/api/profiles/analyse", Some(&session), Some(json!({ "top": 1 })), false).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _, _) = call(&app, "GET", "/api/profiles/active", Some(&session_for(MEMBER)), None, false).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn activity_tiers_and_auto_filled_notes() {
    use super::super::members::{self as notes, MemberNote, NoteSource, Tone};
    use super::super::profiles::{self, Tier};
    use std::sync::atomic::Ordering;
    let _turn = JOB_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    MODEL_MODE.store(0, Ordering::SeqCst);
    MODEL_DELAY_MS.store(0, Ordering::SeqCst);
    let app = panel();
    let session = session_for(ADMIN);
    for (key, value) in [
        ("VIZIER_ACTIVE_VERY_MESSAGES", "750"),
        ("VIZIER_ACTIVE_VERY_VOICE_MINUTES", "950"),
        ("VIZIER_ACTIVE_VERY_POINTS", "5000"),
        ("VIZIER_ACTIVE_FAIR_MESSAGES", "400"),
        ("VIZIER_ACTIVE_FAIR_VOICE_MINUTES", "700"),
        ("VIZIER_ACTIVE_FAIR_POINTS", "5000"),
    ] {
        super::super::set(key, Some(value), ADMIN).unwrap();
    }
    let t = profiles::thresholds();
    assert_eq!((t.very_messages, t.fair_voice_minutes), (750, 700), "tiers read the panel's settings");

    // Tiers in the ranking agree with the rule, and the filter keeps one tier.
    let rows = FakeData.activity(chrono::Utc::now().timestamp()).await;
    let expect = |tier: Tier| rows.iter().filter(|a| (a.messages > 0 || a.voice_secs > 0 || a.points > 0) && profiles::tier(a, &t) == tier).count();
    let (_, active, _) = call(&app, "GET", "/api/profiles/active?limit=100", Some(&session), None, false).await;
    assert_eq!(active["tiers"]["very"], expect(Tier::Very));
    assert_eq!(active["tiers"]["fair"], expect(Tier::Fair));
    assert_eq!(active["tiers"]["less"], expect(Tier::Less));
    assert_eq!(active["thresholds"]["very_messages"], 750);
    let (_, very, _) = call(&app, "GET", "/api/profiles/active?tier=very&limit=100", Some(&session), None, false).await;
    let very_ids: Vec<String> = very["rows"].as_array().unwrap().iter().map(|r| r["id"].as_str().unwrap().to_string()).collect();
    assert_eq!(very_ids.len(), expect(Tier::Very));
    assert!(very["rows"].as_array().unwrap().iter().all(|r| r["tier"] == "very"));
    let (status, _, _) = call(&app, "GET", "/api/profiles/active?tier=super", Some(&session), None, false).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _, _) = call(&app, "POST", "/api/profiles/analyse", Some(&session), Some(json!({ "tier": "everyone" })), true).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // A mod-written note on one very active member; nothing on the others.
    let (mod_id, auto_id, other_id) = (very_ids[0].parse::<u64>().unwrap(), very_ids[1].parse::<u64>().unwrap(), very_ids[2].parse::<u64>().unwrap());
    for id in [mod_id, auto_id, other_id] {
        let _ = notes::delete(id, ADMIN);
        let _ = profiles::delete(id, ADMIN);
    }
    let written = MemberNote { notes: "Written by a mod.".into(), tone: Tone::Gentle, ..MemberNote::blank(mod_id, "Mod Pick") };
    notes::save(&written, ADMIN).unwrap();

    let (status, started, _) = call(&app, "POST", "/api/profiles/analyse", Some(&session), Some(json!({ "tier": "very", "force": true, "fill_notes": true })), true).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{started}");
    assert_eq!(started["job"]["total"], very_ids.len());
    let job = wait_for_job(&app, &session).await;
    let item = |id: u64| job["job"]["items"].as_array().unwrap().iter().find(|i| i["user_id"] == id.to_string()).unwrap().clone();
    assert_eq!(item(mod_id)["note"], "kept", "a mod's note is never overwritten");
    assert_eq!(notes::get(mod_id).unwrap().notes, "Written by a mod.");
    assert_eq!(item(auto_id)["note"], "filled");
    let filled = notes::get(auto_id).unwrap();
    assert!(!filled.use_in_replies, "off until a mod reviews it");
    assert_eq!((filled.tone, filled.source, filled.reviewed, filled.updated_by.as_str()), (Tone::LightRoast, NoteSource::Analysis, false, "0"));
    assert!(filled.notes.chars().count() <= notes::MAX_NOTE_CHARS && filled.notes.contains("Interests: ") && !filled.notes.contains("<@"));
    assert!(notes::context_block(&[(auto_id, "x".into())]).is_none(), "the bot gets nothing from an unreviewed note");
    assert!(job["job"]["notes_filled"].as_u64().unwrap() >= 2);
    assert_eq!(job["job"]["notes_kept"], 1);

    // Re-analysing refills an untouched auto note; once a mod saves it, it stays theirs.
    call(&app, "POST", "/api/profiles/analyse", Some(&session), Some(json!({ "user_ids": [auto_id.to_string()], "force": true, "fill_notes": true })), true).await;
    let job = wait_for_job(&app, &session).await;
    assert_eq!(job["job"]["items"][0]["note"], "refilled");
    let (status, saved, _) = call(&app, "PUT", &format!("/api/members/{auto_id}/note"), Some(&session), Some(json!({ "tone": "light_roast", "notes": "Edited by a mod.", "use_in_replies": false })), true).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!((saved["note"]["source"].as_str(), saved["note"]["reviewed"].as_bool()), (Some("edited"), Some(true)));
    call(&app, "POST", "/api/profiles/analyse", Some(&session), Some(json!({ "user_ids": [auto_id.to_string()], "force": true, "fill_notes": true })), true).await;
    let job = wait_for_job(&app, &session).await;
    assert_eq!(job["job"]["items"][0]["note"], "kept");
    assert_eq!(notes::get(auto_id).unwrap().notes, "Edited by a mod.");
    // Skipped as fresh but a missing note is still filled from the saved analysis.
    notes::delete(other_id, ADMIN).unwrap();
    call(&app, "POST", "/api/profiles/analyse", Some(&session), Some(json!({ "user_ids": [other_id.to_string()], "fill_notes": true })), true).await;
    let job = wait_for_job(&app, &session).await;
    assert_eq!((job["job"]["items"][0]["status"].as_str(), job["job"]["items"][0]["note"].as_str()), (Some("skipped"), Some("filled")));

    // Review: to-review count, then switch on (one missing id is reported).
    let (_, status_before, _) = call(&app, "GET", "/api/status", Some(&session), None, false).await;
    let before = status_before["notes_to_review"].as_u64().unwrap();
    assert!(before >= 1);
    let (_, listed, _) = call(&app, "GET", "/api/members/notes", Some(&session), None, false).await;
    assert!(listed.as_array().unwrap().iter().any(|n| n["user_id"] == other_id.to_string() && n["awaits_review"] == true));
    let (status, enabled, _) = call(&app, "POST", "/api/members/notes/enable", Some(&session), Some(json!({ "user_ids": [other_id.to_string(), "4242"] })), true).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(enabled["enabled"], json!([other_id.to_string()]));
    assert_eq!(enabled["missing"], json!(["4242"]));
    let on = notes::get(other_id).unwrap();
    assert!(on.use_in_replies && on.reviewed && notes::context_block(&[(other_id, "x".into())]).is_some());
    let (_, status_after, _) = call(&app, "GET", "/api/status", Some(&session), None, false).await;
    assert_eq!(status_after["notes_to_review"].as_u64().unwrap(), before - 1);
    let (status, _, _) = call(&app, "POST", "/api/members/notes/enable", Some(&session), Some(json!({ "user_ids": [] })), true).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // The log shows the auto-fill as its own actor.
    let (_, audit, _) = call(&app, "GET", "/api/audit?limit=1000", Some(&session), None, false).await;
    let mine: Vec<&Value> = audit.as_array().unwrap().iter().filter(|e| e["key"] == format!("member:{other_id}")).collect();
    assert!(mine.iter().any(|e| e["user_name"] == "Auto-fill (analysis)" && e["change"] == "Filled in from the analysis (off until reviewed)"));
    assert!(mine.iter().any(|e| e["change"] == "Reviewed and switched on" && e["user_name"] == "Kabir"));

    for key in ["VIZIER_ACTIVE_VERY_MESSAGES", "VIZIER_ACTIVE_VERY_VOICE_MINUTES", "VIZIER_ACTIVE_VERY_POINTS", "VIZIER_ACTIVE_FAIR_MESSAGES", "VIZIER_ACTIVE_FAIR_VOICE_MINUTES", "VIZIER_ACTIVE_FAIR_POINTS"] {
        super::super::set(key, None, ADMIN).unwrap();
    }
}

#[test]
fn tier_jobs_cap_at_three_hundred() {
    use super::super::profiles::Activity;
    let rows: Vec<Activity> =
        (0..400).map(|i| Activity { user_id: 10_000 + i, messages: 100_000, voice_secs: 0, points: 0, house: None, muggle: false }).collect();
    let picked = super::profiles::tier_members(rows, false, &|id| id == 10_001);
    assert_eq!(picked.len(), 300);
    assert!(!picked.contains(&10_001), "bots are left out");
}

#[test]
fn the_notes_preview_has_its_placeholders() {
    for text in ["Nothing yet — add notes or pick a tone, and this is what the bot will get.", "Switched off: the bot gets nothing for them right now."] {
        assert!(APP_JS.contains(text), "{text}");
    }
}

// --- insights ------------------------------------------------------------------------------

fn talk(ts: i64, from: u64, to: u64, channel: u64, id: u64, kind: super::super::insights::Kind) -> super::super::insights::Interaction {
    super::super::insights::Interaction { ts, channel_id: channel, from_user: from, to_user: to, message_id: id, replied_message_id: None, kind, source: "live" }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn insights_api_counts_pairs_and_shares_no_text() {
    use super::super::insights::{self, Kind};
    let app = panel();
    let session = session_for(ADMIN);
    let now = chrono::Utc::now().timestamp();
    let mut rows = Vec::new();
    // A four-reply back-and-forth between 3001 and 3002, then one more each way later.
    for (i, (from, to)) in [(3001, 3002), (3002, 3001), (3001, 3002), (3002, 3001)].iter().enumerate() {
        rows.push(talk(now - 7200 + i as i64 * 120, *from, *to, 21, 800_000 + i as u64, Kind::Reply));
    }
    rows.push(talk(now - 3000, 3001, 3002, 23, 800_010, Kind::Reply));
    rows.push(talk(now - 2000, 3002, 3001, 21, 800_011, Kind::Mention));
    // 3003 keeps replying to 3004, who answers once.
    for i in 0..16 {
        rows.push(talk(now - 50_000 + i * 900 + 3000, 3003, 3004, 22, 810_000 + i as u64, Kind::Reply));
    }
    rows.push(talk(now - 1000, 3004, 3003, 22, 810_100, Kind::Reply));
    insights::insert(&rows).unwrap();
    assert_eq!(insights::insert(&rows).unwrap(), 0, "the same message and target are recorded once");

    let (status, got, _) = call(&app, "GET", "/api/insights?period=7d", Some(&session), None, false).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    let duo = got["duos"].as_array().unwrap().iter().find(|d| d["a"]["id"] == "3001").expect("the duo is listed");
    assert_eq!((duo["a_to_b"].as_u64(), duo["b_to_a"].as_u64(), duo["longest"]["len"].as_u64()), (Some(3), Some(2), Some(4)));
    let lopsided = got["one_sided"].as_array().unwrap().iter().find(|o| o["from"]["id"] == "3003").expect("one-sided pair");
    assert_eq!((lopsided["replies"].as_u64(), lopsided["back"].as_u64()), (Some(16), Some(1)));
    assert!(got["magnets"].as_array().unwrap().iter().any(|m| m["member"]["id"] == "3004" && m["people"] == 1));
    assert!(got["mentioned"].as_array().unwrap().iter().any(|m| m["member"]["id"] == "3001"));
    assert!(got["arena"].as_array().unwrap().len() >= 1);
    assert!(got["night_owls"].as_array().unwrap().len() <= 10);

    let (status, pair, _) = call(&app, "GET", "/api/insights/pair?a=3002&b=3001&period=all", Some(&session), None, false).await;
    assert_eq!(status, StatusCode::OK, "{pair}");
    assert_eq!(pair["a"]["id"], "3001", "pairs are ordered by id");
    assert_eq!(pair["recent"].as_array().unwrap().len(), 6);
    for e in pair["recent"].as_array().unwrap() {
        let keys: std::collections::BTreeSet<&str> = e.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(keys, ["channel", "from", "kind", "to", "ts"].into_iter().collect(), "metadata only, never text");
    }
    assert!(pair["days"].as_array().unwrap().iter().map(|d| d["a_to_b"].as_u64().unwrap()).sum::<u64>() == 3);
    let (status, _, _) = call(&app, "GET", "/api/insights/pair?a=3001&b=3001", Some(&session), None, false).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _, _) = call(&app, "GET", "/api/insights/pair?a=x&b=3001", Some(&session), None, false).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (_, conn, _) = call(&app, "GET", "/api/members/3001/connections?period=30d", Some(&session), None, false).await;
    let first = &conn["partners"][0];
    assert_eq!(first["member"]["id"], "3002");
    assert_eq!((first["to_them"].as_u64(), first["from_them"].as_u64(), first["mentions_from_them"].as_u64()), (Some(3), Some(2), Some(1)));

    for bad in ["/api/insights?period=year", "/api/members/3001/connections?period=forever"] {
        let (status, _, _) = call(&app, "GET", bad, Some(&session), None, false).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
    }
    let (status, _, _) = call(&app, "GET", "/api/insights", None, None, false).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _, _) = call(&app, "GET", "/api/insights", Some(&session_for(MEMBER)), None, false).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _, _) = call(&app, "POST", "/api/insights/rebuild", Some(&session), None, false).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "rebuilding needs the panel header");

    // Filling in from history: resolved replies only, #safe-corner left out.
    let (status, _, _) = call(&app, "POST", "/api/insights/rebuild", Some(&session), None, true).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let mut state = Value::Null;
    for _ in 0..200 {
        let (_, s, _) = call(&app, "GET", "/api/insights/rebuild", Some(&session), None, false).await;
        state = s;
        if state["rebuild"]["running"] == false {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(state["rebuild"]["error"], Value::Null, "{state}");
    assert_eq!(state["rebuild"]["found"], 2, "{state}");
    let history: Vec<_> = insights::rows_between(0, now + 200_000).into_iter().filter(|r| r.source == "history").collect();
    assert!(history.iter().any(|r| (r.from_user, r.to_user) == (3102, 3101)));
    assert!(history.iter().all(|r| r.channel_id != SAFE));
    assert!(insights::meta_get("backfill_done").is_some());
}

// --- pictures and richer posts ------------------------------------------------------------

fn png(len: usize) -> Vec<u8> {
    let mut b = b"\x89PNG\r\n\x1a\n".to_vec();
    b.resize(len, 7);
    b
}

async fn upload(app: &Router, session: &str, content_type: &str, filename: Option<&str>, body: Vec<u8>) -> (StatusCode, Value) {
    let mut req = Request::builder()
        .method("POST")
        .uri("/api/media")
        .header("cookie", format!("mlci_panel={}", session))
        .header("x-panel", "1")
        .header("content-type", content_type);
    if let Some(name) = filename {
        req = req.header("x-filename", name);
    }
    let res = app.clone().oneshot(req.body(Body::from(body)).unwrap()).await.unwrap();
    let status = res.status();
    let bytes = axum::body::to_bytes(res.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::String(String::from_utf8_lossy(&bytes).into())))
}

#[tokio::test]
async fn pictures_are_checked_served_and_kept_while_used() {
    let app = panel();
    let session = session_for(ADMIN);

    // Raw bytes over the usual 256 KB body limit, with a name that needs tidying.
    let (status, pic, _) = {
        let (s, v) = upload(&app, &session, "image/png", Some("Good%20Morning%21.png"), png(1_500_000)).await;
        (s, v, ())
    };
    assert_eq!(status, StatusCode::CREATED, "{pic}");
    let id = pic["id"].as_str().unwrap().to_string();
    assert_eq!((pic["name"].as_str(), pic["mime"].as_str(), pic["size"].as_i64()), (Some("Good Morning.png"), Some("image/png"), Some(1_500_000)));

    // Multipart, and the file's real type wins over its name.
    let boundary = "XyZboundary";
    let mut form = format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"dance.png\"\r\nContent-Type: image/png\r\n\r\n").into_bytes();
    form.extend_from_slice(b"GIF89a-not-really-a-png");
    form.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    let (status, gif) = upload(&app, &session, &format!("multipart/form-data; boundary={boundary}"), None, form).await;
    assert_eq!(status, StatusCode::CREATED, "{gif}");
    assert_eq!((gif["name"].as_str(), gif["mime"].as_str()), (Some("dance.gif"), Some("image/gif")));

    // What isn't a picture, or is too big.
    for (kind, name, body, code, says) in [
        ("image/svg+xml", "x.svg", b"<svg xmlns='http://www.w3.org/2000/svg'><script>alert(1)</script></svg>".to_vec(), StatusCode::BAD_REQUEST, "Only PNG"),
        ("image/png", "fake.png", b"just text pretending".to_vec(), StatusCode::BAD_REQUEST, "Only PNG"),
        ("image/jpeg", "empty.jpg", Vec::new(), StatusCode::BAD_REQUEST, "empty"),
        ("image/png", "huge.png", png(8 * 1024 * 1024 + 1), StatusCode::PAYLOAD_TOO_LARGE, "8 MB"),
    ] {
        let (status, res) = upload(&app, &session, kind, Some(name), body).await;
        assert_eq!(status, code, "{name}: {res}");
        assert!(res["error"].as_str().unwrap_or_default().contains(says), "{name}: {res}");
    }
    let (status, _) = upload(&app, &session_for(MEMBER), "image/png", Some("a.png"), png(100)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Listed, and served only to admins, with its real type.
    let (_, list, _) = call(&app, "GET", "/api/media", Some(&session), None, false).await;
    assert!(list["items"].as_array().unwrap().iter().any(|m| m["id"] == id && m["url"] == format!("/api/media/{id}")));
    let (status, body, headers) = call(&app, "GET", &format!("/api/media/{id}"), Some(&session), None, false).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers.get("content-type").unwrap(), "image/png");
    assert!(headers.get("cache-control").unwrap().to_str().unwrap().starts_with("private"));
    assert_eq!(headers.get("x-content-type-options").unwrap(), "nosniff");
    assert!(body.as_str().map_or(true, |t| t.len() > 1000));
    let (status, _, _) = call(&app, "GET", &format!("/api/media/{id}"), None, None, false).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    for bad in ["../../control.db", "ABCDEF0123456789", "0000000000000000"] {
        let (status, _, _) = call(&app, "GET", &format!("/api/media/{bad}"), Some(&session), None, false).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{bad}");
    }

    // A reminder that uses it keeps it from being deleted, and says which.
    let mut r = sample_reminder();
    r["name"] = json!("Morning picture");
    r["images"] = json!([id, id, gif["id"]]);
    r["stop_when_back"] = json!(false);
    let (status, saved, _) = call(&app, "POST", "/api/reminders", Some(&session), Some(r.clone()), true).await;
    assert_eq!(status, StatusCode::CREATED, "{saved}");
    assert_eq!(saved["images"].as_array().unwrap().len(), 2, "duplicates dropped");
    let rid = saved["id"].as_i64().unwrap();
    let (status, refused, _) = call(&app, "DELETE", &format!("/api/media/{id}"), Some(&session), None, true).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(refused["error"].as_str().unwrap().contains("“Morning picture”"), "{refused}");
    let (_, list, _) = call(&app, "GET", "/api/media", Some(&session), None, false).await;
    let listed = list["items"].as_array().unwrap().iter().find(|m| m["id"] == id).unwrap().clone();
    assert_eq!(listed["used_by"][0]["name"], "Morning picture");

    let mut without = saved.clone();
    without["images"] = json!([gif["id"]]);
    let (status, _, _) = call(&app, "PUT", &format!("/api/reminders/{rid}"), Some(&session), Some(without), true).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = call(&app, "DELETE", &format!("/api/media/{id}"), Some(&session), None, true).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = call(&app, "GET", &format!("/api/media/{id}"), Some(&session), None, false).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // A picture that's gone can't be picked.
    r["images"] = json!([id]);
    let (status, res, _) = call(&app, "POST", "/api/reminders", Some(&session), Some(r), true).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(res["error"].as_str().unwrap().contains("no longer in the library"));

    let (_, audit, _) = call(&app, "GET", "/api/audit?limit=1000", Some(&session), None, false).await;
    let changes: Vec<&str> = audit.as_array().unwrap().iter().filter(|e| e["key"] == format!("media:{id}")).map(|e| e["change"].as_str().unwrap()).collect();
    assert_eq!(changes, vec!["Deleted", "Uploaded"]);
    call(&app, "DELETE", &format!("/api/reminders/{rid}"), Some(&session), None, true).await;
}

#[tokio::test]
async fn richer_reminders_are_checked_and_keep_the_schedulers_fields() {
    let app = panel();
    let session = session_for(ADMIN);
    let base = || {
        let mut r = sample_reminder();
        r["stop_when_back"] = json!(false);
        r
    };
    for (field, value, says) in [
        ("colour", json!("red"), "#8b93ff"),
        ("reactions", json!(["fire"]), "isn't an emoji"),
        ("reactions", json!(["😀", "😁", "😂", "🤣", "😃", "😄"]), "at most 5"),
        ("title", json!("t".repeat(257)), "256"),
        ("ai_prompt", json!("p".repeat(1001)), "1000"),
        ("style", json!("poster"), "missing something"),
        ("image_order", json!("sideways"), "missing something"),
    ] {
        let mut r = base();
        r[field] = value.clone();
        let (status, res, _) = call(&app, "POST", "/api/reminders", Some(&session), Some(r), true).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{field}={value}: {res}");
        assert!(res["error"].as_str().unwrap().contains(says), "{field}={value}: {res}");
    }

    // A card written by the AI needs no lines of its own.
    let mut r = base();
    r["lines"] = json!([]);
    r["style"] = json!("card");
    r["title"] = json!("  ❓ Question of the day  ");
    r["colour"] = json!("#E0A43A");
    r["reactions"] = json!(["👀", " <:pog:912345678901234000> ", "👀"]);
    r["ai_prompt"] = json!("A fun question");
    r["delete_previous"] = json!(true);
    r["last_message_id"] = json!("123");
    r["ai_recent"] = json!(["made up"]);
    let (status, card, _) = call(&app, "POST", "/api/reminders", Some(&session), Some(r), true).await;
    assert_eq!(status, StatusCode::CREATED, "{card}");
    assert_eq!((card["style"].as_str(), card["title"].as_str(), card["colour"].as_str()), (Some("card"), Some("❓ Question of the day"), Some("#e0a43a")));
    assert_eq!(card["reactions"], json!(["👀", "<:pog:912345678901234000>"]));
    assert_eq!((card["last_message_id"].as_str(), card["ai_recent"].as_array().unwrap().len()), (Some(""), 0), "a new one starts clean");
    let id = card["id"].as_i64().unwrap();

    // What the scheduler keeps survives an edit from the page.
    let mut stored = super::super::reminders::get(id).unwrap();
    super::super::posts::record_post(&mut stored, 1_789_381_800, 555, Some("What's your comfort food?"));
    super::super::reminders::save(&stored, 0).unwrap();
    let mut edited = card.clone();
    edited["name"] = json!("QOTD");
    edited["last_message_id"] = json!("999");
    edited["ai_recent"] = json!([]);
    edited["sent_count"] = json!(0);
    let (status, updated, _) = call(&app, "PUT", &format!("/api/reminders/{id}"), Some(&session), Some(edited), true).await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!((updated["name"].as_str(), updated["last_message_id"].as_str(), updated["sent_count"].as_i64()), (Some("QOTD"), Some("555"), Some(1)));
    assert_eq!(updated["ai_recent"], json!(["What's your comfort food?"]));

    // Old stored reminders, without any of the new fields, still read.
    {
        let conn = super::super::DB.get().unwrap().lock();
        let old = r#"{"name":"Old style","enabled":true,"channel_id":"21","lines":["hi"],"order":"rotate","schedule":{"kind":"every","minutes":60}}"#;
        conn.execute("INSERT INTO reminders (body, updated_by, updated_ts) VALUES (?1, 0, 0)", rusqlite::params![old]).unwrap();
    }
    let old = super::super::reminders::list().into_iter().find(|r| r.name == "Old style").unwrap();
    assert!(old.images.is_empty() && old.style == super::super::reminders::Style::Plain && !old.delete_previous);
    super::super::reminders::delete(old.id, ADMIN).unwrap();

    // "Send a test now" posts without counting, and not twice in a row.
    let (status, _, _) = call(&app, "POST", &format!("/api/reminders/{id}/test"), Some(&session), None, true).await;
    assert_eq!(status, StatusCode::OK);
    assert!(TEST_POSTS.lock().contains(&id));
    let (status, _, _) = call(&app, "POST", &format!("/api/reminders/{id}/test"), Some(&session), None, true).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    let after = super::super::reminders::get(id).unwrap();
    assert_eq!((after.sent_count, after.last_sent, after.last_message_id.as_str()), (1, 1_789_381_800, "555"));
    let (status, _, _) = call(&app, "POST", "/api/reminders/987654/test", Some(&session), None, true).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, _) = call(&app, "POST", &format!("/api/reminders/{id}/test"), Some(&session), None, false).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Moving it to another channel forgets the post it would tidy away.
    let mut moved = updated.clone();
    moved["channel_id"] = json!("23");
    let (_, moved, _) = call(&app, "PUT", &format!("/api/reminders/{id}"), Some(&session), Some(moved), true).await;
    assert_eq!((moved["last_message_id"].as_str(), moved["sent_count"].as_i64()), (Some(""), Some(1)));
    call(&app, "DELETE", &format!("/api/reminders/{id}"), Some(&session), None, true).await;
}

#[tokio::test]
async fn templates_placeholders_and_the_ai_preview() {
    use std::sync::atomic::Ordering;
    let _turn = JOB_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    MODEL_MODE.store(0, Ordering::SeqCst);
    MODEL_DELAY_MS.store(0, Ordering::SeqCst);
    let app = panel();
    let session = session_for(ADMIN_TWO);

    // Every template saves as it is once it has a channel.
    let (status, templates, _) = call(&app, "GET", "/api/reminders/templates", Some(&session), None, false).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(templates.as_array().unwrap().len(), 5);
    for t in templates.as_array().unwrap() {
        let mut r = t["reminder"].clone();
        r["channel_id"] = json!("21");
        let (status, saved, _) = call(&app, "POST", "/api/reminders", Some(&session), Some(r), true).await;
        assert_eq!(status, StatusCode::CREATED, "{}: {saved}", t["key"]);
        call(&app, "DELETE", &format!("/api/reminders/{}", saved["id"]), Some(&session), None, true).await;
    }

    let (_, values, _) = call(&app, "GET", "/api/reminders/placeholders", Some(&session), None, false).await;
    assert_eq!(values["standings"].as_str().unwrap().matches(" · ").count(), 3, "{values}");
    assert!(!values["date"].as_str().unwrap().is_empty() && !values["leader"].as_str().unwrap().is_empty());

    // The preview fills the prompt, asks, and cleans the answer.
    let before = PROMPTS.lock().len();
    let (status, preview, _) = call(&app, "POST", "/api/reminders/ai-preview", Some(&session), Some(json!({ "prompt": "Cheer on {leader}: {standings}" })), true).await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    let text = preview["text"].as_str().unwrap();
    assert!(text.chars().count() <= 400 && !text.contains("<@"), "{text}");
    assert_eq!(preview["model"], "fake/model-1");
    let asked = PROMPTS.lock()[before..].join("\n");
    assert!(asked.contains(values["standings"].as_str().unwrap()) && !asked.contains("{standings}"), "{asked}");
    let (status, res, _) = call(&app, "POST", "/api/reminders/ai-preview", Some(&session), Some(json!({ "prompt": "  " })), true).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{res}");
}

// --- special welcomes ----------------------------------------------------------------------

#[tokio::test]
async fn special_welcomes_round_trip() {
    use super::super::welcomes::{self, Mode};
    let app = panel();
    let session = session_for(ADMIN);
    super::super::set("VIZIER_WELCOME_CHANNEL", Some("11"), ADMIN).unwrap();
    const RIYA: &str = "712345678901234567";

    // Signed in, and changes from the panel's own page only.
    for (method, path) in [
        ("GET", "/api/welcomes"),
        ("POST", "/api/welcomes"),
        ("PUT", "/api/welcomes/1"),
        ("DELETE", "/api/welcomes/1"),
        ("POST", "/api/welcomes/preview"),
        ("POST", "/api/welcomes/1/test"),
        ("GET", "/api/welcomes/lookup?id=459076776266694670"),
    ] {
        let (status, _, _) = call(&app, method, path, None, Some(json!({ "lines": ["x"] })), true).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path}");
        if method != "GET" {
            let (status, _, _) = call(&app, method, path, Some(&session), Some(json!({ "lines": ["x"] })), false).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path} without the panel header");
        }
    }
    let member_session = session_for(MEMBER);
    let (status, _, _) = call(&app, "GET", "/api/welcomes", Some(&member_session), None, false).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Lucky's welcome was seeded, waiting, with who missed him named.
    let (status, list, _) = call(&app, "GET", "/api/welcomes", Some(&session), None, false).await;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert_eq!(list["enabled"], true);
    assert_eq!(list["welcome_channel"]["name"], "welcome");
    let lucky = list["items"].as_array().unwrap().iter().find(|w| w["user_id"] == LUCKY.to_string()).cloned().expect("seeded");
    let lucky_id = lucky["id"].as_i64().unwrap();
    assert_eq!((lucky["enabled"].as_bool(), lucky["mode"].as_str(), lucky["replace_normal"].as_bool()), (Some(true), Some("once"), Some(true)));
    assert_eq!((lucky["member"]["name"].as_str(), lucky["member"]["in_server"].as_bool()), (Some("Lucky"), Some(false)));
    assert_eq!(lucky["also"][0]["name"], "Def Not Kohli");
    assert_eq!(lucky["also"][1]["name"], "MahoganyDesk");
    assert_eq!((lucky["channel"]["id"].as_str(), lucky["channel"]["default"].as_bool()), (Some("1516492867642593443"), Some(false)));

    // Problems read as something to fix.
    let good = json!({
        "user_id": RIYA, "user_name": "Riya", "lines": ["{mention} is back after {away}!", "  "],
        "also_ping": ["1004"], "mode": "every", "replace_normal": false, "note": "keeps rejoining",
    });
    let make = |body: Value| {
        let app = app.clone();
        let session = session.clone();
        async move { call(&app, "POST", "/api/welcomes", Some(&session), Some(body), true).await }
    };
    for (field, value, says) in [
        ("user_id", json!("45907677626669467x"), "isn't a Discord ID"),
        ("user_id", json!("4242"), "isn't a Discord ID"),
        ("user_id", json!(""), "Pick the member"),
        ("lines", json!([]), "Write the message"),
        ("lines", json!(vec!["x"; 11]), "at most 10"),
        ("lines", json!(["y".repeat(1501)]), "longer than 1500"),
        ("also_ping", json!((0..11).map(|i| format!("30286175340920{:04}", i)).collect::<Vec<_>>()), "at most 10 other"),
        ("also_ping", json!(["99"]), "in Also ping isn't a Discord ID"),
        ("channel_id", json!("41"), "not a text channel"),
        ("channel_id", json!("777"), "no channel 777"),
        ("mode", json!("sometimes"), "missing something"),
        ("user_name", json!(""), "Type a name for them"),
    ] {
        let mut body = good.clone();
        body[field] = value.clone();
        let (status, res, _) = make(body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{field}={value} gave {res}");
        assert!(res["error"].as_str().unwrap().contains(says), "{field}={value}: {res}");
    }

    // Made for someone who isn't in the server, going to the welcome channel.
    let mut sneaky = good.clone();
    sneaky["fired_count"] = json!(9);
    sneaky["created_by"] = json!("1");
    let (status, created, _) = make(sneaky).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = created["id"].as_i64().unwrap();
    assert_eq!((created["member"]["name"].as_str(), created["member"]["known"].as_bool()), (Some("Riya"), Some(false)));
    assert_eq!(created["also"][0]["name"], "Zoya");
    assert_eq!((created["channel"]["id"].as_str(), created["channel"]["default"].as_bool()), (Some("11"), Some(true)));
    let stored = welcomes::get(id).unwrap();
    assert_eq!(stored.lines, vec!["{mention} is back after {away}!".to_string()]);
    assert_eq!((stored.fired_count, stored.created_by.as_str(), stored.mode, stored.enabled), (0, "1001", Mode::Every, true));
    let (status, dup, _) = make(good.clone()).await;
    assert_eq!(status, StatusCode::CONFLICT, "{dup}");
    assert!(dup["error"].as_str().unwrap().contains("already a welcome for Riya"));

    // Someone picked from the member list is named from it.
    let (status, rohan, _) = make(json!({ "user_id": MEMBER.to_string(), "lines": ["hi {name}"], "channel_id": "21" })).await;
    assert_eq!(status, StatusCode::CREATED, "{rohan}");
    assert_eq!((rohan["user_name"].as_str(), rohan["member"]["in_server"].as_bool()), (Some("Rohan"), Some(true)));
    assert_eq!((rohan["ping_member"].as_bool(), rohan["mode"].as_str(), rohan["replace_normal"].as_bool()), (Some(true), Some("once"), Some(true)));

    // Editing keeps what the bot counted.
    let now = chrono::Utc::now().timestamp();
    let fired = welcomes::record_fired(id, now, 555).unwrap();
    assert!(fired.enabled, "every time stays on");
    let mut edit = good.clone();
    edit["lines"] = json!(["Welcome back {name}, {n} time"]);
    edit["enabled"] = json!(false);
    edit["fired_count"] = json!(0);
    let (status, edited, _) = call(&app, "PUT", &format!("/api/welcomes/{id}"), Some(&session), Some(edit.clone()), true).await;
    assert_eq!(status, StatusCode::OK, "{edited}");
    assert_eq!((edited["fired_count"].as_i64(), edited["last_fired_message_id"].as_str(), edited["enabled"].as_bool()), (Some(1), Some("555"), Some(false)));
    assert_eq!(welcomes::get(id).unwrap().created_by, "1001");
    let (status, _, _) = call(&app, "PUT", "/api/welcomes/999999", Some(&session), Some(edit.clone()), true).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, _) = call(&app, "PUT", "/api/welcomes/abc", Some(&session), Some(edit.clone()), true).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let mut steal = edit.clone();
    steal["user_id"] = json!(LUCKY.to_string());
    let (status, _, _) = call(&app, "PUT", &format!("/api/welcomes/{id}"), Some(&session), Some(steal), true).await;
    assert_eq!(status, StatusCode::CONFLICT, "one welcome per member");

    // The preview fills the words in from the join log and sends nothing.
    let posts_before = UNPINGED_POSTS.lock().len();
    let body = json!({
        "user_id": LUCKY.to_string(), "lines": ["{mention} {n} after {away}! <@302861753409208322> <@1004>", ""],
        "also_ping": ["302861753409208322"],
    });
    let (status, preview, _) = call(&app, "POST", "/api/welcomes/preview", Some(&session), Some(body), true).await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    let text = preview["items"][0].as_str().unwrap();
    assert!(text.starts_with("<@459076776266694670> 3rd after ") && text.ends_with("! <@302861753409208322> <@1004>"), "{text}");
    assert!(!text.contains("a while"), "{text}");
    assert_eq!(preview["items"][1], "");
    assert_eq!(preview["facts"]["from_log"], true);
    assert_eq!(preview["names"]["302861753409208322"], "Def Not Kohli");
    assert_eq!(preview["names"]["1004"], "Zoya");
    assert_eq!(preview["unpinged"], json!(["1004"]));
    let (_, quiet, _) = call(&app, "POST", "/api/welcomes/preview", Some(&session), Some(json!({ "user_name": "Someone", "lines": ["{mention} {n} {away}"], "ping_member": false })), true).await;
    assert_eq!(quiet["items"][0], "Someone 1st a while");
    assert_eq!(UNPINGED_POSTS.lock().len(), posts_before, "a preview posts nothing");
    assert_eq!(welcomes::get(lucky_id).unwrap().fired_count, 0);
    let (status, _, _) = call(&app, "POST", "/api/welcomes/preview", Some(&session), Some(json!({ "user_id": "abc", "lines": ["x"] })), true).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Looking a pasted ID up.
    let (status, found, _) = call(&app, "GET", &format!("/api/welcomes/lookup?id={LUCKY}"), Some(&session), None, false).await;
    assert_eq!(status, StatusCode::OK, "{found}");
    assert_eq!((found["name"].as_str(), found["in_server"].as_bool(), found["welcome_id"].as_i64()), (Some("Lucky"), Some(false), Some(lucky_id)));
    let (_, rohan_found, _) = call(&app, "GET", &format!("/api/welcomes/lookup?id={MEMBER}"), Some(&session), None, false).await;
    assert_eq!((rohan_found["name"].as_str(), rohan_found["in_server"].as_bool()), (Some("Rohan"), Some(true)));
    let (status, _, _) = call(&app, "GET", "/api/welcomes/lookup?id=712345678901234568", Some(&session), None, false).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    for bad in ["12x", "4242", ""] {
        let (status, _, _) = call(&app, "GET", &format!("/api/welcomes/lookup?id={bad}"), Some(&session), None, false).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
    }

    // A test goes out marked, with no pings, and isn't counted.
    let (status, sent, _) = call(&app, "POST", &format!("/api/welcomes/{id}/test"), Some(&session), None, true).await;
    assert_eq!(status, StatusCode::OK, "{sent}");
    assert_eq!(UNPINGED_POSTS.lock().last().cloned(), Some((11, format!("(test) Welcome back Riya, 1st time"))));
    let (status, _, _) = call(&app, "POST", &format!("/api/welcomes/{id}/test"), Some(&session), None, true).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(welcomes::get(id).unwrap().fired_count, 1);

    // At most fifty.
    let mut extra = Vec::new();
    while welcomes::list().len() < welcomes::MAX_RULES {
        let (status, res, _) = make(json!({ "user_id": format!("71234567890123{:04}", 5000 + extra.len()), "user_name": "x", "lines": ["hi"] })).await;
        assert_eq!(status, StatusCode::CREATED, "{res}");
        extra.push(res["id"].as_i64().unwrap());
    }
    let (status, full, _) = make(json!({ "user_id": "712345678901239999", "user_name": "x", "lines": ["hi"] })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(full["error"].as_str().unwrap().contains("already 50"), "{full}");
    for e in extra {
        let (status, _, _) = call(&app, "DELETE", &format!("/api/welcomes/{e}"), Some(&session), None, true).await;
        assert_eq!(status, StatusCode::OK);
    }

    // Deleting, and the log.
    let (status, _, _) = call(&app, "DELETE", &format!("/api/welcomes/{id}"), Some(&session), None, true).await;
    assert_eq!(status, StatusCode::OK);
    assert!(welcomes::get(id).is_none());
    let (status, _, _) = call(&app, "DELETE", &format!("/api/welcomes/{id}"), Some(&session), None, true).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (_, audit, _) = call(&app, "GET", "/api/audit?limit=1000", Some(&session), None, false).await;
    let entries: Vec<&Value> = audit.as_array().unwrap().iter().filter(|e| e["key"] == format!("welcome:{id}")).collect();
    let changes: Vec<&str> = entries.iter().map(|e| e["change"].as_str().unwrap()).collect();
    assert_eq!(changes, vec!["Deleted", "Switched off", "Created"]);
    assert_eq!(entries[0]["label"], "Special welcome for @Riya");
    assert_eq!(entries[0]["section"]["id"], "welcomes");
    assert_eq!(entries[0]["user_name"], "Kabir");
}

// --- chocolate frogs -----------------------------------------------------------------------

#[tokio::test]
async fn chocolate_frogs_round_trip() {
    use super::super::super::frog_store as store;
    let app = panel();
    let session = session_for(ADMIN);

    // Signed in, admins only, and changes from the panel's own page only.
    for (method, path) in [
        ("GET", "/api/frogs"),
        ("POST", "/api/frogs/wizards"),
        ("PUT", "/api/frogs/wizards/1"),
        ("GET", "/api/frogs/wizards/1/image"),
        ("GET", "/api/frogs/owners?wizard=1"),
        ("POST", "/api/frogs/riddles/t-001/retire"),
        ("POST", "/api/frogs/drop"),
    ] {
        let (status, _, _) = call(&app, method, path, None, Some(json!({})), true).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path}");
        if method != "GET" {
            let (status, _, _) = call(&app, method, path, Some(&session), Some(json!({ "channel_id": "21" })), false).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path} without the panel header");
        }
    }
    let (status, _, _) = call(&app, "GET", "/api/frogs", Some(&session_for(MEMBER)), None, false).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // The overview: the wizards, the four rarities, the bank.
    let (status, page, _) = call(&app, "GET", "/api/frogs", Some(&session), None, false).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(page["enabled"], false, "off until the owner switches it on");
    assert_eq!(page["wizards"].as_array().unwrap().len(), 10);
    assert_eq!((page["wizards"][1]["name"].as_str(), page["wizards"][1]["slug"].as_str()), (Some("Luna Lovegood"), Some("luna")));
    assert_eq!(page["wizards"][1]["image_url"], Value::Null);
    let rarities = page["rarities"].as_array().unwrap();
    // Only rarities some card actually has are listed, and this store still
    // holds the ten starter wizards, so the deck's Rare tier is not among them
    // yet and the three that are share the weight between them.
    assert_eq!(
        rarities.iter().map(|r| r["key"].as_str().unwrap()).collect::<Vec<_>>(),
        vec!["common", "uncommon", "legendary"]
    );
    assert_eq!(rarities.iter().map(|r| r["chance"].as_f64().unwrap()).collect::<Vec<_>>(), vec![63.7, 33.0, 3.3]);
    assert_eq!((rarities[2]["emoji"].as_str(), rarities[2]["points"].as_i64(), rarities[2]["colour"].as_str()), (Some("🔥"), Some(25), Some("#e8572a")));
    assert_eq!(page["bank"][0], json!({ "difficulty": "easy", "playable": 3, "unused": 3, "retired": 0 }));
    assert_eq!(page["modal_mode"], "text block");

    // Wizards: checked, made, edited, pictured.
    for (body, says) in [
        (json!({ "name": "Dobby", "rarity": "mythic" }), "Pick Common, Uncommon, Rare or Legendary"),
        (json!({ "name": "", "rarity": "common" }), "Give the card a name"),
        (json!({ "name": "x".repeat(39), "rarity": "common" }), "at most 38"),
        (json!({ "name": "Merlin", "rarity": "common" }), "already a card"),
        (json!({ "name": "Dobby", "rarity": "common", "image": "0123456789abcdef" }), "isn't in the library"),
    ] {
        let (status, res, _) = call(&app, "POST", "/api/frogs/wizards", Some(&session), Some(body.clone()), true).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body} gave {res}");
        assert!(res["error"].as_str().unwrap().contains(says), "{body}: {res}");
    }
    let (status, dobby, _) = call(&app, "POST", "/api/frogs/wizards", Some(&session), Some(json!({ "name": "Dobby", "rarity": "uncommon" })), true).await;
    assert_eq!(status, StatusCode::CREATED, "{dobby}");
    let dobby_id = dobby["id"].as_i64().unwrap();
    assert_eq!((dobby["slug"].as_str(), dobby["enabled"].as_bool(), dobby["copies"].as_i64()), (Some("dobby"), Some(true), Some(0)));
    let (status, _, _) = call(&app, "GET", &format!("/api/frogs/wizards/{dobby_id}/image"), Some(&session), None, false).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "no picture yet");

    let (status, pic) = upload(&app, &session, "image/png", Some("dobby.png"), png(2048)).await;
    assert_eq!(status, StatusCode::CREATED, "{pic}");
    let pic_id = pic["id"].as_str().unwrap().to_string();
    let (status, edited, _) = call(&app, "PUT", &format!("/api/frogs/wizards/{dobby_id}"), Some(&session),
        Some(json!({ "name": "Dobby the Free Elf", "rarity": "legendary", "image": pic_id, "enabled": false })), true).await;
    assert_eq!(status, StatusCode::OK, "{edited}");
    assert_eq!((edited["name"].as_str(), edited["slug"].as_str(), edited["rarity"].as_str(), edited["enabled"].as_bool()), (Some("Dobby the Free Elf"), Some("dobby"), Some("legendary"), Some(false)));
    assert_eq!(edited["image_source"], "media");
    let (status, body, headers) = call(&app, "GET", edited["image_url"].as_str().unwrap(), Some(&session), None, false).await;
    assert_eq!(status, StatusCode::OK);
    assert!(matches!(headers["content-type"].to_str().unwrap(), "image/png" | "image/jpeg"), "{headers:?}");
    assert!(body.as_str().is_some_and(|b| !b.is_empty()), "the picture comes back");
    let (status, refused, _) = call(&app, "DELETE", &format!("/api/media/{pic_id}"), Some(&session), None, true).await;
    assert_eq!(status, StatusCode::CONFLICT, "a card's picture can't be deleted from under it");
    assert!(refused["error"].as_str().unwrap().contains("Dobby the Free Elf frog card"), "{refused}");
    let (status, _, _) = call(&app, "PUT", "/api/frogs/wizards/99999", Some(&session), Some(json!({ "name": "Nobody", "rarity": "common" })), true).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, _) = call(&app, "PUT", "/api/frogs/wizards/abc", Some(&session), Some(json!({ "name": "Nobody", "rarity": "common" })), true).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // A test drop: a text channel only, never #safe-corner, one frog at a time.
    for (channel, code, says) in [
        ("", StatusCode::BAD_REQUEST, "Pick a channel"),
        ("41", StatusCode::BAD_REQUEST, "not a text channel"),
        ("777", StatusCode::BAD_REQUEST, "no channel 777"),
        (&SAFE.to_string()[..], StatusCode::BAD_REQUEST, "safe-corner"),
    ] {
        let (status, res, _) = call(&app, "POST", "/api/frogs/drop", Some(&session), Some(json!({ "channel_id": channel })), true).await;
        assert_eq!(status, code, "{channel}: {res}");
        assert!(res["error"].as_str().unwrap().contains(says), "{channel}: {res}");
    }
    let (status, dropped, _) = call(&app, "POST", "/api/frogs/drop", Some(&session), Some(json!({ "channel_id": "21" })), true).await;
    assert_eq!(status, StatusCode::OK, "{dropped}");
    assert_eq!((dropped["open"].as_bool(), dropped["channel"]["name"].as_str()), (Some(true), Some("general")));
    let drop_id = dropped["id"].as_i64().unwrap();
    let (status, busy, _) = call(&app, "POST", "/api/frogs/drop", Some(&session), Some(json!({ "channel_id": "21" })), true).await;
    assert_eq!(status, StatusCode::CONFLICT, "{busy}");

    // Someone catches it.
    let won = {
        let db = store::db().unwrap();
        let mut conn = db.lock();
        let d = store::get_drop(&conn, drop_id).unwrap();
        let answer = store::riddle(&conn, &d.riddle_id).unwrap().canonical().to_string();
        store::submit(&mut conn, drop_id, 1004, "Zoya", &format!("the {answer}"), d.dropped_at + 31).unwrap()
    };
    assert!(matches!(won, store::Submit::Won(_)), "{won:?}");
    let (_, page, _) = call(&app, "GET", "/api/frogs", Some(&session), None, false).await;
    let row = page["drops"].as_array().unwrap().iter().find(|d| d["id"] == drop_id).cloned().expect("listed");
    assert_eq!((row["status"].as_str(), row["winner"]["name"].as_str(), row["solved_secs"].as_i64()), (Some("caught"), Some("Zoya"), Some(31)));
    assert_eq!(row["edition"], 1);
    assert_eq!((row["by"]["name"].as_str(), row["channel"]["name"].as_str()), (Some("Kabir"), Some("general")));
    let riddle_id = row["riddle"]["id"].as_str().unwrap().to_string();
    assert!(row["riddle"]["text"].as_str().unwrap().ends_with('?'));
    let wizard_id = row["wizard_id"].as_i64().unwrap();
    assert_eq!(page["totals"]["cards"], 1);

    // Owners, both ways.
    let (status, mine, _) = call(&app, "GET", "/api/frogs/owners?member=1004", Some(&session), None, false).await;
    assert_eq!(status, StatusCode::OK, "{mine}");
    assert_eq!((mine["member"]["name"].as_str(), mine["cards"].as_array().unwrap().len(), mine["collected"].as_i64(), mine["of"].as_i64()), (Some("Zoya"), 1, Some(1), Some(10)));
    assert_eq!(mine["cards"][0]["edition"], 1);
    let (_, owners, _) = call(&app, "GET", &format!("/api/frogs/owners?wizard={wizard_id}"), Some(&session), None, false).await;
    assert_eq!(owners["owners"][0]["member"]["name"], "Zoya");
    assert_eq!(owners["owners"][0]["serials"], json!([mine["cards"][0]["serial"]]));
    assert_eq!(owners["owners"][0]["copies"], json!([{ "serial": mine["cards"][0]["serial"], "edition": 1 }]));
    let (status, _, _) = call(&app, "GET", "/api/frogs/owners", Some(&session), None, false).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _, _) = call(&app, "GET", "/api/frogs/owners?member=abc", Some(&session), None, false).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Retiring the riddle, and putting it back.
    let (status, retired, _) = call(&app, "POST", &format!("/api/frogs/riddles/{riddle_id}/retire"), Some(&session), None, true).await;
    assert_eq!(status, StatusCode::OK, "{retired}");
    assert_eq!(retired["retired"], true);
    let (_, back, _) = call(&app, "POST", &format!("/api/frogs/riddles/{riddle_id}/retire"), Some(&session), Some(json!({ "retired": false })), true).await;
    assert_eq!(back["retired"], false);
    let (status, _, _) = call(&app, "POST", "/api/frogs/riddles/nope/retire", Some(&session), None, true).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // The activity log says what happened in words.
    let (_, audit, _) = call(&app, "GET", "/api/audit?limit=1000", Some(&session), None, false).await;
    let frog_rows: Vec<&Value> = audit.as_array().unwrap().iter().filter(|e| e["key"].as_str().unwrap_or("").starts_with("frog:")).collect();
    let said: Vec<(String, String)> = frog_rows.iter().map(|e| (e["label"].as_str().unwrap().to_string(), e["change"].as_str().unwrap().to_string())).collect();
    assert_eq!(said[0], (format!("Riddle {riddle_id}"), "Back in play".to_string()));
    assert!(said[1].1.starts_with("Retired · answer "), "{said:?}");
    assert_eq!(said[2].0, "Test frog drop");
    assert!(said[2].1.starts_with("Dropped ") && said[2].1.ends_with(" in #general"), "{said:?}");
    assert_eq!(said[3], ("Frog card “Dobby the Free Elf”".to_string(), "Renamed from Dobby, now legendary, picture changed, switched off".to_string()));
    assert_eq!(said[4], ("Frog card “Dobby”".to_string(), "Added".to_string()));
    assert!(frog_rows.iter().all(|e| e["section"]["id"] == "frogs"));

    // Earned cards and trades.
    let (royale_card, gift) = {
        use super::super::super::frog_store::AwardFor;
        use super::super::super::frog_trade as trade;
        let db = store::db().unwrap();
        let mut conn = db.lock();
        let now = chrono::Utc::now().timestamp();
        let daily = AwardFor { kind: "daily_top", day: "2026-09-14".into(), activity: "quiz".into(), total: 12, ..Default::default() };
        store::award_card(&mut conn, "frogtop:2026-09-14:quiz", 1005, "daily_top:quiz", &daily, (0.2, 0.2), now).unwrap().unwrap();
        let royale = AwardFor { kind: "royale", battle_id: Some(77), role: "champion".into(), ..Default::default() };
        let card = store::award_card(&mut conn, "frogroyale:77:champion", 1004, "royale_champion", &royale, (0.9, 0.9), now).unwrap().unwrap().card;
        let gift = trade::create(&mut conn, (1004, "Zoya"), (1005, "Arjun"), Some(900), 21, &[card.serial], &[], now, 3600).unwrap();
        (card, gift)
    };
    let (status, rewards, _) = call(&app, "GET", "/api/frogs/rewards", Some(&session), None, false).await;
    assert_eq!(status, StatusCode::OK, "{rewards}");
    assert_eq!((rewards["daily"][0]["activity_label"].as_str(), rewards["daily"][0]["member"]["name"].as_str(), rewards["daily"][0]["total"].as_i64()), (Some("🧠 Quiz"), Some("Arjun"), Some(12)));
    assert_eq!((rewards["royale"][0]["role"].as_str(), rewards["royale"][0]["card"]["serial"].as_i64()), (Some("champion"), Some(royale_card.serial)));
    let (status, trades, _) = call(&app, "GET", "/api/frogs/trades?member=1005", Some(&session), None, false).await;
    assert_eq!(status, StatusCode::OK, "{trades}");
    assert_eq!((trades["items"][0]["status"].as_str(), trades["items"][0]["from"]["name"].as_str(), trades["items"][0]["give"][0]["serial"].as_i64()), (Some("open"), Some("Zoya"), Some(royale_card.serial)));
    assert_eq!(trades["counts"]["open"], 1);
    let (status, _, _) = call(&app, "GET", "/api/frogs/trades?status=weird", Some(&session), None, false).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, none, _) = call(&app, "GET", "/api/frogs/trades?member=1003", Some(&session), None, false).await;
    assert_eq!((status, none["items"].as_array().unwrap().len()), (StatusCode::OK, 0));
    let (_, mine, _) = call(&app, "GET", "/api/frogs/owners?member=1004", Some(&session), None, false).await;
    let earned = mine["cards"].as_array().unwrap().iter().find(|c| c["serial"] == royale_card.serial).cloned().unwrap();
    assert_eq!((earned["origin"].as_str(), earned["traded_in"].as_bool(), earned["transfers"].as_array().unwrap().len()), (Some("royale_champion"), Some(false), 0));
    for (method, path) in [("GET", "/api/frogs/rewards"), ("GET", "/api/frogs/trades"), ("POST", &format!("/api/frogs/trades/{}/cancel", gift.id)[..])] {
        let (status, _, _) = call(&app, method, path, None, None, true).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path}");
    }
    let (status, _, _) = call(&app, "POST", &format!("/api/frogs/trades/{}/cancel", gift.id), Some(&session), None, false).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "cancelling needs the panel header");
    let (status, cancelled, _) = call(&app, "POST", &format!("/api/frogs/trades/{}/cancel", gift.id), Some(&session), None, true).await;
    assert_eq!(status, StatusCode::OK, "{cancelled}");
    assert_eq!((cancelled["status"].as_str(), cancelled["closed_by"]["name"].as_str()), (Some("cancelled"), Some("Kabir")));
    let (status, _, _) = call(&app, "POST", &format!("/api/frogs/trades/{}/cancel", gift.id), Some(&session), None, true).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _, _) = call(&app, "POST", "/api/frogs/trades/99999/cancel", Some(&session), None, true).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    // A full set sold: Arjun holds one of each card in play.
    {
        use super::super::super::frog_store::AwardFor;
        let db = store::db().unwrap();
        let mut conn = db.lock();
        let now = chrono::Utc::now().timestamp();
        let in_play: Vec<i64> = store::wizards(&conn).into_iter().filter(|w| w.enabled).map(|w| w.id).collect();
        let owned: Vec<i64> = store::cards_of(&conn, 1005).iter().map(|c| c.wizard_id).collect();
        for (i, w) in in_play.iter().enumerate() {
            if owned.contains(w) {
                continue;
            }
            store::award_card(&mut conn, &format!("test-set-{i}"), 1005, "royale_champion", &AwardFor { kind: "royale", ..Default::default() }, (0.0, 0.0), now).unwrap();
            conn.execute("UPDATE cards SET wizard_id = ?1 WHERE serial = (SELECT MAX(serial) FROM cards)", rusqlite::params![w]).unwrap();
        }
        let plan: Vec<i64> = store::sale_plan(&conn, 1005).unwrap().iter().map(|c| c.serial).collect();
        store::sell_set(&mut conn, 1005, &plan, 15, now).unwrap().unwrap();
    }
    let (status, sold, _) = call(&app, "GET", "/api/frogs/sales", Some(&session), None, false).await;
    assert_eq!(status, StatusCode::OK, "{sold}");
    assert_eq!((sold["items"][0]["member"]["name"].as_str(), sold["items"][0]["points"].as_i64(), sold["price"].as_i64()), (Some("Arjun"), Some(15), Some(35)));
    assert_eq!(sold["items"][0]["cards"].as_array().unwrap().len(), 10);
    let (status, _, _) = call(&app, "GET", "/api/frogs/sales", None, None, false).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // The whole log, not the last few: every test shares one store, so another
    // one running alongside can easily push this entry past a short limit.
    let (_, audit, _) = call(&app, "GET", "/api/audit?limit=1000", Some(&session), None, false).await;
    let last = audit.as_array().unwrap().iter().find(|e| e["key"] == format!("frog:trade:{}", gift.id)).cloned().expect("logged");
    assert_eq!(last["change"], "Cancelled the offer from Zoya to Arjun");
}

// --- the arena: "Start a battle royale now" --------------------------------------------------

#[tokio::test]
async fn a_battle_royale_starts_from_the_panel() {
    use super::super::super::battle;
    let app = panel();
    let session = session_for(ADMIN);

    // Signed in, admins only, and from the panel's own page only.
    for (method, path) in [("GET", "/api/arena"), ("POST", "/api/arena/battle")] {
        let (status, _, _) = call(&app, method, path, None, Some(json!({})), true).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path}");
        let (status, _, _) = call(&app, method, path, Some(&session_for(MEMBER)), Some(json!({})), true).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path} as someone who isn't an admin");
    }
    let (status, _, _) = call(&app, "POST", "/api/arena/battle", Some(&session), Some(json!({})), false).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "without the panel header");

    // What the dialog needs: where it posts and how long a lobby runs.
    let (status, page, _) = call(&app, "GET", "/api/arena", Some(&session), None, false).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(page["channel"]["name"], "fight-fight-fight");
    assert_eq!(page["channel"]["id"], FIGHT_CHANNEL.to_string());
    assert_eq!(page["default_minutes"], battle::default_lobby_minutes());
    assert_eq!(page["max_minutes"], battle::max_lobby_minutes());
    assert_eq!(page["min_minutes"], battle::MIN_WAIT);
    let pings: Vec<&str> = page["pings"].as_array().unwrap().iter().map(|p| p["key"].as_str().unwrap()).collect();
    assert_eq!(pings, vec!["games", "houses", "none"], "the games role first: it is the default");

    // Called with nothing said: the games role, the usual lobby length.
    let (status, started, _) = call(&app, "POST", "/api/arena/battle", Some(&session), Some(json!({})), true).await;
    assert_eq!(status, StatusCode::OK, "{started}");
    assert_eq!(started["channel"]["name"], "fight-fight-fight");
    assert_eq!((started["ping"].as_str(), started["ping_label"].as_str()), (Some("games"), Some("the server games role")));
    assert_eq!(started["minutes"], battle::default_lobby_minutes());
    assert!(started.get("theme").is_none() && started.get("theme_label").is_none(), "no fight styles left: {started}");

    // One at a time: the arena is busy until that lobby is done.
    let (status, busy, _) = call(&app, "POST", "/api/arena/battle", Some(&session), Some(json!({ "minutes": 3 })), true).await;
    assert_eq!(status, StatusCode::CONFLICT, "{busy}");
    assert!(busy["error"].as_str().unwrap().contains("already running"), "{busy}");

    // It shows up in the activity log, under the Arena, in words.
    let (_, audit, _) = call(&app, "GET", "/api/audit?limit=20", Some(&session), None, false).await;
    let key = format!("battle:now:{}", FIGHT_CHANNEL);
    let entry = audit.as_array().unwrap().iter().find(|e| e["key"] == key).cloned().expect("logged");
    assert_eq!(entry["label"], "Melee");
    assert_eq!(entry["section"], json!({ "id": "arena", "title": "Arena", "icon": "⚔️" }));
    assert_eq!(entry["user_name"], "Kabir");
    let change = entry["change"].as_str().unwrap();
    assert!(change.starts_with("Called a melee in #fight-fight-fight ("), "{change}");
    assert!(
        change.contains(&format!("{} min", battle::default_lobby_minutes()))
            && change.contains("the server games role"),
        "{change}"
    );

    // The lobby ends, which frees the arena, and the next start is allowed.
    battle::free_arena_for_tests(FIGHT_CHANNEL);
    let (status, again, _) = call(&app, "POST", "/api/arena/battle", Some(&session),
        Some(json!({ "minutes": 999, "ping": "none" })), true).await;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_eq!(again["minutes"], battle::max_lobby_minutes(), "a silly length is brought back down");
    assert_eq!((again["ping"].as_str(), again["ping_label"].as_str()), (Some("none"), Some("nobody")));
    // A style is not a thing a melee has any more, so one is never echoed back.
    assert!(again.get("theme").is_none(), "{again}");
    battle::free_arena_for_tests(FIGHT_CHANNEL);

    // Nonsense in the body is refused, and refusing leaves the arena free.
    let (status, res, _) = call(&app, "POST", "/api/arena/battle", Some(&session), Some(json!({ "ping": "the mods" })), true).await;
    assert_eq!(status, StatusCode::CONFLICT, "{res}");
    assert!(res["error"].as_str().unwrap().contains("the mods"), "{res}");
    let (status, res, _) = call(&app, "POST", "/api/arena/battle", Some(&session), Some(json!({ "minutes": "ten" })), true).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{res}");
    let (status, fine, _) = call(&app, "POST", "/api/arena/battle", Some(&session), Some(json!({})), true).await;
    assert_eq!(status, StatusCode::OK, "a refused start never wedges the arena: {fine}");
    battle::free_arena_for_tests(FIGHT_CHANNEL);
}

// --- search messages ------------------------------------------------------------------------

async fn search_api(app: &Router, session: &str, query: &str) -> (StatusCode, Value) {
    let (status, body, _) = call(app, "GET", &format!("/api/messages/search?{}", query), Some(session), None, false).await;
    (status, body)
}

fn texts(body: &Value) -> Vec<String> {
    body["results"].as_array().unwrap().iter().map(|r| r["text"].as_str().unwrap().to_string()).collect()
}

/// Follows the cursor to the end: every result, and the last page.
async fn search_all(app: &Router, session: &str, query: &str) -> (Value, Value) {
    let mut all = Vec::new();
    let mut before = String::new();
    for _ in 0..30 {
        let (status, body) = search_api(app, session, &format!("{query}{before}")).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        all.extend(body["results"].as_array().unwrap().iter().cloned());
        match body["next_before"].as_i64() {
            Some(b) => before = format!("&before={b}"),
            None => return (json!({ "results": all }), body),
        }
    }
    panic!("paging never ends for {query}");
}

#[tokio::test]
async fn message_search_finds_words_and_never_shows_dms_or_safe_corner() {
    let app = panel();
    let session = session_for(ADMIN);
    let (body, last) = search_all(&app, &session, "q=ZebraFish&days=all").await;
    let found = texts(&body);
    for want in ["Anyone seen the ZEBRAFISH meme?", "zebrafish again lol", "zebrafish in a thread under general", "zebrafish with a topic", "zebrafish from someone else", "zebrafish from long ago"] {
        assert!(found.iter().any(|t| t == want), "missing {want}: {found:?}");
    }
    for never in ["DM", "SECRET"] {
        assert!(!found.iter().any(|t| t.contains(never)), "{never} leaked: {found:?}");
    }
    assert!(!found.iter().any(|t| t == "hello there"), "words only in the mods' notes don't count");
    assert!(!found.iter().any(|t| t == "yes"), "words only in the quoted message don't count");
    assert_eq!(last["complete"], true);
    assert!(last["scanned_to"].is_null(), "all time has no start");

    // Newest first, with the member, house, channel, reply and jump link.
    let first = &body["results"][0];
    assert_eq!(first["text"], "Anyone seen the ZEBRAFISH meme?");
    assert_eq!(first["member"]["id"], "2012");
    assert_eq!(first["member"]["name"], "Sameer");
    assert!(first["member"]["avatar"].as_str().unwrap().starts_with("data:image"));
    assert_eq!(first["house"]["key"], "gryffindor");
    assert_eq!(first["channel"], json!({ "id": "21", "name": "general", "thread": false }));
    assert_eq!(first["reply_to"], json!({ "author": "Dev", "text": "which meme are you on about" }));
    assert_eq!(first["url"], "https://discord.com/channels/900/21/7001");
    let (start, end) = (first["match"][0].as_u64().unwrap() as usize, first["match"][1].as_u64().unwrap() as usize);
    assert_eq!(first["text"].as_str().unwrap().chars().skip(start).take(end - start).collect::<String>(), "ZEBRAFISH");
    let snip = &first["snippet"];
    let (ss, se) = (snip["start"].as_u64().unwrap() as usize, snip["end"].as_u64().unwrap() as usize);
    assert_eq!(snip["text"].as_str().unwrap().chars().skip(ss).take(se - ss).collect::<String>(), "ZEBRAFISH");
    let ts: Vec<i64> = body["results"].as_array().unwrap().iter().map(|r| r["ts_ms"].as_i64().unwrap()).collect();
    assert!(ts.windows(2).all(|w| w[0] >= w[1]), "newest first: {ts:?}");

    let by_text = |t: &str| body["results"].as_array().unwrap().iter().find(|r| r["text"] == t).cloned().unwrap();
    let thread = by_text("zebrafish in a thread under general");
    assert_eq!(thread["channel"], json!({ "id": "78", "name": "general", "thread": true }));
    assert_eq!(thread["url"], "https://discord.com/channels/900/78/7010");
    assert!(by_text("zebrafish again lol")["url"].is_null(), "no message id, no link");
    let stranger = by_text("zebrafish from someone else");
    assert_eq!(stranger["member"]["name"], "Imposter", "the stored name when the cache doesn't know them");
    assert!(stranger["house"].is_null());

    // The default period is 30 days.
    let (month, last) = search_all(&app, &session, "q=zebrafish").await;
    assert!(!texts(&month).iter().any(|t| t == "zebrafish from long ago"));
    assert_eq!(last["days"], "30");
    let start = last["scanned_to"].as_i64().unwrap();
    assert!((start - (chrono::Utc::now().timestamp() - 30 * 86_400)).abs() < 60, "searched back to the period's start");
    let (quarter, _) = search_all(&app, &session, "q=zebrafish&days=90").await;
    assert!(texts(&quarter).iter().any(|t| t == "zebrafish from long ago"));
    let (day, _) = search_all(&app, &session, "q=zebrafish&days=1").await;
    assert_eq!(texts(&day), vec!["Anyone seen the ZEBRAFISH meme?"]);
}

#[tokio::test]
async fn message_search_matches_case_in_any_script_and_escapes_wildcards() {
    let app = panel();
    let session = session_for(ADMIN_TWO);
    for q in ["%C3%A9clair", "CAF%C3%89", "%C3%89CLAIR%20AU"] {
        let (status, body) = search_api(&app, &session, &format!("q={q}&days=7")).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(texts(&body), vec!["ÉCLAIR au café, anyone?"], "{q}");
    }
    let (_, body) = search_api(&app, &session, "q=100%25&days=7").await;
    assert_eq!(texts(&body), vec!["this is 100% real"]);
    let (_, body) = search_api(&app, &session, "q=a_b&days=7").await;
    assert_eq!(texts(&body), vec!["snake a_b case"]);
    let (body, last) = search_all(&app, &session, "q=nothing-says-this&days=all").await;
    assert!(texts(&body).is_empty());
    assert_eq!(last["complete"], true);
}

#[tokio::test]
async fn message_search_filters_by_member_and_channel() {
    let app = panel();
    let session = session_for(ADMIN);
    let (body, last) = search_all(&app, &session, "q=zebrafish&days=all&member=2012").await;
    assert_eq!(texts(&body), vec!["Anyone seen the ZEBRAFISH meme?", "zebrafish from long ago"], "not 20120, never safe-corner");
    assert_eq!(last["member"], json!({ "id": "2012", "name": "Sameer" }));
    let (body, last) = search_all(&app, &session, "q=zebrafish&days=all&channel=21").await;
    let found = texts(&body);
    assert!(found.contains(&"zebrafish with a topic".to_string()), "a topic in the channel counts: {found:?}");
    assert!(found.contains(&"Anyone seen the ZEBRAFISH meme?".to_string()));
    assert!(!found.contains(&"zebrafish again lol".to_string()));
    assert!(body["results"].as_array().unwrap().iter().all(|r| r["channel"]["id"] == "21"));
    assert_eq!(last["channel"], json!({ "id": "21", "name": "general" }));
    let (status, body) = search_api(&app, &session, &format!("q=zebrafish&channel={SAFE}")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body["error"].as_str().unwrap().contains("safe-corner"));
    let (body, _) = search_all(&app, &session, "q=zebrafish&days=all&channel=5000").await;
    assert!(texts(&body).is_empty(), "a DM channel gives nothing");
}

#[tokio::test]
async fn message_search_pages_with_a_cursor_and_a_scan_budget() {
    let app = panel();
    let session = session_for(ADMIN);
    let mut seen: Vec<String> = Vec::new();
    let mut before: Option<i64> = None;
    let mut pages = Vec::new();
    loop {
        let query = format!("q=pagetoken&days=all&limit=3{}", before.map(|b| format!("&before={b}")).unwrap_or_default());
        let (status, body) = search_api(&app, &session, &query).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body["count"].as_u64().unwrap() <= 3);
        pages.push(body["count"].as_u64().unwrap());
        seen.extend(texts(&body));
        match body["next_before"].as_i64() {
            Some(b) => {
                assert!(body["scanned_to"].as_i64().unwrap() > 0);
                before = Some(b);
            }
            None => break,
        }
        assert!(pages.len() < 20, "paging never ends");
    }
    let want: Vec<String> = (1..=7).map(|i| format!("pagetoken number {i}")).collect();
    assert_eq!(seen, want, "every message once, newest first");
    assert_eq!(&pages[..2], &[3, 3]);

    // A word that sits past the scan budget: the first request hands back a cursor.
    let (_, first) = search_api(&app, &session, "q=oldtoken&days=all").await;
    assert_eq!(first["count"], 0);
    assert_eq!(first["complete"], false);
    let mut cursor = first["next_before"].as_i64().expect("a cursor");
    let mut found = false;
    for _ in 0..10 {
        let (_, next) = search_api(&app, &session, &format!("q=oldtoken&days=all&before={cursor}")).await;
        if next["count"] == 1 {
            assert_eq!(texts(&next), vec!["the oldtoken is here"]);
            found = true;
            break;
        }
        cursor = next["next_before"].as_i64().expect("more to read");
    }
    assert!(found);
}

#[tokio::test]
async fn message_search_checks_its_input_and_needs_an_admin() {
    let app = panel();
    let session = session_for(ADMIN);
    for bad in ["", "q=", "q=a", "q=%20a%20", &format!("q={}", "x".repeat(101)), "q=koto&days=5", "q=koto&member=abc", "q=koto&channel=x1", "q=koto&before=-4", "q=koto&limit=lots"] {
        let (status, body) = search_api(&app, &session, bad).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}: {body}");
        assert!(body["error"].is_string());
    }
    let (status, body) = search_api(&app, &session, "q=koto&limit=1000").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["limit"], 100);
    assert!(body["count"].as_u64().unwrap() <= 100);
    let (_, body) = search_api(&app, &session, "q=koto").await;
    assert_eq!(body["limit"], 50);
    assert_eq!(body["count"], 50);
    assert!(body["next_before"].is_i64());

    let (status, _, _) = call(&app, "GET", "/api/messages/search?q=koto", None, None, false).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _, _) = call(&app, "GET", "/api/messages/search?q=koto", Some(&session_for(MEMBER)), None, false).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn message_searches_are_in_the_activity_log_once() {
    let app = panel();
    let session = session_for(ADMIN_TWO);
    let q = "q=Arijit%20on&member=2005&channel=24&days=7";
    let (status, _) = search_api(&app, &session, q).await;
    assert_eq!(status, StatusCode::OK);
    let (_, _) = search_api(&app, &session, q).await;
    let (_, audit, _) = call(&app, "GET", "/api/audit?limit=1000", Some(&session), None, false).await;
    let entries: Vec<&Value> = audit.as_array().unwrap().iter().filter(|e| e["key"] == "messages:search" && e["change"] == "“Arijit on” · @Anaya · #music · last 7 days").collect();
    assert_eq!(entries.len(), 1, "a repeat isn't logged again: {audit}");
    assert_eq!(entries[0]["label"], "Searched messages");
    assert_eq!(entries[0]["user_id"], ADMIN_TWO.to_string());
    assert_eq!(entries[0]["section"]["id"], "messages");
}

// --- the Messages page: what was said, member first -------------------------------------------

async fn said_api(app: &Router, session: &str, query: &str) -> (StatusCode, Value) {
    let (status, body, _) = call(app, "GET", &format!("/api/messages?{}", query), Some(session), None, false).await;
    (status, body)
}

/// Every page of a Messages request, followed to the end.
async fn said_all(app: &Router, session: &str, query: &str) -> Vec<Value> {
    let mut all = Vec::new();
    let mut before = String::new();
    for _ in 0..40 {
        let (status, body) = said_api(app, session, &format!("{}{}", query, before)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        all.extend(body["results"].as_array().unwrap().clone());
        match body["next_before"].as_str() {
            Some(b) => before = format!("&before={b}"),
            None => return all,
        }
    }
    panic!("paging never ends");
}

#[tokio::test]
async fn the_messages_page_opens_on_the_newest_messages_in_the_server() {
    let app = panel();
    let session = session_for(ADMIN);
    let (status, body) = said_api(&app, &session, "days=all").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["source"], "log");
    assert_eq!(body["count"], 50, "a full page without being asked anything");
    let rows = body["results"].as_array().unwrap();
    assert_eq!(rows[0]["text"], "goodnight everyone, quiz was fun");
    let times: Vec<i64> = rows.iter().map(|r| r["ts_ms"].as_i64().unwrap()).collect();
    assert!(times.windows(2).all(|w| w[0] >= w[1]), "newest first");
    // Every row says where and when it was, and how to open it in Discord.
    assert_eq!(rows[0]["channel"]["name"], "general");
    assert!(rows[0]["url"].as_str().unwrap().starts_with("https://discord.com/channels/"));
    assert!(rows[0]["member"]["name"].is_string() && rows[0]["house"]["name"].is_string());
    // It says how far back it can see, so nothing looks missing that isn't.
    let cover = &body["coverage"];
    assert_eq!(cover["text_days"], 365);
    assert_eq!(cover["picture_days"], 7);
    assert!(cover["oldest_ts"].as_i64().unwrap() > 0 && cover["rows"].as_i64().unwrap() > 100);
    // Never #safe-corner, however the words got in.
    let all = said_all(&app, &session, "days=all&limit=100").await;
    assert!(!all.iter().any(|r| r["text"].as_str().unwrap_or("").contains("SECRET-SAFE")), "#safe-corner is never shown");
}

#[tokio::test]
async fn a_members_messages_come_back_newest_first_and_page() {
    let app = panel();
    let session = session_for(ADMIN);
    let (status, body) = said_api(&app, &session, "member=2013&days=all&limit=5").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["member"]["id"], "2013");
    assert_eq!(body["member"]["name"], "Riya");
    assert_eq!(texts(&body).first().map(String::as_str), Some("look at this sunset"));
    assert!(body["results"].as_array().unwrap().iter().all(|r| r["member"]["id"] == "2013"), "only theirs");
    let cursor = body["next_before"].as_str().expect("more to come").to_string();

    // The next page carries on below the last row, never repeating or skipping.
    let (_, second) = said_api(&app, &session, &format!("member=2013&days=all&limit=5&before={cursor}")).await;
    let first_ids: Vec<&str> = body["results"].as_array().unwrap().iter().map(|r| r["id"].as_str().unwrap()).collect();
    let second_ids: Vec<&str> = second["results"].as_array().unwrap().iter().map(|r| r["id"].as_str().unwrap()).collect();
    assert!(second_ids.iter().all(|id| !first_ids.contains(id)), "no row twice");
    assert!(first_ids.last().unwrap().parse::<u64>().unwrap() > second_ids[0].parse::<u64>().unwrap(), "and none skipped");

    // The whole timeline, across channels, in one long read.
    let all = said_all(&app, &session, "member=2013&days=all&limit=25").await;
    assert!(all.len() > 70, "a member with a lot to say: {}", all.len());
    let channels: HashSet<&str> = all.iter().map(|r| r["channel"]["name"].as_str().unwrap()).collect();
    assert!(channels.len() >= 4, "across every channel, not just the chatty ones: {channels:?}");
    let ids: Vec<u64> = all.iter().map(|r| r["id"].as_str().unwrap().parse().unwrap()).collect();
    assert!(ids.windows(2).all(|w| w[0] > w[1]), "newest first the whole way down");
    assert_eq!(ids.iter().collect::<HashSet<_>>().len(), ids.len(), "and every one of them once");
}

#[tokio::test]
async fn searching_inside_a_member_and_across_the_server() {
    let app = panel();
    let session = session_for(ADMIN);
    // Across everyone: the words index answers, and the match is marked.
    let (status, body) = said_api(&app, &session, "q=houseparty&days=all").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["q"], "houseparty");
    assert_eq!(body["count"], 5);
    assert!(body["results"].as_array().unwrap().iter().all(|r| r["channel"]["name"] == "houses"));
    let first = &body["results"][0];
    let (start, end) = (first["match"][0].as_u64().unwrap() as usize, first["match"][1].as_u64().unwrap() as usize);
    let text: Vec<char> = first["text"].as_str().unwrap().chars().collect();
    assert_eq!(text[start..end].iter().collect::<String>().to_lowercase(), "houseparty");

    // The same word inside one member: only theirs.
    let (_, mine) = said_api(&app, &session, "q=houseparty&member=2023&days=all").await;
    assert_eq!(mine["count"], 2);
    assert_eq!(texts(&mine), vec!["ravenclaw needs one more for the houseparty team", "who is counting points for the houseparty though"]);
    // And inside one channel.
    let (_, chan) = said_api(&app, &session, "q=word&channel=21&days=all").await;
    assert_eq!(chan["count"], 3, "a thread counts as the channel it is in: {chan}");
    assert!(chan["results"].as_array().unwrap().iter().all(|r| r["channel"]["name"] == "koto-spoilers" && r["channel"]["thread"] == true));
    // One of them was deleted by a mod: it is back in its place, marked, with who removed it.
    let gone: Vec<&Value> = chan["results"].as_array().unwrap().iter().filter(|r| !r["gone"].is_null()).collect();
    assert_eq!(gone.len(), 1, "{chan}");
    assert_eq!((gone[0]["text"].as_str(), gone[0]["gone"]["kind"].as_str(), gone[0]["gone"]["by"]["name"].as_str()), (Some("koto spoiler: today's word is PLANET"), Some("deleted"), Some("Meera")));
    assert!(gone[0]["url"].is_null(), "a deleted message has nothing to jump to");

    // Case doesn't matter, and a word nobody said finds nothing rather than erroring.
    let (_, upper) = said_api(&app, &session, "q=HOUSEPARTY&days=all").await;
    assert_eq!(upper["count"], 5);
    let (_, none) = said_api(&app, &session, "q=quidditch&days=all").await;
    assert_eq!((none["count"].as_u64(), none["complete"].as_bool()), (Some(0), Some(true)));
}

/// The whole point of the new store: channels the AI's history never covered.
#[tokio::test]
async fn a_message_only_the_new_store_has_is_still_found() {
    let app = panel();
    let session = session_for(ADMIN);
    // #houses is not a channel the bot chats in, so the long archive has nothing.
    let (status, archive) = search_api(&app, &session, "q=houseparty&days=all").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(archive["count"], 0, "the archive has never seen it: {archive}");
    assert_eq!(archive["source"], "archive");
    // The store that keeps every channel has it.
    let (_, log) = said_api(&app, &session, "q=houseparty&days=all").await;
    assert!(log["count"].as_u64().unwrap() >= 3, "{log}");
    assert!(log["results"].as_array().unwrap().iter().all(|r| r["source"] == "log"));
    // The two are never mixed: each answer says which store it came from, and
    // what that store can see.
    // The archive's number is the allowlist, not the channel list: with no
    // allowlist set there is no number to give, and the page says so instead.
    assert!(archive["coverage"]["channels"].is_null(), "{archive}");
    assert!(log["coverage"]["rows"].as_i64().unwrap() > 100);
    assert_eq!(log["coverage"]["skipped"], 0);
}

#[tokio::test]
async fn the_messages_page_checks_its_input_and_needs_an_admin() {
    let app = panel();
    let session = session_for(ADMIN);
    for bad in ["q=a", &format!("q={}", "x".repeat(101)), "days=5", "member=abc", "channel=x1", "before=-4", "before=0", "limit=lots", &format!("channel={SAFE}")] {
        let (status, body) = said_api(&app, &session, bad).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}: {body}");
        assert!(body["error"].is_string());
    }
    let (status, body) = said_api(&app, &session, "limit=1000").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["limit"], 100);
    let (status, _, _) = call(&app, "GET", "/api/messages", None, None, false).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _, _) = call(&app, "GET", "/api/messages", Some(&session_for(MEMBER)), None, false).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn looking_at_someones_messages_is_in_the_activity_log_once() {
    let app = panel();
    let session = session_for(ADMIN_TWO);
    let q = "member=2008&days=7";
    let (status, _) = said_api(&app, &session, q).await;
    assert_eq!(status, StatusCode::OK);
    // A second look, and the next page of it, aren't logged again for 15 minutes.
    let (_, body) = said_api(&app, &session, q).await;
    if let Some(b) = body["next_before"].as_str() {
        let _ = said_api(&app, &session, &format!("{q}&before={b}")).await;
    }
    let (_, audit, _) = call(&app, "GET", "/api/audit?limit=1000", Some(&session), None, false).await;
    let looks: Vec<&Value> =
        audit.as_array().unwrap().iter().filter(|e| e["key"] == "messages:look" && e["change"] == "@Arjun · all channels · last 7 days").collect();
    assert_eq!(looks.len(), 1, "a repeat isn't logged again: {audit}");
    assert_eq!(looks[0]["label"], "Looked at messages");
    assert_eq!(looks[0]["section"]["id"], "messages");
    assert_eq!(looks[0]["user_id"], ADMIN_TWO.to_string());

    // Searching inside that member is its own entry, and says what was searched for.
    let (status, _) = said_api(&app, &session, "member=2008&days=7&q=koto").await;
    assert_eq!(status, StatusCode::OK);
    let (_, audit, _) = call(&app, "GET", "/api/audit?limit=1000", Some(&session), None, false).await;
    let searches: Vec<&Value> =
        audit.as_array().unwrap().iter().filter(|e| e["key"] == "messages:search" && e["change"] == "“koto” · @Arjun · all channels · last 7 days").collect();
    assert_eq!(searches.len(), 1, "{audit}");
    assert_eq!(searches[0]["label"], "Searched messages");
}

// --- deleted and edited messages ------------------------------------------------------------

async fn log_api(app: &Router, session: &str, which: &str, query: &str) -> (StatusCode, Value) {
    let (status, body, _) = call(app, "GET", &format!("/api/msglog/{which}?{query}"), Some(session), None, false).await;
    (status, body)
}

fn log_texts(body: &Value, field: &str) -> Vec<Option<String>> {
    body["results"].as_array().unwrap().iter().map(|r| r[field].as_str().map(String::from)).collect()
}

#[tokio::test]
async fn deleted_messages_list_newest_first_with_pictures_and_never_safe_corner() {
    let app = panel();
    let session = session_for(ADMIN);
    let (status, body) = log_api(&app, &session, "deleted", "").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!((body["days"].as_str(), body["keep_days"].as_i64(), body["log_days"].as_i64()), (Some("30"), Some(7), Some(365)), "the log is kept as long as the text");
    let texts = log_texts(&body, "text");
    assert!(!body.to_string().contains("SECRET"), "safe corner rows never leave the server: {texts:?}");
    assert_eq!(body["count"], 12, "{texts:?}");
    assert!(body["next_before"].is_null());
    let r = body["results"].as_array().unwrap();
    let by_text = |t: &str| r.iter().find(|x| x["text"] == t).unwrap_or_else(|| panic!("missing {t}"));

    // Newest deletion first: a message never seen, then two pictures without text.
    assert_eq!((r[0]["text"].is_null(), r[0]["reason"].as_str(), r[0]["member"].is_null()), (true, Some("missed"), true));
    assert_eq!(r[0]["url"], "https://discord.com/channels/900/22");
    let pics = &r[1];
    assert_eq!(pics["text"], "");
    assert_eq!(pics["member"]["name"], "Sameer");
    assert_eq!(pics["house"]["key"], "gryffindor");
    let id = pics["message_id"].as_str().unwrap();
    assert_eq!(pics["images"], json!([{ "n": 0, "name": "IMG_2041.png", "url": format!("/api/msglog/file/{id}/0") }, { "n": 1, "name": "IMG_2042.png", "url": format!("/api/msglog/file/{id}/1") }]));
    assert_eq!(pics["files"], json!([]));
    assert!(pics["deleted_ts"].as_i64().unwrap() - pics["sent_ts"].as_i64().unwrap() == 9 * 60);

    let temp_room = by_text("brb, pizza");
    assert_eq!(temp_room["channel"]["name"], "Kutiya ke dost 🎮", "a temporary room that's gone keeps its stored name");
    assert_eq!(temp_room["channel"]["gone"], true);
    let voice = by_text("who took my seat in lounge 😤");
    assert_eq!((voice["channel"]["name"].as_str(), voice["channel"]["voice"].as_bool()), (Some("Lounge"), Some(true)));
    assert_eq!(voice["member"]["id"], MEMBER.to_string());
    assert_eq!(voice["files"], json!([{ "name": "seating-plan.pdf", "size": 182000, "image": false }, { "name": "screen-recording.png", "size": 12 * 1024 * 1024, "image": true }]), "not downloaded");
    let thread = by_text("koto spoiler: today's word is PLANET");
    assert_eq!(thread["channel"], json!({ "id": "78", "name": "koto-spoilers", "thread": true, "voice": false, "gone": false, "parent": { "id": "21", "name": "general" } }));
    assert_eq!(thread["url"], "https://discord.com/channels/900/78");
    let meme = by_text("ok this one is too good 💀");
    assert_eq!(meme["reply_to"]["author"], "Dev");
    assert_eq!(meme["reply_to"]["text"], "RCB will win it this year (probably), screenshot this", "the text as it was when she replied");
    assert_eq!(meme["images"].as_array().unwrap().len(), 1);
    assert_eq!(meme["bulk"], false);
    let bulk: Vec<&Value> = r.iter().filter(|x| x["bulk"] == true).collect();
    assert_eq!(bulk.len(), 3);
    assert!(bulk.iter().all(|x| x["text"].as_str().unwrap().contains("FREE NITRO")));
    let before: Vec<&Value> = r.iter().filter(|x| x["reason"] == "before_logging").collect();
    assert_eq!(before.len(), 1);
    assert_eq!(r.last().unwrap()["text"], "unpopular opinion: filter coffee > chai");
    let deleted: Vec<i64> = r.iter().map(|x| x["deleted_ts"].as_i64().unwrap()).collect();
    assert!(deleted.windows(2).all(|w| w[0] >= w[1]), "newest deletion first: {deleted:?}");
}

#[tokio::test]
async fn deleted_messages_filter_page_and_check_their_input() {
    let app = panel();
    let session = session_for(ADMIN);
    let (_, body) = log_api(&app, &session, "deleted", "member=2007").await;
    assert_eq!(log_texts(&body, "text"), vec![Some("ok this one is too good 💀".to_string())]);
    assert_eq!(body["member"], json!({ "id": "2007", "name": "Zoya" }));
    let (_, body) = log_api(&app, &session, "deleted", "channel=21").await;
    let texts = log_texts(&body, "text");
    assert_eq!(texts.len(), 3, "the channel, its thread and a message without a copy: {texts:?}");
    assert!(texts.contains(&Some("koto spoiler: today's word is PLANET".into())));
    let (_, body) = log_api(&app, &session, "deleted", "days=1").await;
    assert_eq!(body["count"], 6);
    let (_, body) = log_api(&app, &session, "deleted", "q=zebraFISH").await;
    assert_eq!(log_texts(&body, "text"), vec![Some("the ZEBRAFISH meme was mine actually, ask Dev".to_string())]);
    let (_, body) = log_api(&app, &session, "deleted", "q=nitro&days=7").await;
    assert_eq!(body["count"], 3);

    // Paging walks every row once.
    let mut seen = Vec::new();
    let mut before = String::new();
    let mut pages = Vec::new();
    loop {
        let (status, body) = log_api(&app, &session, "deleted", &format!("limit=5{before}")).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        pages.push(body["count"].as_u64().unwrap());
        seen.extend(body["results"].as_array().unwrap().iter().map(|x| x["message_id"].as_str().unwrap().to_string()));
        match body["next_before"].as_i64() {
            Some(b) => before = format!("&before={b}"),
            None => break,
        }
        assert!(pages.len() < 10);
    }
    assert_eq!(pages, vec![5, 5, 2]);
    assert_eq!(seen.iter().collect::<std::collections::HashSet<_>>().len(), 12);

    for bad in ["days=14", "days=all", "member=abc", &format!("channel={SAFE}"), "channel=x", "before=0", "before=-3", "limit=lots", &format!("q={}", "x".repeat(101))] {
        for which in ["deleted", "edited"] {
            let (status, body) = log_api(&app, &session, which, bad).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{which} {bad}: {body}");
        }
    }
    let (_, body) = log_api(&app, &session, "deleted", "limit=1000").await;
    assert_eq!(body["limit"], 100);
    for which in ["deleted", "edited"] {
        let (status, _, _) = call(&app, "GET", &format!("/api/msglog/{which}"), None, None, false).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, _, _) = call(&app, "GET", &format!("/api/msglog/{which}"), Some(&session_for(MEMBER)), None, false).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }
}

#[tokio::test]
async fn edited_messages_show_before_and_after_with_a_link() {
    let app = panel();
    let session = session_for(ADMIN);
    let (status, body) = log_api(&app, &session, "edited", "").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!body.to_string().contains("SECRET"));
    assert_eq!(body["count"], 7);
    let first = &body["results"][0];
    assert_eq!(first["member"]["name"], "Sameer");
    assert!(first["before"].as_str().unwrap().ends_with("twenty minutes"));
    assert!(first["after"].as_str().unwrap().ends_with("caught it anyway 🙄"));
    assert_eq!(first["url"], format!("https://discord.com/channels/900/22/{}", first["message_id"].as_str().unwrap()));
    assert!(first["edited_ts"].as_i64().unwrap() > first["sent_ts"].as_i64().unwrap());
    assert_eq!(body["results"][1]["channel"]["thread"], true);
    let (_, body) = log_api(&app, &session, "edited", "q=ZEBRAFISH").await;
    assert_eq!(log_texts(&body, "before"), vec![Some("that zebra meme was mine".to_string())]);
    let (_, body) = log_api(&app, &session, "edited", "member=2010&days=7").await;
    assert_eq!(log_texts(&body, "after"), vec![Some("RCB will win it this year (probably), screenshot this".to_string())]);
    let (_, body) = log_api(&app, &session, "edited", "days=1").await;
    assert_eq!(body["count"], 3);
}

#[tokio::test]
async fn looks_at_the_log_are_in_the_activity_log_once() {
    let app = panel();
    let session = session_for(ADMIN_TWO);
    for _ in 0..2 {
        let (status, _) = log_api(&app, &session, "deleted", "q=pizza&member=2008&channel=23&days=7").await;
        assert_eq!(status, StatusCode::OK);
    }
    let (_, _) = log_api(&app, &session, "edited", "q=pizza&member=2008&channel=23&days=7").await;
    let (_, audit, _) = call(&app, "GET", "/api/audit?limit=1000", Some(&session), None, false).await;
    let found = |key: &str| -> Vec<Value> {
        audit.as_array().unwrap().iter().filter(|e| e["key"] == key && e["change"] == "“pizza” · @Arjun · #desi-banter · last 7 days").cloned().collect()
    };
    let deleted = found("msglog:deleted");
    assert_eq!(deleted.len(), 1, "a repeat isn't logged again: {audit}");
    assert_eq!((deleted[0]["label"].as_str(), deleted[0]["section"]["id"].as_str()), (Some("Looked at deleted messages"), Some("msglog")));
    assert_eq!(deleted[0]["user_id"], ADMIN_TWO.to_string());
    assert_eq!(found("msglog:edited").len(), 1, "the other tab is its own entry");
}

#[tokio::test]
async fn pictures_are_served_only_for_deleted_messages_and_only_from_the_folder() {
    let app = panel();
    let session = session_for(ADMIN);
    let log = fake_log();
    let (status, body, headers) = call(&app, "GET", &format!("/api/msglog/file/{}/0", log.meme), Some(&session), None, false).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(headers["content-type"], "image/png");
    assert_eq!(headers["cache-control"], "private, max-age=3600");
    assert_eq!(headers["x-content-type-options"], "nosniff");
    let raw = app.clone().oneshot(Request::builder().uri(format!("/api/msglog/file/{}/0", log.meme)).header("cookie", format!("mlci_panel={session}")).body(Body::empty()).unwrap()).await.unwrap();
    let bytes = axum::body::to_bytes(raw.into_body(), 10 << 20).await.unwrap();
    assert!(bytes.starts_with(b"\x89PNG"), "a real picture");

    let expect = |path: String, want: StatusCode| (path, want);
    for (path, want) in [
        expect(format!("/api/msglog/file/{}/1", log.meme), StatusCode::NOT_FOUND),
        expect(format!("/api/msglog/file/{}/0", log.kept), StatusCode::NOT_FOUND),
        expect(format!("/api/msglog/file/{}/0", log.evil), StatusCode::NOT_FOUND),
        expect(format!("/api/msglog/file/{}/1", log.evil), StatusCode::NOT_FOUND),
        expect(format!("/api/msglog/file/{}/2", log.evil), StatusCode::NOT_FOUND),
        expect(format!("/api/msglog/file/{}/4", log.meme), StatusCode::BAD_REQUEST),
        expect(format!("/api/msglog/file/{}/00", log.meme), StatusCode::BAD_REQUEST),
        expect(format!("/api/msglog/file/{}/x", log.meme), StatusCode::BAD_REQUEST),
        expect("/api/msglog/file/..%2F..%2Fmsglog.db/0".into(), StatusCode::BAD_REQUEST),
        expect(format!("/api/msglog/file/{}/..%2F0", log.meme), StatusCode::BAD_REQUEST),
        expect("/api/msglog/file/-1/0".into(), StatusCode::BAD_REQUEST),
    ] {
        let (status, body, _) = call(&app, "GET", &path, Some(&session), None, false).await;
        assert_eq!(status, want, "{path}: {body}");
    }
    let (status, _, _) = call(&app, "GET", &format!("/api/msglog/file/{}/0/../../../msglog.db", log.meme), Some(&session), None, false).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, _) = call(&app, "GET", &format!("/api/msglog/file/{}/0", log.meme), None, None, false).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _, _) = call(&app, "GET", &format!("/api/msglog/file/{}/0", log.meme), Some(&session_for(MEMBER)), None, false).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

// --- who left the server ----------------------------------------------------------------

async fn left_api(app: &Router, session: &str, query: &str) -> (StatusCode, Value) {
    let (status, body, _) = call(app, "GET", &format!("/api/members/left?{query}"), Some(session), None, false).await;
    (status, body)
}

fn left_names(body: &Value) -> Vec<String> {
    body["results"].as_array().unwrap().iter().map(|r| r["name"].as_str().unwrap_or_default().to_string()).collect()
}

#[tokio::test]
async fn the_left_list_holds_only_those_who_havent_come_back() {
    let app = panel();
    let session = session_for(ADMIN);
    let (status, body) = left_api(&app, &session, "days=all").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let names = left_names(&body);
    // Newest departure first.
    assert_eq!(names[0], "ofcadeath");
    assert_eq!(names.last().unwrap(), "old_timer");
    assert_eq!(names.len(), 13);
    assert_eq!(body["total"], 13);
    assert!(!names.contains(&"wapas_aagaya".to_string()), "they came back: {names:?}");
    assert!(!names.contains(&"still_here".to_string()), "they never left: {names:?}");
    // Seeded from the old member log: a leave with no join of its own.
    let dyno = body["results"].as_array().unwrap().iter().find(|r| r["name"] == "dyno_only").expect("the seeded row");
    assert!(dyno["first_join_ts"].is_null() && dyno["here_secs"].is_null());
    assert_eq!((&dyno["joins"], &dyno["leaves"]), (&json!(0), &json!(1)));
    // Departures are in order, and each row says how long they were here.
    let ts: Vec<i64> = body["results"].as_array().unwrap().iter().map(|r| r["left_ts"].as_i64().unwrap()).collect();
    assert!(ts.windows(2).all(|w| w[0] >= w[1]), "{ts:?}");
    let first = &body["results"][0];
    assert_eq!(first["here_secs"], json!(84 * 86_400));
    assert_eq!(first["joins"], json!(4));
    assert_eq!(first["in_server"], json!(false), "Discord no longer knows them");
    assert!(first["avatar"].is_null());
    // Someone the cache still holds is named and pictured from it.
    let sana = body["results"].as_array().unwrap().iter().find(|r| r["name"] == "Sana").expect("Sana");
    assert_eq!(sana["in_server"], json!(true));
    assert!(sana["avatar"].as_str().unwrap().starts_with("data:image/svg+xml"));
}

#[tokio::test]
async fn the_left_list_filters_by_period_and_name_and_pages() {
    let app = panel();
    let session = session_for(ADMIN);
    let count = |body: &Value| body["results"].as_array().unwrap().len();
    for (days, want) in [("7", 4), ("30", 8), ("90", 11), ("all", 13)] {
        let (status, body) = left_api(&app, &session, &format!("days={days}")).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(count(&body), want, "{days} days: {:?}", left_names(&body));
        assert_eq!(body["total"], want);
        assert_eq!(body["days"], days);
    }
    // 30 days is what a page with no period asked for shows.
    let (_, body) = left_api(&app, &session, "").await;
    assert_eq!(count(&body), 8);
    assert_eq!(body["days"], "30");

    // The name is matched anywhere in the stored one, ignoring case.
    let (_, body) = left_api(&app, &session, "days=all&q=AARAV").await;
    assert_eq!(left_names(&body), vec!["aarav.dev"]);
    assert_eq!(body["q"], "AARAV", "the name is echoed as it was typed");
    let (_, body) = left_api(&app, &session, "days=all&q=o").await;
    assert_eq!(left_names(&body), vec!["ofcadeath", "notyourbhai", "dyno_only", "meme_lord_99", "ghost_account", "old_timer"]);
    let (_, body) = left_api(&app, &session, "days=7&q=o").await;
    assert_eq!(left_names(&body), vec!["ofcadeath", "notyourbhai"]);
    let (_, body) = left_api(&app, &session, "days=all&q=nobody-by-that-name").await;
    assert_eq!((count(&body), body["total"].as_u64()), (0, Some(0)));

    // Paging: each page carries on from the last, and the count is the whole period.
    let mut seen: Vec<String> = Vec::new();
    let mut cursor: Option<i64> = None;
    for page in 0..5 {
        let q = match cursor {
            Some(c) => format!("days=all&limit=3&before={c}"),
            None => "days=all&limit=3".to_string(),
        };
        let (status, body) = left_api(&app, &session, &q).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["total"], 13, "the count is of the period, not the page");
        seen.extend(left_names(&body));
        cursor = body["next_before"].as_i64();
        if cursor.is_none() {
            assert_eq!(count(&body), if page == 4 { 1 } else { 3 });
            break;
        }
    }
    assert_eq!(seen.len(), 13, "every row, once: {seen:?}");
    let (_, all) = left_api(&app, &session, "days=all").await;
    assert_eq!(seen, left_names(&all));
}

#[tokio::test]
async fn left_rows_carry_what_the_databases_still_hold() {
    let app = panel();
    let session = session_for(ADMIN);
    let (status, body) = left_api(&app, &session, "days=all").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let row = |name: &str| body["results"].as_array().unwrap().iter().find(|r| r["name"] == name).cloned().expect(name);
    let first = row("ofcadeath");
    assert!(first["points"].as_i64().unwrap() > 0);
    assert!(first["messages_all"].as_i64().unwrap() > 0);
    assert!(first["voice_30d_min"].as_i64().unwrap() >= 0);
    assert_eq!(first["house"]["name"], "Slytherin", "their house row is still there");
    assert_eq!(first["muggle"], json!(false));
    assert!(first["last_message_day"].as_str().unwrap().len() == 10);
    // A member the house store has forgotten has no chip.
    assert!(row("notyourbhai")["house"].is_null());
    assert_eq!(row("quietkid")["muggle"], json!(true));
    // Someone none of the databases ever saw is zeros, not missing numbers.
    let ghost = row("ghost_account");
    for field in ["points", "messages_30d", "messages_all", "voice_30d_min"] {
        assert_eq!(ghost[field], json!(0), "{field}: {ghost}");
    }
    assert!(ghost["last_message_day"].is_null());
    // The Overview tile counts the same 30 days the page shows.
    let (_, status_body, _) = call(&app, "GET", "/api/status", Some(&session), None, false).await;
    assert_eq!(status_body["left_recently"], json!(8));
    assert_eq!(status_body["left_days"], json!(30));
}

#[tokio::test]
async fn the_left_list_checks_its_input_and_needs_an_admin() {
    let app = panel();
    let session = session_for(ADMIN);
    for bad in ["days=5", "days=yesterday", "before=-4", "before=abc", "limit=lots", &format!("q={}", "x".repeat(101))] {
        let (status, body) = left_api(&app, &session, bad).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}: {body}");
        assert!(body["error"].is_string());
    }
    let (status, body) = left_api(&app, &session, "days=all&limit=1000").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["limit"], 100);

    let (status, _, _) = call(&app, "GET", "/api/members/left", None, None, false).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _, _) = call(&app, "GET", "/api/members/left", Some(&session_for(MEMBER)), None, false).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    // The list is its own page, not a member id.
    let (status, body, _) = call(&app, "GET", "/api/members/2019", Some(&session), None, false).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["id"], "2019");
}

#[tokio::test]
async fn looks_at_who_left_are_in_the_activity_log_once() {
    let app = panel();
    let session = session_for(ADMIN_TWO);
    for _ in 0..2 {
        let (status, _) = left_api(&app, &session, "days=90&q=aarav").await;
        assert_eq!(status, StatusCode::OK);
    }
    let (_, audit, _) = call(&app, "GET", "/api/audit?limit=1000", Some(&session), None, false).await;
    let mine = |audit: &Value, change: Option<&str>| -> Vec<Value> {
        audit
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["key"] == "members:left" && e["user_id"] == ADMIN_TWO.to_string() && change.is_none_or(|c| e["change"] == c))
            .cloned()
            .collect()
    };
    let entries = mine(&audit, Some("last 90 days · “aarav”"));
    assert_eq!(entries.len(), 1, "a repeat isn't logged again: {audit}");
    assert_eq!(entries[0]["label"], "Looked at who left");
    assert_eq!(entries[0]["section"]["id"], "left");
    assert_eq!(entries[0]["user_id"], ADMIN_TWO.to_string());
    // A different look is its own entry.
    let (_, _) = left_api(&app, &session, "days=all").await;
    let (_, audit, _) = call(&app, "GET", "/api/audit?limit=1000", Some(&session), None, false).await;
    let all = mine(&audit, None);
    assert_eq!(all.len(), 2);
    assert!(all.iter().any(|e| e["change"] == "all time · any name"), "{audit}");
}

// --- moderation flags ------------------------------------------------------------------

async fn automod_api(app: &Router, session: &str, query: &str) -> (StatusCode, Value) {
    let (status, body, _) = call(app, "GET", &format!("/api/automod?{}", query), Some(session), None, false).await;
    (status, body)
}

#[tokio::test]
async fn the_moderation_page_lists_flags_newest_first_with_what_a_mod_decided() {
    let app = panel();
    let session = session_for(ADMIN);
    let (status, body) = automod_api(&app, &session, "days=30").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let rows = body["results"].as_array().unwrap();
    assert_eq!(rows.len(), 3, "the 60-day-old flag is outside the period: {body}");
    assert!(rows[0]["ts"].as_i64() > rows[1]["ts"].as_i64(), "newest first");

    let spam = rows.iter().find(|r| r["kind"] == "spam").expect("the spam row");
    assert_eq!(spam["rule"], "repeat");
    assert_eq!(spam["rule_label"], "The same message over and over");
    assert_eq!(spam["outcome"], "deleted");
    assert_eq!(spam["messages"], 3);
    assert_eq!(spam["member"]["name"], "Rohan");
    assert_eq!(spam["channel"]["name"], "general");
    assert!(spam["text"].as_str().unwrap().contains("FREE NITRO"));
    assert!(spam["url"].as_str().unwrap().ends_with("/900/21/70001"), "a jump link: {}", spam["url"]);
    assert!(spam["score"].is_null(), "spam has no AI score");

    let ai = rows.iter().find(|r| r["member"]["name"] == "Zoya").expect("the AI row");
    assert_eq!(ai["kind"], "ai");
    assert_eq!(ai["outcome"], "untouched", "an AI flag starts out with nothing done about it");
    assert_eq!(ai["score"], 0.78);
    assert_eq!(ai["had_baseline"], true);
    assert_eq!(ai["model"]["name"], "google/gemini-2.5-flash-lite");
    assert_eq!(ai["model"]["confidence"], 0.66);
    assert!(ai["reasons"].as_array().unwrap()[0].as_str().unwrap().contains("shape of a document"));

    let wrong = rows.iter().find(|r| r["member"]["name"] == "Arjun").expect("the dismissed row");
    assert_eq!(wrong["outcome"], "dismissed");
    assert_eq!(wrong["decided_by"]["name"], "Kabir");
    assert_eq!(wrong["had_baseline"], false);

    assert_eq!(body["keep_days"], 30);
    assert_eq!(body["threshold"], 0.62);
}

#[tokio::test]
async fn the_page_puts_the_not_ai_count_where_it_cannot_be_missed() {
    let app = panel();
    let session = session_for(ADMIN);
    let (_, body) = automod_api(&app, &session, "days=30").await;
    // One AI flag judged wrong out of two judged... only one has been judged.
    assert_eq!(body["not_ai"]["dismissed"], 1);
    assert_eq!(body["not_ai"]["decided"], 1);
    assert_eq!(body["not_ai"]["pct"], 100.0, "a mod said the only judged flag was wrong");
    assert_eq!(body["totals"]["spam"], 1);
    assert_eq!(body["totals"]["ai"], 2);
    assert_eq!(body["totals"]["untouched"], 1);

    // Per-member counts come with it.
    let people = body["by_member"].as_array().unwrap();
    assert!(people.iter().any(|p| p["member"]["name"] == "Rohan" && p["spam"] == 1));
    assert!(people.iter().any(|p| p["member"]["name"] == "Arjun" && p["ai"] == 1 && p["dismissed"] == 1));
}

#[tokio::test]
async fn the_moderation_filters_narrow_the_list() {
    let app = panel();
    let session = session_for(ADMIN);
    let count = |b: &Value| b["results"].as_array().unwrap().len();

    let (_, ai) = automod_api(&app, &session, "days=30&kind=ai").await;
    assert_eq!(count(&ai), 2);
    let (_, spam) = automod_api(&app, &session, "days=30&kind=spam").await;
    assert_eq!(count(&spam), 1);
    let (_, one) = automod_api(&app, &session, &format!("days=30&member={}", MEMBER)).await;
    assert_eq!(count(&one), 1);
    assert_eq!(one["member"]["name"], "Rohan");
    let (_, dismissed) = automod_api(&app, &session, "days=30&outcome=dismissed").await;
    assert_eq!(count(&dismissed), 1);
    let (_, untouched) = automod_api(&app, &session, "days=30&outcome=untouched").await;
    assert_eq!(count(&untouched), 1);
    // All time reaches the old one; a page can be cut short and carried on.
    let (_, all) = automod_api(&app, &session, "days=all").await;
    assert_eq!(count(&all), 4);
    let (_, first) = automod_api(&app, &session, "days=all&limit=2").await;
    assert_eq!(count(&first), 2);
    let carry = first["next_before"].as_i64().expect("another page");
    let (_, second) = automod_api(&app, &session, &format!("days=all&limit=2&before={}", carry)).await;
    assert_eq!(count(&second), 2);
    assert!(second["next_before"].is_null(), "that was the last page");

    // Nonsense is refused rather than quietly ignored.
    for bad in ["days=5", "days=30&kind=maybe", "days=30&outcome=burned", "days=30&member=notanid"] {
        let (status, _) = automod_api(&app, &session, bad).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
    }
}

#[tokio::test]
async fn the_moderation_page_is_admin_only_and_every_look_is_logged() {
    let app = panel();
    // A member with no session, and a member who isn't an admin.
    let (status, _, _) = call(&app, "GET", "/api/automod?days=30", None, None, false).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = automod_api(&app, &session_for(MEMBER), "days=30").await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let session = session_for(ADMIN_TWO);
    let (status, _) = automod_api(&app, &session, "days=7&kind=ai").await;
    assert_eq!(status, StatusCode::OK);
    let (_, audit, _) = call(&app, "GET", "/api/audit?limit=1000", Some(&session), None, false).await;
    let mine: Vec<&Value> = audit
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["key"] == "automod:flags" && e["user_id"] == ADMIN_TWO.to_string())
        .collect();
    assert_eq!(mine.len(), 1, "{audit}");
    assert_eq!(mine[0]["label"], "Looked at the moderation flags");
    assert_eq!(mine[0]["change"], "last 7 days · possibly AI");
}

// --- mod cases ---------------------------------------------------------------------------

#[tokio::test]
async fn modcases_filters_and_pages_case_history() {
    use super::super::super::modcmd_store::{Kind, NewCase, db};

    let app = panel();
    let session = session_for(ADMIN);
    let (warning, timeout) = {
        let mut db = db().unwrap().lock();
        let mut draft = NewCase {
            guild_id: 900,
            kind: Kind::Warn,
            target_id: 21_101,
            target_name: "Stored member name".into(),
            moderator_id: 21_201,
            moderator_name: "Stored moderator name".into(),
            reason: "Case reason".into(),
            created_at: chrono::Utc::now().timestamp(),
            duration_secs: None,
            dm_delivered: Some(false),
            related_case_id: None,
            ban_audit_reason: None,
            target_profile: None,
        };
        let warning = db.record(&draft, 1).unwrap();
        draft.kind = Kind::Timeout;
        draft.duration_secs = Some(3600);
        let timeout = db.record(&draft, 1).unwrap();
        draft.kind = Kind::Warn;
        draft.duration_secs = None;
        draft.target_id = 21_102;
        draft.moderator_id = 21_202;
        db.record(&draft, 1).unwrap();
        draft.guild_id = 901;
        draft.target_id = 21_101;
        draft.moderator_id = 21_201;
        db.record(&draft, 1).unwrap();
        (warning.id, timeout.id)
    };

    let query = "/api/modcases?member=21101&moderator=21201&limit=1";
    let (status, first, _) = call(&app, "GET", query, Some(&session), None, false).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(
        first["total"], 2,
        "excluded other members, moderators and guilds"
    );
    assert_eq!(first["results"][0]["id"], timeout, "newest first");
    assert_eq!(first["results"][0]["member"]["id"], "21101");
    assert_eq!(first["results"][0]["member"]["name"], "Stored member name");
    assert_eq!(first["results"][0]["moderator"]["id"], "21201");
    assert_eq!(first["results"][0]["duration_label"], "1 hour");
    assert_eq!(first["results"][0]["can_lift"], true);
    assert_eq!(first["results"][0]["can_change_duration"], true);
    assert!(first["summary"]["active_timeouts"].as_i64().unwrap() >= 1);
    assert!(first["summary"]["warnings_this_month"].as_i64().unwrap() >= 1);
    assert!(
        first["summary"]["moderators"]
            .as_array()
            .unwrap()
            .iter()
            .any(|modstat| { modstat["id"] == "21201" && modstat["count"] == 2 })
    );

    let (_, second, _) = call(
        &app,
        "GET",
        &format!("{query}&page=2"),
        Some(&session),
        None,
        false,
    )
    .await;
    assert_eq!(second["results"][0]["id"], warning);
    assert_eq!(second["results"][0]["dm_delivered"], false);
    let (_, only_warn, _) = call(
        &app,
        "GET",
        &format!("{query}&kind=warn"),
        Some(&session),
        None,
        false,
    )
    .await;
    assert_eq!(only_warn["total"], 1);
    assert_eq!(only_warn["results"][0]["id"], warning);

    let (status, timed, _) = call(
        &app, "GET", &format!("{query}&active_timed=true"), Some(&session), None, false,
    ).await;
    assert_eq!(status, StatusCode::OK, "{timed}");
    assert_eq!(timed["total"], 1);
    assert_eq!(timed["results"][0]["id"], timeout);

    for bad in [
        "member=0",
        "moderator=abc",
        "kind=bogus",
        "page=0",
        "limit=101",
    ] {
        let (status, _, _) = call(
            &app,
            "GET",
            &format!("/api/modcases?{bad}"),
            Some(&session),
            None,
            false,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
    }
}

#[tokio::test]
async fn modcases_panel_changes_keep_history_and_audit_the_admin() {
    use super::super::super::modcmd_store::{Kind, NewCase, db};

    let app = panel();
    let session = session_for(ADMIN);
    let original = db()
        .unwrap()
        .lock()
        .record(
            &NewCase {
                guild_id: 900,
                kind: Kind::Warn,
                target_id: 21_103,
                target_name: "Warned member".into(),
                moderator_id: ADMIN_TWO,
                moderator_name: "Meera".into(),
                reason: "Original reason".into(),
                created_at: chrono::Utc::now().timestamp(),
                duration_secs: None,
                dm_delivered: None,
                related_case_id: None,
                ban_audit_reason: None,
                target_profile: None,
            },
            1,
        )
        .unwrap()
        .id;

    let route = format!("/api/modcases/{original}");
    let reason = format!("{route}/reason");
    let unwarn = format!("{route}/unwarn");
    let lift = format!("{route}/lift");
    let duration = format!("{route}/duration");
    let edit = json!({ "reason": "Updated case reason" });
    for (method, path) in [
        ("GET", "/api/modcases"),
        ("POST", reason.as_str()),
        ("POST", unwarn.as_str()),
        ("POST", lift.as_str()),
        ("POST", duration.as_str()),
        ("POST", "/api/modcases/lockdown"),
    ] {
        let (status, _, _) = call(&app, method, path, None, None, true).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}");
        let (status, _, _) = call(&app, method, path, Some(&session_for(MEMBER)), None, true).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
    }
    let (status, _, _) = call(
        &app,
        "POST",
        &reason,
        Some(&session),
        Some(edit.clone()),
        false,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _, _) = call(
        &app,
        "POST",
        "/api/modcases/0/unwarn",
        Some(&session),
        None,
        true,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _, _) = call(
        &app,
        "POST",
        &reason,
        Some(&session),
        Some(json!({ "reason": "   " })),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, edited, _) = call(&app, "POST", &reason, Some(&session), Some(edit), true).await;
    assert_eq!(status, StatusCode::OK, "{edited}");
    let edit_case = edited["case_number"].as_i64().unwrap();
    assert!(edit_case > original);
    let (status, removed, _) = call(&app, "POST", &unwarn, Some(&session), None, true).await;
    assert_eq!(status, StatusCode::OK, "{removed}");
    let unwarn_case = removed["case_number"].as_i64().unwrap();
    assert!(unwarn_case > edit_case);
    let (status, _, _) = call(&app, "POST", &unwarn, Some(&session), None, true).await;
    assert_eq!(status, StatusCode::CONFLICT);

    let (_, history, _) = call(
        &app,
        "GET",
        "/api/modcases?member=21103",
        Some(&session),
        None,
        false,
    )
    .await;
    assert_eq!(history["total"], 3, "{history}");
    let rows = history["results"].as_array().unwrap();
    assert_eq!(rows[2]["reason"], "Updated case reason");
    assert_eq!(rows[2]["status"], "Removed");
    assert_eq!(rows[2]["can_unwarn"], false);
    for row in &rows[..2] {
        assert_eq!(row["related_case_id"], original);
        assert_eq!(row["moderator"]["name"], "panel: Kabir");
        assert_eq!(row["moderator"]["id"], ADMIN.to_string());
    }

    let (_, audit, _) = call(
        &app,
        "GET",
        "/api/audit?limit=1000",
        Some(&session),
        None,
        false,
    )
    .await;
    let entries = audit.as_array().unwrap();
    for (action, case, label) in [
        ("reason", edit_case, "Edited a moderation case reason"),
        ("unwarn", unwarn_case, "Removed a warning"),
    ] {
        let key = format!("modcases:{action}:{original}");
        let rows: Vec<_> = entries.iter().filter(|entry| entry["key"] == key).collect();
        assert_eq!(rows.len(), 1, "{key}");
        assert_eq!(rows[0]["label"], label);
        assert_eq!(rows[0]["user_id"], ADMIN.to_string());
        assert_eq!(
            rows[0]["change"],
            format!("Case #{original} · recorded as #{case}")
        );
    }
    assert!(!audit.to_string().contains("Updated case reason"));
}

// --- the Month page ----------------------------------------------------------------------

/// The Month page is a moderators' page like every other: no session, no answer.
/// Its two writes are the only destructive things on the panel that are not a
/// setting, so they are checked by name as well as by the blanket sweep above.
#[tokio::test]
async fn the_month_page_is_admins_only_and_its_writes_are_too() {
    let app = panel();
    for (method, path) in [("GET", "/api/month"), ("POST", "/api/month/hatch"), ("PUT", "/api/month/craving")] {
        let (status, _, _) = call(&app, method, path, None, Some(json!({ "dry": true })), true).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path} with no session");
        let (status, _, _) = call(&app, method, path, Some("made-up"), Some(json!({ "dry": true })), true).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path} with a made-up session");
        let (status, _, _) = call(&app, method, path, Some(&session_for(MEMBER)), Some(json!({ "dry": true })), true).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path} as a member");
    }
}

/// The page's shape, and - whichever way this process left the egg store - never
/// a half-answer. With the store shut it says so in words, because a page that
/// answered "0 eggs, nobody craving anything" would have a mod chasing a
/// problem that is not there; with it open every block the UI draws is present.
#[tokio::test]
async fn the_month_page_answers_whole_or_says_the_store_is_shut() {
    let app = panel();
    let session = session_for(ADMIN);
    let (status, body, _) = call(&app, "GET", "/api/month", Some(&session), None, true).await;
    if status == StatusCode::SERVICE_UNAVAILABLE {
        assert!(body["error"].as_str().unwrap_or_default().contains("egg store"), "{body}");
        return;
    }
    assert_eq!(status, StatusCode::OK, "{body}");
    for key in [
        "on", "title", "hatch_at", "hatched_at", "egg_week", "now", "watch_days", "craving", "tally", "houses",
        "gap", "caps", "members", "quiet_members", "signed_up_without_an_egg", "deck",
    ] {
        assert!(body.get(key).is_some(), "the Month page needs `{key}`");
    }
    // The four houses are always there, even at nought, or the standings would
    // vanish for the whole of the egg week.
    assert_eq!(body["houses"].as_array().map(|h| h.len()), Some(4));
    // Every game has a number, even one nobody is craving.
    assert_eq!(body["craving"]["counts"].as_object().map(|c| c.len()), Some(7));
    assert_eq!(body["craving"]["games"].as_array().map(|g| g.len()), Some(7));
    // Two shared limits, each naming its games, so the page needs no table.
    let caps = body["caps"].as_array().expect("the two limits");
    assert_eq!(caps.len(), 2);
    assert_eq!(caps[0]["key"], "quick");
    assert_eq!(caps[0]["games"], json!(["anagram", "cat", "guess"]));
    assert_eq!(caps[1]["games"], json!(["quiz", "koto", "geo", "movie"]));
    // Five stages, in order, each with the words the egg is described by.
    let stages = body["tally"]["stages"].as_array().expect("five stages");
    assert_eq!(stages.len(), 5);
    assert_eq!(stages[0]["stage"], 0);
    assert_eq!(stages[4]["label"], "Cracking");
    // Every card in the store is on the deck block with its art name.
    for card in body["deck"]["cards"].as_array().expect("the deck") {
        assert!(card["art"].as_str().unwrap_or_default().ends_with(".png"), "{card}");
        for key in ["slug", "name", "rarity", "points", "printed", "uncaught", "holders"] {
            assert!(card.get(key).is_some(), "a deck card needs `{key}`: {card}");
        }
    }
    // The list of people with no egg is in a stable order, so a refresh does
    // not reshuffle it under a mod's cursor.
    let names: Vec<&str> =
        body["signed_up_without_an_egg"].as_array().unwrap().iter().map(|m| m["name"].as_str().unwrap_or("")).collect();
    let mut sorted = names.clone();
    sorted.sort_unstable();
    assert_eq!(names, sorted, "the no-egg list has to come out in the same order every time");
}

/// The page's own words, so a rename in the UI that loses one is caught here
/// rather than by somebody opening the panel on the morning of the hatch.
#[test]
fn the_month_page_is_in_the_panel_ui() {
    for text in [
        "function renderMonth(",
        "'#/month'",
        "case 'month': renderMonth(page); break;",
        "The hatch",
        "Dry run",
        "What the eggs are craving",
        "Not playing",
        "The deck",
    ] {
        assert!(APP_JS.contains(text), "the Month page lost {:?}", text);
    }
    // The dry run must stay a separate, safe button, and the real one must keep
    // asking: it is the only thing on the panel that cannot be undone.
    assert!(APP_JS.contains("writes nothing"), "the dry run has to say it writes nothing");
    assert!(APP_JS.contains("This can only be done once."), "the hatch has to ask before it runs");
}

// --- sign-ups --------------------------------------------------------------------------

/// The list next month's rewards are handed out from: both answers, the totals,
/// the copy-friendly lines, and the warning about anybody on the list without
/// the role. This is the page that has to be right, so it is checked whole.
#[tokio::test]
async fn the_signups_page_lists_both_answers_with_a_copy_list_and_its_warnings() {
    let app = panel();
    let session = session_for(ADMIN);
    let (status, body, _) = call(&app, "GET", "/api/signups", Some(&session), None, true).await;
    assert_eq!(status, StatusCode::OK);

    let ins = body["in"].as_array().unwrap();
    let outs = body["out"].as_array().unwrap();
    assert_eq!(ins.len(), 3, "three said yes: {}", body["in"]);
    assert_eq!(outs.len(), 1);
    assert_eq!(body["totals"]["in"], 3);
    assert_eq!(body["totals"]["out"], 1);
    assert_eq!(body["totals"]["answered"], 4);
    assert_eq!(body["totals"]["without_role"], 1, "Zoya is in without the role");

    // Oldest first, and each one named rather than left as a number.
    let names: Vec<&str> = ins.iter().map(|m| m["name"].as_str().unwrap()).collect();
    assert_eq!(names, vec!["Kabir", "Rohan", "Zoya"]);
    assert_eq!(ins[0]["id"], ADMIN.to_string());
    assert_eq!(ins[2]["has_role"], false, "the one the role never reached says so");
    assert_eq!(ins[0]["has_role"], true);
    assert!(ins[0]["answered_ts"].as_i64().unwrap() > 0);
    assert_eq!(outs[0]["name"], "Arjun");

    // The copy list is what a mod pastes elsewhere: one member per line, id first.
    let list = body["copy"]["list"].as_str().unwrap();
    assert_eq!(list.lines().count(), 3, "{list}");
    assert!(list.starts_with(&format!("{} Kabir", ADMIN)), "{list}");
    assert_eq!(body["copy"]["ids"].as_str().unwrap().lines().count(), 3);
    assert!(body["copy"]["out_list"].as_str().unwrap().contains("Arjun"));

    // The fake server has no role list, so the setting has nothing to point at:
    // the page must say that plainly rather than look healthy.
    assert_eq!(body["role_key"], "VIZIER_GAMES_ROLE");
    assert_eq!(body["role"]["state"], "unset");
    let warnings: Vec<&str> = body["warnings"].as_array().unwrap().iter().map(|w| w.as_str().unwrap()).collect();
    assert_eq!(warnings.len(), 2, "the empty setting and the member without the role: {:?}", warnings);
    assert!(warnings[0].contains("VIZIER_GAMES_ROLE"), "{:?}", warnings);
    assert!(warnings[1].contains("without the role"), "{:?}", warnings);

    // And the message it was all posted from is on the page, with its channel.
    let post = &body["posts"][0];
    assert_eq!(post["title"], "Next month");
    assert_eq!(post["images"], 2);
    assert_eq!(post["channel"]["id"], "21");
    assert_eq!(post["posted_by"]["name"], "Kabir");

    // A look is one line in the activity log, and never the list itself.
    let (_, audit, _) = call(&app, "GET", "/api/audit?limit=1000", Some(&session), None, false).await;
    let mine: Vec<&Value> = audit.as_array().unwrap().iter().filter(|e| e["key"] == "signups:list").collect();
    assert_eq!(mine.len(), 1, "{audit}");
    assert_eq!(mine[0]["label"], "Looked at the sign-ups");
    assert!(mine[0]["new"].is_null() && mine[0]["old"].is_null());
}

// --- confessions -----------------------------------------------------------------------

/// The mods' own view of the record: every submission with its number, state,
/// submitter, who decided and the text, searchable. This page is the other half
/// of the bargain the confessions channel makes, so it is checked whole — and
/// so is the line it leaves in the activity log.
#[tokio::test]
async fn the_confessions_page_lists_the_record_and_can_be_searched() {
    let app = panel();
    let session = session_for(ADMIN);
    let (status, body, _) = call(&app, "GET", "/api/confessions", Some(&session), None, true).await;
    assert_eq!(status, StatusCode::OK);

    assert_eq!(body["totals"]["approved"], 2);
    assert_eq!(body["totals"]["pending"], 1);
    assert_eq!(body["totals"]["rejected"], 1);
    assert_eq!(body["totals"]["all"], 4);
    assert_eq!(body["next_number"], 463, "the series carries on from the seeded ones");

    let rows = body["results"].as_array().unwrap();
    assert_eq!(rows.len(), 4, "{}", body["results"]);
    let numbers: Vec<i64> = rows.iter().map(|r| r["number"].as_i64().unwrap()).collect();
    assert_eq!(numbers, vec![462, 461, 460, 459], "newest first");

    // The approved confession: its text, who sent it, who approved it, a link.
    let first = rows.iter().find(|r| r["number"] == 459).unwrap();
    assert_eq!(first["status"], "approved");
    assert_eq!(first["kind"], "confession");
    assert_eq!(first["submitter"]["name"], "Zoya");
    assert_eq!(first["submitter"]["id"], "1004");
    assert_eq!(first["decided_by"]["name"], "Kabir");
    assert!(first["text"].as_str().unwrap().contains("Star Wars"));
    assert!(first["link"].as_str().unwrap().contains("/990101"), "{}", first["link"]);
    assert_eq!(first["in_thread"], "990102");

    // The reply knows which confession it answers.
    let reply = rows.iter().find(|r| r["number"] == 460).unwrap();
    assert_eq!(reply["kind"], "reply");
    assert_eq!(reply["answers"], 459);

    // The rejected one has a reason and no link, because nothing was posted.
    let rejected = rows.iter().find(|r| r["number"] == 462).unwrap();
    assert_eq!(rejected["status"], "rejected");
    assert_eq!(rejected["reason"], "doxxing");
    assert!(rejected["link"].is_null(), "a rejection has nothing public to link to");

    // The one nobody has decided yet names nobody as having decided it.
    let pending = rows.iter().find(|r| r["number"] == 461).unwrap();
    assert_eq!(pending["status"], "pending");
    assert!(pending["decided_by"].is_null() && pending["decided_ts"].is_null());

    // Searching by state, by words and by number.
    let (_, only_pending, _) = call(&app, "GET", "/api/confessions?status=pending", Some(&session), None, false).await;
    assert_eq!(only_pending["results"].as_array().unwrap().len(), 1);
    assert_eq!(only_pending["results"][0]["number"], 461);
    let (_, found, _) = call(&app, "GET", "/api/confessions?q=Star%20Wars", Some(&session), None, false).await;
    assert_eq!(found["results"].as_array().unwrap().len(), 1);
    assert_eq!(found["results"][0]["number"], 459);
    let (_, by_number, _) = call(&app, "GET", "/api/confessions?q=%23462", Some(&session), None, false).await;
    assert_eq!(by_number["results"].as_array().unwrap().len(), 1);
    assert_eq!(by_number["results"][0]["number"], 462);
    let (_, by_name, _) = call(&app, "GET", "/api/confessions?q=Troll", Some(&session), None, false).await;
    assert_eq!(by_name["results"][0]["number"], 462, "the submitter's name is searchable too");
    // A state that is not one is refused in words rather than ignored.
    let (status, why, _) = call(&app, "GET", "/api/confessions?status=posted", Some(&session), None, false).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(why.to_string().contains("isn't a state"), "{why}");

    // The log says who looked and what they searched for, and never a word of
    // what came back.
    let (_, audit, _) = call(&app, "GET", "/api/audit?limit=1000", Some(&session), None, false).await;
    let mine: Vec<&Value> = audit.as_array().unwrap().iter().filter(|e| e["key"] == "confessions:list").collect();
    assert!(!mine.is_empty(), "{audit}");
    assert_eq!(mine[0]["label"], "Looked at the confessions");
    assert!(mine[0]["new"].is_null() && mine[0]["old"].is_null());
    let words = audit.to_string();
    // What a mod typed into the box is logged; what came back never is.
    assert!(!words.contains("crusts first"), "a confession's text is in the activity log: {words}");
    assert!(!words.contains("phone number and address"), "a rejected confession's text is in the log: {words}");
    assert!(!words.contains("never seen a single"), "the rest of a confession is in the log: {words}");
    assert!(words.contains("searching for"), "but what was searched for is: {words}");
}

/// The page cannot decide anything: approving and rejecting happen on the
/// buttons in Discord, where the mod who pressed is on the record. A stolen
/// session must not be able to post a confession.
#[tokio::test]
async fn the_confessions_page_cannot_approve_reject_or_change_anything() {
    let app = panel();
    let session = session_for(ADMIN);
    for (method, path) in [
        ("POST", "/api/confessions"),
        ("PUT", "/api/confessions"),
        ("DELETE", "/api/confessions"),
        ("POST", "/api/confessions/459/approve"),
        ("POST", "/api/confessions/459/reject"),
    ] {
        let (status, _, _) = call(&app, method, path, Some(&session), Some(json!({ "value": "x" })), true).await;
        assert!(
            status == StatusCode::NOT_FOUND || status == StatusCode::METHOD_NOT_ALLOWED,
            "{method} {path} answered {status} - this page must be read-only"
        );
    }
    // And an ordinary member with a session of their own is not a mod.
    let theirs = session_for(MEMBER);
    let (status, _, _) = call(&app, "GET", "/api/confessions", Some(&theirs), None, true).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "only panel admins read this");
}

// --- the demo ----------------------------------------------------------------------------

/// In the demo, the page and its assets come straight from disk, so a change to
/// the UI shows on reload without rebuilding.
async fn ui_from_disk(req: axum::extract::Request, next: axum::middleware::Next) -> axum::response::Response {
    let file = match req.uri().path() {
        "/" | "/login" => "index.html",
        "/assets/app.css" => "app.css",
        "/assets/app.js" => "app.js",
        "/assets/housecup.css" => "housecup.css",
        "/assets/housecup.js" => "housecup.js",
        path if path.starts_with("/housecup/") && !path.ends_with("/state") => "housecup.html",
        _ => return next.run(req).await,
    };
    let res = next.run(req).await;
    let path = format!("{}/src/channels/discord/control/ui/{}", env!("CARGO_MANIFEST_DIR"), file);
    match std::fs::read(path) {
        Ok(bytes) => {
            let (parts, _) = res.into_parts();
            axum::response::Response::from_parts(parts, Body::from(bytes))
        }
        Err(_) => res,
    }
}

/// Serves the fake panel for a look in a browser:
/// `PANEL_DEMO_SECS=600 cargo test control::web::tests::demo_server -- --ignored --nocapture`
/// Port 8799 is signed in as Kabir; 8798 is signed out.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn demo_server() {
    use super::super::{DB, reminders::{Order, Reminder, Schedule}};
    store();
    // Safe here: this test runs alone, before anything reads the environment.
    unsafe {
        std::env::set_var("VIZIER_FIGHT_CHANNEL", "31");
        std::env::set_var("PANEL_TEST_QUIZ_CHANNEL", "32");
        std::env::set_var("PANEL_TEST_SNITCH_PER_DAY", "8");
        std::env::set_var("PANEL_TEST_QUIZ_FEEDS", "https://feeds.bbci.co.uk/news/rss.xml");
        std::env::set_var("PANEL_TEST_HOUSE_CHANNEL", "33");
        std::env::set_var("PANEL_TEST_SNITCH_CHANNELS", "21:1,22:1");
        std::env::set_var("VIZIER_WELCOME_CHANNEL", "11");
    }
    let now = chrono::Utc::now().timestamp();
    {
        // Older history first: the log lists by insertion.
        let conn = DB.get().unwrap().lock();
        let rows: &[(i64, u64, &str, Option<&str>, Option<&str>)] = &[
            (now - 50 * 3600, ADMIN, "PANEL_TEST_ARENA", Some("off"), Some("on")),
            (now - 30 * 3600, ADMIN_TWO, "PANEL_TEST_QUIZ_TIMEOUT", Some("20"), None),
            (now - 26 * 3600, ADMIN, "VIZIER_FIGHT_CHANNEL", None, Some("31")),
        ];
        for (ts, by, key, old, new) in rows {
            conn.execute(
                "INSERT INTO audit (ts, user_id, key, old, new) VALUES (?1, ?2, ?3, ?4, ?5)",
                rusqlite::params![ts, *by as i64, key, old, new],
            )
            .unwrap();
        }
    }
    let set = |k: &str, v: &str, by: u64| super::super::set(k, Some(v), by).unwrap();
    set("PANEL_TEST_FIGHT_POINTS", "15", ADMIN_TWO);
    set("PANEL_TEST_SNITCH_CHANNELS", "21:5,22:3,23:2", ADMIN);
    set("PANEL_TEST_HOUSE_CAPTAINS", "1004,1005,1007", ADMIN);
    set("PANEL_TEST_MUGGLE_ROLE", "58", ADMIN_TWO);
    set("PANEL_TEST_QUIZ", "off", ADMIN);
    set("PANEL_TEST_QUIZ_DIFFICULTY", "hard", ADMIN_TWO);
    set("PANEL_TEST_FIGHT_STYLE", "cards", ADMIN);

    let base = Reminder {
        id: 0,
        name: String::new(),
        enabled: true,
        channel_id: "21".into(),
        lines: vec![],
        order: Order::Rotate,
        schedule: Schedule::Every { minutes: 60 },
        active_from: String::new(),
        active_to: String::new(),
        user_id: String::new(),
        user_name: String::new(),
        since: String::new(),
        stop_when_back: false,
        welcome_line: String::new(),
        ends: String::new(),
        last_sent: 0,
        sent_count: 0,
        ..Default::default()
    };
    let zoya = Reminder {
        name: "Where is Zoya?".into(),
        lines: vec![
            "{mention} has been gone for {days} days. The memes channel is not the same.".into(),
            "Day {days} without {name}. Somebody check on her.".into(),
            "{hours} hours and counting. {name}, come back!".into(),
        ],
        channel_id: "23".into(),
        schedule: Schedule::Daily { times: vec!["10:00".into(), "21:30".into()] },
        user_id: "1004".into(),
        user_name: "Zoya".into(),
        since: "2026-09-03T18:00:00+05:30".into(),
        stop_when_back: true,
        welcome_line: "{mention} is BACK. Normal service resumes.".into(),
        last_sent: now - 3 * 3600,
        sent_count: 21,
        ..base.clone()
    };
    let water = Reminder {
        name: "Hydration check".into(),
        lines: vec!["Drink some water, legends. 💧".into(), "Posture check. Shoulders down.".into()],
        order: Order::Random,
        schedule: Schedule::Every { minutes: 120 },
        active_from: "10:00".into(),
        active_to: "23:00".into(),
        enabled: false,
        last_sent: now - 26 * 3600,
        sent_count: 143,
        ..base.clone()
    };
    if super::super::reminders::list().is_empty() {
        super::super::reminders::save(&zoya, 0).unwrap();
        super::super::reminders::save(&water, 0).unwrap();
        let r = super::super::reminders::list()[0].clone();
        super::super::reminders::save(&r, ADMIN).unwrap();

        // Richer posts, with pictures from PANEL_DEMO_MEDIA_DIR when it's set.
        use super::super::reminders::{ImageOrder, Style};
        let mut pics: HashMap<String, String> = HashMap::new();
        if let Ok(dir) = std::env::var("PANEL_DEMO_MEDIA_DIR") {
            let mut files: Vec<_> = std::fs::read_dir(dir).map(|d| d.flatten().map(|e| e.path()).collect()).unwrap_or_default();
            files.sort();
            for path in files {
                let name = path.file_name().unwrap().to_string_lossy().to_string();
                if let Ok(saved) = super::super::media::save(&name, &std::fs::read(&path).unwrap(), ADMIN_TWO) {
                    pics.insert(name, saved.id);
                }
            }
        }
        let pic = |name: &str| pics.get(name).cloned().into_iter().collect::<Vec<_>>();
        let morning = Reminder {
            name: "Good morning".into(),
            channel_id: "21".into(),
            lines: vec![
                "Good morning, legends! ☀️ Happy **{day}**. Got your tea ready?".into(),
                "Good morning! It's {date}. What's the plan for today? ☕".into(),
            ],
            schedule: Schedule::Daily { times: vec!["08:00".into()] },
            images: [pic("good-morning.png"), pic("chai-time.jpg")].concat(),
            image_order: ImageOrder::Rotate,
            reactions: vec!["☀️".into(), "<:mlci_heart:912345678901234004>".into()],
            last_sent: now - 5 * 3600,
            sent_count: 38,
            ..base.clone()
        };
        let cup = Reminder {
            name: "House Cup standings".into(),
            channel_id: "33".into(),
            style: Style::Card,
            title: "🏆 House Cup · {date}".into(),
            colour: "#c28b2c".into(),
            footer: "Points reset on the 1st · /houses for more".into(),
            lines: vec!["{standings}\n\n**{leader}** lead the month. Everyone else, it's not over yet!".into()],
            schedule: Schedule::Daily { times: vec!["22:00".into()] },
            images: pic("house-cup.png"),
            delete_previous: true,
            last_message_id: "1290000000000000001".into(),
            last_sent: now - 20 * 3600,
            sent_count: 12,
            ..base.clone()
        };
        let qotd = Reminder {
            name: "Question of the day".into(),
            channel_id: "22".into(),
            style: Style::Card,
            title: "❓ Question of the day".into(),
            colour: "#e0a43a".into(),
            footer: "Answer below 👇".into(),
            ai_prompt: "A fun, easy question for everyone to answer in chat: this-or-that, food, films, cricket or games. One question only.".into(),
            lines: vec!["Tea or coffee, and why is it tea?".into(), "What's one song you've had on repeat this week?".into()],
            order: Order::Random,
            schedule: Schedule::Daily { times: vec!["18:00".into()] },
            reactions: vec!["👀".into()],
            ai_recent: vec!["Would you rather give up biryani or pani puri forever?".into()],
            last_sent: now - 23 * 3600,
            sent_count: 9,
            ..base.clone()
        };
        let hydrate = Reminder {
            name: "Water break".into(),
            channel_id: "23".into(),
            lines: vec!["💧 {random:Drink some water, friends|Hydration check|Sip sip, hooray} — it's {time}.".into()],
            schedule: Schedule::Every { minutes: 120 },
            active_from: "10:00".into(),
            active_to: "23:00".into(),
            images: [pic("pani-pee-lo.gif"), pic("stretch.webp")].concat(),
            image_order: ImageOrder::Random,
            delete_previous: true,
            last_sent: now - 3600,
            sent_count: 77,
            ..base.clone()
        };
        for r in [&morning, &cup, &qotd, &hydrate] {
            super::super::reminders::save(r, ADMIN).unwrap();
        }
    }

    if super::super::autoreplies::list().is_empty() {
        let rule = |v: Value| serde_json::from_value::<super::super::autoreplies::AutoReply>(v).unwrap();
        let gm = rule(json!({
            "name": "Good morning", "enabled": true, "triggers": ["gm", "good morning", "suprabhat"],
            "match_mode": "whole_word", "channels": ["21", "23"], "replies": ["gm {user} ☀️", "Good morning, {name}! Got your tea ready?"],
            "reactions": ["☀️"], "chance": 60, "cooldown_secs": 300, "hits": 412, "last_hit": now - 2400
        }));
        let bruh = rule(json!({
            "name": "Bruh moment", "enabled": true, "triggers": ["bruh", "bhai kya"], "match_mode": "contains",
            "replies": [], "reactions": ["💀", "<:kekw:912345678901234001>"], "chance": 35, "cooldown_secs": 90,
            "exclude_channels": ["12", "13"], "hits": 1290, "last_hit": now - 300
        }));
        let quiz = rule(json!({
            "name": "When is quiz night", "enabled": false, "triggers": ["^when.*quiz"], "match_mode": "pattern",
            "channels": ["21"], "replies": ["Quiz night is every Friday at 9 PM in #quiz. Bring your A game, {name}."],
            "as_reply": true, "chance": 100, "cooldown_secs": 3600, "hits": 37, "last_hit": now - 5 * 86400
        }));
        for r in [&gm, &bruh, &quiz] {
            super::super::autoreplies::save(r, 0).unwrap();
        }
        let first = super::super::autoreplies::list()[1].clone();
        super::super::autoreplies::save(&first, ADMIN_TWO).unwrap();
        super::super::log_change("agent:silent_read_initiative_chance", Some("0.02"), Some("0.04"), ADMIN).unwrap();
    }

    if super::super::members::list().is_empty() {
        use super::super::members::{MemberNote, Tone};
        let note = |id: u64, name: &str, tone: Tone, notes: &str| MemberNote { tone, notes: notes.into(), ..MemberNote::blank(id, name) };
        super::super::members::save(&note(2012, "Sameer", Tone::Roast, "Loud RCB fan, takes roasts about it well. Never calls him Sam."), ADMIN).unwrap();
        super::super::members::save(&note(2003, "Meera", Tone::Brief, "Prefers short replies without emoji."), ADMIN_TWO).unwrap();
        super::super::members::save(&note(2007, "Zoya", Tone::Gentle, "Going through exams; keep it kind and don't bring up her marks."), ADMIN).unwrap();
    }

    // Special welcomes: Lucky's is seeded by the store (posting in a channel the
    // fake server has); one that has gone out on every join, and one switched off.
    {
        use super::super::welcomes::{self, Mode, Welcome};
        if let Some(mut lucky) = welcomes::list().into_iter().find(|w| w.user_id == LUCKY.to_string() && w.channel_id == "1516492867642593443") {
            lucky.channel_id = "23".into();
            lucky.created_ts = now - 2 * 86_400;
            welcomes::save(&lucky, 0).unwrap();
        }
        if welcomes::list().len() < 3 {
            let dev = Welcome {
                user_id: "1007".into(),
                user_name: "Dev".into(),
                lines: vec![
                    "{mention} is back for the **{n}** time. Lost one fight, left, and came back {hours} hours later 😂".into(),
                    "Look who's back! {mention}, visit number **{n}**. <@1005>, get ready for a rematch.".into(),
                ],
                also_ping: vec!["1005".into()],
                mode: Mode::Every,
                replace_normal: false,
                fired_count: 4,
                last_fired_ts: now - 2 * 86_400 - 3 * 3600,
                last_fired_message_id: "1290000000000000555".into(),
                created_by: ADMIN.to_string(),
                created_ts: now - 40 * 86_400,
                note: "Leaves after every lost fight and is back the next day.".into(),
                ..Default::default()
            };
            let tanvi = Welcome {
                user_id: "1008".into(),
                user_name: "Tanvi".into(),
                channel_id: "21".into(),
                lines: vec!["Tanvi is back from exam jail! 📚➡️🎉 {mention}, <@1004> and <@1006> saved your spot.".into()],
                also_ping: vec!["1004".into(), "1006".into()],
                enabled: false,
                created_by: ADMIN_TWO.to_string(),
                created_ts: now - 6 * 86_400,
                note: "Paused until her exams are over - she said she'd be back in October.".into(),
                ..Default::default()
            };
            welcomes::save(&dev, ADMIN).unwrap();
            welcomes::save(&tanvi, ADMIN_TWO).unwrap();
        }
    }

    if super::super::profiles::get(2012).is_none() {
        use super::super::profiles::{Analysis, Profile, Status};
        let now = chrono::Utc::now().timestamp();
        let profile = |id: u64, name: &str, status: Status, ai: Analysis, edits: Vec<(&str, Value)>| Profile {
            user_id: id.to_string(),
            name: name.into(),
            ai,
            edits: edits.into_iter().map(|(k, v)| (k.to_string(), v)).collect(),
            status,
            stats: json!({}),
            messages_analysed: 212,
            chars_analysed: 11_480,
            window_days: 30,
            generated_ts: now - 5 * 3600,
            generated_by: ADMIN.to_string(),
            model: "openrouter/google/gemini-2.5-flash".into(),
            edited_ts: now - 3600,
            edited_by: ADMIN_TWO.to_string(),
        };
        let sameer = Analysis {
            summary: "Shows up most evenings in #general and #desi-banter, usually with cricket takes, fantasy-league trash talk and quiz-night chatter. Plays Koto and the Friday quiz regularly and jumps into Snitch drops fast. Friendly and quick to reply; starts more jokes than arguments.".into(),
            interests: vec!["Cricket, especially RCB".into(), "Friday quiz nights".into(), "Koto".into(), "Memes".into(), "Arijit Singh songs".into()],
            style: "Short Hinglish messages, often several in a row. Heavy on 💀 and ☕, light on punctuation.".into(),
            games: "Top-10 Gryffindor scorer: quiz and Snitch catches carry most of his points; wins a bit over half his fights.".into(),
            vibe_with_bot: "Asks the bot for standings, Koto hints and to roast friends' fantasy teams; takes jokes back well.".into(),
            suggested_tone: super::super::members::Tone::LightRoast,
            tone_reason: "Enjoys banter and dishes it out himself, but keep it about the game.".into(),
            roast_material: vec!["Needs six tries at Koto on a good day".into(), "Predicts an RCB title every single April".into()],
            avoid: vec!["Exam or work results".into()],
        };
        super::super::profiles::save(
            &profile(2012, "Sameer", Status::Draft, sameer, vec![("avoid", json!(["Exam or work results", "His fantasy team's actual rank"]))]),
            ADMIN,
            "generated",
            &[],
        )
        .unwrap();
        let meera = Analysis {
            summary: "A steady presence in #quiz and #general who mostly answers other people's questions. Rarely starts conversations but is reliable at quiz nights.".into(),
            interests: vec!["Quizzes".into(), "Books".into()],
            style: "Full sentences, no emoji, polite.".into(),
            games: "Quiz points almost every day; rarely fights.".into(),
            vibe_with_bot: "Uses the bot for quiz questions only.".into(),
            suggested_tone: super::super::members::Tone::Brief,
            tone_reason: "Prefers short, straightforward replies.".into(),
            roast_material: vec![],
            avoid: vec![],
        };
        super::super::profiles::save(&profile(2003, "Meera", Status::Reviewed, meera, vec![]), ADMIN_TWO, "reviewed", &[]).unwrap();
    }
    if super::super::members::get(2020).is_none() {
        use super::super::members::{MemberNote, NoteSource, Tone};
        let auto = |id: u64, name: &str, tone: Tone, text: &str| MemberNote {
            tone,
            notes: text.into(),
            use_in_replies: false,
            source: NoteSource::Analysis,
            reviewed: false,
            filled_ts: chrono::Utc::now().timestamp() - 2 * 3600,
            ..MemberNote::blank(id, name)
        };
        let fills = [
            (2020, "Nikhil", Tone::LightRoast, "Late-night regular in #desi-banter and voice; lives for Battle Royale and trash-talks after every win.\nInterests: fantasy cricket, royale, memes\nStyle: Hinglish, quick one-liners, lots of 😂\nPlays: arena and royale most days\nRoast angles: always \"one more round\" at 2 AM\nAvoid: exam results"),
            (2031, "Mehak", Tone::Gentle, "Mostly answers other people's questions in #general and quiz nights; rarely starts threads.\nInterests: books, quizzes\nStyle: full sentences, polite, no emoji\nPlays: quiz most days"),
            (2017, "Yash", Tone::Normal, "Quiz regular who posts the day's Koto score every morning.\nInterests: Koto, quizzes, F1\nPlays: quiz, Koto, the odd Snitch"),
        ];
        for (id, name, tone, text) in fills {
            super::super::members::save(&auto(id, name, tone, text), super::super::members::AUTO_FILL_BY).unwrap();
        }
    }
    if super::super::insights::meta_get("demo_seeded").is_none() {
        use super::super::insights::{self, Interaction, Kind};
        let now = chrono::Utc::now().timestamp();
        let mut seed: u64 = 0xdecaf;
        let mut roll = |n: u64| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) % n.max(1)
        };
        let channels = [21u64, 23, 22, 32, 24, 31];
        let mut rows: Vec<Interaction> = Vec::new();
        let mut id = 5_000_000u64;
        let mut push = |rows: &mut Vec<Interaction>, ts: i64, from: u64, to: u64, channel: u64, kind: Kind, id: &mut u64| {
            *id += 1;
            let source = if ts < now - 6 * 86_400 { "history" } else { "live" };
            rows.push(Interaction { ts, channel_id: channel, from_user: from, to_user: to, message_id: *id, replied_message_id: None, kind, source });
        };
        // Close pairs, with how often they talk and the channel they favour.
        let duos: [(u64, u64, u64, usize); 8] = [
            (2012, 2010, 23, 26), (2004, 2016, 21, 18), (2003, 2017, 32, 14), (2001, 2023, 21, 12),
            (2020, 2008, 31, 11), (2030, 2005, 22, 9), (2007, 2034, 24, 8), (2011, 2027, 23, 7),
        ];
        for day in 0..30i64 {
            for (a, b, ch, weight) in duos {
                let sessions = roll((weight / 9 + 2) as u64) as usize;
                for _ in 0..sessions {
                    let start = now - day * 86_400 - roll(80_000) as i64;
                    let len = 1 + roll(if a == 2012 { 11 } else { 6 }) as usize;
                    let (mut from, mut to) = if roll(2) == 0 { (a, b) } else { (b, a) };
                    let mut ts = start;
                    for _ in 0..len {
                        push(&mut rows, ts, from, to, ch, Kind::Reply, &mut id);
                        std::mem::swap(&mut from, &mut to);
                        ts += 30 + roll(400) as i64;
                    }
                }
            }
            // General chatter: anyone replying to anyone.
            for _ in 0..(40 + roll(30)) {
                let from = 2000 + roll(43);
                let to = 2000 + roll(43);
                if from != to {
                    let kind = if roll(5) == 0 { Kind::Mention } else { Kind::Reply };
                    push(&mut rows, now - day * 86_400 - roll(86_000) as i64, from, to, channels[roll(6) as usize], kind, &mut id);
                }
            }
            // Dev keeps replying to Zoya; she rarely answers.
            for _ in 0..(2 + roll(3)) {
                push(&mut rows, now - day * 86_400 - roll(80_000) as i64, 2010, 2007, 21, Kind::Reply, &mut id);
            }
            // Everyone pings Om.
            for _ in 0..roll(4) {
                push(&mut rows, now - day * 86_400 - roll(80_000) as i64, 2000 + roll(43), 2036, channels[roll(3) as usize], Kind::Mention, &mut id);
            }
        }
        // The month's great back-and-forth: Sunday night in #desi-banter.
        let sunday = now - 2 * 86_400 - 2 * 3_600;
        for i in 0..23 {
            let (from, to) = if i % 2 == 0 { (2012, 2010) } else { (2010, 2012) };
            push(&mut rows, sunday + i * 95, from, to, 23, Kind::Reply, &mut id);
        }
        // A new friendship this week.
        for i in 0..9 {
            let (from, to) = if i % 2 == 0 { (2041, 2019) } else { (2019, 2041) };
            push(&mut rows, now - 3 * 86_400 + i * 200, from, to, 24, Kind::Reply, &mut id);
        }
        rows.retain(|r| r.from_user != r.to_user && !(r.from_user == 2007 && r.to_user == 2010));
        insights::insert(&rows).unwrap();
        insights::meta_set("backfill_done", &(now - 6 * 86_400).to_string());
        insights::meta_set("demo_seeded", "1");
    }
    MODEL_DELAY_MS.store(2500, std::sync::atomic::Ordering::SeqCst);

    // Spread today's changes over the last few hours.
    DB.get()
        .unwrap()
        .lock()
        .execute(
            "UPDATE audit SET ts = ?1 - ((SELECT MAX(id) FROM audit) - id + 1) * 1500 WHERE ts >= ?2",
            rusqlite::params![now, now - 60],
        )
        .unwrap();


    // Chocolate Frogs: the real riddle bank, Luna's picture, three days of drops.
    {
        use super::super::super::frog_store::{self as store, Submit};
        let db = store::db().unwrap();
        let mut conn = db.lock();
        if store::meta_get(&conn, "demo_seeded").is_none() {
            let bank = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("riddlebank/ai");
            store::import_riddles(&mut conn, &bank).unwrap();
            // The owner's card pictures, as they would sit in {workspace}/frogcards.
            if let Ok(dir) = std::env::var("PANEL_DEMO_FROGCARDS") {
                let into = STORE.get().unwrap().path().join("frogcards");
                std::fs::create_dir_all(&into).unwrap();
                for entry in std::fs::read_dir(dir).unwrap().flatten() {
                    let _ = std::fs::copy(entry.path(), into.join(entry.file_name()));
                }
            }
            store::update_wizard(&conn, 6, "Nicolas Flamel", store::Rarity::Uncommon, "", false).unwrap();
            let mut seed: u64 = 0xf0_9f_90_b8;
            let mut roll = || {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                (seed >> 11) as f64 / (1u64 << 53) as f64
            };
            let channels = [21u64, 21, 23, 22, 21, 23];
            for i in 0..34i64 {
                let at = now - (34 - i) * 2 * 3600 - (roll() * 1800.0) as i64;
                let wizard = store::pick_wizard(&conn, roll(), roll()).unwrap();
                let riddle = store::pick_riddle(&conn, wizard.rarity.difficulty(), roll()).unwrap();
                let channel = channels[(roll() * channels.len() as f64) as usize % channels.len()];
                let by = (i % 11 == 5).then_some(ADMIN);
                let d = store::start_drop(&conn, channel, &wizard, &riddle, at, by).unwrap();
                store::mark_open(&conn, d.id, 1_290_000_000_000_000_000 + d.id as u64, at, 300).unwrap();
                if roll() < 0.8 {
                    let who = if i % 4 == 0 { 2012 } else { 2000 + (roll() * 30.0) as u64 };
                    let name = ROSTER[(who - 2000) as usize];
                    if roll() < 0.5 {
                        let _ = store::submit(&mut conn, d.id, who + 1, "x", "definitely not it", at + 20);
                    }
                    let typed = riddle.answers[(roll() * riddle.answers.len() as f64) as usize % riddle.answers.len()].clone();
                    let res = store::submit(&mut conn, d.id, who, name, &typed, at + 12 + (roll() * 200.0) as i64).unwrap();
                    assert!(matches!(res, Submit::Won(_)), "{res:?}");
                } else {
                    store::escape(&conn, d.id).unwrap();
                }
                store::mark_finished(&conn, d.id).unwrap();
            }
            // One frog in chat right now.
            let wizard = store::wizard(&conn, 10).unwrap();
            let riddle = store::pick_riddle(&conn, "hard", 0.3).unwrap();
            let d = store::start_drop(&conn, 23, &wizard, &riddle, now - 70, None).unwrap();
            store::mark_open(&conn, d.id, 1_290_000_000_000_009_999, now - 70, 300).unwrap();
            store::set_retired(&conn, "wordplay-017", true).unwrap();
            // Earned cards: three mornings of tops and two royales.
            use super::super::super::frog_store::AwardFor;
            let acts = ["chat", "voice", "quiz", "koto", "wordle", "arena", "snitch", "frog"];
            for back in 1..=3i64 {
                let day = super::super::super::points::ist_day(now - back * 86_400);
                for (i, act) in acts.iter().enumerate() {
                    if (back as usize + i) % 5 == 4 {
                        continue;
                    }
                    let who = 2000 + ((back as u64 * 7 + i as u64 * 5) % 30);
                    let what = AwardFor { kind: "daily_top", day: day.clone(), activity: act.to_string(), total: 3 + ((i as i64 * 7 + back) % 11), ..Default::default() };
                    store::award_card(&mut conn, &format!("frogtop:{}:{}", day, act), who, &format!("daily_top:{}", act), &what, (roll(), roll()), now - back * 86_400 + 10 * 3600 + 86_400).unwrap();
                }
            }
            for (battle, champ, runner) in [(now - 30 * 3600, 2012u64, 2004u64), (now - 3 * 3600, 2007, 2012)] {
                for (role, user) in [("champion", champ), ("runner_up", runner)] {
                    let what = AwardFor { kind: "royale", battle_id: Some(battle), role: role.into(), ..Default::default() };
                    store::award_card(&mut conn, &format!("frogroyale:{}:{}", battle, role), user, &format!("royale_{}", role), &what, (roll(), roll()), battle).unwrap();
                }
            }
            // Trades in every state.
            use super::super::super::frog_trade as trade;
            let first = |user: u64, conn: &rusqlite::Connection| store::cards_of(conn, user).into_iter().map(|c| c.serial).collect::<Vec<_>>();
            let sameer = first(2012, &conn);
            let aarav = first(2000, &conn);
            let zoya = first(2007, &conn);
            let name = |u: u64| ROSTER[(u - 2000) as usize];
            if sameer.len() >= 3 && !zoya.is_empty() {
                let done = trade::create(&mut conn, (2012, name(2012)), (2007, name(2007)), Some(900), 21, &sameer[..2], &zoya[..1], now - 20 * 3600, 86_400).unwrap();
                trade::set_message(&conn, done.id, 1_290_000_000_000_100_001).unwrap();
                trade::accept(&mut conn, done.id, now - 19 * 3600).unwrap();
                let (z, s1) = (first(2007, &conn), first(2012, &conn));
                let open = trade::create(&mut conn, (2007, name(2007)), (2012, name(2012)), Some(900), 23, &z[..1], &s1[..1], now - 2 * 3600, 86_400).unwrap();
                trade::set_message(&conn, open.id, 1_290_000_000_000_100_002).unwrap();
            }
            let sameer_now = first(2012, &conn);
            if let (Some(a), Some(s2)) = (aarav.first(), sameer_now.last()) {
                let declined = trade::create(&mut conn, (2000, name(2000)), (2012, name(2012)), Some(900), 21, &[*a], &[*s2], now - 9 * 3600, 86_400).unwrap();
                trade::close(&conn, declined.id, "declined", Some(2012), now - 8 * 3600).unwrap();
                let gift = trade::create(&mut conn, (2000, name(2000)), (2004, name(2004)), Some(900), 22, &[*a], &[], now - 50 * 3600, 86_400).unwrap();
                trade::close(&conn, gift.id, "expired", None, now - 26 * 3600).unwrap();
            }
            // One full set sold by Siddharth.
            let seller = 2026u64;
            let in_play: Vec<i64> = store::wizards(&conn).into_iter().filter(|w| w.enabled).map(|w| w.id).collect();
            for w in in_play {
                if store::cards_of(&conn, seller).iter().any(|c| c.wizard_id == w) {
                    continue;
                }
                let what = AwardFor { kind: "royale", battle_id: Some(1), role: format!("demo-{w}"), ..Default::default() };
                store::award_card(&mut conn, &format!("demo-sale-{w}"), seller, "royale_champion", &what, (0.0, 0.0), now - 7 * 3600).unwrap();
                conn.execute(
                    "UPDATE cards SET edition = (SELECT COALESCE(MAX(edition), 0) + 1 FROM cards WHERE wizard_id = ?1), wizard_id = ?1 WHERE serial = (SELECT MAX(serial) FROM cards)",
                    rusqlite::params![w],
                )
                .unwrap();
                conn.execute("DELETE FROM awards WHERE key = ?1", rusqlite::params![format!("demo-sale-{w}")]).unwrap();
            }
            let plan: Vec<i64> = store::sale_plan(&conn, seller).unwrap().iter().map(|c| c.serial).collect();
            store::sell_set(&mut conn, seller, &plan, 35, now - 6 * 3600).unwrap().unwrap();
            store::meta_set(&conn, "demo_seeded", "1").unwrap();
        }
    }

    // A Letter Duel game part-played, so its private board page can be opened
    // and tapped about on. The link is printed below with the panel's.
    let duel_link = {
        use super::super::super::{duel_rules as dr, duel_store as ds};
        let db = ds::db().expect("duel store");
        let conn = db.lock();
        let seats = [
            (ADMIN, "ravenclaw".to_string(), "QUARTZ?".to_string()),
            (MEMBER, "gryffindor".to_string(), "ANTEDIR".to_string()),
        ];
        let game = ds::start_game(&conn, 21, &seats, &dr::empty_board(), &"E".repeat(40), 900, now, "2026-09-17")
            .expect("a duel");
        ds::token_for(&conn, game.id, ADMIN, now, || rand::random::<f64>())
            .map(|token| format!("http://127.0.0.1:8799/duel/{}/{}", game.id, token))
            .unwrap_or_default()
    };

    let session = session_for(ADMIN);
    let signed_in = demo_panel().layer(axum::middleware::map_request(move |mut req: axum::extract::Request| {
        let session = session.clone();
        async move {
            if !req.headers().contains_key("cookie") {
                req.headers_mut().insert("cookie", format!("mlci_panel={}", session).parse().unwrap());
            }
            req
        }
    }));
    let signed_in = signed_in.layer(axum::middleware::from_fn(ui_from_disk));
    let signed_out = demo_panel().layer(axum::middleware::from_fn(ui_from_disk));
    let secs: u64 = std::env::var("PANEL_DEMO_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(300);
    let a = tokio::net::TcpListener::bind("127.0.0.1:8799").await.unwrap();
    let b = tokio::net::TcpListener::bind("127.0.0.1:8798").await.unwrap();
    println!("demo panel: http://127.0.0.1:8799 (signed in), http://127.0.0.1:8798 (signed out) for {secs}s");
    println!("letter duel board: {duel_link}");
    match super::housecup::token() {
        Some(token) => println!("house cup scoreboard: http://127.0.0.1:8798/housecup/{}", token),
        None => println!("house cup scoreboard: the house store isn't open"),
    }
    let serve_a = axum::serve(a, signed_in.into_make_service_with_connect_info::<SocketAddr>());
    let serve_b = axum::serve(b, signed_out.into_make_service_with_connect_info::<SocketAddr>());
    tokio::select! {
        _ = async { serve_a.await } => {}
        _ = async { serve_b.await } => {}
        _ = tokio::time::sleep(std::time::Duration::from_secs(secs)) => {}
    }
}

// --- the public sudoku page -----------------------------------------------------------

/// The puzzles `store()` put in, newest first.
fn puzzles() -> Vec<super::super::super::sudoku_store::Row> {
    store();
    let db = super::super::super::sudoku_store::db().expect("sudoku store");
    let conn = db.lock();
    super::super::super::sudoku_store::recent(&conn, 10)
}

async fn fetch(app: &Router, path: &str) -> (StatusCode, String, axum::http::HeaderMap) {
    let req = Request::builder().method("GET").uri(path).body(Body::empty()).unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let bytes = axum::body::to_bytes(res.into_body(), 10 << 20).await.unwrap();
    (status, String::from_utf8_lossy(&bytes).to_string(), headers)
}

#[tokio::test]
async fn the_sudoku_page_is_open_to_anyone_and_shows_the_right_puzzle() {
    super::sudoku::forget_all();
    let app = panel();
    let puzzle = puzzles().into_iter().next().expect("a puzzle");
    let (status, html, headers) = fetch(&app, &format!("/sudoku/{}", puzzle.id)).await;
    assert_eq!(status, StatusCode::OK, "the page must need no sign-in at all");
    assert_eq!(headers.get("content-type").unwrap(), "text/html; charset=utf-8");
    assert!(headers.get("set-cookie").is_none(), "the page must not set a cookie");
    let givens = super::super::super::sudoku_gen::grid_to_str(&puzzle.givens);
    assert!(html.contains(&givens), "the page is not showing this puzzle's squares");
    assert!(html.contains(&format!("Sudoku #{}", puzzle.id)));
    // The answer is nowhere on it, in any shape.
    let answer = super::super::super::sudoku_gen::grid_to_str(&puzzle.solution);
    assert!(!html.contains(&answer), "the answer is on the page");
    for start in 0..50 {
        let piece: String = answer.chars().skip(start).take(20).collect();
        assert!(!html.contains(&piece), "a piece of the answer is on the page");
    }
    // Its two files are public too, and carry no puzzle of their own.
    let (status, js, headers) = fetch(&app, "/sudoku/app.js").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers.get("content-type").unwrap(), "text/javascript; charset=utf-8");
    assert!(js.contains("sudokuCode"));
    let (status, css, _) = fetch(&app, "/sudoku/app.css").await;
    assert_eq!(status, StatusCode::OK);
    assert!(css.contains(".board"));
    // A number that is nobody's puzzle.
    let (status, html, _) = fetch(&app, "/sudoku/999999").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(html.contains("No puzzle"));
}

#[tokio::test]
async fn the_public_page_does_not_open_the_rest_of_the_panel() {
    super::sudoku::forget_all();
    let app = panel();
    // Everything else still needs a session, sudoku page or no sudoku page.
    for path in ["/api/me", "/api/status", "/api/catalog", "/api/houses/scorers"] {
        let (status, _, _) = call(&app, "GET", path, None, None, false).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}");
    }
    // And the page lives outside /api: there is no sudoku endpoint in there to find.
    let (status, body, _) = call(&app, "GET", "/api/sudoku/1", None, None, false).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], "No such endpoint.");
}

#[tokio::test]
async fn hammering_the_sudoku_page_is_slowed_down() {
    super::sudoku::forget_all();
    let app = panel();
    let puzzle = puzzles().into_iter().next().expect("a puzzle");
    let path = format!("/sudoku/{}", puzzle.id);
    let mut refused = false;
    for _ in 0..(super::sudoku::PER_MINUTE + 5) {
        let req = Request::builder().method("GET").uri(path.clone()).header("x-forwarded-for", "198.51.100.7").body(Body::empty()).unwrap();
        if app.clone().oneshot(req).await.unwrap().status() == StatusCode::TOO_MANY_REQUESTS {
            refused = true;
        }
    }
    assert!(refused, "the page can be hammered");
    // Someone else is unaffected.
    let req = Request::builder().method("GET").uri(path).header("x-forwarded-for", "198.51.100.8").body(Body::empty()).unwrap();
    assert_eq!(app.clone().oneshot(req).await.unwrap().status(), StatusCode::OK);
    super::sudoku::forget_all();
}

// --- the public House Cup page --------------------------------------------------------

/// Every id the fake server has, so a test can prove none of them is on the page.
fn every_fake_id() -> Vec<u64> {
    let mut ids: Vec<u64> = PEOPLE.iter().map(|p| p.0).collect();
    ids.extend(OUTSIDERS.iter().map(|p| p.0));
    ids.extend((0..ROSTER.len() as u64).map(|i| 2000 + i));
    ids
}

/// Every `path.to.key` in a document, so the whole shape can be pinned down.
fn key_paths(value: &Value, at: &str, out: &mut std::collections::BTreeSet<String>) {
    match value {
        Value::Object(map) => {
            for (key, inner) in map {
                let path = if at.is_empty() { key.clone() } else { format!("{}.{}", at, key) };
                out.insert(path.clone());
                key_paths(inner, &path, out);
            }
        }
        Value::Array(items) => {
            for item in items {
                key_paths(item, &format!("{}[]", at), out);
            }
        }
        _ => {}
    }
}

fn walk(value: &Value, at: &str, on: &mut impl FnMut(&str, &Value)) {
    on(at, value);
    match value {
        Value::Object(map) => {
            for (key, inner) in map {
                walk(inner, &format!("{}.{}", at, key), on);
            }
        }
        Value::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                walk(item, &format!("{}[{}]", at, i), on);
            }
        }
        _ => {}
    }
}

/// The scoreboard's cache is one thing shared by the whole binary, so the tests
/// that count how often it is filled take it in turns.
static SCOREBOARD: std::sync::LazyLock<tokio::sync::Mutex<()>> = std::sync::LazyLock::new(|| tokio::sync::Mutex::new(()));

async fn scoreboard_state(app: &Router) -> Value {
    let token = super::housecup::token().expect("the page has an address");
    let (status, body, headers) = fetch(app, &format!("/housecup/{}/state", token)).await;
    assert_eq!(status, StatusCode::OK, "the state must be served to anyone with the link: {}", body);
    assert_eq!(headers.get("content-type").unwrap(), "application/json");
    assert!(headers.get("set-cookie").is_none(), "the state must not set a cookie");
    serde_json::from_str(&body).expect("json")
}

#[tokio::test]
async fn the_house_cup_page_needs_no_sign_in_and_only_opens_on_its_own_token() {
    let app = panel();
    let token = super::housecup::token().expect("the page has an address");
    assert!(token.len() >= 24, "the address must not be guessable: {}", token);
    assert_eq!(super::housecup::token().as_deref(), Some(token.as_str()), "the address must not change under a reader");

    let (status, html, headers) = fetch(&app, &format!("/housecup/{}", token)).await;
    assert_eq!(status, StatusCode::OK, "the page must need no sign-in at all");
    assert_eq!(headers.get("content-type").unwrap(), "text/html; charset=utf-8");
    assert!(headers.get("set-cookie").is_none(), "the page must not set a cookie");
    assert!(html.contains("House Cup") && html.contains("/assets/housecup.js"));
    // Its two files are public too.
    for (path, kind, wanted) in [
        ("/assets/housecup.css", "text/css; charset=utf-8", ".stand"),
        ("/assets/housecup.js", "text/javascript; charset=utf-8", "housecup"),
    ] {
        let (status, body, headers) = fetch(&app, path).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        assert_eq!(headers.get("content-type").unwrap(), kind);
        assert!(body.contains(wanted), "{path}");
    }

    // A guess, a near miss and the bare address all get the same nothing.
    for path in ["/housecup", "/housecup/scoreboard", &format!("/housecup/{}x", token), &format!("/housecup/{}/state", "a".repeat(32))] {
        let (status, body, _) = fetch(&app, path).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path} must not open the scoreboard");
        assert!(!body.contains("Gryffindor"), "{path} gave away the standings");
    }
    // And the page lives outside /api, where the rest of the panel still needs a session.
    let (status, body, _) = call(&app, "GET", "/api/housecup", None, None, false).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], "No such endpoint.");
}

#[tokio::test]
async fn the_house_cup_state_says_what_the_page_draws_and_in_what_order() {
    let _alone = SCOREBOARD.lock().await;
    let app = panel();
    let state = scoreboard_state(&app).await;

    let mut paths = std::collections::BTreeSet::new();
    key_paths(&state, "", &mut paths);
    let expected: std::collections::BTreeSet<String> = [
        "generated",
        "month",
        "month.since",
        "month.label",
        "now",
        "types",
        "types[].name",
        "types[].rarity",
        "types[].rarity_name",
        "types[].emoji",
        "houses",
        "houses[].key",
        "houses[].name",
        "houses[].crest",
        "houses[].colour",
        "houses[].secondary",
        "houses[].total",
        "houses[].rank",
        "houses[].gap",
        "houses[].share",
        "houses[].top",
        "houses[].top[].name",
        "houses[].top[].points",
        "houses[].top[].who",
        "houses[].cards",
        "houses[].missing",
        "houses[].held",
        "houses[].held[].name",
        "houses[].held[].rarity",
        "houses[].held[].emoji",
        "houses[].held[].held",
        "houses[].collectors",
        "houses[].collectors[].name",
        "houses[].collectors[].cards",
        "houses[].collectors[].types",
        "houses[].collectors[].full_set",
        "houses[].collectors[].who",
        "houses[].more_collectors",
        "houses[].full_sets",
        "members",
        "members[].who",
        "members[].name",
        "members[].house",
        "members[].points",
        "members[].place",
        "members[].held",
        "members[].types",
        "members[].full_set",
        "members[].cards",
        "members[].cards[].name",
        "members[].cards[].rarity",
        "members[].cards[].rarity_name",
        "members[].cards[].emoji",
        "members[].cards[].serials",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    assert_eq!(paths, expected, "the state's shape changed; the page and this list have to agree");

    // The month is the one the ledger counts, and it is said in words.
    let since = state["month"]["since"].as_i64().unwrap();
    assert_eq!(since, super::super::super::points::month_start(state["now"].as_i64().unwrap()));
    assert!(super::super::super::points::ist_day(since).ends_with("-01"), "the month starts on the 1st, India time");
    assert!(state["month"]["label"].as_str().unwrap().contains(char::is_numeric));

    let houses = state["houses"].as_array().unwrap();
    assert_eq!(houses.len(), 4);
    let totals: Vec<i64> = houses.iter().map(|h| h["total"].as_i64().unwrap()).collect();
    assert!(totals.windows(2).all(|w| w[0] >= w[1]), "houses come most points first: {:?}", totals);
    assert_eq!(houses[0]["rank"], 1);
    assert_eq!(houses[0]["gap"], 0, "the leader is no distance behind itself");
    assert_eq!(houses[0]["share"], 1.0);
    let types = state["types"].as_array().unwrap().len();
    assert_eq!(types, 10, "the ten cards in play");

    let mut sets_found = 0;
    for house in houses {
        let top = house["top"].as_array().unwrap();
        assert!(top.len() <= 10, "a house lists ten names at most");
        let points: Vec<i64> = top.iter().map(|s| s["points"].as_i64().unwrap()).collect();
        assert!(points.windows(2).all(|w| w[0] >= w[1]), "scorers are ranked: {:?}", points);
        assert!(top.iter().all(|s| !s["name"].as_str().unwrap().is_empty()));
        assert!(house["gap"].as_i64().unwrap() >= 0);

        let held = house["held"].as_array().unwrap();
        assert_eq!(held.len(), types, "every card in play has a place, held or not");
        let counted: i64 = held.iter().map(|c| c["held"].as_i64().unwrap()).sum();
        assert!(counted <= house["cards"].as_i64().unwrap(), "a house cannot hold more of a card than it has cards");
        assert_eq!(
            house["missing"].as_i64().unwrap(),
            held.iter().filter(|c| c["held"] == 0).count() as i64,
            "what the house lacks is counted, so the page can show it as missing"
        );

        let collectors = house["collectors"].as_array().unwrap();
        let counts: Vec<i64> = collectors.iter().map(|c| c["cards"].as_i64().unwrap()).collect();
        assert!(counts.windows(2).all(|w| w[0] >= w[1]), "collectors come best first: {:?}", counts);
        for c in collectors {
            assert!(c["types"].as_i64().unwrap() <= types as i64);
            assert_eq!(c["full_set"], c["types"].as_i64().unwrap() == types as i64, "a full set is all ten and nothing less");
            if c["full_set"] == true {
                sets_found += 1;
            }
        }
        assert_eq!(house["full_sets"].as_i64().unwrap(), collectors.iter().filter(|c| c["full_set"] == true).count() as i64);
    }
    assert_eq!(sets_found, 1, "Aarav holds all ten and should be the one marked");
}

#[tokio::test]
async fn the_house_cup_page_never_says_who_anyone_is_beyond_their_name() {
    let _alone = SCOREBOARD.lock().await;
    let app = panel();
    let state = scoreboard_state(&app).await;
    let ids = every_fake_id();

    // The only numbers on the page are points, counts and the clock. Any other
    // number holding a member's id would be an id in disguise - and a brand new
    // field to hide one in would fail the shape test above first.
    let counted = [
        "total", "points", "cards", "types", "held", "gap", "rank", "missing", "more_collectors", "full_sets", "since",
        "generated", "now", "share",
    ];
    walk(&state, "", &mut |at, value| match value {
        Value::Number(n) => {
            let leaf = at.rsplit('.').next().unwrap_or("").trim_end_matches(|c: char| c == ']' || c.is_ascii_digit());
            let leaf = leaf.trim_end_matches('[');
            if let Some(n) = n.as_u64() {
                assert!(counted.contains(&leaf) || !ids.contains(&n), "{} is a member's id and it is at {}", n, at);
            }
        }
        Value::String(s) => {
            // A name is a name: never an id on its own, never a mention, never a
            // long run of digits that could be one.
            assert!(!s.contains("<@"), "{} is a Discord mention, which carries an id", at);
            assert!(
                !ids.iter().any(|id| *s == id.to_string()),
                "{} is a member's id written as text, at {}",
                s,
                at
            );
            assert!(
                s.len() < 15 || !s.chars().all(|c| c.is_ascii_digit()),
                "{} looks like an id, at {}",
                s,
                at
            );
        }
        _ => {}
    });

    // Nor anything else a member might mind: no ids, no joins, no message counts.
    let mut paths = std::collections::BTreeSet::new();
    key_paths(&state, "", &mut paths);
    for banned in ["id", "user", "user_id", "wizard_id", "avatar", "username", "joined", "messages", "seen"] {
        assert!(
            !paths.iter().any(|p| p.split(['.', '[']).any(|part| part == banned)),
            "the page must not carry {}: {:?}",
            banned,
            paths
        );
    }
    // The names that ARE there are display names the bot already uses in public.
    let first = state["houses"][0]["top"][0]["name"].as_str().unwrap_or("");
    assert!(ROSTER.contains(&first) || first == "A member", "unexpected name on the page: {}", first);

    // The handle a click sends back is the one thing on the page that stands for
    // a member, so it gets looked at twice: it must be short, opaque, one per
    // member, and nothing an id can be read out of.
    let members = state["members"].as_array().expect("the members block");
    assert!(!members.is_empty(), "the page names people, so it must carry them");
    let mut handles = std::collections::BTreeSet::new();
    for m in members {
        let who = m["who"].as_str().expect("every member has a handle");
        assert!(who.len() <= 12 && who.starts_with('m'), "a handle is a short opaque token: {}", who);
        assert!(who[1..].chars().all(|c| c.is_ascii_hexdigit() || c == '-'), "a handle carries nothing but hex: {}", who);
        for id in &ids {
            // Not the id, not the id in hex, not the low half of it either.
            //
            // The substring check only means anything for an id of a real
            // length: a Discord id is seventeen digits or more, and eight hex
            // characters cannot hold one. The fixtures here use toy ids like
            // 1007, which turn up inside random hex by chance - that is the
            // test being wrong, not the handle leaking.
            if id.to_string().len() >= 10 {
                assert!(!who.contains(&id.to_string()), "{} has an id in it", who);
            }
            assert_ne!(&who[1..], format!("{:x}", id), "{} is an id in hex", who);
            assert_ne!(&who[1..], format!("{:x}", *id as u32), "{} is half an id in hex", who);
        }
        assert!(handles.insert(who.to_string()), "two members share the handle {}", who);
        // And a member's cards say what they are, never who caught them.
        for card in m["cards"].as_array().unwrap() {
            let serials = card["serials"].as_array().unwrap();
            assert!(!serials.is_empty(), "a card with no copies is not a card they hold");
            assert!(serials.iter().all(|s| !ids.contains(&s.as_u64().unwrap_or(0))), "a serial is standing in for an id");
        }
    }

    // Every name the page draws points at one of them, and at nobody else.
    for house in state["houses"].as_array().unwrap() {
        for row in house["top"].as_array().unwrap().iter().chain(house["collectors"].as_array().unwrap()) {
            let who = row["who"].as_str().unwrap_or("");
            assert!(handles.contains(who), "{} is a name with nothing behind it", row["name"]);
        }
    }
}

#[tokio::test]
async fn a_name_on_the_scoreboard_opens_that_members_own_cards() {
    let _alone = SCOREBOARD.lock().await;
    let app = panel();
    let state = scoreboard_state(&app).await;
    let types = state["types"].as_array().unwrap();
    let order: Vec<&str> = types.iter().map(|t| t["name"].as_str().unwrap()).collect();
    let members = state["members"].as_array().unwrap();
    let find = |who: &str| members.iter().find(|m| m["who"] == who).expect("the handle names a member");

    // Nobody is carried who isn't named, and everybody named is carried.
    let mut named = std::collections::BTreeSet::new();
    for house in state["houses"].as_array().unwrap() {
        for row in house["top"].as_array().unwrap().iter().chain(house["collectors"].as_array().unwrap()) {
            named.insert(row["who"].as_str().unwrap().to_string());
            // The name beside the handle is the same name in both places.
            assert_eq!(find(row["who"].as_str().unwrap())["name"], row["name"]);
        }
    }
    assert_eq!(named.len(), members.len(), "the page sends the members it names and no more");
    assert!(members.len() < 100, "this is tens of people, not the roster: {}", members.len());

    let mut with_cards = 0;
    let mut empty = 0;
    let mut sets = 0;
    for m in members {
        let house = state["houses"]
            .as_array()
            .unwrap()
            .iter()
            .find(|h| h["key"] == m["house"])
            .expect("a member belongs to a house the page draws");
        let cards = m["cards"].as_array().unwrap();
        // The member's cards come in the same order as the house's grid above.
        let mine: Vec<&str> = cards.iter().map(|c| c["name"].as_str().unwrap()).collect();
        let wanted: Vec<&str> = order.iter().copied().filter(|n| mine.contains(n)).collect();
        assert_eq!(mine, wanted, "a member's cards follow the order the rest of the page uses");
        let copies: i64 = cards.iter().map(|c| c["serials"].as_array().unwrap().len() as i64).sum();
        assert_eq!(copies, m["held"].as_i64().unwrap(), "every card they hold is on show, duplicates and all");
        assert_eq!(cards.len() as i64, m["types"].as_i64().unwrap());
        assert_eq!(m["full_set"], cards.len() == types.len(), "all ten kinds, and nothing less, is a set");
        if m["full_set"] == true {
            sets += 1;
        }
        if cards.is_empty() {
            empty += 1;
            assert_eq!(m["held"], 0, "a member with no cards holds none of anything");
        } else {
            with_cards += 1;
        }
        // Their standing is the one the house's own list gives them.
        let place = m["place"].as_i64().unwrap();
        let points = m["points"].as_i64().unwrap();
        assert_eq!(place == 0, points == 0, "a place and some points go together");
        if let Some(row) = house["top"].as_array().unwrap().iter().find(|r| r["who"] == m["who"]) {
            assert_eq!(row["points"], m["points"], "the points in the panel are the points in the list");
            assert!((1..=10).contains(&place), "a top-ten scorer is placed in the top ten: {}", place);
        }
        if let Some(row) = house["collectors"].as_array().unwrap().iter().find(|r| r["who"] == m["who"]) {
            assert_eq!(row["cards"], m["held"], "the cards in the panel are the cards in the list");
            assert_eq!(row["types"], m["types"]);
            assert_eq!(row["full_set"], m["full_set"]);
        }
    }
    assert!(with_cards > 0 && empty > 0, "the fake server has both kinds of member: {} with, {} without", with_cards, empty);
    assert_eq!(sets, 1, "Aarav holds all ten, and his panel should be the one marked");

    // Aarav's own panel: all ten kinds, each with the serial of every copy.
    let aarav = members.iter().find(|m| m["name"] == "Aarav").expect("Aarav is named on the page");
    assert_eq!(aarav["cards"].as_array().unwrap().len(), 10);
    assert!(aarav["full_set"] == true && aarav["place"].as_i64().unwrap() >= 1);
    for card in aarav["cards"].as_array().unwrap() {
        let serials: Vec<i64> = card["serials"].as_array().unwrap().iter().map(|s| s.as_i64().unwrap()).collect();
        assert!(serials.windows(2).all(|w| w[0] < w[1]), "serials come lowest first and never twice: {:?}", serials);
        assert!(card["rarity_name"].as_str().unwrap().len() > 2 && !card["emoji"].as_str().unwrap().is_empty());
    }

    // A duplicate is one card with two serials under it, not two cards.
    let doubled = members
        .iter()
        .find(|m| m["cards"].as_array().unwrap().iter().any(|c| c["serials"].as_array().unwrap().len() > 1))
        .expect("somebody on the fake server holds two of something");
    let card = doubled["cards"].as_array().unwrap().iter().find(|c| c["serials"].as_array().unwrap().len() > 1).unwrap();
    assert!(
        doubled["cards"].as_array().unwrap().iter().filter(|c| c["name"] == card["name"]).count() == 1,
        "a card a member holds twice is listed once, with both serials"
    );
    assert!(doubled["held"].as_i64().unwrap() > doubled["types"].as_i64().unwrap(), "more cards than kinds");
}

#[test]
fn two_members_the_page_draws_alike_still_open_their_own_panels() {
    // Two members the bot's cache cannot name are both drawn as "A member", so
    // the name is no way to tell them apart: the handle has to be, and each
    // panel has to hold that member's own cards.
    let panel = fake_panel();
    let types = {
        let frog = fake_cards().lock();
        super::housecup::types_in_play(&frog)
    };
    let (first, second) = (9_100_000_000_000_000_001u64, 9_100_000_000_000_000_002u64);
    let ledger = rusqlite::Connection::open_in_memory().unwrap();
    ledger.execute_batch(super::super::super::points::SCHEMA).unwrap();
    ledger
        .execute_batch(
            "CREATE TABLE members (user_id INTEGER PRIMARY KEY, house TEXT NOT NULL, sorted_by TEXT NOT NULL DEFAULT 'hat', ts INTEGER NOT NULL DEFAULT 0);",
        )
        .unwrap();
    let now = chrono::Utc::now().timestamp();
    for (i, user) in [first, second].into_iter().enumerate() {
        ledger
            .execute("INSERT INTO members (user_id, house) VALUES (?1, 'gryffindor')", rusqlite::params![user as i64])
            .unwrap();
        ledger
            .execute(
                "INSERT INTO ledger (user_id, house, source, points, reason, day, ts) VALUES (?1, 'gryffindor', 'quiz', ?2, '', ?3, ?4)",
                rusqlite::params![user as i64, 20 - i as i64, super::super::super::points::ist_day(now), now],
            )
            .unwrap();
    }
    // The first holds two cards, the second exactly one.
    let held = vec![
        super::housecup::Held { user: first, wizard: types[0].wizard_id, serial: 11 },
        super::housecup::Held { user: first, wizard: types[3].wizard_id, serial: 12 },
        super::housecup::Held { user: second, wizard: types[1].wizard_id, serial: 13 },
    ];
    let cup = super::housecup::assemble(&ledger, now, &Default::default(), types, &held).unwrap();
    let state = super::housecup::render(&panel, &cup, now);

    let members = state["members"].as_array().unwrap();
    assert_eq!(members.len(), 2);
    assert_eq!(members[0]["name"], "A member");
    assert_eq!(members[1]["name"], members[0]["name"], "the page draws them both the same way");
    assert_ne!(members[0]["who"], members[1]["who"], "and still knows they are two people");
    assert_eq!(members[0]["cards"].as_array().unwrap().len(), 2);
    assert_eq!(members[1]["cards"].as_array().unwrap().len(), 1);
    assert_eq!(members[0]["cards"][0]["serials"], serde_json::json!([11]));
    assert_eq!(members[1]["cards"][0]["serials"], serde_json::json!([13]));
    assert_eq!((members[0]["place"].as_i64(), members[1]["place"].as_i64()), (Some(1), Some(2)));

    // The two names in the list point at one panel each, not both at one.
    let top = state["houses"].as_array().unwrap().iter().find(|h| h["key"] == "gryffindor").unwrap()["top"].clone();
    assert_eq!(top.as_array().unwrap().len(), 2);
    assert_eq!(top[0]["who"], members[0]["who"]);
    assert_eq!(top[1]["who"], members[1]["who"]);
    assert_ne!(top[0]["who"], top[1]["who"]);
}

#[tokio::test]
async fn one_pass_over_the_points_serves_everybody_watching() {
    let _alone = SCOREBOARD.lock().await;
    let app = panel();
    super::housecup::forget();
    let token = super::housecup::token().expect("the page has an address");
    let path = format!("/housecup/{}/state", token);
    let before = super::housecup::builds();
    let (status, first, _) = fetch(&app, &path).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(super::housecup::builds(), before + 1, "the first reader has the figures worked out");

    // More readers inside the window cost nothing more. (Twenty-five here rather
    // than the hundred the comment in housecup.rs talks about only because the
    // public bucket would start turning them away, which is its own test.)
    for _ in 0..25 {
        let (status, again, _) = fetch(&app, &path).await;
        assert_eq!(status, StatusCode::OK);
        // Only the clock moves; the figures are the ones already worked out.
        let strip = |body: &str| {
            let mut v: Value = serde_json::from_str(body).unwrap();
            v.as_object_mut().unwrap().remove("now");
            v
        };
        assert_eq!(strip(&again), strip(&first), "a second reader got a different scoreboard");
    }
    assert_eq!(super::housecup::builds(), before + 1, "the databases were read again for a reader inside the window");

    // Thrown away, and the next reader pays for a fresh one.
    super::housecup::forget();
    let (status, _, _) = fetch(&app, &path).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(super::housecup::builds(), before + 2);
}

