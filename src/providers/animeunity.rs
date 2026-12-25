use super::streaming_community::data_page;
use super::{
    Episode, EpisodeOrder, Http, MediaEntry, MediaType, Provider, ProviderError, ProviderResult,
    StreamUrl, fetch_json, fetch_text, fetch_vixcloud, items, non_blank, subdomain, uint,
};
use async_trait::async_trait;
use futures::future::try_join_all;
use serde_json::Value;
use std::collections::BTreeSet;

const DUBBED_IDS: u64 = 1 << 32;
const MAX_EPISODE_TABS: usize = 100;
const IMAGES_HOST: &str = "https://img.animeunity.";

pub struct AnimeUnity {
    client: Http,
    base: String,
}

impl AnimeUnity {
    pub fn new(client: Http, base: String) -> Self {
        Self { client, base }
    }
}

fn is_dubbed(version: &Value) -> bool {
    version["language"] == "ita"
}

fn parse_versions(record: &Value) -> impl Iterator<Item = MediaEntry> + '_ {
    let versions: BTreeSet<bool> = items(&record["variants"]).map(is_dubbed).collect();
    let both = versions.len() == 2;
    versions.into_iter().filter_map(move |dubbed| {
        let mut entry = parse_version(record, dubbed)?;
        if dubbed && both {
            entry.id += DUBBED_IDS;
        }
        Some(entry)
    })
}

fn parse_version(record: &Value, dubbed: bool) -> Option<MediaEntry> {
    let id = u64::from(uint(&record["id"])?);
    let title = record["title"].as_str().and_then(non_blank)?;
    let image = |kind: &str| record["images"][kind].as_str().and_then(non_blank);
    Some(MediaEntry {
        id,
        slug: record["slug"].as_str().unwrap_or_default().to_owned(),
        language: if dubbed { "it" } else { "ja" }.into(),
        media_type: if record["type"] == "movie" {
            MediaType::Movie
        } else {
            MediaType::Series
        },
        alternative_names: ["title_ja", "title_it"]
            .iter()
            .filter_map(|k| record[k].as_str().and_then(non_blank))
            .filter(|name| *name != title)
            .collect(),
        year: uint(&record["year"]).map(|year| year.to_string()),
        score: record["score"].as_str().map(String::from),
        image_url: image("poster"),
        backdrop_url: image("banner").or_else(|| image("cover")),
        description: record["plot"].as_str().and_then(non_blank),
        name: if dubbed {
            format!("{title} (ITA)")
        } else {
            title
        },
        ..Default::default()
    })
}

fn later_tabs(tab: &Value) -> ProviderResult<impl Iterator<Item = u32> + use<>> {
    let field = |key: &str| {
        uint(&tab[key]).ok_or_else(|| ProviderError::Parse(format!("No {key} of episodes")))
    };
    let (first, size, total) = (field("offset")?, field("tab_size")?, field("total")?);
    Ok((first..first.saturating_add(total))
        .step_by(size.max(1) as usize)
        .skip(1)
        .take(MAX_EPISODE_TABS))
}

fn order(start: &Value) -> Option<EpisodeOrder> {
    let hundredths = (start.as_f64()? * 100.0).round() as u32;
    let part = (hundredths % 100) as u8;
    Some((hundredths / 100, (part > 0).then_some(part)))
}

#[async_trait(?Send)]
impl Provider for AnimeUnity {
    fn name(&self) -> &'static str {
        "AnimeUnity"
    }

    async fn search(&self, query: &str) -> ProviderResult<Vec<MediaEntry>> {
        let request = self
            .client
            .get(format!("{}/api/archive", self.base))
            .query(&[("query", query)]);
        let found = fetch_json(request).await?;
        let titles = found["data"]
            .as_array()
            .ok_or_else(|| ProviderError::Parse("No data array in search response".into()))?;
        Ok(titles.iter().flat_map(parse_versions).collect())
    }

    async fn seasons(&self, _entry: &MediaEntry) -> ProviderResult<Vec<u32>> {
        Ok(vec![1])
    }

    async fn episodes(&self, entry: &MediaEntry, _season: u32) -> ProviderResult<Vec<Episode>> {
        let url = format!("{}/api/anime/{}/episodes", self.base, entry.id % DUBBED_IDS);
        let first = fetch_json(self.client.get(&url)).await?;
        let later = try_join_all(
            later_tabs(&first)?
                .map(|start| fetch_json(self.client.get(&url).query(&[("start", start)]))),
        )
        .await?;
        let listed: Vec<&Value> = std::iter::once(&first)
            .chain(&later)
            .flat_map(|tab| items(&tab["episodes"]))
            .collect();
        let dubbed = entry.language == "it"
            || listed
                .iter()
                .flat_map(|ep| items(&ep["videos"]))
                .all(is_dubbed);
        let mut episodes: Vec<Episode> = listed
            .into_iter()
            .filter_map(|ep| {
                let video = items(&ep["videos"]).find(|video| is_dubbed(video) == dubbed)?;
                let (number, part) = order(&ep["seq_number_start"])?;
                Some(Episode {
                    id: video["id"].as_u64()?,
                    number,
                    part,
                    name: String::new(),
                    duration: None,
                    image_url: None,
                    description: None,
                })
            })
            .collect();
        episodes.sort_by_key(Episode::sequence);
        Ok(episodes)
    }

    async fn stream(
        &self,
        entry: &MediaEntry,
        _season: Option<u32>,
        episode: Option<&Episode>,
    ) -> ProviderResult<StreamUrl> {
        let video = match episode {
            Some(ep) => ep.id,
            None => self
                .episodes(entry, 1)
                .await?
                .first()
                .map(|ep| ep.id)
                .ok_or_else(|| ProviderError::StreamExtraction("No episodes".into()))?,
        };
        let url = format!(
            "{}/anime/{}-{}/{video}",
            self.base,
            entry.id % DUBBED_IDS,
            entry.slug
        );
        fetch_vixcloud(&self.client, &self.base, async || {
            let page = data_page(&fetch_text(self.client.get(&url)).await?)?;
            page["props"]["embedUrl"]
                .as_str()
                .map(String::from)
                .ok_or_else(|| ProviderError::StreamExtraction("No embed URL".into()))
        })
        .await
    }

    fn moved_image(&self, url: &str) -> Option<String> {
        let (_, path) = url.strip_prefix(IMAGES_HOST)?.split_once('/')?;
        Some(format!("{}/{path}", subdomain(&self.base, "img")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::check::serve;
    use serde_json::json;
    use std::time::Duration;

    fn site(base: String) -> AnimeUnity {
        AnimeUnity::new(Http::new(Duration::from_secs(1)), base)
    }

    fn naruto(id: u64, language: &str) -> MediaEntry {
        MediaEntry {
            id,
            language: language.into(),
            slug: "naruto".into(),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn saved_images_follow_the_site_to_its_new_domain() {
        let saved = MediaEntry {
            image_url: Some("https://img.animeunity.old/anime/n.jpg".into()),
            backdrop_url: Some("https://elsewhere/anime/n.jpg".into()),
            ..Default::default()
        };
        let site = site("https://www.animeunity.new".into());
        let entry = site.details(&saved).await.unwrap().entry;
        assert_eq!(
            entry.image_url.as_deref(),
            Some("https://img.animeunity.new/anime/n.jpg")
        );
        assert_eq!(entry.backdrop_url, saved.backdrop_url);
    }

    #[tokio::test]
    async fn every_tab_of_episodes_is_asked_for_at_once() {
        let (base, requests) = serve(&[
            (200, r#"{"offset":1,"tab_size":120,"total":361,"episodes":[{"seq_number_start":2,"videos":[{"id":10}]}]}"#),
            (200, r#"{"episodes":[{"seq_number_start":1,"videos":[{"id":11}]}]}"#),
            (200, r#"{"episodes":[{"seq_number_start":3,"videos":[{"id":12}]}]}"#),
            (200, r#"{"episodes":[]}"#),
        ])
        .await;
        let episodes = site(base).episodes(&naruto(7, "ja"), 1).await.unwrap();
        let listed: Vec<_> = episodes.iter().map(|e| (e.id, e.number)).collect();
        assert_eq!(listed, [(11, 1), (10, 2), (12, 3)]);
        let requests = requests.lock().unwrap();
        for path in [
            "episodes",
            "episodes?start=121",
            "episodes?start=241",
            "episodes?start=361",
        ] {
            let path = format!("GET /api/anime/7/{path} ");
            assert_eq!(requests.iter().filter(|r| r.starts_with(&path)).count(), 1);
        }
    }

    #[tokio::test]
    async fn each_version_lists_its_own_videos() {
        const EPISODES: &str = r#"{"offset":1,"tab_size":120,"total":2,"episodes":[
            {"seq_number_start":1,"videos":[{"id":20,"language":"ita"},{"id":10,"language":"jpn"}]},
            {"seq_number_start":2,"videos":[{"id":11,"language":"chn"}]}
        ]}"#;
        let (base, requests) = serve(&[(200, EPISODES), (200, EPISODES), (200, EPISODES)]).await;
        let site = site(base);
        for (id, language, videos) in [
            (7, "ja", vec![10, 11]),
            (7, "it", vec![20]),
            (DUBBED_IDS + 7, "it", vec![20]),
        ] {
            let episodes = site.episodes(&naruto(id, language), 1).await.unwrap();
            assert_eq!(episodes.iter().map(|e| e.id).collect::<Vec<_>>(), videos);
        }
        let requests = requests.lock().unwrap();
        assert!(
            requests
                .iter()
                .all(|r| r.starts_with("GET /api/anime/7/episodes "))
        );
    }

    #[tokio::test]
    async fn an_italian_only_title_saved_as_japanese_keeps_its_episodes() {
        let (base, _) = serve(&[(
            200,
            r#"{"offset":1,"tab_size":120,"total":1,"episodes":[{"seq_number_start":1,"videos":[{"id":20,"language":"ita"}]}]}"#,
        )])
        .await;
        let episodes = site(base).episodes(&naruto(7, "ja"), 1).await.unwrap();
        assert_eq!(episodes.iter().map(|e| e.id).collect::<Vec<_>>(), [20]);
    }

    #[tokio::test]
    async fn an_answer_with_another_shape_is_an_error() {
        let (base, _) = serve(&[(200, "{}"), (200, "{}")]).await;
        let site = site(base);
        assert!(site.search("naruto").await.is_err());
        assert!(site.episodes(&naruto(7, "ja"), 1).await.is_err());
    }

    #[tokio::test]
    async fn a_dub_plays_from_the_page_of_its_video() {
        const PLAYER: &str = "<script>window.masterPlaylist = { params: { 'token': 't', 'expires': 'e' }, url: 'https://v.co/p/1' }</script>";
        let (player, _) = serve(&[(200, PLAYER)]).await;
        let page: &str = format!(
            r#"<div data-page="{{&quot;props&quot;:{{&quot;embedUrl&quot;:&quot;{player}&quot;}}}}"></div>"#
        )
        .leak();
        let (base, requests) = serve(vec![(200, page)].leak()).await;
        let stream = site(base)
            .stream(
                &naruto(DUBBED_IDS + 7, "it"),
                Some(1),
                Some(&Episode::numbered(20, "")),
            )
            .await
            .unwrap();
        assert_eq!(stream.url, "https://v.co/p/1?token=t&expires=e");
        assert!(requests.lock().unwrap()[0].starts_with("GET /anime/7-naruto/20 "));
    }

    #[test]
    fn a_dubbed_title_is_listed_in_both_versions() {
        let record = json!({
            "id": 9, "slug": "naruto", "type": "tv", "year": 2002, "score": "8.82",
            "title": "Naruto", "title_ja": "NARUTO", "title_it": "Naruto", "plot": " Ninja ",
            "images": { "poster": "https://img/n.jpg", "banner": null, "cover": "https://img/c.jpg" },
            "variants": [{ "language": "ita" }, { "language": "jpn" }]
        });
        let entries: Vec<_> = parse_versions(&record).collect();
        let listed: Vec<_> = entries
            .iter()
            .map(|e| (e.id, e.name.as_str(), e.language.as_str()))
            .collect();
        assert_eq!(
            listed,
            [(9, "Naruto", "ja"), (DUBBED_IDS + 9, "Naruto (ITA)", "it")]
        );
        let entry = &entries[0];
        assert_eq!(entry.alternative_names, ["NARUTO"]);
        assert_eq!(entry.slug, "naruto");
        assert_eq!(entry.media_type, MediaType::Series);
        assert_eq!(entry.year.as_deref(), Some("2002"));
        assert_eq!(entry.score.as_deref(), Some("8.82"));
        assert_eq!(entry.image_url.as_deref(), Some("https://img/n.jpg"));
        assert_eq!(entry.backdrop_url.as_deref(), Some("https://img/c.jpg"));
        assert_eq!(entry.description.as_deref(), Some("Ninja"));
    }

    #[test]
    fn a_title_is_listed_only_in_the_versions_it_has() {
        let mut record = json!({
            "id": 1, "title": "Akira", "type": "movie", "variants": [{ "language": "ita" }]
        });
        let entries: Vec<_> = parse_versions(&record).collect();
        assert_eq!(entries.len(), 1);
        assert_eq!(
            (entries[0].id, entries[0].name.as_str()),
            (1, "Akira (ITA)")
        );
        assert_eq!(entries[0].media_type, MediaType::Movie);
        record["title"] = "".into();
        assert_eq!(parse_versions(&record).count(), 0);
    }

    #[test]
    fn order_reads_whole_and_half_episodes() {
        assert_eq!(order(&json!(3)), Some((3, None)));
        assert_eq!(order(&json!(7.5)), Some((7, Some(50))));
        assert_eq!(order(&json!(null)), None);
    }
}
