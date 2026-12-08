// ==UserScript==
// @name         StreamVault Sync
// @namespace    https://github.com/falcosan/StreamVault
// @version      2.1.3
// @description  Continue watching, progress and player preferences synced with StreamVault
// @include      /^https:\/\/(www\.)?streamingcommunity[^/]*\//
// @include      /^https:\/\/(www\.)?(vixcloud|vixsrc)[^/]*\//
// @grant        GM.xmlHttpRequest
// @grant        GM_xmlhttpRequest
// @grant        GM_getValue
// @grant        GM_setValue
// @connect      script.google.com
// @connect      script.googleusercontent.com
// @run-at       document-end
// @inject-into  content
// @sandbox      DOM
// ==/UserScript==

(() => {
  "use strict";

  const ENDPOINT = "https://script.google.com/macros/s/DEPLOYMENT_ID/exec";
  const TOKEN = "CHANGE_ME";
  const PROVIDER = 0;
  const PROVIDER_NAME = "StreamingCommunity";
  const PLAYER = /^(www\.)?(vixcloud|vixsrc)\.[a-z]{2,}$/i;
  const TIMEOUT_MS = 30000;

  if (!/^(www\.)?(streamingcommunity|vixcloud|vixsrc)/i.test(location.hostname))
    return;

  const gmRequest =
    (typeof GM !== "undefined" && GM.xmlHttpRequest) ||
    (typeof GM_xmlhttpRequest !== "undefined" && GM_xmlhttpRequest) ||
    null;

  function gmFetch(body) {
    return new Promise((resolve, reject) => {
      gmRequest({
        method: "POST",
        url: ENDPOINT,
        data: body,
        anonymous: true,
        headers: { "Content-Type": "text/plain;charset=utf-8" },
        timeout: TIMEOUT_MS,
        onload: (r) => resolve(r.responseText),
        onerror: () => reject(new Error("network error")),
        ontimeout: () => reject(new Error("timeout")),
      });
    });
  }

  function webFetch(body) {
    return fetch(ENDPOINT, {
      method: "POST",
      body,
      credentials: "omit",
      signal: AbortSignal.timeout(TIMEOUT_MS),
      headers: { "Content-Type": "text/plain;charset=utf-8" },
    }).then((r) => r.text());
  }

  function parseJson(text) {
    try {
      return JSON.parse(text);
    } catch (_) {
      throw new Error(`non-JSON response: ${String(text).slice(0, 80)}`);
    }
  }

  async function http(body) {
    if (gmRequest) {
      try {
        return parseJson(await gmFetch(body));
      } catch (_) {}
    }
    try {
      return parseJson(await webFetch(body));
    } catch (err) {
      if (!gmRequest) throw err;
      await new Promise((r) => setTimeout(r, 1000));
      return parseJson(await gmFetch(body));
    }
  }

  const STORE_KEY = "sv:replica";
  const MAX_WATCH = 100;
  const MAX_CHANGES = 500;
  const TOMBSTONE_TTL_MS = 90 * 24 * 60 * 60 * 1000;
  const END_MARGIN = 20;
  const PREFS_DEFAULTS = {
    audio_lang: "",
    subtitle_lang: "",
    subtitles_on: false,
    speed: 1,
  };

  const wins = (a, b) => a.at > b.at || (a.at === b.at && a.device > b.device);
  const watchKey = (provider, id) => `watch:${provider}:${id}`;
  const liveWatch = (replica) =>
    Object.values(replica.entries)
      .filter((r) => r.key.startsWith("watch:") && r.value && r.value.entry)
      .sort((a, b) => b.at - a.at || (a.key < b.key ? -1 : 1));

  function put(replica, key, value, now) {
    const current = replica.entries[key];
    const at = Math.max(now, current ? current.at + 1 : 0);
    replica.entries[key] = { key, value, at, device: replica.device };
    replica.pending[key] = { key, value, at };
  }

  const persisted =
    typeof GM_getValue === "function"
      ? {
          get: () =>
            GM_getValue(STORE_KEY, null) ?? localStorage.getItem(STORE_KEY),
          set: (text) => {
            GM_setValue(STORE_KEY, text);
            localStorage.removeItem(STORE_KEY);
          },
        }
      : {
          get: () => localStorage.getItem(STORE_KEY),
          set: (text) => localStorage.setItem(STORE_KEY, text),
        };

  const store = {
    inflight: null,
    queued: null,
    ready: null,
    load() {
      try {
        const saved = JSON.parse(persisted.get());
        if (saved && saved.device) return saved;
      } catch (_) {}
      return {
        device: crypto.randomUUID(),
        since: 0,
        entries: {},
        pending: {},
      };
    },
    save(replica) {
      try {
        persisted.set(JSON.stringify(replica));
      } catch (_) {}
    },
    watch() {
      return liveWatch(this.load())
        .slice(0, MAX_WATCH)
        .map((r) => r.value);
    },
    item(id) {
      return this.watch().find(
        (i) => i.entry.provider === PROVIDER && i.entry.id === id,
      );
    },
    prefs() {
      return this.load().entries.prefs?.value || null;
    },
    write(key, value) {
      const replica = this.load();
      const now = Date.now();
      put(replica, key, value, now);
      for (const r of liveWatch(replica).slice(MAX_WATCH)) {
        put(replica, r.key, null, now);
      }
      for (const r of Object.values(replica.entries)) {
        if (
          r.value === null &&
          !replica.pending[r.key] &&
          now - r.at > TOMBSTONE_TTL_MS
        ) {
          delete replica.entries[r.key];
        }
      }
      this.save(replica);
      return this.sync();
    },
    sync() {
      if (this.inflight) {
        this.queued ??= this.inflight
          .catch(() => {})
          .then(() => {
            this.queued = null;
            return this.sync();
          });
        return this.queued;
      }
      const before = this.load();
      const sent = Object.values(before.pending).slice(0, MAX_CHANGES);
      this.inflight = http(
        JSON.stringify({
          token: TOKEN,
          device: before.device,
          id: before.document,
          since: before.since,
          changes: sent,
        }),
      )
        .then((res) => {
          if (!res.ok) throw new Error(res.error || "sync failed");
          const replica = this.load();
          const processed = (change) =>
            sent.some((s) => s.key === change.key && s.at === change.at);
          const wiped =
            res.id && replica.document && res.id !== replica.document;
          if (wiped || res.reset) {
            for (const { key, value, at } of Object.values(replica.entries)) {
              if (replica.pending[key]) continue;
              if (wiped) {
                replica.pending[key] = { key, value, at };
              } else {
                delete replica.entries[key];
              }
            }
          }
          if (res.id) replica.document = res.id;
          for (const record of res.entries) {
            const change = replica.pending[record.key];
            if (change) {
              const mine = { at: change.at, device: replica.device };
              if (!processed(change) && wins(mine, record)) continue;
              delete replica.pending[record.key];
            }
            replica.entries[record.key] = record;
          }
          replica.since = wiped ? 0 : res.seq;
          this.save(replica);
        })
        .finally(() => {
          this.inflight = null;
        });
      return this.inflight;
    },
  };

  function mutatePrefs(prefs, changed) {
    const keys = changed.length ? changed : Object.keys(prefs);
    const merged = { ...PREFS_DEFAULTS, ...(store.prefs() || {}) };
    keys.forEach((k) => {
      if (k in prefs) merged[k] = prefs[k];
    });
    return store.write("prefs", merged);
  }

  function runEmbed() {
    let ctx = null;
    let video = null;
    let lastSent = 0;
    let resumedKey = null;
    let prefsBase = null;
    let appliedAt = 0;

    function say(payload) {
      try {
        if (ctx && ctx.key) payload.key = ctx.key;
        window.top.postMessage(payload, "*");
      } catch (_) {}
    }

    const norm = (s) => (s || "").toString().trim().toLowerCase();
    const tag = (t) => norm((t.language || "") + " " + (t.label || ""));

    function pickIndex(tracks, wantLang) {
      const wanted = norm(wantLang);
      if (!wanted) return -1;
      const list = Array.from(tracks);
      const exact = list.findIndex((t) =>
        [t.language, t.label].some((value) => norm(value) === wanted),
      );
      return exact >= 0
        ? exact
        : list.findIndex((t) =>
            tag(t)
              .split(/[^\p{L}\p{N}]+/u)
              .some((word) => word.startsWith(wanted)),
          );
    }

    function applyTracks(prefs) {
      const ats = video.audioTracks;
      if (prefs.audio_lang && ats && ats.length > 1) {
        const idx = pickIndex(ats, prefs.audio_lang);
        if (idx >= 0)
          for (let i = 0; i < ats.length; i++) ats[i].enabled = i === idx;
      }
      const subs = subTracks();
      if (!subs.length) return;
      const idx = prefs.subtitles_on
        ? Math.max(pickIndex(subs, prefs.subtitle_lang), 0)
        : -1;
      for (let i = 0; i < subs.length; i++) {
        subs[i].mode = i === idx ? "showing" : "disabled";
      }
    }

    function subTracks() {
      const out = [];
      const tt = video.textTracks;
      if (tt) {
        for (let i = 0; i < tt.length; i++) {
          if (tt[i].kind === "subtitles" || tt[i].kind === "captions") {
            out.push(tt[i]);
          }
        }
      }
      return out;
    }

    function stateOf() {
      let showing = null;
      for (const t of subTracks()) if (t.mode === "showing") showing = t;
      let audio = "";
      const ats = video.audioTracks;
      if (ats) {
        for (let i = 0; i < ats.length; i++) {
          if (ats[i].enabled) {
            audio = ats[i].language || ats[i].label || "";
            break;
          }
        }
      }
      return {
        audio_lang: audio,
        subtitle_lang: showing ? showing.language || showing.label || "" : "",
        subtitles_on: !!showing,
        speed: video.playbackRate || 1,
      };
    }

    function reportPrefs() {
      if (!video || !ctx || !video.duration) return;
      if (prefsBase === null && ctx.prefs) return;
      const s = stateOf();
      const j = JSON.stringify(s);
      if (j === prefsBase) return;
      if (ctx.prefs && Date.now() - appliedAt < 5000) {
        apply();
        return;
      }
      const base = prefsBase ? JSON.parse(prefsBase) : null;
      const changed = base
        ? Object.keys(s).filter((k) => s[k] !== base[k])
        : Object.keys(s);
      prefsBase = j;
      if (!changed.length) return;
      say({ type: "sv:prefs", prefs: s, changed });
    }

    function apply() {
      if (!video || !ctx || !video.duration) return;
      const key = ctx.key || "";
      if (
        resumedKey !== key &&
        ctx.resume > 0 &&
        video.currentTime < 10 &&
        ctx.resume < video.duration - 5
      ) {
        video.currentTime = ctx.resume;
      }
      resumedKey = key;
      const prefs = ctx.prefs;
      if (prefs) {
        if (prefs.speed && prefs.speed !== 1) video.playbackRate = prefs.speed;
        applyTracks(prefs);
      }
      appliedAt = Date.now();
      prefsBase = JSON.stringify(stateOf());
    }

    function report(force) {
      if (!video || !video.duration || video.currentTime < 1) return;
      const now = Date.now();
      if (!force && now - lastSent < 5000) return;
      lastSent = now;
      say({
        type: "sv:time",
        current: video.currentTime,
        duration: video.duration,
      });
    }

    window.addEventListener("message", (ev) => {
      if (ev.source !== window.top) return;
      const msg = ev.data;
      if (!msg || msg.type !== "sv:ctx") return;
      ctx = msg;
      apply();
    });

    function attach(v) {
      if (video === v) return;
      video = v;
      video.addEventListener("loadedmetadata", apply);
      video.addEventListener("timeupdate", () => report(false));
      video.addEventListener("pause", () => report(true));
      video.addEventListener("ended", () => {
        report(true);
        say({ type: "sv:ended" });
      });
      const onPrefsEvent = () => setTimeout(reportPrefs, 100);
      video.addEventListener("ratechange", onPrefsEvent);
      if (video.textTracks) {
        video.textTracks.addEventListener("change", onPrefsEvent);
      }
      if (video.audioTracks) {
        video.audioTracks.addEventListener("change", onPrefsEvent);
      }
      say({ type: "sv:hello" });
      apply();
    }

    window.addEventListener("pagehide", () => report(true));

    const scan = () => {
      if (video && video.isConnected) return;
      const v = document.querySelector("video");
      if (v) attach(v);
    };
    scan();
    new MutationObserver(scan).observe(document.documentElement, {
      childList: true,
      subtree: true,
    });
    const helloTimer = setInterval(() => {
      if (ctx) {
        clearInterval(helloTimer);
        return;
      }
      if (video) say({ type: "sv:hello" });
    }, 1500);
  }

  let pageCache = null;

  function domPage() {
    try {
      const el = document.getElementById("app");
      return el && el.dataset.page ? JSON.parse(el.dataset.page) : null;
    } catch (_) {
      return null;
    }
  }

  function sameLocation(u) {
    if (!u) return false;
    try {
      const url = new URL(u, location.origin);
      return (
        url.pathname === location.pathname && url.search === location.search
      );
    } catch (_) {
      return false;
    }
  }

  function currentProps() {
    if (pageCache && sameLocation(pageCache.url)) return pageCache.props || {};
    const dom = domPage();
    if (dom && (!dom.url || sameLocation(dom.url))) return dom.props || {};
    return {};
  }

  async function fetchPage(urlPath) {
    const version =
      (pageCache && pageCache.version) || (domPage() || {}).version || "";
    const res = await fetch(urlPath, {
      headers: {
        "X-Inertia": "true",
        "X-Inertia-Version": version,
        Accept: "text/html, application/xhtml+xml",
      },
      credentials: "same-origin",
    });
    if (!res.ok) throw new Error("inertia fetch " + res.status);
    return res.json();
  }

  function cdnBase() {
    return `${location.protocol}//cdn.${location.hostname.replace(/^www\./, "")}`;
  }

  function watchContext() {
    const m = location.pathname.match(/^\/([a-z]{2})\/watch\/(\d+)/);
    if (!m) return null;
    const props = currentProps();
    const title = props.title || {};
    const episodeId = new URLSearchParams(location.search).get("e");
    const episodes = props.loadedSeason?.episodes || props.episodes || [];
    const listed = episodes.find((e) => String(e.id) === episodeId);
    const episode = props.episode || listed || null;
    const season =
      episode?.season?.number ??
      props.loadedSeason?.number ??
      props.season?.number ??
      null;
    const images = title.images || [];
    const poster =
      images.find((i) => i.type === "poster") ||
      images.find((i) => i.type === "cover") ||
      null;
    const rawEpisodeId = episode ? episode.id : episodeId;
    const epId = rawEpisodeId != null ? Number(rawEpisodeId) : NaN;
    const seasons = (title.seasons || []).map((s) => Number(s.number));
    return {
      lang: m[1],
      mediaId: Number(m[2]),
      hasTitle: typeof title.type === "string",
      name: title.name || document.title.replace(/\s*[-|].*$/, "").trim(),
      slug: title.slug || "",
      mediaType: title.type === "movie" ? "Movie" : "Series",
      imageUrl: poster ? `${cdnBase()}/images/${poster.filename}` : null,
      year: title.release_date ? String(title.release_date).slice(0, 4) : null,
      score: title.score != null ? String(title.score) : null,
      season: season != null ? Number(season) : null,
      episode: Number.isFinite(epId) ? episodeOf(epId, episode) : null,
      next: episode ? nextEpisode(episodes, episode) : null,
      lastSeason:
        season != null && seasons.length > 0 && Math.max(...seasons) <= Number(season),
      laterSeason:
        season != null
          ? (seasons.filter((s) => s > Number(season)).sort((a, b) => a - b)[0] ?? null)
          : null,
    };
  }

  function ctxKey(c) {
    return c ? `${c.mediaId}:${c.episode ? c.episode.id : ""}` : "";
  }

  function pickEpisode(current, previous) {
    if (!current) return previous;
    if (previous && previous.id === current.id && !current.number) {
      return previous;
    }
    return current;
  }

  function episodeOf(id, episode) {
    const duration =
      episode?.duration != null ? Math.round(Number(episode.duration)) : NaN;
    return {
      id: Math.round(id),
      number: Math.round(Number(episode?.number)) || 0,
      name: episode?.name || "",
      duration: Number.isFinite(duration) ? duration : null,
      image_url: null,
    };
  }

  function episodeOrder(a, b) {
    return Number(a.number) - Number(b.number) || Number(a.id) - Number(b.id);
  }

  function nextEpisode(episodes, current) {
    const next = episodes
      .filter((e) => !current || episodeOrder(e, current) > 0)
      .sort(episodeOrder)[0];
    return next ? episodeOf(Number(next.id), next) : null;
  }

  const seasonStarts = {};

  function seasonStart(ctx, season) {
    const path = `/${ctx.lang}/titles/${ctx.mediaId}-${ctx.slug}/season-${season}`;
    seasonStarts[path] ??= fetchPage(path)
      .then((page) => nextEpisode(page?.props?.loadedSeason?.episodes || [], null))
      .catch(() => {
        delete seasonStarts[path];
        return null;
      });
    return seasonStarts[path];
  }

  function upsertProgress(ctx, current, duration) {
    const key = watchKey(PROVIDER, ctx.mediaId);
    const existing = store.item(ctx.mediaId);
    if (!existing && !ctx.hasTitle) return Promise.resolve();
    const mediaType = existing ? existing.entry.media_type : ctx.mediaType;
    const finished = duration > 0 && duration - current <= END_MARGIN;
    if (finished && (mediaType === "Movie" || (!ctx.next && ctx.lastSeason))) {
      return existing ? store.write(key, null) : Promise.resolve();
    }
    if (finished && !ctx.next && ctx.laterSeason != null) {
      const season = ctx.laterSeason;
      return seasonStart(ctx, season).then(
        (first) =>
          first &&
          upsertProgress({ ...ctx, season, next: first, laterSeason: null }, current, duration),
      );
    }
    if (finished && !ctx.next) return Promise.resolve();
    const item = {
      entry: existing
        ? ctx.imageUrl && !existing.entry.image_url
          ? { ...existing.entry, image_url: ctx.imageUrl }
          : existing.entry
        : {
            id: ctx.mediaId,
            name: ctx.name,
            slug: ctx.slug,
            provider: PROVIDER,
            provider_name: PROVIDER_NAME,
            language: ctx.lang,
            media_type: ctx.mediaType,
            alternative_names: [],
            year: ctx.year,
            score: ctx.score,
            image_url: ctx.imageUrl,
            description: null,
          },
      current_time: finished ? 0 : current,
      duration: finished ? 0 : duration,
      season: ctx.season ?? existing?.season ?? null,
      episode: finished
        ? ctx.next
        : pickEpisode(
            ctx.episode,
            existing && mediaType === "Series" ? existing.episode : null,
          ),
    };
    return store.write(key, item);
  }

  const CSS = `
#sv-row.sv-fallback{margin:20px 0 4px;padding:0 16px;font-family:inherit}
#sv-row.sv-fallback .sv-head{color:#fff;font-size:1.55rem;font-weight:700;margin-bottom:12px;line-height:1.2}
#sv-row.sv-fallback .sv-scroll{display:flex;gap:10px;overflow-x:auto;scrollbar-width:none;padding-bottom:4px}
#sv-row.sv-fallback .sv-scroll::-webkit-scrollbar{display:none}
#sv-row.sv-fallback .sv-card{position:relative;flex:0 0 clamp(105px,29vw,170px);aspect-ratio:2/3;border-radius:10px;overflow:hidden;background:#181818;text-decoration:none}
#sv-row.sv-fallback .sv-card img{width:100%;height:100%;object-fit:cover;display:block}
#sv-row .sv-ph{display:flex;align-items:center;justify-content:center;width:100%;height:100%;color:#aaa;font-size:12px;font-weight:600;text-align:center;padding:8px}
#sv-row .sv-ep{position:absolute;left:6px;bottom:10px;padding:2px 7px;border-radius:6px;background:rgba(0,0,0,.7);color:#fff;font-size:11px;font-weight:600;z-index:2;pointer-events:none}
#sv-row .sv-bar{position:absolute;left:0;right:0;bottom:0;height:4px;background:rgba(255,255,255,.25);z-index:2;pointer-events:none}
#sv-row .sv-bar div{height:100%;background:#fff;border-radius:0 2px 2px 0}
#sv-row .sv-x{position:absolute;top:5px;right:5px;width:30px;height:30px;border-radius:50%;border:none;background:rgba(0,0,0,.65);color:#fff;font-size:17px;line-height:30px;text-align:center;padding:0;cursor:pointer;z-index:3}
#sv-row .sv-off{opacity:.55}
`;

  function scopeAttrs(el) {
    return el
      ? [...el.attributes]
          .filter((a) => a.name.startsWith("data-v-"))
          .map((a) => a.name)
      : [];
  }

  function mk(tag, cls, scope) {
    const e = document.createElement(tag);
    if (cls) e.className = cls;
    (scope || []).forEach((n) => e.setAttribute(n, ""));
    return e;
  }

  function removeItem(item, cardEl) {
    cardEl.remove();
    const saved = liveWatch(store.load()).find(
      (r) =>
        r.value.entry.provider === item.entry.provider &&
        r.value.entry.id === item.entry.id,
    );
    if (saved) store.write(saved.key, null).catch(() => {});
  }

  function attachOverlays(cardEl, item) {
    const x = document.createElement("button");
    x.className = "sv-x";
    x.title = "Remove";
    x.setAttribute("aria-label", "Remove");
    x.textContent = "×";
    x.svItem = item;
    x.svCard = cardEl;
    cardEl.appendChild(x);
    if (item.episode) {
      const ep = document.createElement("div");
      ep.className = "sv-ep";
      ep.textContent = `S${String(item.season ?? 1).padStart(2, "0")}E${String(item.episode.number).padStart(2, "0")}`;
      cardEl.appendChild(ep);
    }
    const pct =
      item.duration > 0
        ? Math.min(100, (item.current_time / item.duration) * 100)
        : 0;
    const bar = document.createElement("div");
    bar.className = "sv-bar";
    const fill = document.createElement("div");
    fill.style.width = `${pct}%`;
    bar.appendChild(fill);
    cardEl.appendChild(bar);
  }

  function itemHref(item) {
    const lang = item.entry.language || "it";
    const ep = item.episode ? `?e=${item.episode.id}` : "";
    return `/${lang}/watch/${item.entry.id}${ep}`;
  }

  function isScItem(item) {
    return (
      item.entry.provider === PROVIDER ||
      item.entry.provider_name === PROVIDER_NAME
    );
  }

  function nativeCard(item, tpl) {
    const isSc = isScItem(item);
    const cardEl = mk(
      "div",
      "ssr-title-card" + (isSc ? "" : " sv-off"),
      tpl.cardScope,
    );
    cardEl.style.position = "relative";
    const poster = fixImageUrl(item.entry.image_url);
    if (poster) {
      tpl.varNames.forEach((n) =>
        cardEl.style.setProperty(n, `url(${JSON.stringify(poster)})`),
      );
    }
    const a = mk(isSc ? "a" : "div", "", tpl.aScope);
    if (isSc) a.href = itemHref(item);
    a.title = item.entry.name;
    const box = mk("div", "boxart", tpl.boxScope);
    if (!poster) {
      box.classList.add("sv-ph");
      box.textContent = item.entry.name;
    }
    a.appendChild(box);
    cardEl.appendChild(a);
    attachOverlays(cardEl, item);
    return cardEl;
  }

  function fixImageUrl(u) {
    if (!u) return u;
    try {
      const url = new URL(u);
      if (
        /^cdn\.streamingcommunity/i.test(url.hostname) &&
        /^(www\.)?streamingcommunity/i.test(location.hostname)
      ) {
        return `${cdnBase()}${url.pathname}${url.search}`;
      }
    } catch (_) {}
    return u;
  }

  function fallbackCard(item) {
    const isSc = isScItem(item);
    const el = document.createElement(isSc ? "a" : "div");
    el.className = "sv-card" + (isSc ? "" : " sv-off");
    el.title = item.entry.name;
    if (isSc) el.href = itemHref(item);
    const poster = fixImageUrl(item.entry.image_url);
    const img = document.createElement(poster ? "img" : "div");
    if (poster) {
      img.loading = "lazy";
      img.src = poster;
      img.alt = item.entry.name;
    } else {
      img.className = "sv-ph";
      img.textContent = item.entry.name;
    }
    el.appendChild(img);
    attachOverlays(el, item);
    return el;
  }

  function findTemplate() {
    let template = null;
    let cardTpl = null;
    for (const row of document.querySelectorAll(".slider-row")) {
      if (row.id === "sv-row") continue;
      const c = row.querySelector(".ssr-title-card");
      if (c && c.querySelector(".boxart") && c.querySelector("a")) {
        template = row;
        cardTpl = c;
        break;
      }
    }
    if (!template) return null;
    return {
      rowScope: scopeAttrs(template),
      titleScope: scopeAttrs(template.querySelector(".row-title")),
      spanScope: scopeAttrs(template.querySelector(".row-title span")),
      sliderScope: scopeAttrs(template.querySelector(".slider")),
      peekScope: scopeAttrs(template.querySelector(".show-peek")),
      cardScope: scopeAttrs(cardTpl),
      aScope: scopeAttrs(cardTpl.querySelector("a")),
      boxScope: scopeAttrs(cardTpl.querySelector(".boxart")),
      varNames:
        (cardTpl.getAttribute("style") || "").match(/--[\w-]+(?=\s*:)/g) || [],
    };
  }

  let lastRendered = "";
  let lastMode = "";

  function renderRow(watch) {
    const items = watch.slice(0, 20);
    const sig = JSON.stringify(
      items.map((i) => [
        i.entry.provider,
        i.entry.id,
        i.current_time,
        i.duration,
        i.episode?.id,
        i.season,
        i.entry.image_url,
      ]),
    );
    if (sig === lastRendered && document.getElementById("sv-row")) return;
    lastRendered = sig;
    document.getElementById("sv-row")?.remove();
    if (!items.length) return;
    const tpl = findTemplate();
    lastMode = tpl ? "native" : "fallback";
    const style = document.createElement("style");
    style.textContent = CSS;
    let wrap;
    if (tpl) {
      wrap = mk("div", "slider-row", tpl.rowScope);
      wrap.id = "sv-row";
      wrap.appendChild(style);
      const rt = mk(
        "div",
        "row-title",
        tpl.titleScope.length ? tpl.titleScope : tpl.rowScope,
      );
      const span = mk("span", "", tpl.spanScope);
      span.textContent = "Continue Watching";
      rt.appendChild(span);
      wrap.appendChild(rt);
      const slider = mk("div", "slider", tpl.sliderScope);
      const peek = mk("div", "show-peek", tpl.peekScope);
      for (const item of items) peek.appendChild(nativeCard(item, tpl));
      slider.appendChild(peek);
      wrap.appendChild(slider);
    } else {
      wrap = document.createElement("div");
      wrap.id = "sv-row";
      wrap.className = "sv-fallback";
      wrap.appendChild(style);
      const head = document.createElement("div");
      head.className = "sv-head";
      head.textContent = "Continue Watching";
      wrap.appendChild(head);
      const scroll = document.createElement("div");
      scroll.className = "sv-scroll";
      for (const item of items) scroll.appendChild(fallbackCard(item));
      wrap.appendChild(scroll);
    }
    const host = document.querySelector(".sliders");
    if (host && host.parentElement) {
      host.parentElement.insertBefore(wrap, host);
    } else {
      (document.querySelector("main") || document.body).prepend(wrap);
    }
  }

  function isHome() {
    return /^\/([a-z]{2})?\/?$/.test(location.pathname);
  }

  function runParent() {
    let ctx = null;
    let pendingTime = null;
    let lastPush = 0;

    const stats = { hello: 0, time: 0, pushOk: 0, pushErr: null };
    let prefsTimer = 0;
    let prefsPending = null;
    let touchStart = null;

    const frames = new Map();

    function fromPlayerFrame(ev) {
      try {
        if (!PLAYER.test(new URL(ev.origin).hostname)) return false;
        if (!ev.source || ev.source.top !== window) return false;
        for (const f of document.querySelectorAll("iframe")) {
          if (!/\/iframe|vixcloud|vixsrc/i.test(f.src || "")) continue;
          const w = f.contentWindow;
          if (w && (ev.source === w || ev.source.parent === w)) return true;
        }
        return false;
      } catch (_) {
        return false;
      }
    }

    function flush(force) {
      if (!pendingTime) return;
      const now = Date.now();
      if (!force && now - lastPush < 10000) return;
      lastPush = now;
      const t = pendingTime;
      pendingTime = null;
      upsertProgress(t.ctx, t.current, t.duration).then(
        () => stats.pushOk++,
        (err) => {
          stats.pushErr = String((err && err.message) || err);
        },
      );
    }

    async function sendCtx(target, origin) {
      if (!ctx) return;
      try {
        await store.ready;
        const item = store.item(ctx.mediaId);
        const sameEpisode =
          (!ctx.episode && !item?.episode) ||
          (ctx.episode && item?.episode && item.episode.id === ctx.episode.id);
        target.postMessage(
          {
            type: "sv:ctx",
            key: ctxKey(ctx),
            resume: item && sameEpisode ? item.current_time : 0,
            prefs: store.prefs(),
          },
          origin,
        );
      } catch (_) {}
    }

    window.addEventListener("message", (ev) => {
      const msg = ev.data;
      if (!msg || typeof msg.type !== "string" || !msg.type.startsWith("sv:"))
        return;
      if (!fromPlayerFrame(ev)) return;
      if (msg.type === "sv:hello") {
        stats.hello++;
        frames.set(ev.source, ev.origin);
        sendCtx(ev.source, ev.origin);
      } else if (msg.type === "sv:time") {
        stats.time++;
        if (
          !ctx ||
          msg.key !== ctxKey(ctx) ||
          !Number.isFinite(msg.current) ||
          !Number.isFinite(msg.duration) ||
          msg.current < 0 ||
          msg.duration <= 0
        )
          return;
        pendingTime = { ctx, current: msg.current, duration: msg.duration };
        flush(false);
      } else if (msg.type === "sv:ended") {
        if (ctx && msg.key === ctxKey(ctx)) flush(true);
      } else if (msg.type === "sv:prefs") {
        if (!ctx || msg.key !== ctxKey(ctx)) return;
        const p = msg.prefs;
        if (!p || typeof p !== "object") return;
        const clean = {
          audio_lang: String(p.audio_lang || ""),
          subtitle_lang: String(p.subtitle_lang || ""),
          subtitles_on: !!p.subtitles_on,
          speed: Number.isFinite(p.speed) && p.speed > 0 ? p.speed : 1,
        };
        const changed = (Array.isArray(msg.changed) ? msg.changed : []).filter(
          (k) => k in clean,
        );
        if (!prefsPending) {
          prefsPending = { prefs: clean, changed: new Set(changed) };
        } else {
          prefsPending.prefs = clean;
          changed.forEach((k) => prefsPending.changed.add(k));
        }
        clearTimeout(prefsTimer);
        prefsTimer = setTimeout(() => {
          const pending = prefsPending;
          prefsPending = null;
          if (!pending) return;
          mutatePrefs(pending.prefs, [...pending.changed]).catch(() => {});
        }, 2000);
      }
    });

    window.addEventListener("pagehide", () => flush(true));
    document.addEventListener("visibilitychange", () => {
      if (document.hidden) flush(true);
    });

    let ctxFetchToken = 0;
    const posterCache = {};

    function ensurePoster() {
      if (!ctx || !ctx.hasTitle || !ctx.slug) return;
      const key = String(ctx.mediaId);
      if (key in posterCache) {
        if (posterCache[key] && !ctx.imageUrl) ctx.imageUrl = posterCache[key];
        return;
      }
      if (ctx.imageUrl) return;
      posterCache[key] = null;
      const mediaId = ctx.mediaId;
      fetchPage(`/${ctx.lang}/titles/${ctx.mediaId}-${ctx.slug}`)
        .then((p) => {
          const t = (p && p.props && p.props.title) || {};
          const imgs = t.images || [];
          const img =
            imgs.find((i) => i.type === "poster") ||
            imgs.find((i) => i.type === "cover") ||
            null;
          const cdn = (p && p.props && p.props.cdn_url) || cdnBase();
          const url = img ? `${cdn}/images/${img.filename}` : null;
          posterCache[key] = url;
          if (url && ctx && ctx.mediaId === mediaId && !ctx.imageUrl) {
            ctx.imageUrl = url;
          }
        })
        .catch(() => {});
    }

    let ctxFetchedFor = "";

    function ensureCtxProps() {
      if (!/\/watch\/\d+/.test(location.pathname)) return;
      const episodeOk =
        ctx &&
        (ctx.mediaType === "Movie"
          ? !ctx.episode
          : !!(ctx.episode && ctx.episode.number));
      if (
        (ctx && ctx.hasTitle && episodeOk) ||
        ctxFetchedFor === location.href
      ) {
        ensurePoster();
        return;
      }
      ctxFetchedFor = location.href;
      const token = ++ctxFetchToken;
      fetchPage(location.pathname + location.search)
        .then((p) => {
          if (token !== ctxFetchToken || !p || !p.props) return;
          pageCache = p;
          ctx = watchContext();
          ensurePoster();
          frames.forEach((origin, w) => sendCtx(w, origin));
        })
        .catch(() => {});
    }

    function refresh() {
      frames.clear();
      ctx = watchContext();
      ensureCtxProps();
      if (!ctx && isHome()) {
        renderRow(store.watch());
        store
          .sync()
          .then(() => renderRow(store.watch()))
          .catch(() => {});
      } else {
        document.getElementById("sv-row")?.remove();
        lastRendered = "";
      }
    }

    if (location.hash === "#svdebug") {
      store
        .sync()
        .then(() =>
          alert(
            `StreamVault Sync active\nEndpoint OK, seq ${store.load().since}, ${store.watch().length} titles`,
          ),
        )
        .catch((err) =>
          alert(
            `StreamVault Sync active\nEndpoint error: ${err && err.message}`,
          ),
        );
      setTimeout(() => {
        if (!ctx) return;
        alert(
          `Player debug\nctx ${ctx.mediaId}${ctx.episode ? " ep " + ctx.episode.id : ""}${ctx.hasTitle ? "" : " (missing props)"}\nhello: ${stats.hello} | time: ${stats.time}\npush ok: ${stats.pushOk} | err: ${stats.pushErr || "-"}`,
        );
      }, 10000);
    }

    let lastUrl = null;
    document.addEventListener("inertia:navigate", (ev) => {
      const p = ev && ev.detail && ev.detail.page;
      if (p && p.props) pageCache = p;
      lastUrl = location.href;
      flush(true);
      refresh();
    });
    const handleRemoveTap = (ev) => {
      const t = ev.target;
      const x = t && t.closest ? t.closest(".sv-x") : null;
      if (!x || !x.svItem) return;
      if (ev.type === "touchend") {
        const touch = ev.changedTouches && ev.changedTouches[0];
        if (
          touchStart &&
          touch &&
          Math.hypot(
            touch.clientX - touchStart.x,
            touch.clientY - touchStart.y,
          ) > 12
        ) {
          return;
        }
      }
      ev.preventDefault();
      ev.stopPropagation();
      const now = Date.now();
      if (x.svHandled && now - x.svHandled < 800) return;
      x.svHandled = now;
      removeItem(x.svItem, x.svCard || x.parentElement);
    };
    document.addEventListener(
      "touchstart",
      (ev) => {
        const touch = ev.touches && ev.touches[0];
        touchStart = touch ? { x: touch.clientX, y: touch.clientY } : null;
      },
      { capture: true, passive: true },
    );
    document.addEventListener("click", handleRemoveTap, true);
    document.addEventListener("touchend", handleRemoveTap, true);

    setInterval(() => {
      if (location.href !== lastUrl) {
        lastUrl = location.href;
        flush(true);
        setTimeout(refresh, 300);
        return;
      }
      if (ctx) {
        ensureCtxProps();
        return;
      }
      if (!isHome()) return;
      const watch = store.watch();
      if (!watch.length) {
        document.getElementById("sv-row")?.remove();
        return;
      }
      if (lastMode === "fallback" && findTemplate()) lastRendered = "";
      renderRow(watch);
    }, 800);

    lastUrl = location.href;
    store.ready = store.sync().catch(() => {});
    refresh();
  }

  if (window.top !== window.self) {
    runEmbed();
  } else if (!PLAYER.test(location.hostname)) {
    runParent();
  }
})();
