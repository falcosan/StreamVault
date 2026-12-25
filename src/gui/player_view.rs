use super::{BackButton, Choice, PLAY_ICON, Picker};
use crate::app::{AppState, Playback};
use crate::i18n::text;
use crate::platform::{self, focus};
use crate::player::{Menu, OSD_SECONDS, SEEK_SECONDS, clock, offset_label};
use crate::watch::END_MARGIN;
use dioxus::prelude::*;

const CAST_ICON: &str = include_str!("../../assets/img/vector/cast.svg");
const PAUSE_ICON: &str = include_str!("../../assets/img/vector/pause.svg");
const FULLSCREEN_ICON: &str = include_str!("../../assets/img/vector/fullscreen.svg");
const FULLSCREEN_EXIT_ICON: &str = include_str!("../../assets/img/vector/fullscreen-exit.svg");
const REWIND_ICON: &str = include_str!("../../assets/img/vector/rewind.svg");
const FORWARD_ICON: &str = include_str!("../../assets/img/vector/forward.svg");
const VOLUME_ICON: &str = include_str!("../../assets/img/vector/volume.svg");
const MUTE_ICON: &str = include_str!("../../assets/img/vector/mute.svg");
const NEXT_NOTICE: f64 = 10.0;
const KNOB_WIDTH: f64 = 12.0;
const TRANSPARENT_POSTER: &str =
    "data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7";

#[component]
pub fn PlayerView() -> Element {
    let app = use_context::<AppState>();
    let mut player = app.player;
    let playback = app.playback.read();
    let failure = playback.as_ref().and_then(|p| p.failed.clone());
    let failed = failure.is_some();
    let name = playback
        .as_ref()
        .map(|p| p.entry.name.clone())
        .unwrap_or_default();
    let episode = playback
        .as_ref()
        .and_then(|p| Some(p.episode.as_ref()?.label(p.season?)));
    let url = playback.as_ref().and_then(|p| p.url.clone());
    let start = playback.as_ref().map_or(0.0, |p| p.start);
    let tracks = playback.as_ref().map(Playback::tracks).unwrap_or_default();
    let status = *player.status.read();
    let volume = player.sound.read().level();
    let scrub = *player.scrub.read();
    let offset = scrub.and_then(|scrub| offset_label(scrub.to, scrub.from));
    let loading = !failed && (url.is_none() || status.waiting);
    let next_in = status.duration - status.time - END_MARGIN;
    let announced = (0.0..NEXT_NOTICE).contains(&next_in) && app.has_next();
    let phase = if *player.osd.read() { "b" } else { "a" };
    let pinned = status.paused || player.menu.read().is_some() || failed;
    let idle = *player.idle.read() && !pinned;
    let list = player.tracks.read();
    let t = text();
    let audio = list
        .current(Menu::Audio)
        .map_or_else(|| t.default_track.into(), |track| track.name(t));
    let subtitles = list
        .current(Menu::Subtitles)
        .map_or_else(|| t.off.into(), |track| track.name(t));

    rsx! {
        div {
            class: "player-screen {phase}",
            class: if pinned { "pinned" },
            class: if idle { "idle" },
            style: "--osd: {OSD_SECONDS}s; --knob: {KNOB_WIDTH}px;",
            tabindex: "-1",
            onmounted: move |e| async move {
                player.wake();
                let _ = e.set_focus(true).await;
            },
            onmousemove: move |_| {
                player.wake();
            },
            onmousedown: move |_| {
                player.wake();
            },
            onkeydown: move |e: KeyboardEvent| {
                player.wake();
                match e.key() {
                    _ if is_space_pressed(&e) => player.toggle(),
                    Key::ArrowLeft => player.seek(-SEEK_SECONDS),
                    Key::ArrowRight => player.seek(SEEK_SECONDS),
                    _ if is_letter(&e, "f") => player.fullscreen(),
                    _ if is_letter(&e, "m") => player.mute(),
                    _ => return,
                }
                e.prevent_default();
            },
            if let Some(url) = url {
                Video { key: "{url}", url, start, tracks }
            }
            div {
                class: "player-surface",
                onclick: move |_| player.toggle(),
                ondoubleclick: move |_| player.fullscreen(),
            }
            if loading {
                div { class: "player-spinner", role: "progressbar", aria_label: t.loading }
            }
            if let Some(failure) = failure {
                div {
                    class: "player-failed",
                    role: "alert",
                    onkeydown: move |e: KeyboardEvent| {
                        if is_space(&e) {
                            e.stop_propagation();
                        }
                    },
                    span { "{failure}" }
                    button {
                        class: "btn-accent",
                        onmounted: move |e| async move {
                            let _ = e.set_focus(true).await;
                        },
                        onclick: move |_| {
                            focus(".player-screen");
                            app.retry();
                        },
                        "{t.retry}"
                    }
                }
            } else {
                if announced {
                    div { class: "player-next", role: "timer", "{(t.next_in)(next_in.ceil() as u32)}" }
                }
                if let Some(offset) = offset {
                    div { class: "player-offset", aria_hidden: true, "{offset}" }
                }
            }
            div {
                class: "player-osd",
                onanimationend: move |_| player.idle.set(true),
                onkeydown: move |e: KeyboardEvent| {
                    if is_space(&e) {
                        player.wake();
                        e.stop_propagation();
                    }
                },
                div { class: "player-osd-top",
                    BackButton {}
                    button {
                        class: "player-title",
                        onclick: move |_| app.show_playing_details(),
                        span { class: "player-name", "{name}" }
                        if let Some(episode) = episode {
                            span { class: "player-episode", "{episode}" }
                        }
                    }
                }
                if !failed {
                    div { class: "player-osd-bottom",
                        Timeline {}
                        div { class: "player-controls",
                            button {
                                id: "control-play",
                                class: "player-control icon",
                                aria_label: if status.paused { t.play } else { t.pause },
                                onclick: move |_| player.toggle(),
                                span {
                                    class: "control-icon",
                                    dangerous_inner_html: if status.paused { PLAY_ICON } else { PAUSE_ICON },
                                }
                            }
                            if list.audio.len() > 1 {
                                TrackButton { kind: Menu::Audio, label: (t.audio_track)(&audio) }
                            }
                            if !list.subtitles.is_empty() {
                                TrackButton { kind: Menu::Subtitles, label: (t.subtitles_track)(&subtitles) }
                            }
                            div { class: "player-controls-end",
                                button {
                                    id: "control-rewind",
                                    class: "player-control icon",
                                    aria_label: t.rewind,
                                    onclick: move |_| player.step(-SEEK_SECONDS),
                                    span { class: "control-icon", dangerous_inner_html: REWIND_ICON }
                                }
                                button {
                                    id: "control-forward",
                                    class: "player-control icon",
                                    aria_label: t.forward,
                                    onclick: move |_| player.step(SEEK_SECONDS),
                                    span { class: "control-icon", dangerous_inner_html: FORWARD_ICON }
                                }
                                div { class: "player-volume",
                                    button {
                                        class: "player-control icon",
                                        aria_label: if volume > 0.0 { t.mute } else { t.unmute },
                                        onclick: move |_| player.mute(),
                                        span {
                                            class: "control-icon",
                                            dangerous_inner_html: if volume > 0.0 { VOLUME_ICON } else { MUTE_ICON },
                                        }
                                    }
                                    input {
                                        class: "player-seek",
                                        r#type: "range",
                                        min: "0",
                                        max: "1",
                                        step: "0.05",
                                        value: "{volume}",
                                        aria_label: t.volume,
                                        style: "--progress: {volume * 100.0}%;",
                                        onkeydown: move |e: KeyboardEvent| {
                                            if is_space_pressed(&e) {
                                                player.toggle();
                                            }
                                            if matches!(e.key(), Key::ArrowLeft | Key::ArrowRight) {
                                                player.wake();
                                                e.stop_propagation();
                                            }
                                        },
                                        oninput: move |e| {
                                            if let Ok(level) = e.value().parse() {
                                                player.volume(level);
                                            }
                                        },
                                    }
                                }
                                if app.has_next() {
                                    button {
                                        id: "control-next",
                                        class: "player-control",
                                        onclick: move |_| {
                                            focus("#seek");
                                            app.play_next();
                                        },
                                        "{t.next_episode}"
                                    }
                                }
                                if status.castable || platform::CAST_SCREEN.is_some() {
                                    button {
                                        id: "control-cast",
                                        class: "player-control icon",
                                        aria_label: t.cast,
                                        onclick: move |_| player.cast(),
                                        span { class: "control-icon", dangerous_inner_html: CAST_ICON }
                                    }
                                }
                                button {
                                    id: "control-fullscreen",
                                    class: "player-control icon",
                                    aria_label: if *player.is_fullscreen.read() { t.exit_fullscreen } else { t.fullscreen },
                                    onclick: move |_| player.fullscreen(),
                                    span {
                                        class: "control-icon",
                                        dangerous_inner_html: if *player.is_fullscreen.read() { FULLSCREEN_EXIT_ICON } else { FULLSCREEN_ICON },
                                    }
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
fn Timeline() -> Element {
    let player = use_context::<AppState>().player;
    let status = *player.status.read();
    let time = (*player.scrub.read()).map_or(status.time, |scrub| scrub.to);
    let mut width = use_signal(|| 0.0);
    let mut pointed = use_signal(|| None::<f64>);
    let t = text();
    rsx! {
        div { class: "player-timeline",
            span { class: "player-time", "{clock(time)}" }
            div {
                class: "player-track",
                onresize: move |e| {
                    if let Ok(size) = e.get_content_box_size() {
                        width.set(size.width);
                    }
                },
                onmousemove: move |e| {
                    let reached = e.element_coordinates().x - KNOB_WIDTH / 2.0;
                    pointed.set(Some((reached / (*width.peek() - KNOB_WIDTH)).clamp(0.0, 1.0)));
                },
                onmouseleave: move |_| pointed.set(None),
                if let Some(at) = pointed().filter(|_| status.duration > 0.0) {
                    span {
                        class: "player-pointed",
                        aria_hidden: true,
                        style: "left: {at * 100.0}%;",
                        "{clock(at * status.duration)}"
                    }
                }
                input {
                    id: "seek",
                    class: "player-seek",
                    r#type: "range",
                    min: "0",
                    max: "{status.duration}",
                    step: "any",
                    value: "{time}",
                    aria_label: t.seek,
                    aria_valuetext: (t.time_of)(&clock(time), &clock(status.duration)),
                    style: "--progress: {status.percent(time)}%; --buffered: {status.percent(status.buffered)}%;",
                    onkeydown: move |e: KeyboardEvent| {
                        if is_space_pressed(&e) {
                            player.toggle();
                        }
                    },
                    oninput: move |e| {
                        if let Ok(time) = e.value().parse() {
                            player.scrub_to(time);
                        }
                    },
                    onchange: move |e| {
                        if let Ok(time) = e.value().parse() {
                            player.seek_to(time);
                        }
                    },
                }
            }
            span { class: "player-time", "{clock(status.duration)}" }
        }
    }
}

#[component]
fn TrackButton(kind: Menu, label: String) -> Element {
    let player = use_context::<AppState>().player;
    let open = *player.menu.read() == Some(kind);
    rsx! {
        div { class: "player-choice",
            if open {
                TrackMenu { menu: kind }
            }
            button {
                id: kind.id(),
                class: "player-control",
                aria_expanded: open,
                onclick: move |_| player.toggle_menu(kind),
                "{label}"
            }
        }
    }
}

#[component]
fn TrackMenu(menu: Menu) -> Element {
    let app = use_context::<AppState>();
    let tracks = app.player.tracks.read();
    let t = text();
    let (title, selected) = match menu {
        Menu::Audio => (t.audio, tracks.audio_index.max(0)),
        Menu::Subtitles => (t.subtitles, tracks.subtitle_index),
    };
    let choice = |value, name| Choice {
        value,
        name,
        lang: None,
    };
    let mut options: Vec<Choice<i32>> = tracks
        .list(menu)
        .0
        .iter()
        .enumerate()
        .map(|(i, track)| choice(i32::try_from(i).unwrap_or(i32::MAX), track.name(t)))
        .collect();
    if menu == Menu::Subtitles {
        options.insert(0, choice(-1, t.off.into()));
    }
    rsx! {
        Picker {
            class: "player-menu",
            title,
            options,
            selected,
            onchoose: move |index| app.player.choose(app, menu, index),
        }
    }
}

#[component]
fn Video(url: String, start: f64, tracks: Vec<(String, String)>) -> Element {
    let app = use_context::<AppState>();
    use_drop(move || app.player.detach());
    rsx! {
        video {
            class: "player-video",
            autoplay: true,
            poster: TRANSPARENT_POSTER,
            onmounted: move |_| app.player.attach(&url, start, &app.prefs.peek()),
            for (src, language) in tracks {
                track {
                    key: "{src}",
                    kind: "subtitles",
                    src: "{src}",
                    srclang: "{language}",
                    label: (!is_language_code(&language)).then_some(language.clone()),
                }
            }
        }
    }
}

fn is_space(e: &KeyboardEvent) -> bool {
    matches!(e.key(), Key::Character(c) if c == " ")
}

fn is_space_pressed(e: &KeyboardEvent) -> bool {
    is_space(e) && !e.is_auto_repeating()
}

fn is_letter(e: &KeyboardEvent, letter: &str) -> bool {
    !e.is_auto_repeating()
        && e.modifiers().is_empty()
        && matches!(e.key(), Key::Character(c) if c.eq_ignore_ascii_case(letter))
}

fn is_language_code(language: &str) -> bool {
    (2..=3).contains(&language.len()) && language.bytes().all(|b| b.is_ascii_alphabetic())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_language_codes_go_without_a_label() {
        assert!(is_language_code("ita"));
        assert!(is_language_code("en"));
        assert!(!is_language_code("forced-ita"));
        assert!(!is_language_code(""));
    }
}
