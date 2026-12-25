use super::poster::{Art, Facts, FadeIn, still};
use super::{BackButton, PLAY_ICON};
use crate::app::AppState;
use crate::i18n::{Text, text};
use crate::platform::EntryActions;
use crate::providers::{Episode, MediaEntry};
use crate::watch::{self, WatchItem, first_episode};
use dioxus::prelude::*;

const SKELETON_ROWS: usize = 3;

#[component]
pub fn DetailsView(entry: MediaEntry) -> Element {
    let app = use_context::<AppState>();
    let t = text();
    let movie = entry.is_movie();
    let seasons = app.details.seasons.read().len();
    let loading_title = seasons == 0 && *app.details.loading.read();
    let resume = watch::find(&app.watch.read(), &entry).cloned();
    let art = still(&entry, None).map(String::from);
    let poster = entry
        .image_url
        .clone()
        .filter(|_| entry.backdrop_url.is_none());

    rsx! {
        div { class: if movie { "details movie" } else { "details" },
            section {
                class: if poster.is_some() { "hero ambient" } else { "hero" },
                if let Some(url) = art {
                    FadeIn { class: "hero-art", url }
                }
                BackButton {}
                div { class: "hero-content",
                    HeroTitle { entry: entry.clone() }
                    Facts { entry: entry.clone(),
                        if seasons > 0 {
                            span { "{(t.season_count)(seasons)}" }
                        } else if loading_title && !movie {
                            span { aria_hidden: true,
                                span { class: "skeleton-line inline skeleton" }
                            }
                        }
                        span { "{entry.provider_name}" }
                    }
                    if let Some(description) = &entry.description {
                        p { class: "hero-desc", "{description}" }
                    } else if loading_title {
                        div { class: "hero-desc skeleton", aria_hidden: true,
                            span { class: "skeleton-line" }
                            span { class: "skeleton-line" }
                            span { class: "skeleton-line" }
                            span { class: "skeleton-line short" }
                        }
                    }
                    div { class: "hero-actions",
                        if entry.coming_soon {
                            button {
                                class: "hero-soon",
                                "data-focus": "play",
                                aria_disabled: true,
                                "{t.coming_soon}"
                            }
                        } else {
                            PlayButton { entry: entry.clone(), resume: resume.clone() }
                            if movie {
                                EntryActions { entry: entry.clone(), season: None, episode: None }
                            }
                        }
                    }
                    if let Some(item) = resume.as_ref().filter(|item| item.started()) {
                        Resume { item: item.clone() }
                    }
                }
                if let Some(url) = &poster {
                    FadeIn { class: "hero-poster", url }
                }
            }
            if !movie {
                Episodes { entry, resume }
            }
        }
    }
}

#[component]
pub(super) fn HeroTitle(entry: MediaEntry) -> Element {
    let mut missing = use_signal(|| None);
    let logo = entry
        .logo_url
        .filter(|url| missing.read().as_ref() != Some(url));
    rsx! {
        h1 { class: "hero-title",
            if let Some(url) = logo {
                FadeIn {
                    class: "hero-logo",
                    url: url.clone(),
                    alt: entry.name,
                    onerror: move |()| missing.set(Some(url.clone())),
                }
            } else {
                "{entry.name}"
            }
        }
    }
}

#[component]
fn PlayButton(entry: MediaEntry, resume: Option<WatchItem>) -> Element {
    let app = use_context::<AppState>();
    let first = app
        .details
        .season
        .read()
        .zip(first_episode(&app.details.episodes.read()).cloned());
    let (label, ready) = play_action(text(), entry.is_movie(), resume.as_ref(), first.as_ref());
    rsx! {
        button {
            class: "btn-accent hero-play",
            "data-focus": "play",
            aria_disabled: !ready,
            onclick: move |_| match (&resume, &first) {
                (Some(item), _) => app.resume(item.clone()),
                (None, Some((season, episode))) => app.play_episode(*season, episode.clone()),
                (None, None) if ready => app.play(entry.clone(), None, None),
                (None, None) => {}
            },
            span { class: "play-icon", dangerous_inner_html: PLAY_ICON }
            "{label}"
        }
    }
}

#[component]
fn Resume(item: WatchItem) -> Element {
    rsx! {
        div { class: "resume",
            div { class: "resume-bar",
                span { style: "width: {item.progress_pct():.1}%;" }
            }
            span { "{time_left(&item)}" }
        }
    }
}

pub(super) fn time_left(item: &WatchItem) -> String {
    let left = (item.duration - item.current_time).max(0.0);
    (text().time_left)(&runtime((left / 60.0).ceil() as u32))
}

#[component]
fn Episodes(entry: MediaEntry, resume: Option<WatchItem>) -> Element {
    let app = use_context::<AppState>();
    let loading = *app.details.loading.read();
    let seasons = app.details.seasons.read();
    let episodes = app.details.episodes.read();
    let selected = *app.details.season.read();
    let season = selected.unwrap_or(1);
    let t = text();
    let progress = |episode: &Episode| {
        resume
            .as_ref()
            .filter(|item| item.started() && item.is_for(&entry, Some(season), Some(episode)))
            .map(WatchItem::progress_pct)
    };

    rsx! {
        section { class: "episodes",
            div { class: "episodes-head",
                h2 { class: "section-title", "{t.episodes}" }
                if seasons.len() > 1 {
                    div { class: "season-chips", role: "group", aria_label: t.seasons,
                        for &number in seasons.iter() {
                            button {
                                key: "{number}",
                                class: if selected == Some(number) { "season-chip active" } else { "season-chip" },
                                "data-focus": "season-{number}",
                                aria_pressed: selected == Some(number),
                                onclick: move |_| {
                                    if selected != Some(number) {
                                        app.select_season(number);
                                    }
                                },
                                "{(t.season)(number)}"
                            }
                        }
                    }
                } else if let Some(number) = selected {
                    span { class: "season-label", "{(t.season)(number)}" }
                } else if loading {
                    span { class: "season-chip ghost skeleton", aria_hidden: true, "{(t.season)(1)}" }
                }
            }
            if episodes.is_empty() && loading {
                div { class: "episode-list", aria_busy: true,
                    for index in 0..SKELETON_ROWS {
                        div { key: "{index}", class: "episode skeleton",
                            div { class: "episode-thumb" }
                            div { class: "episode-body",
                                span { class: "skeleton-line" }
                                span { class: "skeleton-line short" }
                            }
                        }
                    }
                }
            } else if episodes.is_empty() {
                p { class: "hint", "{t.no_episodes}" }
            } else {
                div { class: "episode-list",
                    for episode in episodes.iter() {
                        EpisodeRow {
                            key: "{episode.id}",
                            entry: entry.clone(),
                            season,
                            episode: episode.clone(),
                            progress: progress(episode),
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn EpisodeRow(entry: MediaEntry, season: u32, episode: Episode, progress: Option<f64>) -> Element {
    let app = use_context::<AppState>();
    let t = text();
    let number = episode.number_text();
    let title = if episode.name.is_empty() {
        (t.episode)(&number)
    } else {
        episode.name.clone()
    };
    let meta = match episode.duration {
        Some(minutes) => format!("E{number} · {}", runtime(minutes)),
        None => format!("E{number}"),
    };
    let play = episode.clone();
    rsx! {
        div { class: "episode-item",
            button {
                class: "episode",
                "data-focus": "episode-{season}-{episode.id}",
                aria_label: (t.play_episode)(&number, &title),
                onclick: move |_| app.play_episode(season, play.clone()),
                span { class: "episode-thumb",
                    span { class: "episode-fallback", "{number}" }
                    if let Some(url) = &episode.image_url {
                        Art { url }
                    }
                    span { class: "episode-play", dangerous_inner_html: PLAY_ICON }
                    if let Some(progress) = progress {
                        span { class: "episode-progress",
                            span { style: "width: {progress:.1}%;" }
                        }
                    }
                }
                span { class: "episode-body",
                    span { class: "episode-title", "{title}" }
                    span { class: "episode-meta", "{meta}" }
                    if let Some(description) = &episode.description {
                        span { class: "episode-desc", "{description}" }
                    }
                }
            }
            EntryActions { entry, season: Some(season), episode: Some(episode.clone()) }
        }
    }
}

pub(super) fn play_action(
    t: &Text,
    movie: bool,
    resume: Option<&WatchItem>,
    first: Option<&(u32, Episode)>,
) -> (String, bool) {
    let verb = if resume.is_some_and(WatchItem::started) {
        t.resume
    } else {
        t.play
    };
    let target = match resume {
        Some(item) => item.season.zip(item.episode.as_ref()),
        None => first.map(|(season, episode)| (*season, episode)),
    };
    let label = match target {
        Some((season, episode)) => format!("{verb} {}", episode.code(season)),
        None => verb.to_owned(),
    };
    (label, resume.is_some() || movie || first.is_some())
}

fn runtime(minutes: u32) -> String {
    match (minutes / 60, minutes % 60) {
        (0, minutes) => format!("{minutes} min"),
        (hours, 0) => format!("{hours} h"),
        (hours, minutes) => format!("{hours} h {minutes} min"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::Lang;
    use crate::watch::start_of;

    #[test]
    fn play_waits_for_the_first_episode_of_a_series() {
        let en = Lang::En.text();
        assert_eq!(play_action(en, false, None, None), ("Play".into(), false));
        assert_eq!(
            play_action(en, false, None, Some(&(1, Episode::numbered(1, "")))),
            ("Play S01E01".into(), true)
        );
        assert_eq!(play_action(en, true, None, None), ("Play".into(), true));
    }

    #[test]
    fn resume_targets_the_saved_episode_once_started() {
        let en = Lang::En.text();
        let first = (1, Episode::numbered(1, ""));
        let queued = start_of(MediaEntry::default(), 2, Episode::numbered(6, ""));
        assert_eq!(
            play_action(en, false, Some(&queued), Some(&first)),
            ("Play S02E06".into(), true)
        );
        let started = WatchItem {
            current_time: 30.0,
            ..queued
        };
        assert_eq!(
            play_action(en, false, Some(&started), None),
            ("Resume S02E06".into(), true)
        );
        let movie = WatchItem {
            season: None,
            episode: None,
            ..started
        };
        assert_eq!(
            play_action(en, true, Some(&movie), None),
            ("Resume".into(), true)
        );
    }

    #[test]
    fn runtime_reads_like_a_streaming_app() {
        assert_eq!(runtime(0), "0 min");
        assert_eq!(runtime(56), "56 min");
        assert_eq!(runtime(60), "1 h");
        assert_eq!(runtime(99), "1 h 39 min");
    }
}
