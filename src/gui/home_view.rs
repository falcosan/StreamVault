use super::CLOSE_ICON;
use super::billboard::{Billboard, GhostBillboard};
use super::details_view::time_left;
use super::poster::{self, Still};
use super::shelf::{GhostShelf, TitleShelf, Track};
use crate::app::AppState;
use crate::i18n::text;
use crate::platform::restore_focus;
use crate::providers::{MediaEntry, Shelf, ShelfKind};
use crate::watch::WatchItem;
use dioxus::prelude::*;

const MAX_SLIDES: usize = 30;

#[component]
pub fn HomeView() -> Element {
    let app = use_context::<AppState>();
    let shelves = app.catalog.shelves.read();
    let watching = app.watch.read();
    let loading = *app.catalog.loading.read();
    let trending = shelves.iter().find(|s| s.kind == ShelfKind::Trending);
    let slides = trending.map(slides).unwrap_or_default();
    let t = text();

    rsx! {
        div { class: "catalog-view",
            if let Some(trending) = trending.filter(|_| !slides.is_empty()) {
                Billboard { title: trending.title.clone(), entries: slides }
            } else if shelves.is_empty() && loading {
                GhostBillboard { label: t.loading }
            }
            if !watching.is_empty() {
                Track { id: "shelf-watch", title: t.continue_watching,
                    for item in watching.iter() {
                        ContinueCard {
                            key: "{item.entry.provider}-{item.entry.id}",
                            item: item.clone(),
                        }
                    }
                }
            }
            if shelves.is_empty() && !loading {
                div { class: "center-msg compact",
                    span { class: "empty-msg", "{t.no_media}" }
                    button {
                        class: "btn-accent",
                        "data-focus": "retry",
                        onclick: move |_| app.reload(),
                        "{t.retry}"
                    }
                }
            }
            for (index, shelf) in shelves.iter().enumerate() {
                TitleShelf { key: "{index}-{shelf.title}", index }
            }
            if loading || *app.catalog.loading_more.read() {
                GhostShelf { label: if loading { t.loading } else { t.loading_more } }
            }
        }
    }
}

fn slides(shelf: &Shelf) -> Vec<MediaEntry> {
    shelf
        .entries
        .iter()
        .filter(|entry| entry.backdrop_url.is_some() && !entry.coming_soon)
        .take(MAX_SLIDES)
        .cloned()
        .collect()
}

#[component]
fn ContinueCard(item: WatchItem) -> Element {
    let app = use_context::<AppState>();
    let episode = episode_label(&item);
    let left = item.started().then(|| time_left(&item));
    let progress = format!("{:.1}%", item.progress_pct());
    let name = item.entry.name.clone();
    let key = item.entry.key();
    rsx! {
        div {
            class: "continue-card",
            Still { entry: item.entry.clone(), episode: item.episode.clone() }
            button {
                class: "continue-open",
                "data-focus": focus_key(key),
                onclick: move |_| app.resume(item.clone()),
                span { class: "continue-overlay",
                    span { class: "continue-name", "{name}" }
                    span { class: "facts",
                        if let Some(episode) = episode {
                            span { "{episode}" }
                        }
                        if let Some(left) = left {
                            span { "{left}" }
                        }
                    }
                    span { class: "continue-progress",
                        span { style: "width: {progress};" }
                    }
                }
            }
            button {
                class: "continue-remove",
                aria_label: (text().remove_from_continue_watching)(&name),
                onclick: move |_| {
                    let shelves = app.catalog.shelves.peek();
                    restore_focus(focus_after(&app.watch.peek(), key, &shelves));
                    app.remove_watch(key);
                },
                span { class: "close-icon", dangerous_inner_html: CLOSE_ICON }
            }
        }
    }
}

fn focus_key((provider, id): (usize, u64)) -> String {
    format!("watch-{provider}-{id}")
}

fn focus_after(items: &[WatchItem], key: (usize, u64), shelves: &[Shelf]) -> Option<String> {
    let at = items.iter().position(|item| item.entry.key() == key)?;
    let beside = items.get(at + 1).or_else(|| items.get(at.checked_sub(1)?));
    match beside {
        Some(item) => Some(focus_key(item.entry.key())),
        None => Some(poster::focus_key(0, shelves.first()?.entries.first()?)),
    }
}

fn episode_label(item: &WatchItem) -> Option<String> {
    let (season, episode) = item.season.zip(item.episode.as_ref())?;
    Some(episode.label(season))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::{Episode, MediaEntry};
    use crate::watch::start_of;

    #[test]
    fn a_removed_title_leaves_the_focus_on_what_takes_its_place() {
        let item = |id| {
            let entry = MediaEntry {
                id,
                ..Default::default()
            };
            start_of(entry, 1, Episode::numbered(1, ""))
        };
        let items = [item(1), item(2), item(3)];
        let shelves = [Shelf {
            entries: vec![item(4).entry],
            ..Default::default()
        }];
        let after = |items, id| focus_after(items, (0, id), &shelves);
        assert_eq!(after(&items, 2).as_deref(), Some("watch-0-3"));
        assert_eq!(after(&items, 3).as_deref(), Some("watch-0-2"));
        assert_eq!(after(&items[..1], 1).as_deref(), Some("entry-0-0-4"));
        assert_eq!(focus_after(&items[..1], (0, 1), &[]), None);
    }

    #[test]
    fn the_slideshow_leaves_out_titles_that_cannot_be_shown_or_played() {
        let title = |id, coming_soon, backdrop: Option<&str>| MediaEntry {
            id,
            coming_soon,
            backdrop_url: backdrop.map(String::from),
            ..Default::default()
        };
        let playable = title(1, false, Some("wide"));
        let shelf = Shelf {
            entries: vec![
                title(2, true, Some("wide")),
                title(3, false, None),
                playable.clone(),
            ],
            ..Default::default()
        };
        assert_eq!(slides(&shelf), [playable]);
    }

    #[test]
    fn continue_cards_name_the_episode_without_a_dangling_separator() {
        let entry = MediaEntry::default();
        assert_eq!(
            episode_label(&start_of(entry.clone(), 1, Episode::numbered(2, "Pilot"))).as_deref(),
            Some("S01E02 - Pilot")
        );
        assert_eq!(
            episode_label(&start_of(entry.clone(), 1, Episode::numbered(2, ""))).as_deref(),
            Some("S01E02")
        );
        let movie = WatchItem {
            season: None,
            episode: None,
            ..start_of(entry, 1, Episode::numbered(2, "Pilot"))
        };
        assert_eq!(episode_label(&movie), None);
    }
}
