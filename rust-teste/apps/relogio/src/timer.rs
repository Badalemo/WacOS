pub const MAX_SECONDS: u32 = 24 * 60 * 60;
pub const RECENT_LIMIT: usize = 5;
pub const PRESET_MINUTES: [u32; 7] = [1, 3, 5, 10, 15, 30, 60];
// The Island timer uses the same sounds from the packaged sons/mac directory.
pub const INSTALLED_TONES: [&str; 10] = ["Glass", "Hero", "Ping", "Pop", "Purr", "Submarine", "Funk", "Tink", "Blow", "Sosumi"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum Unit {
    Hours,
    Minutes,
    Seconds,
}

impl Unit {
    pub const ALL: [Self; 3] = [Self::Hours, Self::Minutes, Self::Seconds];

    fn scale(self) -> u32 {
        match self {
            Self::Hours => 3600,
            Self::Minutes => 60,
            Self::Seconds => 1,
        }
    }

    pub fn value(self, total: u32) -> u32 {
        total / self.scale() % 60
    }

    pub fn replace(self, total: u32, value: &str) -> Option<u32> {
        self.with_value(total, number(value.trim())?)
    }

    fn with_value(self, total: u32, value: u32) -> Option<u32> {
        if value >= 60 {
            return None;
        }
        let updated = total - self.value(total) * self.scale() + value * self.scale();
        (updated <= MAX_SECONDS).then_some(updated)
    }

    pub fn step(self, total: u32, delta: i32) -> u32 {
        let value = (self.value(total) as i32 + delta).clamp(0, 59) as u32;
        self.with_value(total, value).unwrap_or(total)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tone {
    #[default]
    Default,
    Chime,
    Silent,
    Installed(&'static str),
}

impl Tone {
    pub const SYSTEM: [Self; 3] = [Self::Default, Self::Chime, Self::Silent];

    pub fn key(self) -> &'static str {
        match self {
            Self::Default => "0",
            Self::Chime => "1",
            Self::Silent => "2",
            Self::Installed(name) => name,
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "0" => Some(Self::Default),
            "1" => Some(Self::Chime),
            "2" => Some(Self::Silent),
            name => INSTALLED_TONES.into_iter().find(|&tone| tone == name).map(Self::Installed),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preset {
    pub seconds: u32,
    pub name: String,
    pub tone: Tone,
}

impl Default for Preset {
    fn default() -> Self {
        Self { seconds: 5 * 60, name: String::new(), tone: Tone::Default }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Running { deadline: u64 },
    Paused { remaining: u64, deadline: u64 },
    Finished,
}

pub struct Timer {
    pub id: i32,
    pub preset: Preset,
    pub state: State,
}

impl Timer {
    pub fn new(id: i32, preset: Preset, now: u64) -> Self {
        let deadline = now + u64::from(preset.seconds) * 1000;
        Self { id, preset, state: State::Running { deadline } }
    }

    pub fn remaining(&self, now: u64) -> u64 {
        match self.state {
            State::Running { deadline } => deadline.saturating_sub(now),
            State::Paused { remaining, .. } => remaining,
            State::Finished => 0,
        }
    }

    pub fn ring_deadline(&self) -> Option<u64> {
        match self.state {
            State::Running { deadline } | State::Paused { deadline, .. } => Some(deadline),
            State::Finished => None,
        }
    }

    pub fn toggle(&mut self, now: u64) {
        self.state = match self.state {
            State::Running { deadline } if deadline > now => State::Paused { remaining: deadline - now, deadline },
            State::Paused { remaining, .. } => State::Running { deadline: now + remaining },
            other => other,
        };
    }

    pub fn finish_if_due(&mut self, now: u64) -> bool {
        if matches!(self.state, State::Running { deadline } if deadline <= now) {
            self.state = State::Finished;
            return true;
        }
        false
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IslandTimerSnapshot {
    pub total_ms: u64,
    pub remaining_ms: u64,
    pub paused: bool,
}

/// Pick the active timer to mirror in Dynamic Island:
/// prefer the running timer with the least remaining time; otherwise the first paused timer with remaining time.
pub fn island_snapshot(timers: &[Timer], now: u64) -> Option<IslandTimerSnapshot> {
    let running = timers
        .iter()
        .filter_map(|t| match t.state {
            State::Running { .. } => {
                let rem = t.remaining(now);
                let total = (u64::from(t.preset.seconds) * 1000).max(rem);
                (rem > 0).then_some(IslandTimerSnapshot { total_ms: total, remaining_ms: rem, paused: false })
            }
            _ => None,
        })
        .min_by_key(|s| s.remaining_ms);
    if running.is_some() {
        return running;
    }
    timers.iter().find_map(|t| match t.state {
        State::Paused { remaining, .. } if remaining > 0 => {
            let total = (u64::from(t.preset.seconds) * 1000).max(remaining);
            Some(IslandTimerSnapshot { total_ms: total, remaining_ms: remaining, paused: true })
        }
        _ => None,
    })
}

pub fn format_island_payload(snap: Option<IslandTimerSnapshot>) -> String {
    match snap {
        Some(s) if s.paused => format!("pause:{}:{}", s.total_ms, s.remaining_ms),
        Some(s) => format!("run:{}:{}", s.total_ms, s.remaining_ms),
        None => "stop".to_string(),
    }
}

pub fn remember(recent: &mut Vec<Preset>, preset: Preset) {
    recent.retain(|item| item != &preset);
    recent.insert(0, preset);
    recent.truncate(RECENT_LIMIT);
}

fn number(part: &str) -> Option<u32> {
    if !part.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    part.parse().ok()
}

pub fn parse_duration(value: &str) -> Option<u32> {
    let mut fields = value.trim().rsplit(':');
    let seconds = number(fields.next()?)?;
    let minutes = number(fields.next()?)?;
    let hours = fields.next().map_or(Some(0), number)?;
    if fields.next().is_some() || seconds >= 60 || minutes >= 60 || hours > 24 {
        return None;
    }
    let total = hours * 3600 + minutes * 60 + seconds;
    (1..=MAX_SECONDS).contains(&total).then_some(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_seconds_and_hours() {
        assert_eq!(parse_duration("0:01"), Some(1));
        assert_eq!(parse_duration(" 05:30 "), Some(330));
        assert_eq!(parse_duration("01:02:03"), Some(3723));
        assert_eq!(parse_duration("24:00:00"), Some(MAX_SECONDS));
    }

    #[test]
    fn rejects_invalid_or_out_of_range_input() {
        for value in ["", "5", "0:00", "1:60", "00:60:00", "24:00:01", "25:00:00", "1:2:3:4", "1::3", "2:-1", "2:+1", "4294967295:01:00"] {
            assert_eq!(parse_duration(value), None, "{value:?}");
        }
    }

    #[test]
    fn editing_one_unit_preserves_the_other_two() {
        let total = 3_723;
        assert_eq!(Unit::Hours.replace(total, "0"), Some(123));
        assert_eq!(Unit::Minutes.replace(total, " 05 "), Some(3_903));
        assert_eq!(Unit::Seconds.replace(total, "59"), Some(3_779));
        assert_eq!(Unit::Minutes.replace(300, "00"), Some(0));
        assert_eq!(Unit::Hours.replace(0, "24"), Some(MAX_SECONDS));
        assert_eq!(Unit::Seconds.replace(MAX_SECONDS, "1"), None);
        assert_eq!(Unit::Seconds.replace(total, "60"), None);
        assert_eq!(Unit::Seconds.replace(total, "+1"), None);
    }

    #[test]
    fn stepping_a_unit_respects_zero_and_the_duration_limit() {
        assert_eq!(Unit::Minutes.step(300, -1), 240);
        assert_eq!(Unit::Seconds.step(0, -1), 0);
        assert_eq!(Unit::Seconds.step(59, 1), 59);
        assert_eq!(Unit::Hours.step(23 * 3600, 1), MAX_SECONDS);
        assert_eq!(Unit::Minutes.step(MAX_SECONDS, 1), MAX_SECONDS);
    }

    #[test]
    fn sound_keys_preserve_legacy_recents_and_reject_paths() {
        for (key, tone) in [("0", Tone::Default), ("1", Tone::Chime), ("2", Tone::Silent), ("Glass", Tone::Installed("Glass"))] {
            assert_eq!(Tone::from_key(key), Some(tone));
            assert_eq!(tone.key(), key);
        }
        assert_eq!(Tone::from_key("..\\Glass.wav"), None);
        assert_eq!(Tone::from_key("Other"), None);
    }

    #[test]
    fn timers_pause_and_finish_independently() {
        let preset = Preset { seconds: 10, ..Default::default() };
        let mut first = Timer::new(1, preset.clone(), 1_000);
        let mut second = Timer::new(2, preset, 2_000);
        first.toggle(5_000);
        assert_eq!(first.remaining(12_000), 6_000);
        assert_eq!(first.ring_deadline(), Some(11_000));
        second.toggle(12_000);
        assert!(second.finish_if_due(12_000));
        assert_eq!(second.ring_deadline(), None);
        assert!(!second.finish_if_due(13_000));
        assert!(!first.finish_if_due(12_000));
        first.toggle(13_000);
        assert_eq!(first.ring_deadline(), Some(19_000));
        assert_eq!(first.remaining(16_000), 3_000);
        assert!(first.finish_if_due(19_000));
    }

    #[test]
    fn recent_presets_keep_order_without_duplicates() {
        let mut recent = Vec::new();
        for seconds in 1..=7 {
            remember(&mut recent, Preset { seconds, ..Default::default() });
        }
        remember(&mut recent, Preset { seconds: 4, ..Default::default() });
        assert_eq!(recent.iter().map(|preset| preset.seconds).collect::<Vec<_>>(), [4, 7, 6, 5, 3]);
    }

    #[test]
    fn island_snapshot_prefers_soonest_running_then_paused_then_none() {
        let mut paused = Timer::new(1, Preset { seconds: 10, ..Default::default() }, 1_000);
        paused.toggle(2_000); // 9_000 remaining
        let slow = Timer::new(2, Preset { seconds: 30, ..Default::default() }, 1_000);
        let fast = Timer::new(3, Preset { seconds: 5, ..Default::default() }, 1_000);
        let mut done = Timer::new(4, Preset { seconds: 1, ..Default::default() }, 1_000);
        done.finish_if_due(2_000);

        let snap = island_snapshot(&[paused, slow, fast, done], 2_000);
        assert_eq!(
            snap,
            Some(IslandTimerSnapshot { total_ms: 5_000, remaining_ms: 4_000, paused: false })
        );

        let mut paused_only = Timer::new(5, Preset { seconds: 20, ..Default::default() }, 1_000);
        paused_only.toggle(6_000); // 15_000 remaining
        let mut finished_only = Timer::new(6, Preset { seconds: 1, ..Default::default() }, 1_000);
        finished_only.finish_if_due(3_000);

        assert_eq!(
            island_snapshot(&[finished_only, paused_only], 10_000),
            Some(IslandTimerSnapshot { total_ms: 20_000, remaining_ms: 15_000, paused: true })
        );

        let mut expired = Timer::new(7, Preset { seconds: 5, ..Default::default() }, 1_000);
        expired.finish_if_due(10_000);
        assert_eq!(island_snapshot(&[expired], 10_000), None);
        assert_eq!(island_snapshot(&[], 10_000), None);
    }

    #[test]
    fn format_island_payload_formats_run_pause_and_stop() {
        assert_eq!(
            format_island_payload(Some(IslandTimerSnapshot { total_ms: 60_000, remaining_ms: 45_000, paused: false })),
            "run:60000:45000"
        );
        assert_eq!(
            format_island_payload(Some(IslandTimerSnapshot { total_ms: 60_000, remaining_ms: 30_000, paused: true })),
            "pause:60000:30000"
        );
        assert_eq!(format_island_payload(None), "stop");
    }
}
