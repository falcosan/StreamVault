use super::poster::{GhostCards, PosterCard};
use super::shelf::TitleShelf;
use crate::app::AppState;
use crate::i18n::text;
use crate::providers::ShelfKind;
use dioxus::prelude::*;

#[component]
pub fn SearchView() -> Element {
    let app = use_context::<AppState>();
    use_effect(move || {
        app.search.results.read();
        app.restore_scroll();
    });
    let results = app.search.results.read();
    let busy = *app.search.busy.read();
    let t = text();

    if !busy && results.is_empty() {
        let shelves = app.catalog.shelves.read();
        let trending = shelves
            .iter()
            .position(|shelf| shelf.kind == ShelfKind::Trending);
        return rsx! {
            div { class: "catalog-view",
                if !app.search.asked.read().is_empty() {
                    div { class: "center-msg compact", role: "status",
                        h2 { class: "section-title", "{t.no_results}" }
                        span { class: "hint", "{t.no_results_hint}" }
                    }
                }
                if let Some(index) = trending {
                    TitleShelf { index }
                }
            }
        };
    }

    rsx! {
        div { class: "catalog-view",
            div { class: "section-header",
                h2 { class: "section-title", "{t.results}" }
                span { class: "section-count", role: "status",
                    if busy {
                        span { class: "skeleton-line inline skeleton" }
                    } else {
                        "{(t.result_count)(results.len())}"
                    }
                }
            }
            if results.is_empty() {
                GhostCards { label: t.searching }
            } else {
                div { class: if busy { "media-grid stale" } else { "media-grid" }, aria_busy: busy,
                    for entry in results.iter() {
                        PosterCard { key: "{entry.provider}-{entry.id}", entry: entry.clone(),
                            span { class: "poster-source", "{entry.provider_name}" }
                        }
                    }
                }
            }
        }
    }
}
