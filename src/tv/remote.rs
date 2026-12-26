use std::cell::RefCell;
use std::cmp::Ordering;
use wasm_bindgen::prelude::*;
use web_sys::{
    Document, Element, FocusOptions, HtmlElement, KeyboardEvent, MutationObserver,
    MutationObserverInit, ScrollBehavior, ScrollIntoViewOptions, ScrollLogicalPosition,
    ScrollToOptions,
};

const MEDIA_KEYS: [&str; 6] = [
    "MediaPlayPause",
    "MediaPlay",
    "MediaPause",
    "MediaStop",
    "MediaRewind",
    "MediaFastForward",
];
const FOCUSABLE: &str =
    "button:not([disabled]):not([tabindex='-1']), input[type='range']:not([disabled])";
const RESTORABLE: &str = ".content [data-focus]";
const EDITABLE: &str = "input:not([type='range'])";
const CONTENT: &str = ".content";
const NAVBAR: &str = ".navbar";
const GROUP: &str = "[role='group'], .hero-actions";
const SELECTED: &str = "[aria-pressed='true'], .hero-play";
const CARD: &str = ".continue-card";
const ROW_WEIGHT: f64 = 20.0;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = ["tizen", "tvinputdevice"], js_name = registerKey, catch)]
    fn register_key(name: &str) -> Result<(), JsValue>;

    type TizenApplication;

    #[wasm_bindgen(js_namespace = ["tizen", "application"], js_name = getCurrentApplication, catch)]
    fn current_application() -> Result<TizenApplication, JsValue>;

    #[wasm_bindgen(method, catch)]
    fn exit(this: &TizenApplication) -> Result<(), JsValue>;
}

thread_local! {
    static PENDING: RefCell<Option<String>> = const { RefCell::new(None) };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Up,
    Down,
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Move(Direction),
    Select,
    Back,
    PlayPause,
    Play,
    Pause,
    Stop,
    Rewind,
    FastForward,
    Done,
    Cancel,
}

fn key(code: u32, name: &str) -> Option<Key> {
    Some(match (code, name) {
        (38, _) | (_, "ArrowUp") => Key::Move(Direction::Up),
        (40, _) | (_, "ArrowDown") => Key::Move(Direction::Down),
        (37, _) | (_, "ArrowLeft") => Key::Move(Direction::Left),
        (39, _) | (_, "ArrowRight") => Key::Move(Direction::Right),
        (13, _) | (_, "Enter") => Key::Select,
        (10009, _) | (_, "XF86Back" | "GoBack" | "Escape") => Key::Back,
        (10252, _) | (_, "MediaPlayPause") => Key::PlayPause,
        (415, _) | (_, "MediaPlay") => Key::Play,
        (19, _) | (_, "MediaPause") => Key::Pause,
        (413, _) | (_, "MediaStop") => Key::Stop,
        (412, _) | (_, "MediaRewind") => Key::Rewind,
        (417, _) | (_, "MediaFastForward") => Key::FastForward,
        (65376, _) => Key::Done,
        (65385, _) => Key::Cancel,
        _ => return None,
    })
}

fn repeats(key: Key) -> bool {
    matches!(key, Key::Move(_) | Key::Rewind | Key::FastForward)
}

#[derive(Clone, Copy)]
struct Rect {
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
}

impl Rect {
    fn of(element: &Element) -> Self {
        let bounds = element.get_bounding_client_rect();
        Self {
            left: bounds.left(),
            top: bounds.top(),
            right: bounds.right(),
            bottom: bounds.bottom(),
        }
    }

    fn center(&self) -> (f64, f64) {
        (
            (self.left + self.right) / 2.0,
            (self.top + self.bottom) / 2.0,
        )
    }
}

struct Rank {
    distance: f64,
    offset: f64,
}

impl Rank {
    fn compare(&self, other: &Rank) -> Ordering {
        self.distance
            .total_cmp(&other.distance)
            .then(self.offset.total_cmp(&other.offset))
    }
}

fn nearest(
    direction: Direction,
    from: Rect,
    rects: impl IntoIterator<Item = Rect>,
) -> Option<usize> {
    rects
        .into_iter()
        .enumerate()
        .filter_map(|(i, to)| Some((rank(direction, from, to)?, i)))
        .min_by(|(a, _), (b, _)| a.compare(b))
        .map(|(_, i)| i)
}

fn rank(direction: Direction, from: Rect, to: Rect) -> Option<Rank> {
    let ((fx, fy), (tx, ty)) = (from.center(), to.center());
    let span_gap = |a0: f64, a1: f64, b0: f64, b1: f64| (b0 - a1).max(a0 - b1).max(0.0);
    let horizontal = span_gap(from.left, from.right, to.left, to.right);
    let vertical = span_gap(from.top, from.bottom, to.top, to.bottom);
    let (along, offset, gap, cross) = match direction {
        Direction::Up => (fy - ty, tx - fx, from.top - to.bottom, horizontal),
        Direction::Down => (ty - fy, tx - fx, to.top - from.bottom, horizontal),
        Direction::Left => (fx - tx, ty - fy, from.left - to.right, vertical),
        Direction::Right => (tx - fx, ty - fy, to.left - from.right, vertical),
    };
    let sideways = matches!(direction, Direction::Left | Direction::Right);
    if along <= 1.0 || (cross > 0.0 && (sideways || gap < 0.0)) {
        return None;
    }
    let primary = if gap < 0.0 { along } else { gap };
    Some(Rank {
        distance: primary * ROW_WEIGHT + cross,
        offset: offset.abs(),
    })
}

pub fn install(mut handle: impl FnMut(Key, bool) -> bool + 'static) {
    for name in MEDIA_KEYS {
        let _ = register_key(name);
    }
    let Some(document) = document() else {
        return;
    };
    let listener = Closure::<dyn FnMut(KeyboardEvent)>::new(move |event: KeyboardEvent| {
        let Some(key) = key(event.key_code(), &event.key()) else {
            return;
        };
        let held = event.repeat();
        if held && !repeats(key) {
            event.prevent_default();
            event.stop_propagation();
            return;
        }
        let pending = PENDING.take();
        if handle(key, held) {
            event.prevent_default();
            event.stop_propagation();
        } else {
            PENDING.set(pending);
        }
    });
    if let Some(window) = web_sys::window() {
        let _ = window.add_event_listener_with_callback_and_bool(
            "keydown",
            listener.as_ref().unchecked_ref(),
            true,
        );
    }
    listener.forget();

    let settle = Closure::<dyn FnMut()>::new(settle);
    if let (Ok(observer), Some(body)) = (
        MutationObserver::new(settle.as_ref().unchecked_ref()),
        document.body(),
    ) {
        let options = MutationObserverInit::new();
        options.set_child_list(true);
        options.set_subtree(true);
        let _ = observer.observe_with_options(&body, &options);
    }
    settle.forget();
}

pub fn navigate(direction: Direction) -> bool {
    let sideways = matches!(direction, Direction::Left | Direction::Right);
    let scope = if sideways && is_focused(".navbar *") {
        NAVBAR
    } else {
        ":root"
    };
    navigate_in(direction, scope)
}

pub fn navigate_in(direction: Direction, scope: &str) -> bool {
    let (Some(document), Some(root)) = (document(), find(scope)) else {
        return false;
    };
    let candidates = focusables(&root);
    let current = document.active_element().and_then(|active| {
        candidates
            .iter()
            .position(|(element, _)| *element == active)
    });
    let navbar =
        find(NAVBAR).filter(|navbar| !navbar.contains(document.active_element().as_deref()));
    let target = match current {
        Some(index) => nearest(
            direction,
            candidates[index].1,
            candidates
                .iter()
                .map(|(element, rect)| reach(element, *rect, navbar.as_ref())),
        )
        .map(|i| entry(&candidates[index].0, candidates[i].0.clone())),
        None => root
            .query_selector(RESTORABLE)
            .ok()
            .flatten()
            .or_else(|| candidates.first().map(|(element, _)| element.clone())),
    };
    target.inspect(reveal).is_some()
}

pub fn activate() -> bool {
    focused().inspect(HtmlElement::click).is_some()
}

pub fn press(selector: &str) -> bool {
    find(selector)
        .and_then(|element| element.dyn_into::<HtmlElement>().ok())
        .inspect(HtmlElement::click)
        .is_some()
}

pub fn focus(selector: &str) -> bool {
    find(selector).inspect(reveal).is_some()
}

pub fn is_focused(selector: &str) -> bool {
    focused().is_some_and(|element| element.matches(selector).unwrap_or(false))
}

pub fn editing() -> bool {
    focused().is_some_and(|element| element.matches(EDITABLE).unwrap_or(false))
}

pub fn focus_key() -> Option<String> {
    focused()?.get_attribute("data-focus")
}

pub fn restore(key: Option<String>) {
    PENDING.set(key.map(|key| format!("[data-focus=\"{key}\"]")));
}

pub fn enter_content() {
    PENDING.set(Some(RESTORABLE.to_owned()));
}

pub fn back_to_top() -> bool {
    find(CONTENT).is_some_and(|content| content.scroll_top() > 0) && focus(RESTORABLE)
}

pub fn exit() -> bool {
    current_application()
        .and_then(|application| application.exit())
        .is_ok()
}

fn settle() {
    if let Some(selector) = PENDING.with_borrow(Clone::clone)
        && let Some(target) = find(&selector)
    {
        PENDING.set(None);
        reveal(&target);
        return;
    }
    if focused().is_none()
        && let Some(target) = find(RESTORABLE)
    {
        reveal(&target);
    }
}

fn entry(from: &Element, target: Element) -> Element {
    let Some(group) = target.closest(GROUP).ok().flatten() else {
        return target;
    };
    if group.contains(Some(from)) {
        return target;
    }
    group
        .query_selector(SELECTED)
        .ok()
        .flatten()
        .unwrap_or(target)
}

fn document() -> Option<Document> {
    web_sys::window()?.document()
}

fn find(selector: &str) -> Option<Element> {
    document()?.query_selector(selector).ok().flatten()
}

fn focused() -> Option<HtmlElement> {
    let document = document()?;
    let active = document.active_element()?;
    if document.body().is_some_and(|body| *body == active) {
        return None;
    }
    active.dyn_into().ok()
}

fn reach(element: &Element, rect: Rect, navbar: Option<&Element>) -> Rect {
    if navbar.is_none_or(|navbar| !navbar.contains(Some(element))) {
        return rect;
    }
    let scrolled = find(CONTENT).map_or(0.0, |content| f64::from(content.scroll_top()));
    Rect {
        top: rect.top - scrolled,
        bottom: rect.bottom - scrolled,
        ..rect
    }
}

fn focusables(root: &Element) -> Vec<(Element, Rect)> {
    let Ok(nodes) = root.query_selector_all(FOCUSABLE) else {
        return Vec::new();
    };
    (0..nodes.length())
        .filter_map(|i| nodes.item(i)?.dyn_into::<Element>().ok())
        .filter_map(|element| {
            let rect = Rect::of(&element);
            (rect.right > rect.left && rect.bottom > rect.top).then_some((element, rect))
        })
        .collect()
}

fn reveal(target: &Element) {
    let Some(element) = target.dyn_ref::<HtmlElement>() else {
        return;
    };
    let focus = FocusOptions::new();
    focus.set_prevent_scroll(true);
    let _ = element.focus_with_options(&focus);
    let card = target.closest(CARD).ok().flatten();
    let shown = card.as_ref().unwrap_or(target);
    let content_at_top = find(CONTENT).filter(|content| shown_from_top(content, shown));
    if let Some(content) = &content_at_top {
        let options = ScrollToOptions::new();
        options.set_top(0.0);
        options.set_behavior(ScrollBehavior::Instant);
        content.scroll_to_with_scroll_to_options(&options);
    }
    let scroll = ScrollIntoViewOptions::new();
    scroll.set_behavior(ScrollBehavior::Instant);
    scroll.set_block(if content_at_top.is_some() {
        ScrollLogicalPosition::Nearest
    } else {
        ScrollLogicalPosition::Center
    });
    scroll.set_inline(ScrollLogicalPosition::Nearest);
    shown.scroll_into_view_with_scroll_into_view_options(&scroll);
}

fn shown_from_top(content: &Element, target: &Element) -> bool {
    if !content.contains(Some(target)) {
        return true;
    }
    let bottom = target.get_bounding_client_rect().bottom()
        - content.get_bounding_client_rect().top()
        + f64::from(content.scroll_top());
    bottom <= f64::from(content.client_height())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(left: f64, top: f64, right: f64, bottom: f64) -> Rect {
        Rect {
            left,
            top,
            right,
            bottom,
        }
    }

    #[test]
    fn remote_codes_map_to_keys_even_without_a_key_name() {
        assert_eq!(key(13, ""), Some(Key::Select));
        assert_eq!(key(10009, ""), Some(Key::Back));
        assert_eq!(key(40, ""), Some(Key::Move(Direction::Down)));
        assert_eq!(key(10252, ""), Some(Key::PlayPause));
        assert_eq!(key(65376, ""), Some(Key::Done));
        assert_eq!(key(0, "ArrowLeft"), Some(Key::Move(Direction::Left)));
        assert_eq!(key(0, "Escape"), Some(Key::Back));
        assert_eq!(key(65, "a"), None);
    }

    #[test]
    fn only_moving_and_winding_keys_repeat_while_held() {
        assert!(repeats(Key::Move(Direction::Right)));
        assert!(repeats(Key::Rewind) && repeats(Key::FastForward));
        assert!(!repeats(Key::Select) && !repeats(Key::Back) && !repeats(Key::PlayPause));
    }

    #[test]
    fn elements_behind_the_direction_are_ignored() {
        let from = rect(100.0, 100.0, 200.0, 200.0);
        assert!(rank(Direction::Down, from, rect(100.0, 0.0, 200.0, 90.0)).is_none());
        assert!(rank(Direction::Right, from, rect(0.0, 100.0, 90.0, 200.0)).is_none());
        assert!(rank(Direction::Up, from, from).is_none());
    }

    #[test]
    fn grid_moves_prefer_the_aligned_neighbour() {
        let from = rect(0.0, 0.0, 100.0, 150.0);
        let below = rect(0.0, 170.0, 100.0, 320.0);
        let diagonal = rect(120.0, 170.0, 220.0, 320.0);
        let far_below = rect(0.0, 340.0, 100.0, 490.0);
        assert_eq!(
            nearest(Direction::Down, from, [diagonal, far_below, below]),
            Some(2)
        );
        let right = rect(120.0, 0.0, 220.0, 150.0);
        assert_eq!(nearest(Direction::Right, from, [diagonal, right]), Some(1));
    }

    #[test]
    fn misaligned_moves_prefer_the_nearest_row() {
        let poster = rect(1100.0, 322.0, 1335.0, 672.0);
        let continue_card = rect(342.0, 140.0, 592.0, 281.0);
        let search = rect(1644.0, 10.0, 1900.0, 46.0);
        assert_eq!(
            nearest(Direction::Up, poster, [search, continue_card]),
            Some(1)
        );
    }

    #[test]
    fn a_short_row_is_not_skipped() {
        let search = rect(863.0, 10.0, 899.0, 46.0);
        let play = rect(34.0, 340.0, 170.0, 382.0);
        let saved = rect(33.0, 470.0, 303.0, 622.0);
        let fifth_card = rect(732.0, 700.0, 906.0, 961.0);
        let below = |from| nearest(Direction::Down, from, [fifth_card, saved, play]);
        assert_eq!(below(search), Some(2));
        assert_eq!(below(play), Some(1));
        assert_eq!(
            nearest(Direction::Up, fifth_card, [search, play, saved]),
            Some(2)
        );
    }

    #[test]
    fn sideways_moves_stay_in_the_row() {
        let last_poster = rect(769.0, 72.0, 940.0, 329.0);
        let search = rect(905.0, 12.0, 937.0, 44.0);
        let next_row = rect(20.0, 345.0, 191.0, 602.0);
        assert_eq!(
            nearest(Direction::Right, last_poster, [search, next_row]),
            None
        );
        assert_eq!(nearest(Direction::Up, last_poster, [search]), Some(0));
    }

    #[test]
    fn nested_buttons_are_reached_vertically_but_skipped_horizontally() {
        let card = rect(68.0, 140.0, 318.0, 281.0);
        let remove = rect(288.0, 146.0, 312.0, 170.0);
        let next_card = rect(342.0, 140.0, 592.0, 281.0);
        let nav_link = rect(74.0, 10.0, 109.0, 46.0);
        assert_eq!(
            nearest(Direction::Right, card, [remove, next_card]),
            Some(1)
        );
        assert_eq!(nearest(Direction::Up, card, [nav_link, remove]), Some(1));
        let next_remove = rect(562.0, 150.0, 586.0, 174.0);
        assert_eq!(
            nearest(Direction::Down, remove, [next_remove, next_card, card]),
            Some(2)
        );
    }
}
