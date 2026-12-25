use super::{MAX_SAFE_INTEGER, stable_hash};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

const JSON_ROUNDING: u64 = 1 << 11;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum MediaType {
    Movie,
    #[default]
    Series,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MediaEntry {
    pub id: u64,
    pub name: String,
    pub slug: String,
    pub provider: usize,
    pub provider_name: String,
    pub language: String,
    pub media_type: MediaType,
    pub alternative_names: Vec<String>,
    pub year: Option<String>,
    pub score: Option<String>,
    pub image_url: Option<String>,
    pub backdrop_url: Option<String>,
    #[serde(skip)]
    pub logo_url: Option<String>,
    pub description: Option<String>,
    #[serde(skip)]
    pub coming_soon: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ShelfKind {
    Trending,
    Ranked,
    #[default]
    Plain,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Page {
    pub path: &'static str,
    pub genre: Option<String>,
    pub number: usize,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Shelf {
    pub title: String,
    pub kind: ShelfKind,
    pub entries: Vec<MediaEntry>,
    pub next: Option<Page>,
    pub loading: bool,
}

impl Shelf {
    pub fn extend(&mut self, fresh: impl IntoIterator<Item = MediaEntry>) {
        let mut seen: HashSet<_> = self.entries.iter().map(MediaEntry::key).collect();
        self.entries
            .extend(fresh.into_iter().filter(|entry| seen.insert(entry.key())));
    }
}

pub type EpisodeOrder = (u32, Option<u8>);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Episode {
    pub id: u64,
    pub number: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub part: Option<u8>,
    pub name: String,
    pub duration: Option<u32>,
    pub image_url: Option<String>,
    #[serde(skip)]
    pub description: Option<String>,
}

pub struct Details {
    pub entry: MediaEntry,
    pub seasons: Vec<u32>,
}

pub struct StreamUrl {
    pub url: String,
    #[cfg(feature = "desktop")]
    pub headers: Vec<(String, String)>,
}

impl StreamUrl {
    pub(super) fn new(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            #[cfg(feature = "desktop")]
            headers: Vec::new(),
        }
    }
}

impl Episode {
    pub fn code(&self, season: u32) -> String {
        format!("S{season:02}E{:02}{}", self.number, self.fraction())
    }

    pub fn number_text(&self) -> String {
        format!("{}{}", self.number, self.fraction())
    }

    pub fn fraction(&self) -> String {
        self.part.map_or_else(String::new, |hundredths| {
            format!(".{}", format!("{hundredths:02}").trim_end_matches('0'))
        })
    }

    pub fn order(&self) -> EpisodeOrder {
        (self.number, self.part)
    }

    pub fn sequence(&self) -> (EpisodeOrder, u64) {
        (self.order(), self.id)
    }

    pub fn label(&self, season: u32) -> String {
        let code = self.code(season);
        if self.name.is_empty() {
            code
        } else {
            format!("{code} - {}", self.name)
        }
    }

    fn matches(&self, saved: &Self) -> bool {
        self.has_id_of(saved)
            || saved.id > MAX_SAFE_INTEGER
                && !saved.name.is_empty()
                && self.name == saved.name
                && self.order() == saved.order()
    }

    fn has_id_of(&self, saved: &Self) -> bool {
        self.id == saved.id
            || saved.id > MAX_SAFE_INTEGER
                && (saved.id & MAX_SAFE_INTEGER).abs_diff(self.id) <= JSON_ROUNDING
    }
}

impl MediaEntry {
    pub fn key(&self) -> (usize, u64) {
        (self.provider, self.safe_id())
    }

    pub(super) fn safe_id(&self) -> u64 {
        if self.id > MAX_SAFE_INTEGER {
            stable_hash(&self.slug)
        } else {
            self.id
        }
    }

    pub fn is_movie(&self) -> bool {
        self.media_type == MediaType::Movie
    }

    #[cfg(feature = "desktop")]
    pub fn display_title(&self) -> String {
        match &self.year {
            Some(year) => format!("{} ({year})", self.name),
            None => self.name.clone(),
        }
    }

    #[cfg(feature = "desktop")]
    pub fn title(&self, season: Option<u32>, episode: Option<&Episode>) -> String {
        match (season, episode) {
            (Some(season), Some(episode)) => format!("{} {}", self.name, episode.label(season)),
            _ => self.display_title(),
        }
    }
}

pub fn same_place(
    (saved, saved_season, saved_episode): (&MediaEntry, Option<u32>, Option<&Episode>),
    (entry, season, episode): (&MediaEntry, Option<u32>, Option<&Episode>),
) -> bool {
    saved.key() == entry.key()
        && saved_season == season
        && match (saved_episode, episode) {
            (Some(saved), Some(episode)) => episode.matches(saved),
            (None, None) => true,
            _ => false,
        }
}

pub(super) fn numbering(read: Vec<Option<EpisodeOrder>>) -> impl Iterator<Item = EpisodeOrder> {
    let mut last = read
        .iter()
        .flatten()
        .map(|(number, _)| *number)
        .max()
        .unwrap_or(0);
    read.into_iter().map(move |order| {
        order.unwrap_or_else(|| {
            last = last.saturating_add(1);
            (last, None)
        })
    })
}

pub fn next_episode<'a>(episodes: &'a [Episode], current: &Episode) -> Option<&'a Episode> {
    episodes
        .iter()
        .filter(|e| e.sequence() > current.sequence())
        .min_by_key(|e| e.sequence())
}

pub fn find_saved<T>(
    candidates: impl IntoIterator<Item = T>,
    episode: impl Fn(&T) -> &Episode,
    saved: &Episode,
) -> Option<T> {
    candidates
        .into_iter()
        .filter(|candidate| episode(candidate).matches(saved))
        .min_by_key(|candidate| !episode(candidate).has_id_of(saved))
}

#[cfg(test)]
impl Episode {
    pub(crate) fn numbered(number: u32, name: &str) -> Self {
        Self {
            id: u64::from(number),
            number,
            part: None,
            name: name.into(),
            duration: None,
            image_url: None,
            description: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LONG_ID: u64 = 1_723_015_840_060_750_309;
    const ROUNDED_ID: u64 = 1_723_015_840_060_750_300;

    fn movie() -> MediaEntry {
        MediaEntry {
            name: "Inception".into(),
            media_type: MediaType::Movie,
            year: Some("2010".into()),
            ..Default::default()
        }
    }

    #[test]
    fn records_saved_before_backdrops_still_load() {
        let json = r#"{"id":1,"name":"x","slug":"","provider":0,"provider_name":"","language":"","media_type":"Movie","alternative_names":[],"year":null,"score":null,"image_url":null,"description":null}"#;
        let entry: MediaEntry = serde_json::from_str(json).unwrap();
        assert_eq!((entry.id, entry.backdrop_url), (1, None));
    }

    #[test]
    fn a_row_takes_only_titles_it_does_not_have() {
        let titles = |ids: &[u64]| {
            ids.iter()
                .map(|id| MediaEntry { id: *id, ..movie() })
                .collect::<Vec<_>>()
        };
        let mut shelf = Shelf::default();
        shelf.extend(titles(&[1, 2]));
        shelf.extend(titles(&[2, 3, 3]));
        assert_eq!(shelf.entries, titles(&[1, 2, 3]));
    }

    #[test]
    fn episode_synopses_are_never_persisted() {
        let episode = Episode {
            description: Some("Plot".into()),
            ..Episode::numbered(1, "Pilot")
        };
        let json = serde_json::to_value(&episode).unwrap();
        assert!(json.get("description").is_none());
        let restored: Episode = serde_json::from_value(json).unwrap();
        assert_eq!(restored.description, None);
    }

    #[cfg(feature = "desktop")]
    #[test]
    fn display_title_appends_year_when_known() {
        assert_eq!(movie().display_title(), "Inception (2010)");
        let untitled = MediaEntry {
            year: None,
            ..movie()
        };
        assert_eq!(untitled.display_title(), "Inception");
    }

    #[test]
    fn is_movie_follows_media_type() {
        assert!(movie().is_movie());
        assert!(!MediaEntry::default().is_movie());
    }

    #[test]
    fn episode_label_adds_the_name_only_when_present() {
        assert_eq!(Episode::numbered(3, "").code(1), "S01E03");
        assert_eq!(Episode::numbered(3, "").label(1), "S01E03");
        assert_eq!(Episode::numbered(12, "Pilot").label(10), "S10E12 - Pilot");
    }

    #[cfg(feature = "desktop")]
    #[test]
    fn episode_title_includes_name_only_when_present() {
        let show = MediaEntry {
            name: "Lost".into(),
            ..Default::default()
        };
        assert_eq!(
            show.title(Some(1), Some(&Episode::numbered(3, ""))),
            "Lost S01E03"
        );
        assert_eq!(
            show.title(Some(2), Some(&Episode::numbered(5, "Pilot"))),
            "Lost S02E05 - Pilot"
        );
        assert_eq!(show.title(Some(2), None), "Lost");
    }

    #[test]
    fn next_episode_picks_lowest_higher_number() {
        let episodes = [
            Episode::numbered(3, ""),
            Episode::numbered(1, ""),
            Episode::numbered(2, ""),
        ];
        let after =
            |number| next_episode(&episodes, &Episode::numbered(number, "")).map(|e| e.number);
        assert_eq!(after(1), Some(2));
        assert!(after(3).is_none());
    }

    #[test]
    fn episodes_sharing_a_number_are_all_visited() {
        let special = Episode {
            id: 99,
            ..Episode::numbered(4, "")
        };
        let episodes = [
            Episode::numbered(3, ""),
            special.clone(),
            Episode::numbered(4, ""),
            Episode::numbered(5, ""),
        ];
        let walk: Vec<u64> =
            std::iter::successors(episodes.first(), |e| next_episode(&episodes, e))
                .map(|e| e.id)
                .collect();
        assert_eq!(walk, [3, 4, 99, 5]);
    }

    #[test]
    fn a_fractional_episode_keeps_its_own_place_name_and_identity() {
        let half = Episode {
            id: 75,
            part: Some(50),
            ..Episode::numbered(7, "")
        };
        let episodes = [
            Episode::numbered(8, ""),
            half.clone(),
            Episode::numbered(7, ""),
        ];
        assert_eq!(next_episode(&episodes, &episodes[2]), Some(&half));
        assert_eq!(next_episode(&episodes, &half), Some(&episodes[0]));
        assert_eq!(
            (half.code(1), half.number_text()),
            ("S01E07.5".into(), "7.5".into())
        );
        let entry = MediaEntry::default();
        assert!(!same_place(
            (&entry, Some(1), Some(&half)),
            (&entry, Some(1), Some(&episodes[2]))
        ));
        let whole = serde_json::to_value(&episodes[2]).unwrap();
        assert!(whole.get("part").is_none());
        let restored: Episode = serde_json::from_value(whole).unwrap();
        assert_eq!(restored.part, None);
    }

    #[test]
    fn a_title_saved_before_ids_were_cut_is_the_title_a_search_finds() {
        let slug = "/programmi/montalbano.json";
        let found = MediaEntry {
            id: stable_hash(slug),
            slug: slug.into(),
            ..Default::default()
        };
        let pilot = Episode::numbered(1, "");
        for id in [LONG_ID, ROUNDED_ID] {
            let saved = MediaEntry {
                id,
                ..found.clone()
            };
            assert_eq!(saved.key(), found.key());
            assert!(same_place(
                (&saved, Some(1), Some(&pilot)),
                (&found, Some(1), Some(&pilot))
            ));
        }
    }

    #[test]
    fn an_episode_saved_before_ids_were_cut_keeps_the_bits_of_its_id() {
        let current = Episode {
            id: stable_hash("/programmi/montalbano.json"),
            ..Episode::numbered(3, "")
        };
        for id in [LONG_ID, ROUNDED_ID] {
            let moved = Episode {
                id,
                ..Episode::numbered(9, "")
            };
            assert!(current.matches(&moved));
            assert!(!Episode::numbered(9, "").matches(&moved));
        }
    }

    #[test]
    fn an_episode_hashed_differently_is_found_by_its_place_and_title() {
        let saved = Episode {
            id: LONG_ID,
            ..Episode::numbered(3, "Finale")
        };
        assert!(Episode::numbered(3, "Finale").matches(&saved));
        assert!(!Episode::numbered(3, "Pilot").matches(&saved));
        assert!(!Episode::numbered(4, "Finale").matches(&saved));
    }

    #[test]
    fn an_episode_saved_with_a_current_id_is_found_by_that_id_alone() {
        let saved = Episode {
            id: 41,
            ..Episode::numbered(3, "")
        };
        assert!(saved.matches(&saved));
        assert!(!Episode::numbered(3, "").matches(&saved));
    }

    #[test]
    fn two_episodes_with_one_number_are_two_places() {
        let show = MediaEntry::default();
        let third = Episode::numbered(3, "");
        let special = Episode {
            id: 99,
            ..third.clone()
        };
        let renamed = Episode::numbered(3, "Renamed");
        let at = |episode| (&show, Some(1), Some(episode));
        assert!(!same_place(at(&third), at(&special)));
        assert!(same_place(at(&third), at(&renamed)));
        assert!(!same_place((&show, Some(2), Some(&third)), at(&third)));
        assert!(!same_place((&show, None, None), at(&third)));
        assert!(same_place((&show, None, None), (&show, None, None)));
    }

    #[test]
    fn an_unreadable_number_comes_after_the_highest_one() {
        let read = vec![Some((1, None)), None, Some((12, Some(50))), None];
        assert_eq!(
            numbering(read).collect::<Vec<_>>(),
            [(1, None), (13, None), (12, Some(50)), (14, None)]
        );
        assert_eq!(
            numbering(vec![None, None]).collect::<Vec<_>>(),
            [(1, None), (2, None)]
        );
    }

    #[test]
    fn media_entry_json_shape_is_stable() {
        let json = serde_json::to_value(movie()).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "id": 0, "name": "Inception", "slug": "", "provider": 0,
                "provider_name": "", "language": "", "media_type": "Movie",
                "alternative_names": [], "year": "2010", "score": null,
                "image_url": null, "backdrop_url": null, "description": null
            })
        );
    }
}
