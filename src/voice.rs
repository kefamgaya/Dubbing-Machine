use crate::project::{Segment, Speakers};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum VoiceProfile {
    Masculine,
    Feminine,
    #[serde(other)]
    Unclear,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum VoiceSource {
    Automatic,
    Default,
    Manual,
}

#[derive(Debug, Clone, Serialize)]
pub struct VoiceMatch {
    pub voice: String,
    pub suggested_voice: String,
    pub profile: VoiceProfile,
    pub source: VoiceSource,
}

use VoiceProfile::{Feminine, Masculine, Unclear};

const VOICES: [(&str, VoiceProfile, &str); 10] = [
    ("Kore", Feminine, "firm"),
    ("Charon", Masculine, "informative"),
    ("Zephyr", Feminine, "bright"),
    ("Puck", Masculine, "upbeat"),
    ("Aoede", Feminine, "breezy"),
    ("Orus", Masculine, "firm"),
    ("Leda", Feminine, "youthful"),
    ("Fenrir", Masculine, "excitable"),
    ("Sulafat", Feminine, "warm"),
    ("Vindemiatrix", Feminine, "gentle"),
];

pub(crate) fn ai_catalog() -> String {
    VOICES
        .iter()
        .map(|(name, profile, style)| format!("{name} ({profile:?}, {style})"))
        .collect::<Vec<_>>()
        .join(", ")
}

pub(crate) fn ai_voice_names() -> Vec<&'static str> {
    VOICES
        .iter()
        .map(|(name, _, _)| *name)
        .chain(["none"])
        .collect()
}

#[derive(Default)]
struct Evidence {
    duration: BTreeMap<VoiceProfile, u64>,
    hints: BTreeMap<&'static str, u64>,
}

pub fn assign(
    segments: &[Segment],
    speakers: &Speakers,
    default: &str,
) -> BTreeMap<String, VoiceMatch> {
    let mut grouped: BTreeMap<&str, Evidence> = BTreeMap::new();
    let mut order = Vec::new();
    let mut used: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for segment in segments {
        let speaker = segment.speaker.as_str();
        let evidence = grouped.entry(speaker).or_insert_with(|| {
            order.push(speaker);
            Evidence::default()
        });
        let profile = segment.voice_profile.unwrap_or(Unclear);
        let duration = segment.end_ms.saturating_sub(segment.start_ms);
        add_weight(&mut evidence.duration, profile, duration);
        if let Some((name, _, _)) = VOICES.iter().find(|(name, category, _)| {
            if profile == Unclear {
                Some(*name) == segment.assigned_voice.as_deref()
            } else {
                *category == profile && Some(*name) == segment.voice_hint.as_deref()
            }
        }) {
            add_weight(&mut evidence.hints, *name, duration);
        }
        if let Some(manual) = speakers.voices.get(speaker) {
            used.entry(clip_group(speaker)).or_default().insert(manual);
        }
    }

    let mut matches: BTreeMap<_, _> = order
        .into_iter()
        .map(|speaker| {
            let evidence = &grouped[speaker];
            let profile = dominant(&evidence.duration);
            let reserved = used.entry(clip_group(speaker)).or_default();
            let ranked = |exclude_used: bool| {
                VOICES
                    .iter()
                    .enumerate()
                    .filter(|(_, (name, category, _))| {
                        (*category == profile
                            || (profile == Unclear && evidence.hints.contains_key(name)))
                            && (!exclude_used || !reserved.contains(name))
                    })
                    .max_by_key(|(index, (name, _, _))| {
                        (
                            evidence.hints.get(name).copied().unwrap_or(0),
                            std::cmp::Reverse(*index),
                        )
                    })
                    .map(|(_, (name, _, _))| *name)
            };
            let suggestion = ranked(true).or_else(|| ranked(false));
            let (voice, source) = match speakers.voices.get(speaker) {
                Some(manual) => (manual.to_owned(), VoiceSource::Manual),
                None => match suggestion {
                    Some(voice) => {
                        reserved.insert(voice);
                        (voice.to_owned(), VoiceSource::Automatic)
                    }
                    None => (default.to_owned(), VoiceSource::Default),
                },
            };
            (
                speaker.to_owned(),
                VoiceMatch {
                    voice,
                    suggested_voice: suggestion.unwrap_or(default).to_owned(),
                    profile,
                    source,
                },
            )
        })
        .collect();
    for (speaker, target) in &speakers.links {
        if let Some(casting) = matches.get(target).cloned()
            && matches.contains_key(speaker)
            && !speakers.links.contains_key(target)
        {
            matches.insert(speaker.clone(), casting);
        }
    }
    matches
}

/// Link a label to a casting group, or restore its independent casting.
pub fn link(
    speakers: &mut Speakers,
    segments: &[Segment],
    speaker: &str,
    target: Option<&str>,
) -> anyhow::Result<()> {
    let exists = |name: &str| segments.iter().any(|line| line.speaker == name);
    anyhow::ensure!(exists(speaker), "Speaker was not found");
    if let Some(target) = target {
        anyhow::ensure!(
            exists(target) && target != speaker && !speakers.links.contains_key(target),
            "Choose another independent speaker"
        );
        for parent in speakers.links.values_mut() {
            if parent == speaker {
                *parent = target.to_owned();
            }
        }
        speakers.links.insert(speaker.to_owned(), target.to_owned());
    } else {
        speakers.links.remove(speaker);
    }
    Ok(())
}

fn add_weight<K: Ord>(counts: &mut BTreeMap<K, u64>, key: K, duration: u64) {
    let weight = counts.entry(key).or_default();
    *weight = weight.saturating_add(duration);
}

fn dominant(weights: &BTreeMap<VoiceProfile, u64>) -> VoiceProfile {
    let masculine = weights.get(&Masculine).copied().unwrap_or(0);
    let feminine = weights.get(&Feminine).copied().unwrap_or(0);
    let unclear = weights.get(&Unclear).copied().unwrap_or(0);
    if masculine > feminine && masculine > unclear {
        Masculine
    } else if feminine > masculine && feminine > unclear {
        Feminine
    } else {
        Unclear
    }
}

fn clip_group(speaker: &str) -> &str {
    speaker.split_once(':').map_or("", |(label, _)| {
        if label.strip_prefix("chunk-").is_some_and(|suffix| {
            !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_digit())
        }) {
            label
        } else {
            ""
        }
    })
}

#[cfg(test)]
mod tests {
    use super::{Feminine, Masculine, VoiceSource, assign};
    use crate::project::{Segment, Speakers};

    fn segment(id: u32, speaker: &str) -> Segment {
        Segment {
            id,
            start_ms: 0,
            end_ms: 1000,
            speaker: speaker.to_owned(),
            text: "Hello".into(),
            voice_profile: Some(Masculine),
            voice_hint: Some("Puck".into()),
            assigned_voice: None,
        }
    }

    #[test]
    fn linked_chunks_follow_casting_and_unlink_independently() {
        let lines = [
            segment(1, "chunk-1:A"),
            segment(2, "chunk-2:B"),
            segment(3, "chunk-3:C"),
        ];
        let mut speakers: Speakers =
            serde_json::from_str(r#"{"voices":{"chunk-1:A":"Orus","chunk-2:B":"Kore"}}"#).unwrap();
        super::link(&mut speakers, &lines, "chunk-3:C", Some("chunk-2:B")).unwrap();
        super::link(&mut speakers, &lines, "chunk-2:B", Some("chunk-1:A")).unwrap();
        assert!(super::link(&mut speakers, &lines, "chunk-1:A", Some("chunk-3:C")).is_err());
        speakers.voices.insert("chunk-1:A".into(), "Puck".into());
        let casting = assign(&lines, &speakers, "Leda");
        assert!(casting.values().all(|cast| cast.voice == "Puck"));
        super::link(&mut speakers, &lines, "chunk-2:B", None).unwrap();
        assert_eq!(assign(&lines, &speakers, "Leda")["chunk-2:B"].voice, "Kore");
    }

    #[test]
    fn chooses_distinct_voices_and_respects_overrides_and_unclear_profiles() {
        let mut a = segment(1, "chunk-1:A");
        let b = segment(2, "chunk-1:B");
        let mut c = segment(3, "chunk-1:C");
        c.voice_profile = None;
        a.voice_profile = Some(Feminine);
        let mut manual = Speakers::default();
        manual.voices.insert(b.speaker.clone(), "Orus".into());
        let casting = assign(&[a.clone(), b.clone(), c.clone()], &manual, "Leda");
        assert_eq!(casting[&b.speaker].voice, "Orus");
        assert_eq!(casting[&b.speaker].source, VoiceSource::Manual);
        assert_eq!(casting[&a.speaker].voice, "Kore");
        assert_eq!(casting[&c.speaker].voice, "Leda");
        assert_eq!(casting[&c.speaker].source, VoiceSource::Default);

        a.voice_profile = Some(Masculine);
        let casting = assign(&[a.clone(), b.clone()], &Speakers::default(), "Leda");
        assert_eq!(casting[&a.speaker].voice, "Puck");
        assert_eq!(casting[&b.speaker].voice, "Charon");
    }
}
