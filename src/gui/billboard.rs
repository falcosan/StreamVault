use super::details_view::{HeroTitle, play_action};
use super::poster::{Art, Facts};
use super::{BACK_ICON, PLAY_ICON};
use crate::app::AppState;
use crate::i18n::text;
use crate::providers::MediaEntry;
use crate::watch;
use dioxus::prelude::*;
use std::collections::HashMap;
use std::ops::Range;
use std::time::Duration;
use web_time::Instant;

const RAIL: usize = 6;
const REACTION: Duration = Duration::from_millis(400);

#[component]
pub(super) fn Billboard(title: String, entries: Vec<MediaEntry>) -> Element {
    let app = use_context::<AppState>();
    let mut slide = app.catalog.slide;
    let mut loaded = use_signal(HashMap::<usize, bool>::new);
    let mut leaving = use_signal(|| None::<usize>);
    let mut passed = use_signal(|| None::<(MediaEntry, Instant)>);
    let t = text();
    let count = entries.len();
    let place = slide();
    let current = shown_at(place, count);
    let (back, next) = (place - 1, place + 1);
    let mut turn = move |to: i32| {
        let index = shown_at(to, count);
        let ready = loaded.peek().get(&index) == Some(&true);
        let replaced = ready.then_some(current);
        let staged = stage(index, replaced, count);
        loaded.write().retain(|index, _| staged.contains(index));
        leaving.set(replaced);
        slide.set(to);
    };
    let entry = entries[current].clone();
    let (played, opened, passing) = (entry.clone(), entry.clone(), entry.clone());
    let resume = watch::find(&app.watch.read(), &entry).cloned();
    let (play, _) = play_action(t, entry.is_movie(), resume.as_ref(), None);
    rsx! {
        section {
            class: "hero billboard",
            aria_roledescription: t.carousel,
            aria_label: title,
            onkeydown: move |e: KeyboardEvent| match e.key() {
                _ if e.is_auto_repeating() => {}
                Key::ArrowLeft => turn(back),
                Key::ArrowRight => turn(next),
                _ => {}
            },
            for index in [current] {
                img {
                    key: "{index}",
                    class: "hero-art hero-ambient",
                    src: entries[index].image_url.clone(),
                    alt: "",
                }
            }
            for index in stage(current, leaving(), count) {
                img {
                    key: "{index}",
                    class: if index == current && loaded.read().contains_key(&index) {
                        "hero-art billboard-art current"
                    } else if Some(index) == leaving() {
                        "hero-art billboard-art leaving"
                    } else {
                        "hero-art billboard-art"
                    },
                    "fetchpriority": if index == current { "high" } else { "low" },
                    src: entries[index].backdrop_url.clone(),
                    alt: "",
                    hidden: loaded.read().get(&index) == Some(&false),
                    onload: move |_| {
                        loaded.write().insert(index, true);
                    },
                    onerror: move |_| {
                        loaded.write().insert(index, false);
                    },
                }
                if let Some(logo) = &entries[index].logo_url {
                    img { src: "{logo}", alt: "", hidden: true }
                }
            }
            div { class: "hero-content",
                for entry in [&entry] {
                    div { key: "{entry.provider}-{entry.id}", class: "billboard-text",
                        HeroTitle { entry: entry.clone() }
                        Facts { entry: entry.clone() }
                        if let Some(description) = &entry.description {
                            p { class: "hero-desc", "{description}" }
                        }
                    }
                }
                div { class: "hero-actions",
                    button {
                        class: "btn-accent hero-play",
                        "data-focus": "billboard-play",
                        onclick: move |_| app.play_title(aimed(&passed.peek(), &played)),
                        span { class: "play-icon", dangerous_inner_html: PLAY_ICON }
                        "{play}"
                    }
                    button {
                        class: "hero-info",
                        "data-focus": "billboard-info",
                        onclick: move |_| app.open(aimed(&passed.peek(), &opened)),
                        "{t.more_info}"
                    }
                }
            }
            if count > 1 {
                button {
                    class: "shelf-arrow back",
                    aria_label: t.previous_title,
                    onclick: move |_| turn(back),
                    span { class: "back-icon", dangerous_inner_html: BACK_ICON }
                }
                button {
                    class: "shelf-arrow next",
                    aria_label: t.next_title,
                    onclick: move |_| turn(next),
                    span { class: "back-icon", dangerous_inner_html: BACK_ICON }
                }
                div {
                    class: "billboard-rail",
                    style: "--rail: {count.min(RAIL)}; --slide: {place};",
                    aria_hidden: true,
                    onanimationend: move |_| {
                        passed.set(Some((passing.clone(), Instant::now())));
                        turn(next);
                    },
                    div { class: "billboard-strip",
                        for (thumb, entry) in rail(place).map(|at| (at, &entries[shown_at(at, count)])) {
                            button {
                                key: "{thumb}",
                                class: if thumb == place { "billboard-thumb current" } else { "billboard-thumb" },
                                style: "--place: {thumb};",
                                tabindex: "-1",
                                title: "{entry.name}",
                                onclick: move |_| turn(thumb),
                                if let Some(url) = &entry.image_url {
                                    Art { url }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
pub(super) fn GhostBillboard(label: &'static str) -> Element {
    rsx! {
        section { class: "hero billboard", role: "progressbar", aria_label: label,
            div { class: "hero-content",
                div { class: "hero-desc skeleton", aria_hidden: true,
                    span { class: "skeleton-line" }
                    span { class: "skeleton-line" }
                    span { class: "skeleton-line short" }
                }
                div { class: "hero-actions",
                    button {
                        class: "btn-accent hero-play skeleton",
                        "data-focus": "billboard-play",
                        aria_label: label,
                    }
                }
            }
        }
    }
}

fn aimed(passed: &Option<(MediaEntry, Instant)>, shown: &MediaEntry) -> MediaEntry {
    match passed {
        Some((entry, turned)) if turned.elapsed() < REACTION => entry.clone(),
        _ => shown.clone(),
    }
}

fn stage(current: usize, leaving: Option<usize>, count: usize) -> Vec<usize> {
    let mut slides = vec![
        (current + count - 1) % count,
        current,
        (current + 1) % count,
    ];
    slides.extend(leaving.filter(|index| *index < count));
    slides.sort_unstable();
    slides.dedup();
    slides
}

fn shown_at(place: i32, count: usize) -> usize {
    place.rem_euclid(count as i32) as usize
}

fn rail(place: i32) -> Range<i32> {
    let width = RAIL as i32;
    place - width..place + 2 * width
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_press_right_after_the_slide_turns_by_itself_is_for_the_one_before() {
        let entry = |id| MediaEntry {
            id,
            ..Default::default()
        };
        let turned = Instant::now();
        assert_eq!(aimed(&None, &entry(2)), entry(2));
        assert_eq!(aimed(&Some((entry(1), turned)), &entry(2)), entry(1));
        let before = turned.checked_sub(REACTION).unwrap();
        assert_eq!(aimed(&Some((entry(1), before)), &entry(2)), entry(2));
    }

    #[test]
    fn the_stage_holds_the_slide_its_neighbours_and_the_one_it_replaces() {
        assert_eq!(stage(0, None, 30), [0, 1, 29]);
        assert_eq!(stage(1, Some(0), 30), [0, 1, 2]);
        assert_eq!(stage(9, Some(4), 30), [4, 8, 9, 10]);
        assert_eq!(stage(0, Some(5), 2), [0, 1]);
        assert_eq!(stage(0, None, 1), [0]);
    }

    #[test]
    fn the_rail_never_ends_and_keeps_the_thumbs_that_slide_out() {
        let shown = |place| rail(place).map(|at| shown_at(at, 30)).collect::<Vec<_>>();
        assert_eq!(shown(0)[..8], [24, 25, 26, 27, 28, 29, 0, 1]);
        assert_eq!(shown(29)[6..12], [29, 0, 1, 2, 3, 4]);
        assert_eq!(shown_at(-31, 30), 29);
        let last_visible = 5;
        assert!((0..6).all(|thumb| rail(last_visible).contains(&thumb)));
    }
}
