use super::BackButton;
use super::poster::{GhostCard, PosterCard};
use crate::app::AppState;
use dioxus::prelude::*;

const GHOST_CARDS: usize = 12;

#[component]
pub fn CategoryView(index: usize) -> Element {
    let app = use_context::<AppState>();
    let shelves = app.catalog.shelves.read();
    let Some(shelf) = shelves.get(index) else {
        return rsx! {};
    };
    rsx! {
        div { class: "catalog-view",
            div { class: "section-header",
                BackButton {}
                h2 { class: "section-title", "{shelf.title}" }
            }
            div { class: "media-grid", aria_busy: shelf.loading,
                for entry in shelf.entries.iter() {
                    PosterCard {
                        key: "{entry.provider}-{entry.id}",
                        shelf: index,
                        entry: entry.clone(),
                    }
                }
                if shelf.loading {
                    for ghost in 0..GHOST_CARDS {
                        GhostCard { key: "{ghost}" }
                    }
                }
                for next in &shelf.next {
                    span {
                        key: "{next.number}",
                        class: "grid-end",
                        onvisible: move |e| {
                            if e.is_intersecting().unwrap_or_default() {
                                app.extend_shelf(index);
                            }
                        },
                    }
                }
            }
        }
    }
}
