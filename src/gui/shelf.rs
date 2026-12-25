use super::BACK_ICON;
use super::poster::{Art, GhostCard, PosterCard};
use crate::app::{AppState, Screen};
use crate::i18n::text;
use crate::providers::ShelfKind;
use dioxus::prelude::*;

const TURN_ROW: &str = include_str!("../../assets/js/turn_row.js");
const ROW_LIMIT: usize = 20;
const GHOST_CARDS: usize = 12;

#[component]
pub(super) fn TitleShelf(index: usize) -> Element {
    let app = use_context::<AppState>();
    let shelves = app.catalog.shelves.read();
    let Some(shelf) = shelves.get(index) else {
        return rsx! {};
    };
    let class = if shelf.kind == ShelfKind::Ranked {
        "ranked"
    } else {
        ""
    };
    let hidden = shelf.entries.get(ROW_LIMIT);
    rsx! {
        Track {
            id: "shelf-{index}",
            title: shelf.title.clone(),
            class,
            for entry in shelf.entries.iter().take(ROW_LIMIT) {
                div { key: "{entry.provider}-{entry.id}", class: "shelf-item",
                    PosterCard { shelf: index, entry: entry.clone() }
                }
            }
            if hidden.is_some() || shelf.next.is_some() {
                div { class: "shelf-item",
                    button {
                        class: "poster-card see-all",
                        "data-focus": "all-{index}",
                        onclick: move |_| app.navigate(Screen::Category(index)),
                        if let Some(url) = hidden.and_then(|entry| entry.image_url.clone()) {
                            Art { url }
                        }
                        span { class: "see-all-text",
                            span { class: "back-icon", dangerous_inner_html: BACK_ICON }
                            span { "{text().see_all}" }
                            span { class: "see-all-row", "{shelf.title}" }
                        }
                    }
                }
            }
        }
    }
}

#[component]
pub(super) fn Track(
    id: String,
    title: String,
    #[props(default)] class: &'static str,
    children: Element,
) -> Element {
    let app = use_context::<AppState>();
    let mut offsets = app.catalog.offsets;
    let at_start = use_signal(|| true);
    let at_end = use_signal(|| true);
    let saved = offsets.peek().get(&title).copied();
    let track = id.clone();
    let turn = move |direction: i8| {
        document::eval(&format!("{TURN_ROW} turnRow({track:?}, {direction});"));
    };
    let back = turn.clone();
    let heading = title.clone();
    rsx! {
        section { class: "shelf {class}",
            h2 { class: "section-title", "{heading}" }
            div { class: "shelf-body",
                button {
                    class: "shelf-arrow back",
                    tabindex: "-1",
                    aria_hidden: true,
                    hidden: at_start(),
                    onclick: move |_| back(-1),
                    span { class: "back-icon", dangerous_inner_html: BACK_ICON }
                }
                div {
                    id,
                    class: "shelf-track",
                    onmounted: move |e| async move {
                        if let Some(left) = saved {
                            let _ = e.scroll((left, 0.0).into(), ScrollBehavior::Instant).await;
                        }
                    },
                    onscroll: move |e: Event<ScrollData>| {
                        e.stop_propagation();
                        offsets.write().insert(title.clone(), e.scroll_left());
                    },
                    div { class: "shelf-strip",
                        Edge { reached: at_start }
                        {children}
                        Edge { reached: at_end }
                    }
                }
                button {
                    class: "shelf-arrow next",
                    tabindex: "-1",
                    aria_hidden: true,
                    hidden: at_end(),
                    onclick: move |_| turn(1),
                    span { class: "back-icon", dangerous_inner_html: BACK_ICON }
                }
            }
        }
    }
}

#[component]
fn Edge(reached: Signal<bool>) -> Element {
    rsx! {
        span {
            class: "shelf-edge",
            onvisible: move |e| {
                if let Ok(visible) = e.is_intersecting() {
                    reached.set(visible);
                }
            },
        }
    }
}

#[component]
pub(super) fn GhostShelf(label: &'static str) -> Element {
    rsx! {
        section { class: "shelf", role: "progressbar", aria_label: label,
            span { class: "skeleton-line skeleton" }
            div { class: "shelf-track",
                div { class: "shelf-strip",
                    for index in 0..GHOST_CARDS {
                        div { key: "{index}", class: "shelf-item", GhostCard {} }
                    }
                }
            }
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::TURN_ROW;
    use crate::check::run_js;
    use serde_json::{Value, json};

    fn stops(start: u32, directions: &str) -> Value {
        run_js(&format!(
            r#"{TURN_ROW}
            const card = (left) => ({{ getBoundingClientRect: () => ({{ left, width: 166 }}) }});
            const strip = {{ offsetWidth: 3960, querySelectorAll: () => [card(40), card(220)], animate() {{}} }};
            const track = {{ clientWidth: 1280, scrollLeft: {start}, firstElementChild: strip }};
            globalThis.document = {{ getElementById: () => track }};
            globalThis.getComputedStyle = () => ({{ paddingLeft: "40px" }});
            globalThis.matchMedia = () => ({{ matches: false }});
            JSON.stringify({directions}.map((direction) => {{
                turnRow("shelf-0", direction);
                return track.scrollLeft;
            }}));"#
        ))
    }

    #[test]
    fn a_row_stops_on_a_card_or_at_its_end() {
        assert_eq!(stops(0, "[1, 1, 1, 1]"), json!([1080, 2160, 2680, 2680]));
        assert_eq!(stops(2680, "[-1, -1]"), json!([1620, 540]));
    }
}
