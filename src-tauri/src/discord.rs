//! Discord Rich Presence: the user's latest achievement in their Discord status, when they turn
//! it on in Settings. Talks to the Discord client running on this PC over its local IPC pipe;
//! nothing is sent while Discord isn't running.
//!
//! The status reads "Playing <game>: <achievement>", in place of the application's name, with
//! the achievement's description and then its rarity on the lines below. In a slideshow, each
//! trophy on the shelf takes its turn.

use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use discord_rich_presence::activity::{Activity, Assets};
use discord_rich_presence::{DiscordIpc, DiscordIpcClient};

use crate::achievement::{Achievement, Source};

/// The "Achievement Shelf" application on the Discord Developer Portal
/// (discord.com/developers/applications). Its Rich Presence art assets supply [`LOGO`] and the platform badges named by
/// [`platform`].
const APPLICATION_ID: &str = "1579284565376106506";

/// Art asset shown when an achievement's icon has no public URL Discord can load.
const LOGO: &str = "logo";

/// How often to look for Discord again while it isn't running.
const RETRY: Duration = Duration::from_secs(15);

/// Discord refuses activity text shorter or longer than this.
const MIN_TEXT: usize = 2;
const MAX_TEXT: usize = 128;

#[derive(Debug, Clone, PartialEq)]
pub struct Presence {
    /// Shown as "Playing …" in place of the application's name.
    name: String,
    details: String,
    /// The rarity. Left out when unknown: Discord refuses empty text.
    state: Option<String>,
    large_image: String,
    large_text: String,
    small_image: &'static str,
    small_text: &'static str,
}

/// The status for `achievement`, whose game is called `game_name`. `icon_url` is the
/// achievement icon's public URL, when it has one.
pub fn presence(achievement: &Achievement, game_name: &str, icon_url: Option<String>) -> Presence {
    let mut grade = Vec::new();
    if let Some(percent) = achievement.rarity.filter(|p| p.is_finite()) {
        grade.push(format!("Rarity: {} {percent:.1}%", tier_name(percent)));
    }
    if achievement.platinum {
        grade.push("Platinum".to_string());
    }
    let title = if achievement.title.trim().is_empty() { &achievement.api_name } else { &achievement.title };
    let name = format!("{}: {}", game_name.trim(), title.trim());
    let description = if achievement.description.trim().is_empty() {
        title
    } else {
        &achievement.description
    };
    let (small_image, small_text) = platform(achievement.source);
    Presence {
        name: clamp(&name),
        details: clamp(description),
        state: (!grade.is_empty()).then(|| clamp(&grade.join(" · "))),
        large_image: icon_url.unwrap_or_else(|| LOGO.to_string()),
        large_text: clamp(title),
        small_image,
        small_text,
    }
}

/// Rarity tier by the share of players who have it. Keep in step with `TIERS` in
/// `src/rarity.ts`.
fn tier_name(percent: f32) -> &'static str {
    match percent {
        p if p >= 40.0 => "Common",
        p if p >= 15.0 => "Uncommon",
        p if p >= 5.0 => "Rare",
        p if p >= 1.0 => "Epic",
        _ => "Legendary",
    }
}

/// The platform badge's art asset and the platform's name. Games played in emulators get the
/// badge of the console they were made for.
fn platform(source: Source) -> (&'static str, &'static str) {
    match source {
        Source::Steam => ("steam", "Steam"),
        Source::Gog => ("gog", "GOG"),
        Source::Ubisoft => ("ubisoft", "Ubisoft Connect"),
        Source::Ea => ("ea", "EA app"),
        Source::Retro => ("retro", "RetroAchievements"),
        Source::Xbox | Source::Xenia => ("xbox", "Xbox"),
        Source::Epic => ("epic", "Epic Games"),
        Source::Psn | Source::Rpcs3 | Source::Shadps4 | Source::Bbport => ("psn", "PlayStation"),
        Source::Rockstar => ("rockstar", "Rockstar Games"),
    }
}

/// `text` cut to Discord's length limit, and padded when it is too short to be accepted.
fn clamp(text: &str) -> String {
    let text = text.trim();
    let count = text.chars().count();
    if count > MAX_TEXT {
        let mut cut: String = text.chars().take(MAX_TEXT - 1).collect();
        cut.push('…');
        cut
    } else if count < MIN_TEXT {
        format!("{text:<MIN_TEXT$}")
    } else {
        text.to_string()
    }
}

/// The statuses to show in turn, and which one is due.
#[derive(Debug, Default)]
struct Slides {
    list: Vec<Presence>,
    /// How long each one is shown.
    interval: Duration,
    index: usize,
    /// When the next status is due, while there is more than one.
    next: Option<Instant>,
}

impl Slides {
    fn current(&self) -> Option<&Presence> {
        self.list.get(self.index)
    }

    /// Takes a new list. The same list again (the shelf reloads often) keeps its place and
    /// timing; a changed one carries on from the status shown, when it is still in the list.
    /// A new interval starts the current status's time again.
    fn replace(&mut self, list: Vec<Presence>, interval: Duration, shown: Option<&Presence>, now: Instant) {
        if list == self.list && interval == self.interval {
            return;
        }
        let kept = shown.and_then(|s| list.iter().position(|p| p == s));
        if kept.is_none() || self.next.is_none() || interval != self.interval {
            self.next = Some(now + interval);
        }
        self.interval = interval;
        self.index = kept.unwrap_or(0);
        self.list = list;
        if self.list.len() < 2 {
            self.next = None;
        }
    }

    /// Moves on to the next status once it is due.
    fn advance(&mut self, now: Instant) {
        if self.next.is_some_and(|next| now >= next) {
            self.index = (self.index + 1) % self.list.len();
            self.next = Some(now + self.interval);
        }
    }
}

/// Hands statuses to the thread that keeps Discord up to date.
pub struct DiscordPresence {
    tx: Sender<(Vec<Presence>, Duration)>,
}

impl DiscordPresence {
    pub fn spawn() -> Self {
        let (tx, rx) = mpsc::channel::<(Vec<Presence>, Duration)>();
        std::thread::spawn(move || {
            let mut slides = Slides::default();
            let mut shown: Option<Presence> = None;
            let mut client: Option<DiscordIpcClient> = None;
            loop {
                // Wait only while there is something left to send, so a missing Discord is
                // looked for again every `RETRY`, or until the next slide is due.
                let message = if slides.current() != shown.as_ref() {
                    rx.recv_timeout(RETRY)
                } else if let Some(next) = slides.next {
                    rx.recv_timeout(next.saturating_duration_since(Instant::now()))
                } else {
                    rx.recv().map_err(|_| RecvTimeoutError::Disconnected)
                };
                let mut latest = match message {
                    Ok(list) => Some(list),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => break,
                };
                // Several changes in a row: only the last matters.
                while let Ok(list) = rx.try_recv() {
                    latest = Some(list);
                }
                let now = Instant::now();
                if let Some((list, interval)) = latest {
                    slides.replace(list, interval, shown.as_ref(), now);
                }
                // A slide moves on only once the one before it was shown.
                if slides.current() == shown.as_ref() {
                    slides.advance(now);
                }
                let wanted = slides.current().cloned();
                if wanted == shown {
                    continue;
                }
                match &wanted {
                    Some(presence) => {
                        if client.is_none() {
                            client = connect();
                        }
                        let Some(ipc) = client.as_mut() else { continue };
                        match ipc.set_activity(activity(presence)) {
                            Ok(()) => shown = wanted.clone(),
                            Err(err) => {
                                eprintln!("achievement-shelf: could not set the Discord status: {err}");
                                let _ = ipc.close();
                                client = None;
                                shown = None;
                            }
                        }
                    }
                    None => {
                        if let Some(mut ipc) = client.take() {
                            let _ = ipc.clear_activity();
                            let _ = ipc.close();
                        }
                        shown = None;
                    }
                }
            }
        });
        Self { tx }
    }

    /// Shows `slides` in the user's Discord status, each in turn for `interval` when there are
    /// several, or clears it when there are none.
    pub fn set(&self, slides: Vec<Presence>, interval: Duration) {
        let _ = self.tx.send((slides, interval));
    }
}

/// A connection to the Discord client, or `None` while it isn't running.
fn connect() -> Option<DiscordIpcClient> {
    let mut client = DiscordIpcClient::new(APPLICATION_ID);
    client.connect().ok().map(|()| client)
}

fn activity(presence: &Presence) -> Activity<'_> {
    let activity = Activity::new().name(presence.name.as_str()).details(presence.details.as_str());
    let activity = match &presence.state {
        Some(state) => activity.state(state.as_str()),
        None => activity,
    };
    activity.assets(
        Assets::new()
            .large_image(presence.large_image.as_str())
            .large_text(presence.large_text.as_str())
            .small_image(presence.small_image)
            .small_text(presence.small_text),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn achievement() -> Achievement {
        Achievement {
            source: Source::Steam,
            game_id: "1061090".into(),
            api_name: "a".into(),
            title: "Jump King".into(),
            description: "Reach the top.".into(),
            hidden: false,
            icon: String::new(),
            unlocked_at: 1,
            rarity: Some(4.21),
            platinum: false,
        }
    }

    #[test]
    fn shows_rarity_and_platinum() {
        let mut a = achievement();
        a.platinum = true;
        let p = presence(&a, "Jump King Game", Some("https://example.com/i.jpg".into()));
        assert_eq!(p.name, "Jump King Game: Jump King", "in the application's place");
        assert_eq!(p.details, "Reach the top.");
        assert_eq!(p.state.as_deref(), Some("Rarity: Epic 4.2% · Platinum"));
        let p = presence(&a, "Jump King", None);
        assert_eq!(p.large_image, LOGO);
        assert_eq!((p.small_image, p.small_text), ("steam", "Steam"));
        assert_eq!(p.large_text, "Jump King");
    }

    #[test]
    fn leaves_out_unknown_rarity() {
        let mut a = achievement();
        a.rarity = None;
        a.description = String::new();
        a.source = Source::Rpcs3;
        let p = presence(&a, "Demon's Souls", None);
        assert_eq!(p.name, "Demon's Souls: Jump King");
        assert_eq!(p.state, None, "no rarity, no last line");
        assert_eq!(p.details, "Jump King", "the title stands in for a missing description");
        assert_eq!(p.small_image, "psn");
    }

    #[test]
    fn keeps_text_within_discords_limits() {
        let long = "é".repeat(300);
        assert_eq!(clamp(&long).chars().count(), MAX_TEXT);
        assert!(clamp(&long).ends_with('…'));
        assert_eq!(clamp("A").chars().count(), MIN_TEXT);
    }

    #[test]
    fn slideshow_takes_turns_and_keeps_its_place() {
        let slide = |title: &str| {
            let mut a = achievement();
            a.title = title.into();
            presence(&a, "Game", None)
        };
        const SLIDE: Duration = Duration::from_secs(20);
        let start = Instant::now();
        let mut slides = Slides::default();
        slides.replace(vec![slide("A"), slide("B"), slide("C")], SLIDE, None, start);
        assert_eq!(slides.current(), Some(&slide("A")));
        slides.advance(start + SLIDE / 2);
        assert_eq!(slides.current(), Some(&slide("A")), "not due yet");
        slides.advance(start + SLIDE);
        assert_eq!(slides.current(), Some(&slide("B")));

        let due = slides.next;
        slides.replace(vec![slide("A"), slide("B"), slide("C")], SLIDE, Some(&slide("B")), start + SLIDE);
        assert_eq!((slides.current(), slides.next), (Some(&slide("B")), due), "a reload changes nothing");
        slides.replace(vec![slide("B"), slide("C")], SLIDE, Some(&slide("B")), start + SLIDE);
        assert_eq!(slides.current(), Some(&slide("B")), "carries on from the status shown");
        slides.replace(vec![slide("B"), slide("C")], SLIDE * 2, Some(&slide("B")), start + SLIDE * 2);
        assert_eq!(slides.next, Some(start + SLIDE * 4), "a new interval starts the status's time again");

        slides.replace(vec![slide("C")], SLIDE, Some(&slide("B")), start + SLIDE);
        assert_eq!((slides.current(), slides.next), (Some(&slide("C")), None), "one trophy stays put");
        slides.replace(Vec::new(), SLIDE, Some(&slide("C")), start + SLIDE);
        assert_eq!(slides.current(), None);
    }

    #[test]
    fn grades_like_the_shelf() {
        assert_eq!(tier_name(40.0), "Common");
        assert_eq!(tier_name(15.0), "Uncommon");
        assert_eq!(tier_name(5.0), "Rare");
        assert_eq!(tier_name(1.0), "Epic");
        assert_eq!(tier_name(0.5), "Legendary");
    }
}
