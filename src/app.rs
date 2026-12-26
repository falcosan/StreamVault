use crate::gui::{CLOSE_ICON, CategoryView, DetailsView, HomeView, Navbar, PlayerView, SearchView};
use crate::i18n::{Lang, text};
use crate::platform::{self, Device};
use crate::player::Player;
use crate::prefs::PlayerPrefs;
use crate::providers::{
    Episode, MediaEntry, Provider, ProviderResult, Providers, Shelf, StreamUrl, next_episode,
};
use crate::search;
use crate::sync::{self, Replica};
use crate::time::{now_ms, sleep};
use crate::watch::{self, WatchItem};
use dioxus::core::{Task, queue_effect, spawn_forever};
use dioxus::prelude::*;
use futures::future::{FutureExt, LocalBoxFuture, Shared};
use std::collections::HashMap;
use std::fmt::Display;
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

pub const CSS: &str = include_str!("../assets/style/style.css");
const LOAD_MORE_THRESHOLD: f64 = 1200.0;
const SCROLLED_AFTER: f64 = 24.0;
const RETRY_PAUSE: Duration = Duration::from_secs(10);
const LONGEST_PAUSE: Duration = Duration::from_secs(60);
const PERSISTENCE: usize = 12;
const TYPING_PAUSE: Duration = Duration::from_millis(800);
const TYPED_ENOUGH: usize = 3;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Screen {
    #[default]
    Home,
    Category(usize),
    Search,
    Details,
    Player,
    #[cfg(feature = "desktop")]
    Downloads,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Subtitle {
    pub file: PathBuf,
    pub language: String,
}

#[derive(Clone)]
pub struct Playback {
    pub entry: MediaEntry,
    pub season: Option<u32>,
    pub episode: Option<Episode>,
    pub start: f64,
    pub url: Option<String>,
    pub file: Option<PathBuf>,
    pub subtitles: Vec<Subtitle>,
    pub failed: Option<String>,
}

impl Playback {
    pub fn new(
        entry: MediaEntry,
        season: Option<u32>,
        episode: Option<Episode>,
        start: f64,
    ) -> Self {
        Self {
            entry,
            season,
            episode,
            start,
            url: None,
            file: None,
            subtitles: Vec::new(),
            failed: None,
        }
    }

    pub fn tracks(&self) -> Vec<(String, String)> {
        let url = self.url.as_deref().unwrap_or_default();
        self.subtitles
            .iter()
            .enumerate()
            .map(|(index, subtitle)| (format!("{url}/{index}"), subtitle.language.clone()))
            .collect()
    }

    fn reached(&self, time: f64) -> f64 {
        if time > 0.0 { time } else { self.start }
    }

    fn lacks_episode(&self) -> bool {
        self.episode.is_none() && !self.entry.is_movie()
    }

    fn at(&self, current_time: f64, duration: f64) -> WatchItem {
        WatchItem {
            entry: self.entry.clone(),
            current_time,
            duration,
            season: self.season,
            episode: self.episode.clone(),
        }
    }
}

#[derive(Clone, Copy, Default)]
pub struct Catalog {
    pub shelves: Signal<Vec<Shelf>>,
    pub slide: Signal<usize>,
    pub loading: Signal<bool>,
    pub loading_more: Signal<bool>,
    pub offsets: CopyValue<HashMap<String, f64>>,
    done: CopyValue<bool>,
    scrolled: Signal<bool>,
    task: CopyValue<Option<Task>>,
}

#[derive(Clone, Copy, Default)]
pub struct Search {
    pub query: Signal<String>,
    pub results: Signal<Vec<MediaEntry>>,
    pub busy: Signal<bool>,
    pub asked: CopyValue<String>,
    answered: CopyValue<String>,
    waiting: CopyValue<bool>,
    task: CopyValue<Option<Task>>,
}

impl Search {
    fn look_up(self, query: &str, at_least: usize, now: bool) -> Lookup {
        if query != *self.asked.peek() {
            self.give_up();
        }
        let hurried = now && (*self.waiting.peek() || !*self.busy.peek());
        if query.chars().count() < at_least {
            Lookup::Ignore
        } else if hurried || query != *self.asked.peek() {
            Lookup::Ask
        } else {
            Lookup::Show
        }
    }

    fn start(mut self, query: String) {
        self.asked.set(query);
        self.waiting.set(true);
        self.busy.set(true);
    }

    fn answer(mut self, query: String, found: Vec<MediaEntry>) {
        self.asked.set(query.clone());
        self.answered.set(query);
        self.results.set(found);
        self.busy.set(false);
    }

    fn give_up(mut self) {
        if *self.busy.peek() {
            cancel(self.task);
            self.asked.set(self.answered.cloned());
            self.busy.set(false);
        }
    }
}

#[derive(Clone, Copy, Default)]
pub struct Details {
    pub entry: Signal<Option<MediaEntry>>,
    pub seasons: Signal<Vec<u32>>,
    pub season: Signal<Option<u32>>,
    pub episodes: Signal<Vec<Episode>>,
    pub loading: Signal<bool>,
    task: CopyValue<Option<Task>>,
}

#[derive(Clone, Copy)]
pub struct AppState {
    pub screen: Signal<Screen>,
    history: CopyValue<Vec<Visit>>,
    scrolls: CopyValue<HashMap<Screen, f64>>,
    pub error: Signal<Option<String>>,
    pub catalog: Catalog,
    pub search: Search,
    pub details: Details,
    pub playback: Signal<Option<Playback>>,
    pub player: Player,
    stream_task: CopyValue<Option<Task>>,
    pub watch: Signal<Vec<WatchItem>>,
    pub prefs: Signal<PlayerPrefs>,
    pub language_menu: Signal<bool>,
    pub device: Device,
    replica: CopyValue<Replica>,
    providers: CopyValue<Shared<LocalBoxFuture<'static, Providers>>>,
}

impl AppState {
    fn new() -> Self {
        let device = Device::new();
        Self {
            screen: Signal::default(),
            history: CopyValue::default(),
            scrolls: CopyValue::default(),
            error: Signal::default(),
            catalog: Catalog {
                loading: Signal::new(true),
                ..Catalog::default()
            },
            search: Search::default(),
            details: Details::default(),
            playback: Signal::default(),
            player: Player::default(),
            stream_task: CopyValue::default(),
            watch: Signal::default(),
            prefs: Signal::default(),
            language_menu: Signal::default(),
            replica: CopyValue::new(Replica::default()),
            providers: CopyValue::new(load_providers(device.timeout())),
            device,
        }
    }

    pub fn navigate(mut self, to: Screen) {
        let from = *self.screen.peek();
        if from == to {
            return;
        }
        if from == Screen::Player {
            self.clear_playback();
        }
        let shown = leaving_details(from, self.details.entry.peek().as_ref());
        visit(
            &mut self.history.write(),
            (from, platform::focus_key(), shown),
            to,
        );
        if to != Screen::Home {
            self.scrolls.write().remove(&to);
        }
        self.error.set(None);
        self.screen.set(to);
    }

    pub fn back(mut self) -> bool {
        let Some((screen, focus, shown)) = self.history.pop() else {
            return false;
        };
        if *self.screen.peek() == Screen::Player {
            self.clear_playback();
        }
        let restored = restored_details(shown, self.details.entry.peek().as_ref());
        if let Some(entry) = restored {
            self.show_details(entry);
            self.scrolls.write().remove(&Screen::Details);
        }
        self.error.set(None);
        platform::restore_focus(focus);
        if cfg!(feature = "desktop") && screen == Screen::Search {
            platform::focus("#search-input");
        }
        self.screen.set(screen);
        true
    }

    pub fn search(self) -> bool {
        self.find(1, Duration::ZERO)
    }

    pub fn search_typed(self) {
        self.find(TYPED_ENOUGH, TYPING_PAUSE);
    }

    fn find(self, at_least: usize, pause: Duration) -> bool {
        let query = self.search.query.peek().trim().to_owned();
        let next = self.search.look_up(&query, at_least, pause.is_zero());
        if next == Lookup::Ignore {
            return false;
        }
        self.navigate(Screen::Search);
        if next == Lookup::Ask {
            self.ask(query, pause);
        }
        true
    }

    fn ask(mut self, query: String, pause: Duration) {
        self.error.set(None);
        if cfg!(feature = "tv") {
            self.search.answer(String::new(), Vec::new());
        }
        self.search.start(query.clone());
        restart(self.search.task, async move {
            sleep(pause).await;
            self.search.waiting.set(false);
            match self.providers().await.search(&query).await {
                Ok(found) => {
                    let found = search::rank(found, &query);
                    self.search.answer(query, found);
                }
                Err(e) => {
                    self.search.answer(String::new(), Vec::new());
                    self.report(text().search_failed, e);
                }
            }
            queue_effect(move || {
                self.scrolls.write().remove(&Screen::Search);
            });
        });
    }

    pub fn restore_scroll(self) {
        let top = self.scrolls.peek().get(&*self.screen.peek()).copied();
        document::eval(&format!(
            "const content = document.querySelector('.content');
            content.scrollTop = {};
            content.dispatchEvent(new Event('scroll'));",
            top.unwrap_or_default()
        ));
    }

    pub fn reload(mut self) {
        forget_categories(&mut self.history.write());
        if matches!(*self.screen.peek(), Screen::Category(_)) {
            self.navigate(Screen::Home);
        }
        self.providers.set(load_providers(self.device.timeout()));
        self.catalog.loading_more.set(false);
        restart(self.catalog.task, self.load_catalog());
    }

    pub fn choose_language(mut self, lang: Lang) {
        self.close_language_menu();
        if lang == Lang::current() {
            return;
        }
        lang.select();
        platform::save_language(lang);
        self.reload();
        if *self.screen.peek() != Screen::Details {
            cancel(self.details.task);
            self.details.entry.set(None);
        } else if let Some(entry) = self.details.entry.peek().clone() {
            self.load_details(entry, *self.details.season.peek());
        }
        self.search.answered.set(String::new());
        let asked = self.search.asked.cloned();
        if !asked.is_empty() {
            self.ask(asked, Duration::ZERO);
        }
    }

    pub fn close_language_menu(mut self) {
        self.language_menu.set(false);
        platform::focus("#language");
    }

    async fn load_catalog(mut self) {
        self.error.set(None);
        self.catalog.loading.set(true);
        self.catalog.shelves.write().clear();
        match self.providers().await.catalog().await {
            Ok(shelves) => {
                self.catalog.slide.set(0);
                self.catalog.shelves.set(shelves);
            }
            Err(e) => self.report(text().catalog_failed, e),
        }
        self.catalog.done.set(false);
        self.catalog.loading.set(false);
    }

    fn load_more(mut self) {
        if *self.catalog.loading.peek()
            || *self.catalog.loading_more.peek()
            || *self.catalog.done.peek()
            || self.catalog.shelves.peek().is_empty()
        {
            return;
        }
        self.catalog.loading_more.set(true);
        restart(self.catalog.task, async move {
            let more = persist(async || self.providers().await.catalog_more().await.ok());
            match more.await {
                Some(fresh) if fresh.is_empty() => self.catalog.done.set(true),
                Some(fresh) => self.catalog.shelves.write().extend(fresh),
                None => {}
            }
            self.catalog.loading_more.set(false);
        });
    }

    pub fn extend_shelf(mut self, index: usize) {
        let more = self
            .catalog
            .shelves
            .peek()
            .get(index)
            .filter(|shelf| !shelf.loading)
            .and_then(|shelf| Some((shelf.entries.first()?.clone(), shelf.next.clone()?)));
        let Some((like, page)) = more else {
            return;
        };
        self.catalog.shelves.write()[index].loading = true;
        let providers = self.providers.read().clone();
        spawn_forever(async move {
            let replaced = || !providers.ptr_eq(&self.providers.read());
            let more = persist(async || {
                let more = providers.clone().await.browse(&like, &page).await;
                if replaced() {
                    return Some((Vec::new(), None));
                }
                more.inspect_err(|e| warn!("{page:?} failed: {e}")).ok()
            });
            let more = more.await;
            if replaced() {
                return;
            }
            let shelf = &mut self.catalog.shelves.write()[index];
            if let Some((fresh, next)) = more {
                shelf.extend(fresh);
                shelf.next = next;
            }
            shelf.loading = false;
        });
    }

    pub async fn moved_image(self, provider: usize, url: &str) -> Option<String> {
        self.providers().await.moved_image(provider, url)
    }

    pub fn open(self, entry: MediaEntry) {
        self.show_details(entry);
        self.navigate(Screen::Details);
    }

    fn show_details(mut self, entry: MediaEntry) {
        self.details.entry.set(Some(entry.clone()));
        self.details.season.set(None);
        let watching = watch::find(&self.watch.peek(), &entry).and_then(|item| item.season);
        self.load_details(entry, watching);
    }

    pub fn select_season(mut self, season: u32) {
        let Some(entry) = self.details.entry.peek().clone() else {
            return;
        };
        self.error.set(None);
        self.details.season.set(Some(season));
        self.details.episodes.set(Vec::new());
        self.details.loading.set(true);
        restart(self.details.task, async move {
            if let Err(e) = self.load_season(&entry, season).await {
                self.report(text().episodes_failed, e);
            }
            self.details.loading.set(false);
        });
    }

    fn load_details(mut self, entry: MediaEntry, preferred: Option<u32>) {
        self.details.loading.set(true);
        self.details.seasons.set(Vec::new());
        self.details.episodes.set(Vec::new());
        restart(self.details.task, async move {
            match self.fill_details(&entry, preferred).await {
                Err(e) if entry.is_movie() => warn!("cannot refresh {}: {e}", entry.name),
                Err(e) => self.report(text().episodes_failed, e),
                Ok(()) => {}
            }
            self.details.loading.set(false);
        });
    }

    async fn fill_details(
        mut self,
        entry: &MediaEntry,
        preferred: Option<u32>,
    ) -> ProviderResult<()> {
        let details = self.provider(entry).await?.details(entry).await?;
        let pick = preferred
            .filter(|p| details.seasons.contains(p))
            .or(details.seasons.first().copied());
        self.details.entry.set(Some(details.entry));
        self.details.seasons.set(details.seasons);
        if let Some(season) = pick {
            self.details.season.set(Some(season));
            self.load_season(entry, season).await?;
        }
        Ok(())
    }

    async fn load_season(mut self, entry: &MediaEntry, season: u32) -> ProviderResult<()> {
        let episodes = self.provider(entry).await?.episodes(entry, season).await?;
        self.details.episodes.set(episodes);
        Ok(())
    }

    pub fn play(self, entry: MediaEntry, season: Option<u32>, episode: Option<Episode>) {
        let start = watch::resume_time(&self.watch.peek(), &entry, season, episode.as_ref());
        self.start(
            self.device
                .local(Playback::new(entry, season, episode, start)),
        );
    }

    pub fn play_episode(self, season: u32, episode: Episode) {
        if let Some(entry) = self.details.entry.peek().clone() {
            self.play(entry, Some(season), Some(episode));
        }
    }

    pub fn play_title(mut self, entry: MediaEntry) {
        let saved = watch::find(&self.watch.peek(), &entry).cloned();
        if let Some(item) = saved {
            return self.resume(item);
        }
        if entry.is_movie() {
            return self.play(entry, None, None);
        }
        self.clear_episodes();
        self.details.entry.set(Some(entry.clone()));
        self.play_season(entry, None);
    }

    fn play_season(mut self, entry: MediaEntry, season: Option<u32>) {
        self.show_player(Playback::new(entry.clone(), season, None, 0.0));
        restart(self.stream_task, async move {
            let loaded = match season {
                Some(season) => self
                    .load_season(&entry, season)
                    .await
                    .inspect(|()| self.details.season.set(Some(season))),
                None => self.fill_details(&entry, None).await,
            };
            if let Err(e) = loaded {
                return self.playback_failed(text().episodes_failed, e);
            }
            let first = self
                .details
                .season
                .peek()
                .zip(watch::first_episode(&self.details.episodes.peek()).cloned());
            let Some((season, episode)) = first else {
                return self.playback_failed(text().stream_failed, text().no_episodes);
            };
            let playback =
                self.device
                    .local(Playback::new(entry, Some(season), Some(episode), 0.0));
            self.playback.set(Some(playback.clone()));
            if playback.url.is_none() {
                self.load_stream(playback).await;
            }
        });
    }

    pub fn resume(self, item: WatchItem) {
        let playback = self.device.local(Playback::new(
            item.entry,
            item.season,
            item.episode,
            item.current_time,
        ));
        let season = playback.season.filter(|_| playback.file.is_none());
        self.prepare_details(&playback.entry, season);
        self.start(playback);
    }

    pub fn start(self, playback: Playback) {
        self.show_player(playback.clone());
        if playback.url.is_some() {
            cancel(self.stream_task);
        } else {
            restart(self.stream_task, self.load_stream(playback));
        }
    }

    pub fn prepare_details(mut self, entry: &MediaEntry, season: Option<u32>) {
        let shown = self
            .details
            .entry
            .peek()
            .as_ref()
            .is_some_and(|shown| shown.key() == entry.key());
        let listed = shown
            && !self.details.seasons.peek().is_empty()
            && !self.details.episodes.peek().is_empty()
            && *self.details.season.peek() == season;
        if !shown {
            self.details.entry.set(Some(entry.clone()));
        }
        match next_list(entry, season, shown, listed) {
            List::Keep => {}
            List::Load => self.load_details(entry.clone(), season),
            List::Clear => self.clear_episodes(),
        }
    }

    fn clear_episodes(mut self) {
        cancel(self.details.task);
        self.details.loading.set(false);
        self.details.seasons.set(Vec::new());
        self.details.episodes.set(Vec::new());
    }

    fn show_player(mut self, playback: Playback) {
        self.end_session();
        self.error.set(None);
        self.catalog
            .offsets
            .write()
            .remove(text().continue_watching);
        self.playback.set(Some(playback));
        self.navigate(Screen::Player);
    }

    pub fn has_next(self) -> bool {
        let playback = self.playback.read();
        let Some(Playback {
            season: Some(season),
            episode: Some(current),
            ..
        }) = playback.as_ref()
        else {
            return false;
        };
        let episodes = self.details.episodes.read();
        lists(*self.details.season.read(), &episodes, *season)
            && (next_episode(&episodes, current).is_some()
                || watch::next_season(&self.details.seasons.read(), *season).is_some())
    }

    pub fn play_next(self) {
        let Some(playback) = self.playback.peek().clone() else {
            return;
        };
        let (Some(season), Some(current)) = (playback.season, &playback.episode) else {
            return;
        };
        if !lists(
            *self.details.season.peek(),
            &self.details.episodes.peek(),
            season,
        ) {
            return;
        }
        let next = next_episode(&self.details.episodes.peek(), current).cloned();
        if let Some(next) = next {
            return self.play(playback.entry, Some(season), Some(next));
        }
        let Some(next_season) = watch::next_season(&self.details.seasons.peek(), season) else {
            return;
        };
        self.play_season(playback.entry, Some(next_season));
    }

    pub fn retry(self) {
        let Some(playback) = self.playback.peek().clone() else {
            return;
        };
        if playback.lacks_episode() {
            return self.play_season(playback.entry, playback.season);
        }
        let time = playback.reached(self.player.status.peek().time);
        self.resume(playback.at(time, 0.0));
    }

    pub fn show_playing_details(self) {
        let Some(playback) = self.playback.peek().clone() else {
            return;
        };
        if playback.season.is_none() && !playback.entry.is_movie() {
            return self.open(playback.entry);
        }
        self.prepare_details(&playback.entry, playback.season);
        self.navigate(Screen::Details);
    }

    pub fn progress(self, time: f64, duration: f64) {
        let Some(item) = self.playback.peek().as_ref().map(|p| p.at(time, duration)) else {
            return;
        };
        if !watch::ending(time, duration) {
            self.update_watch(|items| watch::record(items, item));
        } else if watch::left_at(&self.watch.peek(), &item) {
            self.finished();
        }
    }

    pub fn finished(self) {
        let Some(playback) = self.playback.peek().clone() else {
            return;
        };
        let item = playback.at(0.0, 0.0);
        let handled = {
            let episodes = self.details.episodes.peek();
            let episodes = of_season(*self.details.season.peek(), &episodes, item.season);
            self.update_watch(|items| watch::finish(items, &item, episodes))
        };
        if handled {
            return;
        }
        let Some(season) = item.season else {
            return;
        };
        spawn_forever(async move {
            if let Err(e) = self.queue_next(item, season).await {
                warn!("next episode lookup failed: {e}");
            }
        });
    }

    async fn queue_next(self, item: WatchItem, season: u32) -> ProviderResult<()> {
        let entry = &item.entry;
        let provider = self.provider(entry).await?;
        let episodes = provider.episodes(entry, season).await?;
        if self.update_watch(|items| watch::finish(items, &item, &episodes)) {
            return Ok(());
        }
        let Some(next) = watch::next_season(&provider.seasons(entry).await?, season) else {
            self.remove_watch(entry.key());
            return Ok(());
        };
        let episodes = provider.episodes(entry, next).await?;
        if let Some(first) = watch::first_episode(&episodes) {
            self.update_watch(|items| {
                watch::upsert(items, watch::start_of(entry.clone(), next, first.clone()));
                true
            });
        }
        Ok(())
    }

    pub fn remove_watch(self, key: (usize, u64)) {
        self.update_watch(|items| {
            watch::remove(items, key);
            true
        });
    }

    pub fn change_prefs(mut self, prefs: PlayerPrefs) {
        if self.replica.write().record_prefs(&prefs, now_ms()) {
            self.publish();
        }
    }

    async fn load_stream(mut self, playback: Playback) {
        let stream = self
            .stream(&playback.entry, playback.season, playback.episode.as_ref())
            .await;
        match stream {
            Ok(stream) => {
                if let Some(current) = self.playback.write().as_mut() {
                    current.url = Some(stream.url);
                }
            }
            Err(e) => self.playback_failed(text().stream_failed, e),
        }
    }

    pub async fn stream(
        self,
        entry: &MediaEntry,
        season: Option<u32>,
        episode: Option<&Episode>,
    ) -> ProviderResult<StreamUrl> {
        self.provider(entry)
            .await?
            .stream(entry, season, episode)
            .await
    }

    async fn provider(self, entry: &MediaEntry) -> ProviderResult<Arc<dyn Provider>> {
        self.providers().await.get(entry)
    }

    async fn providers(self) -> Providers {
        let providers = self.providers.read().clone();
        providers.await
    }

    fn end_session(self) {
        let status = *self.player.status.peek();
        self.progress(status.time, status.duration);
        self.player.reset();
    }

    fn clear_playback(mut self) {
        self.end_session();
        cancel(self.stream_task);
        self.playback.set(None);
    }

    fn update_watch(mut self, change: impl FnOnce(&mut Vec<WatchItem>) -> bool) -> bool {
        let mut items = self.watch.peek().clone();
        let changed = change(&mut items);
        if changed {
            self.replica.write().record_watch(&items, now_ms());
            self.publish();
        }
        changed
    }

    async fn load_state(self) {
        match platform::load_replica().await {
            Ok(saved) => self.adopt(saved.unwrap_or_else(Replica::fresh)),
            Err(e) => {
                warn!("cannot read the saved state: {e}");
                self.adopt(Replica::fresh());
                spawn_forever(self.reload_state());
            }
        }
    }

    async fn reload_state(self) {
        let saved = loop {
            sleep(RETRY_PAUSE).await;
            match platform::load_replica().await {
                Ok(saved) => break saved,
                Err(e) => warn!("cannot read the saved state yet: {e}"),
            }
        };
        if let Some(saved) = saved {
            self.adopt(saved);
        }
    }

    fn adopt(mut self, mut replica: Replica) {
        replica.merge(&self.replica.peek());
        self.replica.set(replica);
        self.publish();
    }

    async fn sync(self) {
        sync::run(self.replica, platform::sync_config().await, move || {
            self.publish()
        })
        .await;
    }

    fn publish(mut self) {
        let replica = self.replica.peek();
        platform::save_replica(&replica);
        let watch = replica.watch();
        if *self.watch.peek() != watch {
            self.watch.set(watch);
        }
        let prefs = replica.prefs().unwrap_or_default();
        if *self.prefs.peek() != prefs {
            self.prefs.set(prefs);
        }
    }

    pub fn playback_failed(mut self, context: &str, error: impl Display) {
        if let Some(playback) = self.playback.write().as_mut() {
            playback.url = None;
            playback.failed = Some(format!("{context}: {error}"));
        }
    }

    pub fn report(mut self, context: &str, error: impl Display) {
        self.error.set(Some(format!("{context}: {error}")));
    }
}

type Visit = (Screen, Option<String>, Option<MediaEntry>);

fn visit(history: &mut Vec<Visit>, from: Visit, to: Screen) {
    if to == Screen::Home {
        history.clear();
    } else if from.0 != Screen::Player {
        history.push(from);
    } else if history.last().is_some_and(|(screen, ..)| *screen == to) {
        history.pop();
    }
}

fn forget_categories(history: &mut Vec<Visit>) {
    history.retain(|(screen, ..)| !matches!(screen, Screen::Category(_)));
}

fn leaving_details(from: Screen, entry: Option<&MediaEntry>) -> Option<MediaEntry> {
    entry.filter(|_| from == Screen::Details).cloned()
}

fn restored_details(shown: Option<MediaEntry>, current: Option<&MediaEntry>) -> Option<MediaEntry> {
    shown.filter(|entry| current != Some(entry))
}

fn lists(listed: Option<u32>, episodes: &[Episode], season: u32) -> bool {
    listed == Some(season) && !episodes.is_empty()
}

fn of_season(listed: Option<u32>, episodes: &[Episode], season: Option<u32>) -> &[Episode] {
    if season.is_some_and(|season| lists(listed, episodes, season)) {
        episodes
    } else {
        &[]
    }
}

#[derive(Debug, PartialEq)]
enum Lookup {
    Ignore,
    Show,
    Ask,
}

#[derive(Debug, PartialEq)]
enum List {
    Keep,
    Load,
    Clear,
}

async fn persist<T>(mut attempt: impl AsyncFnMut() -> Option<T>) -> Option<T> {
    let mut pause = RETRY_PAUSE;
    for _ in 1..PERSISTENCE {
        let found = attempt().await;
        if found.is_some() {
            return found;
        }
        sleep(pause).await;
        pause = (pause * 2).min(LONGEST_PAUSE);
    }
    attempt().await
}

fn next_list(entry: &MediaEntry, season: Option<u32>, shown: bool, listed: bool) -> List {
    if season.is_some() && listed {
        List::Keep
    } else if season.is_some() || entry.is_movie() {
        List::Load
    } else if shown {
        List::Keep
    } else {
        List::Clear
    }
}

pub fn restart(mut slot: CopyValue<Option<Task>>, future: impl Future<Output = ()> + 'static) {
    cancel(slot);
    slot.set(Some(spawn_forever(future)));
}

fn load_providers(timeout: Duration) -> Shared<LocalBoxFuture<'static, Providers>> {
    async move { Providers::load(timeout, Lang::current()).await }
        .boxed_local()
        .shared()
}

pub fn cancel(mut slot: CopyValue<Option<Task>>) {
    if let Some(task) = slot.take() {
        task.cancel();
    }
}

pub fn use_document_lang() {
    use_effect(|| {
        document::eval(&format!(
            "document.documentElement.lang = {:?};",
            Lang::current().code()
        ));
    });
}

#[component]
pub fn App() -> Element {
    let mut app = use_context_provider(AppState::new);
    use_document_lang();
    use_hook(move || {
        restart(app.catalog.task, async move {
            if let Some(lang) = platform::load_language().await {
                lang.select();
            }
            app.load_catalog().await;
        });
    });
    platform::use_device(app);
    use_future(move || app.player.run(app));
    use_future(move || async move {
        app.load_state().await;
        app.sync().await;
    });
    use_effect(move || {
        app.screen.read();
        app.restore_scroll();
    });

    let screen = *app.screen.read();
    let page = match screen {
        Screen::Home => rsx! { HomeView {} },
        Screen::Category(index) => rsx! { CategoryView { index } },
        Screen::Search => rsx! { SearchView {} },
        Screen::Details => match app.details.entry.cloned() {
            Some(entry) => rsx! { DetailsView { entry } },
            None => rsx! { HomeView {} },
        },
        Screen::Player => rsx! { PlayerView {} },
        #[cfg(feature = "desktop")]
        Screen::Downloads => rsx! { platform::DownloadsView {} },
    };

    rsx! {
        style { dangerous_inner_html: CSS }
        platform::Head {}
        div { class: if *app.catalog.scrolled.read() { "app scrolled" } else { "app" },
            if screen != Screen::Player {
                Navbar {}
            }
            if let Some(message) = app.error.cloned() {
                div { class: "toast", role: "alert",
                    span { "{message}" }
                    button {
                        class: "dismiss",
                        aria_label: text().dismiss_error,
                        onclick: move |_| app.error.set(None),
                        span { class: "close-icon", dangerous_inner_html: CLOSE_ICON }
                    }
                }
            }
            {content(
                screen,
                move |e| {
                    let top = e.scroll_top();
                    let scrolled = top > SCROLLED_AFTER;
                    if *app.catalog.scrolled.peek() != scrolled {
                        app.catalog.scrolled.set(scrolled);
                    }
                    let before = app.scrolls.write().insert(screen, top);
                    if screen == Screen::Home
                        && before.is_none_or(|before| top > before)
                        && top + f64::from(e.client_height())
                            >= f64::from(e.scroll_height()) - LOAD_MORE_THRESHOLD
                    {
                        app.load_more();
                    }
                },
                page,
            )}
        }
    }
}

fn content(
    screen: Screen,
    onscroll: impl FnMut(Event<ScrollData>) + 'static,
    page: Element,
) -> Element {
    rsx! {
        main { key: "{screen:?}", class: "content", onscroll, {page} }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dioxus::core::{Mutation, generation};

    fn with_search(test: impl FnOnce(Search)) {
        VirtualDom::new(|| rsx! {}).in_scope(ScopeId::ROOT, || test(Search::default()));
    }

    #[test]
    fn a_search_is_asked_once_unless_enter_hurries_it() {
        with_search(|mut search| {
            assert_eq!(search.look_up("", 1, true), Lookup::Ignore);
            assert_eq!(search.look_up("dark", 3, false), Lookup::Ask);
            search.start("dark".into());
            assert_eq!(search.look_up("dark", 1, true), Lookup::Ask);
            search.waiting.set(false);
            assert_eq!(search.look_up("dark", 1, true), Lookup::Show);
            search.answer("dark".into(), Vec::new());
            assert_eq!(search.look_up("dark", 3, false), Lookup::Show);
            assert_eq!(search.look_up("dark", 1, true), Lookup::Ask);
        });
    }

    #[test]
    fn a_search_left_halfway_is_asked_again_and_the_one_on_screen_is_not() {
        with_search(|search| {
            search.start("dark".into());
            assert_eq!(search.look_up("da", 3, false), Lookup::Ignore);
            assert!(!*search.busy.peek());
            assert_eq!(search.look_up("dark", 3, false), Lookup::Ask);
            search.answer("dark".into(), Vec::new());
            search.start("darkx".into());
            assert_eq!(search.look_up("dark", 3, false), Lookup::Show);
            assert!(!*search.busy.peek());
        });
    }

    #[test]
    fn leaving_the_player_for_the_screen_below_it_does_not_stack_it_twice() {
        let mut history = Vec::new();
        visit(&mut history, (Screen::Home, None, None), Screen::Player);
        visit(&mut history, (Screen::Player, None, None), Screen::Details);
        assert_eq!(history, [(Screen::Home, None, None)]);
        visit(
            &mut history,
            (Screen::Details, Some("play".into()), None),
            Screen::Player,
        );
        visit(&mut history, (Screen::Player, None, None), Screen::Details);
        assert_eq!(history, [(Screen::Home, None, None)]);
    }

    #[test]
    fn a_new_screen_gets_its_own_scroll_container() {
        let mut dom = VirtualDom::new(|| {
            let screen = [Screen::Home, Screen::Home, Screen::Details][generation()];
            rsx! { div { {content(screen, |_| {}, rsx! {})} } }
        });
        dom.rebuild_in_place();
        let mut replaced = || {
            dom.mark_dirty(ScopeId::APP);
            let edits = dom.render_immediate_to_vec().edits;
            edits
                .iter()
                .any(|edit| matches!(edit, Mutation::ReplaceWith { .. }))
        };
        assert!(!replaced());
        assert!(replaced());
    }

    #[test]
    fn a_new_catalogue_forgets_the_categories_of_the_old_one() {
        let mut history = [Screen::Home, Screen::Category(2), Screen::Details]
            .map(|screen| (screen, None, None))
            .to_vec();
        forget_categories(&mut history);
        let left: Vec<_> = history.iter().map(|(screen, ..)| *screen).collect();
        assert_eq!(left, [Screen::Home, Screen::Details]);
    }

    #[test]
    fn going_home_starts_a_fresh_history() {
        let mut history = Vec::new();
        visit(&mut history, (Screen::Home, None, None), Screen::Search);
        visit(&mut history, (Screen::Search, None, None), Screen::Details);
        visit(&mut history, (Screen::Details, None, None), Screen::Home);
        assert!(history.is_empty());
    }

    #[test]
    fn back_brings_back_the_title_details_showed() {
        let entry = |id| MediaEntry {
            id,
            ..Default::default()
        };
        let (first, second) = (entry(1), entry(2));
        let mut history = Vec::new();
        let mut leave = |from, shown: Option<&MediaEntry>, to| {
            visit(&mut history, (from, None, leaving_details(from, shown)), to);
        };
        leave(Screen::Home, None, Screen::Details);
        leave(Screen::Details, Some(&first), Screen::Search);
        leave(Screen::Search, Some(&first), Screen::Details);
        let (screen, _, shown) = history.pop().unwrap();
        assert_eq!(
            (screen, restored_details(shown, Some(&second))),
            (Screen::Search, None)
        );
        let (screen, _, shown) = history.pop().unwrap();
        assert_eq!(screen, Screen::Details);
        assert_eq!(
            restored_details(shown.clone(), Some(&second)),
            Some(first.clone())
        );
        assert_eq!(restored_details(shown.clone(), None), Some(first.clone()));
        assert_eq!(restored_details(shown, Some(&first)), None);
    }

    #[test]
    fn next_needs_the_episode_list_of_the_playing_season() {
        let episodes = [Episode::numbered(1, "")];
        assert!(lists(Some(1), &episodes, 1));
        assert!(!lists(Some(1), &[], 1));
        assert!(!lists(Some(2), &episodes, 1));
        assert!(!lists(None, &episodes, 1));
    }

    #[test]
    fn a_saved_episode_ignores_the_list_of_another_season() {
        let first_season = [Episode::numbered(3, ""), Episode::numbered(4, "")];
        let show = MediaEntry::default();
        let playing =
            Playback::new(show, Some(2), Some(Episode::numbered(3, "")), 0.0).at(0.0, 0.0);
        let mut items = vec![playing.clone()];
        let list = of_season(Some(1), &first_season, playing.season);
        assert!(!watch::finish(&mut items, &playing, list));
        assert_eq!(items, std::slice::from_ref(&playing));
        let list = of_season(Some(2), &first_season, playing.season);
        assert!(watch::finish(&mut items, &playing, list));
        assert!(of_season(Some(1), &first_season, None).is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_page_that_fails_is_asked_for_less_and_less_often_and_then_left() {
        let start = tokio::time::Instant::now();
        let mut asked = Vec::new();
        let answered = persist(async || {
            asked.push(start.elapsed().as_secs());
            (asked.len() == 5).then_some(())
        });
        assert_eq!(answered.await, Some(()));
        assert_eq!(asked, [0, 10, 30, 70, 130]);
        let mut asked = 0;
        let refused = persist(async || {
            asked += 1;
            None::<()>
        });
        assert_eq!(refused.await, None);
        assert_eq!(asked, PERSISTENCE);
    }

    #[test]
    fn only_a_series_can_lack_its_episode() {
        let film = MediaEntry {
            media_type: crate::providers::MediaType::Movie,
            ..Default::default()
        };
        let lacks = |entry: &MediaEntry, episode| {
            Playback::new(entry.clone(), None, episode, 0.0).lacks_episode()
        };
        let series = MediaEntry::default();
        assert!(lacks(&series, None));
        assert!(!lacks(&series, Some(Episode::numbered(1, ""))));
        assert!(!lacks(&film, None));
    }

    #[test]
    fn a_retry_goes_on_from_where_the_video_stopped() {
        let playback = Playback::new(MediaEntry::default(), None, None, 30.0);
        assert_eq!(playback.reached(108.0), 108.0);
        assert_eq!(playback.reached(0.0), 30.0);
    }

    #[test]
    fn details_shown_for_a_playback_reload_films_and_seasons() {
        let film = MediaEntry {
            media_type: crate::providers::MediaType::Movie,
            ..Default::default()
        };
        let series = MediaEntry::default();
        assert_eq!(next_list(&film, None, true, true), List::Load);
        assert_eq!(next_list(&series, Some(1), false, false), List::Load);
        assert_eq!(next_list(&series, Some(1), true, true), List::Keep);
    }

    #[test]
    fn a_saved_episode_keeps_the_list_of_the_title_on_screen() {
        let series = MediaEntry::default();
        assert_eq!(next_list(&series, None, true, false), List::Keep);
        assert_eq!(next_list(&series, None, false, false), List::Clear);
    }

    #[test]
    fn sidecar_tracks_are_served_under_the_playback_url() {
        let playback = Playback {
            url: Some("/media/x".into()),
            subtitles: vec![
                Subtitle {
                    file: PathBuf::from("/a.forced-ita.2.vtt"),
                    language: "forced-ita".into(),
                },
                Subtitle {
                    file: PathBuf::from("/a.ita.3.vtt"),
                    language: "ita".into(),
                },
            ],
            ..Playback::new(MediaEntry::default(), None, None, 0.0)
        };
        assert_eq!(
            playback.tracks(),
            [
                ("/media/x/0".to_owned(), "forced-ita".to_owned()),
                ("/media/x/1".to_owned(), "ita".to_owned())
            ]
        );
        assert!(
            Playback::new(MediaEntry::default(), None, None, 0.0)
                .tracks()
                .is_empty()
        );
    }
}
