use super::{
    Details, Episode, Http, MediaEntry, MediaType, Page, Provider, ProviderError, ProviderResult,
    Shelf, ShelfKind, StreamUrl, fetch_json, fetch_text, fetch_vixcloud, items, merge, non_blank,
    subdomain, uint, year,
};
use crate::i18n::Lang;
use async_trait::async_trait;
use dioxus::logger::tracing::warn;
use futures::future::join_all;
use regex::{Captures, Regex};
use serde_json::{Value, json};
use std::collections::{HashSet, VecDeque};
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

const IMAGE_TYPES: [&str; 4] = ["poster", "cover", "cover_mobile", "background"];
const BACKDROP_TYPES: [&str; 2] = ["background", "cover"];
const IMAGES_PATH: &str = "/images/";
const SLIDERS_PER_REQUEST: usize = 6;
const BROWSE_PAGE_SIZE: usize = 60;
const BROWSE_MAX_PAGES: usize = 17;

pub struct StreamingCommunity {
    client: Http,
    base: String,
    cdn: String,
    langs: [&'static str; 2],
    pending: Mutex<VecDeque<Value>>,
}

impl StreamingCommunity {
    pub fn new(client: Http, base: String, lang: Lang) -> Self {
        Self {
            client,
            cdn: subdomain(&base, "cdn"),
            base,
            langs: match lang {
                Lang::It => ["it", "en"],
                Lang::En => ["en", "it"],
            },
            pending: Mutex::default(),
        }
    }

    async fn page(&self, path: &str, query: &[(&str, &str)]) -> ProviderResult<Value> {
        let request = self.client.get(format!("{}{path}", self.base)).query(query);
        data_page(&fetch_text(request).await?)
    }

    fn title_path(&self, entry: &MediaEntry) -> String {
        format!("/{}/titles/{}-{}", self.langs[0], entry.id, entry.slug)
    }

    fn titles<'a>(
        &'a self,
        titles: impl Iterator<Item = &'a Value> + 'a,
        lang: &'a str,
    ) -> impl Iterator<Item = MediaEntry> + 'a {
        titles.filter_map(move |t| self.parse_title(t, lang))
    }

    fn parse_title(&self, v: &Value, lang: &str) -> Option<MediaEntry> {
        let name = v["name"].as_str().filter(|n| !n.is_empty())?.to_owned();
        Some(MediaEntry {
            id: v["id"].as_u64()?,
            slug: v["slug"].as_str().unwrap_or_default().to_owned(),
            language: lang.to_owned(),
            media_type: match v["type"].as_str() {
                Some("film" | "movie" | "ova") => MediaType::Movie,
                _ => MediaType::Series,
            },
            alternative_names: v["original_name"]
                .as_str()
                .filter(|o| !o.is_empty() && *o != name)
                .map(String::from)
                .into_iter()
                .collect(),
            year: release_year(v),
            score: v["score"].as_str().map(String::from),
            image_url: self.image(v),
            backdrop_url: self.find_image(v, &BACKDROP_TYPES),
            logo_url: self.find_image(v, &["logo"]),
            description: description(v),
            coming_soon: v["coming_soon"] == true,
            name,
            ..Default::default()
        })
    }

    fn image(&self, v: &Value) -> Option<String> {
        self.find_image(v, &IMAGE_TYPES).or_else(|| {
            let first = v["images"].as_array()?.first()?["filename"].as_str()?;
            Some(self.cdn_image(first))
        })
    }

    fn find_image(&self, v: &Value, kinds: &[&str]) -> Option<String> {
        let images = v["images"].as_array()?;
        kinds
            .iter()
            .find_map(|kind| {
                images
                    .iter()
                    .filter(|i| i["type"] == *kind)
                    .find_map(|i| i["filename"].as_str())
            })
            .map(|f| self.cdn_image(f))
    }

    fn cdn_image(&self, filename: &str) -> String {
        format!("{}{IMAGES_PATH}{filename}", self.cdn)
    }

    fn shelves(&self, sliders: &Value) -> Vec<Shelf> {
        items(sliders).filter_map(|s| self.shelf(s)).collect()
    }

    fn shelf(&self, slider: &Value) -> Option<Shelf> {
        let title = slider["label"].as_str().and_then(non_blank)?;
        let first = |path, genre| {
            Some(Page {
                path,
                genre,
                number: 1,
            })
        };
        let (kind, next) = match slider["name"].as_str() {
            Some("trending") => (ShelfKind::Trending, first("trending", None)),
            Some("latest") => (ShelfKind::Plain, first("latest", None)),
            Some("top10") => (ShelfKind::Ranked, None),
            Some("genre") => (ShelfKind::Plain, first("genre", Some(title.clone()))),
            _ => (ShelfKind::Plain, None),
        };
        let mut shelf = Shelf {
            title,
            kind,
            next,
            ..Shelf::default()
        };
        shelf.extend(self.titles(items(&slider["titles"]), self.langs[0]));
        (!shelf.entries.is_empty()).then_some(shelf)
    }

    fn parse_episodes(&self, page: &Value) -> Vec<Episode> {
        let mut episodes: Vec<Episode> = items(&page["props"]["loadedSeason"]["episodes"])
            .filter_map(|ep| {
                Some(Episode {
                    id: ep["id"].as_u64()?,
                    number: uint(&ep["number"])?,
                    part: None,
                    name: ep["name"].as_str().unwrap_or_default().to_owned(),
                    duration: uint(&ep["duration"]),
                    image_url: self.image(ep),
                    description: ep["plot"].as_str().and_then(non_blank),
                })
            })
            .collect();
        episodes.sort_by_key(Episode::sequence);
        episodes
    }

    fn pending(&self) -> MutexGuard<'_, VecDeque<Value>> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn release_year(v: &Value) -> Option<String> {
    translation(v, &["first_air_date", "release_date"], year).or_else(|| {
        ["last_air_date", "release_date"]
            .iter()
            .find_map(|k| v[k].as_str().and_then(year))
    })
}

fn description(v: &Value) -> Option<String> {
    translation(v, &["description", "overview", "plot"], non_blank).or_else(|| {
        ["plot", "description", "overview"]
            .iter()
            .find_map(|k| v[k].as_str().and_then(non_blank))
    })
}

fn translation(v: &Value, keys: &[&str], parse: impl Fn(&str) -> Option<String>) -> Option<String> {
    items(&v["translations"])
        .filter(|t| t["key"].as_str().is_some_and(|k| keys.contains(&k)))
        .find_map(|t| t["value"].as_str().and_then(&parse))
}

fn parse_seasons(page: &Value) -> Vec<u32> {
    let mut seasons: Vec<u32> = items(&page["props"]["title"]["seasons"])
        .filter_map(|s| uint(&s["number"]))
        .collect();
    seasons.sort_unstable();
    seasons
}

fn genres(page: &Value) -> Vec<String> {
    items(&page["props"]["genres"])
        .filter_map(|g| g["name"].as_str().map(String::from))
        .collect()
}

fn slider_requests(genres: Vec<String>) -> VecDeque<Value> {
    let sliders: Vec<Value> = std::iter::once(json!({ "name": "upcoming" }))
        .chain(
            genres
                .into_iter()
                .map(|genre| json!({ "name": "genre", "genre": genre })),
        )
        .collect();
    sliders
        .chunks(SLIDERS_PER_REQUEST)
        .map(|chunk| json!({ "sliders": chunk }))
        .collect()
}

pub(super) fn data_page(html: &str) -> ProviderResult<Value> {
    static DATA_PAGE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"\sdata-page=(?:"([^"]*)"|'([^']*)')"#).unwrap());
    let data = DATA_PAGE
        .captures(html)
        .and_then(|found| found.get(1).or(found.get(2)))
        .ok_or_else(|| ProviderError::Parse("No data-page JSON found".into()))?;
    Ok(serde_json::from_str(&unescape(data.as_str()))?)
}

fn iframe_src(html: &str) -> Option<String> {
    static IFRAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<iframe\s[^>]*>").unwrap());
    static SRC: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"\ssrc=['"]([^'"]+)['"]"#).unwrap());
    static DATA_SRC: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"\sdata-src=['"]([^'"]+)['"]"#).unwrap());
    IFRAME.find_iter(html).find_map(|tag| {
        [&SRC, &DATA_SRC]
            .into_iter()
            .find_map(|attribute| attribute.captures(tag.as_str()))
            .map(|found| unescape(&found[1]))
    })
}

fn unescape(text: &str) -> String {
    static ENTITY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"&(?:#([0-9]+)|#[xX]([0-9a-fA-F]+)|(quot|apos|lt|gt|amp));").unwrap()
    });
    ENTITY
        .replace_all(text, |found: &Captures| {
            let decoded = match (found.get(1), found.get(2), found.get(3)) {
                (Some(decimal), ..) => decimal.as_str().parse().ok().and_then(char::from_u32),
                (_, Some(hex), _) => u32::from_str_radix(hex.as_str(), 16)
                    .ok()
                    .and_then(char::from_u32),
                (.., Some(name)) => match name.as_str() {
                    "quot" => Some('"'),
                    "apos" => Some('\''),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    _ => Some('&'),
                },
                _ => None,
            };
            decoded.map_or_else(|| found[0].to_owned(), String::from)
        })
        .into_owned()
}

#[async_trait(?Send)]
impl Provider for StreamingCommunity {
    fn name(&self) -> &'static str {
        "StreamingCommunity"
    }

    async fn search(&self, query: &str) -> ProviderResult<Vec<MediaEntry>> {
        let results = join_all(self.langs.map(|lang| async move {
            let page = self
                .page(&format!("/{lang}/search"), &[("q", query)])
                .await
                .inspect_err(|e| warn!("StreamingCommunity {lang} search failed: {e}"))?;
            Ok(self
                .titles(items(&page["props"]["titles"]), lang)
                .collect::<Vec<_>>())
        }))
        .await;
        let mut entries = merge(results)?;
        let mut seen = HashSet::new();
        entries.retain(|entry| seen.insert(entry.id));
        Ok(entries)
    }

    async fn seasons(&self, entry: &MediaEntry) -> ProviderResult<Vec<u32>> {
        Ok(self.details(entry).await?.seasons)
    }

    async fn details(&self, entry: &MediaEntry) -> ProviderResult<Details> {
        let page = self.page(&self.title_path(entry), &[]).await?;
        let title = self.parse_title(&page["props"]["title"], self.langs[0]);
        Ok(Details {
            entry: title.map_or_else(
                || entry.clone(),
                |title| MediaEntry {
                    provider: entry.provider,
                    provider_name: entry.provider_name.clone(),
                    ..title
                },
            ),
            seasons: parse_seasons(&page),
        })
    }

    async fn episodes(&self, entry: &MediaEntry, season: u32) -> ProviderResult<Vec<Episode>> {
        let path = format!("{}/season-{season}", self.title_path(entry));
        let page = self.page(&path, &[]).await?;
        Ok(self.parse_episodes(&page))
    }

    async fn stream(
        &self,
        entry: &MediaEntry,
        _season: Option<u32>,
        episode: Option<&Episode>,
    ) -> ProviderResult<StreamUrl> {
        let lang = self.langs[0];
        fetch_vixcloud(&self.client, &self.base, async || {
            let mut iframe = self
                .client
                .get(format!("{}/{lang}/iframe/{}", self.base, entry.id));
            if let Some(ep) = episode {
                iframe = iframe.query(&[
                    ("episode_id", ep.id.to_string()),
                    ("next_episode", "1".into()),
                ]);
            }
            iframe_src(&fetch_text(iframe).await?)
                .ok_or_else(|| ProviderError::Parse("No iframe src found".into()))
        })
        .await
    }

    async fn catalog(&self) -> ProviderResult<Vec<Shelf>> {
        let page = self.page(&format!("/{}", self.langs[0]), &[]).await?;
        *self.pending() = slider_requests(genres(&page));
        let shelves = self.shelves(&page["props"]["sliders"]);
        if shelves.is_empty() {
            return self.catalog_more().await;
        }
        Ok(shelves)
    }

    async fn catalog_more(&self) -> ProviderResult<Vec<Shelf>> {
        loop {
            let Some(sliders) = self.pending().pop_front() else {
                return Ok(Vec::new());
            };
            let request = self
                .client
                .post(format!("{}/api/sliders/fetch", self.base))
                .query(&[("lang", self.langs[0])])
                .json(&sliders);
            let page = fetch_json(request)
                .await
                .inspect_err(|_| self.pending().push_back(sliders))?;
            let shelves = self.shelves(&page);
            if !shelves.is_empty() {
                return Ok(shelves);
            }
        }
    }

    async fn browse(&self, page: &Page) -> ProviderResult<(Vec<MediaEntry>, Option<Page>)> {
        let (lang, number) = (self.langs[0], page.number.to_string());
        let mut query = vec![("lang", lang), ("page", number.as_str())];
        if let Some(genre) = &page.genre {
            query.push(("g", genre.as_str()));
        }
        let json = fetch_json(
            self.client
                .get(format!("{}/{lang}/browse/{}", self.base, page.path))
                .query(&query)
                .header("accept", "application/json")
                .header("x-requested-with", "XMLHttpRequest"),
        )
        .await?;
        let titles = &json["titles"];
        let more = items(titles).count() >= BROWSE_PAGE_SIZE && page.number < BROWSE_MAX_PAGES;
        let next = more.then(|| Page {
            number: page.number + 1,
            ..page.clone()
        });
        Ok((self.titles(items(titles), lang).collect(), next))
    }

    fn moved_image(&self, url: &str) -> Option<String> {
        let (_, filename) = url.split_once(IMAGES_PATH)?;
        Some(self.cdn_image(filename))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::check::serve;

    fn provider() -> StreamingCommunity {
        StreamingCommunity {
            client: Http::new(std::time::Duration::from_secs(1)),
            base: "https://streamingcommunity.test".into(),
            cdn: "https://cdn.streamingcommunity.test".into(),
            langs: ["it", "en"],
            pending: Mutex::default(),
        }
    }

    fn ids(entries: &[MediaEntry]) -> Vec<u64> {
        entries.iter().map(|e| e.id).collect()
    }

    #[test]
    fn cdn_prefixes_the_site_host() {
        let provider = StreamingCommunity::new(
            Http::new(std::time::Duration::from_secs(1)),
            "https://streamingcommunity.test".into(),
            Lang::It,
        );
        assert_eq!(provider.cdn, "https://cdn.streamingcommunity.test");
        let www = StreamingCommunity::new(
            Http::new(std::time::Duration::from_secs(1)),
            "https://www.streamingcommunity.test".into(),
            Lang::It,
        );
        assert_eq!(www.cdn, "https://cdn.streamingcommunity.test");
    }

    #[test]
    fn a_saved_image_follows_the_site_to_its_new_domain() {
        assert_eq!(
            provider()
                .moved_image("https://cdn.streamingcommunity.old/images/poster.webp")
                .as_deref(),
            Some("https://cdn.streamingcommunity.test/images/poster.webp")
        );
        assert_eq!(
            provider().moved_image("https://elsewhere/poster.webp"),
            None
        );
    }

    #[test]
    fn parse_title_maps_fields() {
        let title = json!({
            "id": 42, "name": "Dune", "slug": "dune", "type": "movie", "coming_soon": true,
            "original_name": "Dune: Part One", "score": "8.1",
            "translations": [
                { "key": "release_date", "value": null },
                { "key": "release_date", "value": "2021-09-15" },
                { "key": "plot", "value": "  Spice.  " }
            ],
            "images": [
                { "type": "background", "filename": "bg.webp" },
                { "type": "logo", "filename": "logo.svg" },
                { "type": "poster" },
                { "type": "poster", "filename": "poster.webp" }
            ]
        });
        let entry = provider().parse_title(&title, "en").unwrap();
        assert_eq!(entry.id, 42);
        assert_eq!(entry.name, "Dune");
        assert_eq!(entry.slug, "dune");
        assert_eq!(entry.language, "en");
        assert_eq!(entry.media_type, MediaType::Movie);
        assert_eq!(entry.alternative_names, ["Dune: Part One"]);
        assert_eq!(entry.year.as_deref(), Some("2021"));
        assert_eq!(entry.score.as_deref(), Some("8.1"));
        assert_eq!(entry.description.as_deref(), Some("Spice."));
        assert_eq!(
            entry.image_url.as_deref(),
            Some("https://cdn.streamingcommunity.test/images/poster.webp")
        );
        assert_eq!(
            entry.backdrop_url.as_deref(),
            Some("https://cdn.streamingcommunity.test/images/bg.webp")
        );
        assert_eq!(
            entry.logo_url.as_deref(),
            Some("https://cdn.streamingcommunity.test/images/logo.svg")
        );
        assert!(entry.coming_soon);
    }

    #[test]
    fn parse_title_falls_back_to_top_level_fields() {
        let title = json!({
            "id": 1, "name": "Show", "type": "tv", "original_name": "Show",
            "last_air_date": "2019-01-01", "plot": " ", "overview": "Story",
            "images": [{ "type": "logo", "filename": "logo.png" }]
        });
        let entry = provider().parse_title(&title, "it").unwrap();
        assert_eq!(entry.media_type, MediaType::Series);
        assert_eq!(entry.alternative_names, Vec::<String>::new());
        assert_eq!(entry.year.as_deref(), Some("2019"));
        assert_eq!(entry.description.as_deref(), Some("Story"));
        assert_eq!(
            entry.image_url.as_deref(),
            Some("https://cdn.streamingcommunity.test/images/logo.png")
        );
        assert_eq!(entry.backdrop_url, None);
        assert!(!entry.coming_soon);
    }

    #[test]
    fn parse_title_requires_id_and_name() {
        assert!(
            provider()
                .parse_title(&json!({ "name": "x" }), "it")
                .is_none()
        );
        assert!(provider().parse_title(&json!({ "id": 1 }), "it").is_none());
        assert!(
            provider()
                .parse_title(&json!({ "id": 1, "name": "" }), "it")
                .is_none()
        );
    }

    #[test]
    fn parse_seasons_sorts_numbers() {
        let page = json!({ "props": { "title": { "seasons": [
            { "number": 2 }, { "number": 1 }, { "number": "3" }, { "id": 4 }
        ]}}});
        assert_eq!(parse_seasons(&page), [1, 2]);
        assert_eq!(parse_seasons(&json!({})), Vec::<u32>::new());
    }

    #[test]
    fn parse_episodes_reads_the_loaded_season() {
        let page = json!({ "props": { "loadedSeason": { "episodes": [
            { "id": 12, "number": 2, "name": "Two", "duration": 45, "plot": " Plot ",
              "images": [{ "type": "cover", "filename": "e2.webp" }] },
            { "id": 11, "number": 1, "name": null },
            { "id": 13, "name": "No number" }
        ]}}});
        let episodes = provider().parse_episodes(&page);
        assert_eq!(episodes.len(), 2);
        assert_eq!((episodes[0].id, episodes[0].number), (11, 1));
        assert_eq!(episodes[0].name, "");
        assert_eq!(
            (episodes[1].name.as_str(), episodes[1].duration),
            ("Two", Some(45))
        );
        assert_eq!(episodes[1].description.as_deref(), Some("Plot"));
        assert_eq!(
            episodes[1].image_url.as_deref(),
            Some("https://cdn.streamingcommunity.test/images/e2.webp")
        );
    }

    #[test]
    fn sliders_become_shelves_that_know_where_they_go_on() {
        let sliders = json!([
            { "name": "trending", "label": "Hot", "titles": [
                { "id": 1, "name": "A" }, { "id": 1, "name": "A" }, { "id": 2, "name": "B" }
            ]},
            { "name": "top10", "label": "Top 10", "titles": [{ "id": 2, "name": "B" }] },
            { "name": "genre", "label": "Crime", "titles": [{ "id": 3, "name": "C" }] },
            { "name": "genre", "label": "Empty", "titles": [] }
        ]);
        let shelves = provider().shelves(&sliders);
        let page = |path, genre: Option<&str>| {
            Some(Page {
                path,
                genre: genre.map(String::from),
                number: 1,
            })
        };
        let read: Vec<_> = shelves
            .into_iter()
            .map(|s| (s.title, s.kind, ids(&s.entries), s.next))
            .collect();
        assert_eq!(
            read,
            [
                (
                    "Hot".into(),
                    ShelfKind::Trending,
                    vec![1, 2],
                    page("trending", None)
                ),
                ("Top 10".into(), ShelfKind::Ranked, vec![2], None),
                (
                    "Crime".into(),
                    ShelfKind::Plain,
                    vec![3],
                    page("genre", Some("Crime"))
                ),
            ]
        );
    }

    #[tokio::test]
    async fn a_search_that_fails_and_finds_nothing_is_an_error() {
        let (base, _) = serve(&[(404, ""), (404, "")]).await;
        let provider = StreamingCommunity { base, ..provider() };
        assert!(provider.search("dark").await.is_err());
    }

    #[tokio::test]
    async fn a_home_without_rows_asks_for_the_next_and_again_for_a_failed_batch() {
        let (base, requests) = serve(&[
            (
                200,
                r#"<div id="app" data-page='{"props":{"genres":[{"name":"g1"},{"name":"g2"},{"name":"g3"},{"name":"g4"},{"name":"g5"},{"name":"g6"},{"name":"g7"},{"name":"g8"},{"name":"g9"},{"name":"g10"},{"name":"g11"},{"name":"g12"}]}}'></div>"#,
            ),
            (404, ""),
            (200, "[]"),
            (
                200,
                r#"[{"name":"genre","label":"g12","titles":[{"id":2,"name":"B"}]}]"#,
            ),
            (
                200,
                r#"[{"name":"genre","label":"g1","titles":[{"id":1,"name":"A"}]}]"#,
            ),
        ])
        .await;
        let provider = StreamingCommunity { base, ..provider() };
        assert!(provider.catalog().await.is_err());
        assert_eq!(provider.catalog_more().await.unwrap()[0].title, "g12");
        assert_eq!(provider.catalog_more().await.unwrap()[0].title, "g1");
        assert_eq!(provider.catalog_more().await.unwrap(), []);
        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 5);
        for asked in [&requests[1], &requests[4]] {
            assert!(asked.starts_with("POST /api/sliders/fetch?lang=it "));
            assert!(asked.contains(r#""name":"upcoming""#));
        }
    }

    #[tokio::test]
    async fn a_shelf_goes_on_until_a_page_is_not_full() {
        const FULL: &str = concat!(
            r#"{"titles":[{"id":1,"name":"A"}"#,
            ",0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0",
            ",0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"
        );
        let (base, requests) = serve(&[
            (200, FULL),
            (200, FULL),
            (200, r#"{"titles":[{"id":2,"name":"B"}]}"#),
        ])
        .await;
        let provider = StreamingCommunity { base, ..provider() };
        let page = |number| Page {
            path: "genre",
            genre: Some("Drama".into()),
            number,
        };
        let (titles, next) = provider.browse(&page(1)).await.unwrap();
        assert_eq!((ids(&titles), next), (vec![1], Some(page(2))));
        assert_eq!(
            provider.browse(&page(BROWSE_MAX_PAGES)).await.unwrap().1,
            None
        );
        assert_eq!(provider.browse(&page(2)).await.unwrap().1, None);
        assert_eq!(
            requests.lock().unwrap()[0].split(' ').nth(1),
            Some("/it/browse/genre?lang=it&page=1&g=Drama")
        );
    }

    #[tokio::test]
    async fn an_english_interface_reads_english_titles_first() {
        let (base, requests) = serve(&[(
            200,
            r#"<div id="app" data-page='{"props":{"sliders":[{"name":"latest","label":"New","titles":[{"id":1,"name":"A"}]}]}}'></div>"#,
        )])
        .await;
        let provider =
            StreamingCommunity::new(Http::new(std::time::Duration::from_secs(1)), base, Lang::En);
        let shelves = provider.catalog().await.unwrap();
        assert_eq!(shelves[0].entries[0].language, "en");
        assert_eq!(requests.lock().unwrap()[0].split(' ').nth(1), Some("/en"));
    }

    #[tokio::test]
    async fn an_episode_is_asked_for_by_its_own_id() {
        let (base, requests) = serve(&[(200, "")]).await;
        let provider = StreamingCommunity { base, ..provider() };
        let entry = MediaEntry {
            id: 5,
            ..Default::default()
        };
        let episode = Episode {
            id: 11,
            ..Episode::numbered(1, "")
        };
        assert!(
            provider
                .stream(&entry, Some(1), Some(&episode))
                .await
                .is_err()
        );
        assert!(
            requests.lock().unwrap()[0]
                .starts_with("GET /it/iframe/5?episode_id=11&next_episode=1 ")
        );
    }

    #[tokio::test]
    async fn details_come_in_the_interface_language_and_keep_the_provider() {
        let (base, requests) = serve(&[(
            200,
            r#"<div id="app" data-page='{"props":{"title":{"id":5,"name":"Lupin","slug":"x","type":"tv","plot":"Inspired by","seasons":[{"number":2},{"number":1}]}}}'></div>"#,
        )])
        .await;
        let provider = StreamingCommunity {
            base,
            langs: ["en", "it"],
            ..provider()
        };
        let entry = MediaEntry {
            id: 5,
            slug: "x".into(),
            provider: 3,
            provider_name: "StreamingCommunity".into(),
            description: Some("Ispirandosi".into()),
            ..Default::default()
        };
        let details = provider.details(&entry).await.unwrap();
        assert_eq!(details.seasons, [1, 2]);
        assert_eq!(
            (
                details.entry.description.as_deref(),
                details.entry.language.as_str()
            ),
            (Some("Inspired by"), "en")
        );
        assert_eq!(details.entry.key(), entry.key());
        assert_eq!(details.entry.provider_name, entry.provider_name);
        assert_eq!(
            requests.lock().unwrap()[0].split(' ').nth(1),
            Some("/en/titles/5-x")
        );
    }

    #[test]
    fn data_page_reads_app_attribute() {
        let html = r#"<div id="app" data-page="{&quot;version&quot;:&quot;v1&quot;}"></div>"#;
        assert_eq!(data_page(html).unwrap()["version"], "v1");
        let escaped = r#"<div id="app" data-page="{&quot;t&quot;:&quot;Tom &amp;amp; Jerry&#39;s &lt;b&gt;&quot;}"></div>"#;
        assert_eq!(data_page(escaped).unwrap()["t"], "Tom &amp; Jerry's <b>");
        let apostrophes = r#"<div id="app" data-page="{&quot;t&quot;:&quot;L&#039;amica &#x27;geniale&apos; &#xD800;&quot;}"></div>"#;
        assert_eq!(
            data_page(apostrophes).unwrap()["t"],
            "L'amica 'geniale' &#xD800;"
        );
        assert!(data_page("<div id=\"app\"></div>").is_err());
    }

    #[test]
    fn slider_requests_respect_the_server_limit() {
        let requests = slider_requests((0..12).map(|i| format!("g{i}")).collect());
        assert_eq!(requests.len(), 3);
        assert!(
            requests
                .iter()
                .all(|r| items(&r["sliders"]).count() <= SLIDERS_PER_REQUEST)
        );
        assert_eq!(
            requests[2],
            json!({ "sliders": [{ "name": "genre", "genre": "g11" }] })
        );
    }

    #[test]
    fn iframe_src_prefers_src_then_data_src() {
        assert_eq!(
            iframe_src(r#"<iframe src="https://a"></iframe>"#).as_deref(),
            Some("https://a")
        );
        assert_eq!(
            iframe_src(r#"<iframe data-src="https://b"></iframe>"#).as_deref(),
            Some("https://b")
        );
        assert_eq!(
            iframe_src("<iframe\n  data-src=\"https://b\"\n  src=\"https://a?x=1&amp;y=2\"\n>")
                .as_deref(),
            Some("https://a?x=1&y=2")
        );
        assert_eq!(
            iframe_src(r#"<script>w('<iframe width="1" src="https://c">')</script>"#).as_deref(),
            Some("https://c")
        );
        assert!(iframe_src("<p></p>").is_none());
    }
}
