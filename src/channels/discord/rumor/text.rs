use std::sync::LazyLock;

use regex::Regex;

pub(super) const MAX_LENGTH: u16 = 200;

const EMPTY: &str = "✍️ Write a little rumor first.";
const LINK: &str = "🔗 Leave links and invites out of the rumor.";
const MENTION: &str =
    "🚫 Leave mentions out of the rumor. Use the member option to tag someone without a ping.";
const BLOCKED: &str = "🚫 Keep it playful. Leave slurs and sexual words out of the rumor.";

static LINKS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?ix)\b(?:[a-z][a-z0-9+.\-]*://|mailto:|www\.)\S+",
        r"|\b[\p{L}\p{N}][\p{L}\p{N}\-]*[.。．｡](?:[\p{L}]{2,63}|xn--[a-z0-9\-]+)\b",
        r"|\b(?:\d{1,3}\.){3}\d{1,3}\b",
        r"|\[[^\]\r\n]*\]\s*\([^\r\n)]*\)",
    ))
    .expect("rumor links")
});

static USER_OR_ROLE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"<\s*@\s*[!&]?\s*[0-9]+").expect("rumor mentions"));

static BLOCKLIST: LazyLock<Regex> = LazyLock::new(|| {
    let sexual = concat!(
        r"sex|sexual(?:ly)?|sext(?:ing|s|ed)?|sexy|horny|nudes?|naked|nsfw|porn(?:o|ography)?|hentai|",
        r"fuck(?:s|ed|er|ers|ing)?|cunts?|puss(?:y|ies)|dicks?|cocks?|penis(?:es)?|vaginas?|",
        r"tits?|boobs?|blowjobs?|handjobs?|boners?|dildos?|condoms?|",
        r"masturbat\w*|orgasms?|intercourse|anal|cum(?:s|ming|med)?|gangbangs?|",
        r"rap(?:e|es|ed|ing|ist|ists)|molest(?:s|ed|ing|ation)?|",
        r"chutiy[ae]|bhosdi\w*|gaand\w*|lund|madarchod|behenchod|bhenchod",
    );
    Regex::new(&format!(
        r"(?i)\b(?:{}|{})\b",
        super::super::roast_build::SLURS,
        sexual,
    ))
    .expect("rumor blocklist")
});

static INVISIBLE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\p{Default_Ignorable_Code_Point}").expect("rumor invisible characters")
});

static DISCORD_FORMATTING: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[*_~`|\\]").expect("rumor inline formatting"));

static LINE_PREFIX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:\s*(?:>|#{1,3}\s+|-#\s+|[+-]\s+|[0-9]+[.)]\s+))+")
        .expect("rumor line formatting")
});

fn check_links_and_mentions(text: &str) -> Result<(), &'static str> {
    if super::super::automod::has_everyone(text) || USER_OR_ROLE.is_match(text) {
        return Err(MENTION);
    }
    if super::super::automod::has_invite(text) || LINKS.is_match(text) {
        return Err(LINK);
    }
    Ok(())
}

pub(super) fn clean(raw: &str) -> Result<String, &'static str> {
    if raw.chars().count() > usize::from(MAX_LENGTH) {
        return Err("✍️ Keep the rumor to 200 characters or fewer.");
    }

    // Check before and after stripping markup so formatting cannot hide a URL
    // or create one that wasn't present in the submission.
    let visible = raw
        .chars()
        .filter(|c| !c.is_control() || c.is_whitespace())
        .collect::<String>();
    let visible = INVISIBLE.replace_all(&visible, "");
    let unformatted = DISCORD_FORMATTING.replace_all(&visible, "");
    check_links_and_mentions(&visible)?;
    check_links_and_mentions(&unformatted)?;

    let plain = unformatted
        .split([
            '\n', '\r', '\u{000b}', '\u{000c}', '\u{0085}', '\u{2028}', '\u{2029}',
        ])
        .map(|line| LINE_PREFIX.replace(line, ""))
        .collect::<Vec<_>>()
        .join(" ")
        .replace(['<', '>'], "");
    let plain = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    if plain.is_empty() {
        return Err(EMPTY);
    }
    check_links_and_mentions(&plain)?;
    if BLOCKLIST.is_match(&plain) {
        return Err(BLOCKED);
    }
    Ok(plain)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_removes_formatting_that_can_spoof_the_post() {
        assert_eq!(
            clean(" ### **Keeps**\r\n > ||a secret||\u{2028}-# `snack`\n 1. stash. 🍪"),
            Ok("Keeps a secret snack stash. 🍪".to_string())
        );
        assert_eq!(clean("### \n || ** `"), Err(EMPTY));
        assert_eq!(
            clean("Has a semi-secret room in Essex!"),
            Ok("Has a semi-secret room in Essex!".into())
        );
    }

    #[test]
    fn links_invites_mentions_and_blocklisted_words_are_refused() {
        for text in [
            "https://example.com",
            "example.net",
            "www.example.net",
            "discord.gg/maybe",
            "[tap](somewhere)",
            "h**tt**ps://example.com",
            "h\u{200b}ttps://example.com",
            "192.168.0.1",
        ] {
            assert_eq!(clean(text), Err(LINK), "{text}");
        }
        for text in [
            "@Everyone",
            "@here",
            "<@123>",
            "<@&123>",
            "<@!123>",
            "<**@123**>",
            "@every\u{200b}one",
        ] {
            assert_eq!(clean(text), Err(MENTION), "{text}");
        }
        for text in [
            "sends nudes",
            "selling PORN",
            "a chinki",
            "an F**A**G",
            "a re\u{200b}tard",
        ] {
            assert_eq!(clean(text), Err(BLOCKED), "{text}");
        }
    }

    #[test]
    fn the_raw_submission_is_limited_to_two_hundred_characters() {
        let max = "🍪".repeat(200);
        assert_eq!(clean(&max), Ok(max.clone()));
        assert!(clean(&(max + "\n")).is_err());
    }
}
