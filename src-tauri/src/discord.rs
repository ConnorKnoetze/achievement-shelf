//! Discord Rich Presence: the user's latest achievement in their Discord status, when they turn
//! it on in Settings. Talks to the Discord client running on this PC over its local IPC pipe;
//! nothing is sent while Discord isn't running.
//!
//! The status reads "Watching <achievement>", in place of the application's name, with the game
//! and then, in Discord's smaller text, the description on the lines below; the rarity shows when
//! hovering the icon, or in the description's place when there is none. The latest unlock reads
//! "Watching Recent Achievement!" instead, with "<game> | <achievement>" and then its rarity below. In a
//! slideshow, each trophy on the shelf takes its turn. A new unlock can take over the status for
//! a while after it was unlocked, after which it goes back to what it showed before. The
//! status's timer counts up from when the achievement was unlocked, when that is known.
//!
//! It is a "Watching" activity rather than "Playing", so it reads as something other than a game.

use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::{Duration, Instant, SystemTime};

use discord_rich_presence::activity::{Activity, ActivityType, Assets, Timestamps};
use discord_rich_presence::{DiscordIpc, DiscordIpcClient};

use crate::achievement::{Achievement, Source};

/// The "Achievement Shelf" application on the Discord Developer Portal
/// (discord.com/developers/applications). Its Rich Presence art assets supply [`LOGO`] and the platform badges named by
/// [`platform`].
const APPLICATION_ID: &str = "1579284565376106506";

/// Shown in place of the application's name for the latest achievement.
const RECENT_HEADING: &str = "Recent Achievement!";

/// Art asset shown when an achievement's icon has no public URL Discord can load.
const LOGO: &str = "logo";

/// How often to look for Discord again while it isn't running.
const RETRY: Duration = Duration::from_secs(15);

/// Discord refuses activity text shorter or longer than this.
const MIN_TEXT: usize = 2;
const MAX_TEXT: usize = 128;

#[derive(Debug, Clone, PartialEq)]
pub struct Presence {
    /// Shown as "Watching …" in place of the application's name.
    name: String,
    details: String,
    /// The smaller last line. Left out when there is nothing to show: Discord refuses empty text.
    state: Option<String>,
    large_image: String,
    large_text: String,
    small_image: &'static str,
    small_text: &'static str,
    /// When the achievement was unlocked, in Unix milliseconds: Discord's timer counts up from
    /// it. Left out when unknown.
    unlocked_at: Option<i64>,
}

/// The status for `achievement`, whose game is called `game_name`. `icon_url` is the
/// achievement icon's public URL, when it has one. `latest` marks it as the user's latest unlock.
pub fn presence(achievement: &Achievement, game_name: &str, icon_url: Option<String>, latest: bool) -> Presence {
    let mut grade = Vec::new();
    if let Some(percent) = achievement.rarity.filter(|p| p.is_finite()) {
        grade.push(format!("Rarity: {} {percent:.1}%", tier_name(percent)));
    }
    if achievement.platinum {
        grade.push("Platinum".to_string());
    }
    let title = if achievement.title.trim().is_empty() { &achievement.api_name } else { &achievement.title };
    let grade = (!grade.is_empty()).then(|| grade.join(" · "));
    let description = achievement.description.trim();
    // The latest unlock keeps the rarity on its last line; otherwise the description takes it,
    // and the rarity moves to the icon's hover text.
    let (name, details, state, hover) = if latest {
        (RECENT_HEADING.to_string(), format!("{} | {}", game_name.trim(), title.trim()), grade, title.trim().to_string())
    } else if description.is_empty() {
        (title.clone(), game_name.trim().to_string(), grade, title.trim().to_string())
    } else {
        let hover = match &grade {
            Some(grade) => format!("{} · {grade}", title.trim()),
            None => title.trim().to_string(),
        };
        (title.clone(), game_name.trim().to_string(), Some(description.to_string()), hover)
    };
    let (small_image, small_text) = platform(achievement.source);
    Presence {
        name: clamp(&name),
        details: clamp(&details),
        state: state.map(|s| clamp(&s)),
        large_image: icon_url.unwrap_or_else(|| LOGO.to_string()),
        large_text: clamp(&hover),
        small_image,
        small_text,
        unlocked_at: (achievement.unlocked_at > 0).then(|| i64::from(achievement.unlocked_at) * 1000),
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

/// A status shown in place of the others until the time given.
type Takeover = (Presence, SystemTime);
/// Statuses to show in turn, how long each is shown, and any takeover.
type Message = (Vec<Presence>, Duration, Option<Takeover>);

/// Hands statuses to the thread that keeps Discord up to date.
pub struct DiscordPresence {
    tx: Sender<Message>,
}

impl DiscordPresence {
    pub fn spawn() -> Self {
        let (tx, rx) = mpsc::channel::<Message>();
        std::thread::spawn(move || {
            let mut slides = Slides::default();
            // What the user chose to show, and a new unlock shown in its place for now.
            let mut chosen: (Vec<Presence>, Duration) = (Vec::new(), Duration::ZERO);
            let mut takeover: Option<Takeover> = None;
            let mut shown: Option<Presence> = None;
            let mut client: Option<DiscordIpcClient> = None;
            loop {
                // Wait only while there is something left to send, so a missing Discord is
                // looked for again every `RETRY`, or until the next slide or the takeover's end is due.
                let expiry = takeover.as_ref().map(|(_, until)| until.duration_since(SystemTime::now()).unwrap_or_default());
                let wait = if slides.current() != shown.as_ref() {
                    Some(RETRY)
                } else {
                    slides.next.map(|next| next.saturating_duration_since(Instant::now()))
                };
                let message = match wait.into_iter().chain(expiry).min() {
                    Some(timeout) => rx.recv_timeout(timeout),
                    None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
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
                if let Some((list, interval, new_takeover)) = latest {
                    chosen = (list, interval);
                    takeover = new_takeover;
                }
                if takeover.as_ref().is_some_and(|(_, until)| SystemTime::now() >= *until) {
                    takeover = None;
                }
                let list = match &takeover {
                    Some((presence, _)) => vec![presence.clone()],
                    None => chosen.0.clone(),
                };
                slides.replace(list, chosen.1, shown.as_ref(), now);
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
    /// several, or clears it when there are none. A `takeover` is shown in their place until its
    /// time is up.
    pub fn set(&self, slides: Vec<Presence>, interval: Duration, takeover: Option<Takeover>) {
        let _ = self.tx.send((slides, interval, takeover));
    }
}

/// A connection to the Discord client, or `None` while it isn't running.
fn connect() -> Option<DiscordIpcClient> {
    let mut client = DiscordIpcClient::new(APPLICATION_ID);
    client.connect().ok().map(|()| client)
}

fn activity(presence: &Presence) -> Activity<'_> {
    let activity = Activity::new()
        .activity_type(ActivityType::Watching)
        .name(presence.name.as_str())
        .details(presence.details.as_str());
    let activity = match &presence.state {
        Some(state) => activity.state(state.as_str()),
        None => activity,
    };
    let activity = match presence.unlocked_at {
        Some(start) => activity.timestamps(Timestamps::new().start(start)),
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
        let p = presence(&a, "Jump King Game", Some("https://example.com/i.jpg".into()), false);
        assert_eq!(p.name, "Jump King", "in the application's place");
        assert_eq!(p.details, "Jump King Game", "the game on its own line");
        assert_eq!(p.state.as_deref(), Some("Reach the top."), "the description in the smaller text");
        assert_eq!(p.large_text, "Jump King · Rarity: Epic 4.2% · Platinum", "the rarity on hover");
        let p = presence(&a, "Jump King", None, false);
        assert_eq!(p.large_image, LOGO);
        assert_eq!((p.small_image, p.small_text), ("steam", "Steam"));
        assert_eq!(p.unlocked_at, Some(1000), "the timer counts from the unlock, in milliseconds");
    }

    #[test]
    fn leaves_out_unknown_rarity() {
        let mut a = achievement();
        a.rarity = None;
        a.description = String::new();
        a.source = Source::Rpcs3;
        let p = presence(&a, "Demon's Souls", None, false);
        assert_eq!(p.name, "Jump King");
        assert_eq!(p.state, None, "no description or rarity, no last line");
        assert_eq!(p.details, "Demon's Souls");
        a.rarity = Some(50.0);
        let p = presence(&a, "Demon's Souls", None, false);
        assert_eq!(p.state.as_deref(), Some("Rarity: Common 50.0%"), "the rarity alone without a description");
        assert_eq!(p.small_image, "psn");
        a.unlocked_at = 0;
        assert_eq!(presence(&a, "Demon's Souls", None, false).unlocked_at, None, "no unlock time, no timer");
    }

    #[test]
    fn latest_unlock_reads_recent_unlock() {
        let p = presence(&achievement(), "Jump King Game", None, true);
        assert_eq!(p.name, "Recent Achievement!");
        assert_eq!(p.details, "Jump King Game | Jump King");
        assert_eq!(p.state.as_deref(), Some("Rarity: Epic 4.2%"));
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
            presence(&a, "Game", None, false)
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
