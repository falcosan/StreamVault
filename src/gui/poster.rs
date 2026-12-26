use crate::app::AppState;
use crate::i18n::{Text, text};
use crate::providers::{Episode, MediaEntry};
use dioxus::prelude::*;

const GHOST_CARDS: usize = 18;

fn format_score(t: &Text, score: &str) -> String {
    score.parse::<f64>().map_or_else(
        |_| score.to_owned(),
        |v| format!("{v:.1}").replace('.', t.decimal),
    )
}

pub(super) fn still<'a>(entry: &'a MediaEntry, episode: Option<&'a Episode>) -> Option<&'a str> {
    episode
        .and_then(|episode| episode.image_url.as_deref())
        .or(entry.backdrop_url.as_deref())
        .or(entry.image_url.as_deref())
}

#[component]
pub fn Still(entry: MediaEntry, episode: Option<Episode>) -> Element {
    let app = use_context::<AppState>();
    let saved = still(&entry, episode.as_ref()).map(String::from);
    let moved = use_resource(use_reactive(
        (&entry.provider, &saved),
        move |(provider, saved)| async move { app.moved_image(provider, &saved?).await },
    ));
    let url = moved.read().clone().flatten().or(saved);
    rsx! {
        if let Some(url) = url {
            Art { url }
        }
    }
}

#[component]
pub(super) fn Art(url: String) -> Element {
    let mut missing = use_signal(|| None);
    let hidden = missing.read().as_ref() == Some(&url);
    rsx! {
        span { class: "poster-art", hidden,
            FadeIn {
                url: url.clone(),
                lazy: true,
                onerror: move |()| missing.set(Some(url.clone())),
            }
            span { class: "sheen" }
        }
    }
}

#[component]
pub(super) fn FadeIn(
    url: String,
    #[props(default)] class: &'static str,
    #[props(default)] alt: String,
    #[props(default)] lazy: bool,
    #[props(default)] onerror: EventHandler<()>,
) -> Element {
    let mut loaded = use_signal(|| None);
    let state = if loaded.read().as_ref() == Some(&url) {
        "loaded"
    } else {
        ""
    };
    rsx! {
        img {
            class: "fade-in {class} {state}",
            loading: if lazy { "lazy" },
            src: "{url}",
            alt,
            onload: move |_| loaded.set(Some(url.clone())),
            onerror: move |_| onerror.call(()),
        }
    }
}

#[component]
pub(super) fn Facts(entry: MediaEntry, children: Element) -> Element {
    let t = text();
    let kind = if entry.is_movie() { t.movie } else { t.series };
    let score = entry.score.as_deref().map(|score| format_score(t, score));
    rsx! {
        span { class: "facts",
            span { "{kind}" }
            if let Some(year) = &entry.year {
                span { "{year}" }
            }
            if let Some(score) = score {
                span { class: "score", "★ {score}" }
            }
            {children}
        }
    }
}

pub(super) fn focus_key(shelf: usize, entry: &MediaEntry) -> String {
    format!("entry-{shelf}-{}-{}", entry.provider, entry.id)
}

#[component]
pub(super) fn PosterCard(
    entry: MediaEntry,
    #[props(default)] shelf: usize,
    children: Element,
) -> Element {
    let app = use_context::<AppState>();
    let target = entry.clone();
    rsx! {
        button {
            class: "poster-card",
            "data-focus": focus_key(shelf, &entry),
            onclick: move |_| app.open(target.clone()),
            span { class: "poster-name", aria_hidden: true, "{entry.name}" }
            if let Some(url) = &entry.image_url {
                Art { url }
            }
            span { class: "poster-overlay",
                span { class: "poster-title", "{entry.name}" }
                Facts { entry: entry.clone() }
                {children}
            }
        }
    }
}

#[component]
pub(super) fn GhostCard() -> Element {
    rsx! {
        div { class: "poster-card ghost", span { class: "sheen" } }
    }
}

#[component]
pub(super) fn GhostCards(label: &'static str) -> Element {
    rsx! {
        div { class: "media-grid", role: "progressbar", aria_label: label,
            for index in 0..GHOST_CARDS {
                GhostCard { key: "{index}" }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::Lang;

    #[test]
    fn stills_prefer_the_episode_and_then_the_wide_image() {
        let mut entry = MediaEntry {
            image_url: Some("poster".into()),
            ..Default::default()
        };
        assert_eq!(still(&entry, None), Some("poster"));
        entry.backdrop_url = Some("backdrop".into());
        let mut episode = Episode::numbered(1, "Pilot");
        assert_eq!(still(&entry, Some(&episode)), Some("backdrop"));
        episode.image_url = Some("still".into());
        assert_eq!(still(&entry, Some(&episode)), Some("still"));
    }

    #[test]
    fn format_score_rounds_numbers_and_keeps_text() {
        assert_eq!(format_score(Lang::En.text(), "7.456"), "7.5");
        assert_eq!(format_score(Lang::It.text(), "7.456"), "7,5");
        assert_eq!(format_score(Lang::En.text(), "N/A"), "N/A");
    }
}
