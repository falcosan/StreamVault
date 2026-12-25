const PROGRESSIVE = /\.(mp4|m4v|mov|webm|mkv)$/i;
const AUDIO_AND_VIDEO = 2;

const normalize = (text) =>
  String(text || "")
    .trim()
    .toLowerCase();
const describe = (track) =>
  normalize(`${track.language || ""} ${track.label || ""}`);
const pick = (tracks, lang) => {
  const wanted = normalize(lang);
  if (!wanted) return -1;
  const exact = tracks.findIndex((t) =>
    [t.language, t.label].some((value) => normalize(value) === wanted),
  );
  return exact >= 0
    ? exact
    : tracks.findIndex((t) =>
        describe(t)
          .split(/[^\p{L}\p{N}]+/u)
          .some((word) => word.startsWith(wanted)),
      );
};
const primary = (language) => normalize(language).split(/[-_]/)[0];
const spoken = (tracks, languages) =>
  languages
    .map((codes) =>
      tracks.findIndex((t) => codes.includes(primary(t.language))),
    )
    .find((index) => index >= 0) ?? -1;

const buffering = (video, started) =>
  video.paused
    ? !started
    : video.seeking || video.readyState < HTMLMediaElement.HAVE_FUTURE_DATA;

const bufferedTo = ({ buffered, currentTime }) => {
  for (let i = 0; i < buffered.length; i++)
    if (buffered.start(i) <= currentTime && currentTime <= buffered.end(i))
      return buffered.end(i);
  return 0;
};

const track = (t) => ({
  language: t.lang || t.language || "",
  label: t.name || t.label || "",
});
const audioTracks = (video) => Array.from(video.audioTracks || []);
const textTracks = (video) =>
  Array.from(video.textTracks || []).filter(
    (t) => t.kind === "subtitles" || t.kind === "captions",
  );

function nativePlayer(video) {
  return {
    audio: () => audioTracks(video),
    audioIndex: () => audioTracks(video).findIndex((t) => t.enabled),
    subtitles: () => textTracks(video),
    subtitleIndex: () =>
      textTracks(video).findIndex((t) => t.mode === "showing"),
    selectAudio: (index) =>
      audioTracks(video).forEach((t, i) => (t.enabled = i === index)),
    selectSubtitle: (index) =>
      textTracks(video).forEach(
        (t, i) => (t.mode = i === index ? "showing" : "disabled"),
      ),
  };
}

function hlsPlayer(hls) {
  let subtitle = -1;
  const showSubtitle = () => {
    hls.subtitleTrack = subtitle;
    hls.subtitleDisplay = subtitle >= 0;
  };
  hls.on(Hls.Events.AUDIO_TRACK_SWITCHED, showSubtitle);
  return {
    audio: () => hls.audioTracks,
    audioIndex: () => hls.audioTrack,
    subtitles: () => hls.subtitleTracks,
    subtitleIndex: () => (hls.subtitleDisplay ? hls.subtitleTrack : -1),
    selectAudio: (index) => (hls.audioTrack = index),
    selectSubtitle: (index) => {
      subtitle = index;
      showSubtitle();
    },
  };
}

function applyAudio(player, prefs, languages) {
  const audio = player.audio().map(track);
  if (audio.length < 2) return;
  const picked = pick(audio, prefs.audio_lang);
  const index = picked >= 0 ? picked : spoken(audio, languages);
  if (index >= 0) player.selectAudio(index);
}

function applySubtitles(player, prefs) {
  const subtitles = player.subtitles().map(track);
  if (subtitles.length)
    player.selectSubtitle(
      prefs.subtitles_on ? Math.max(pick(subtitles, prefs.subtitle_lang), 0) : -1,
    );
}

function attach(video, url, start, prefs, languages, send, sound) {
  let started = false;
  let available = false;
  let player;
  const chosen = new Set();
  const status = () =>
    send({
      type: "status",
      time: video.currentTime || 0,
      duration: Number.isFinite(video.duration) ? video.duration : 0,
      paused: video.paused,
      waiting: buffering(video, started),
      buffered: bufferedTo(video),
      castable: available && video.readyState >= HTMLMediaElement.HAVE_METADATA,
    });
  const tracks = () =>
    send({
      type: "tracks",
      audio: player.audio().map(track),
      audio_index: player.audioIndex(),
      subtitles: player.subtitles().map(track),
      subtitle_index: player.subtitleIndex(),
    });
  const listeners = {
    timeupdate: status,
    durationchange: status,
    play: status,
    pause: status,
    waiting: status,
    playing: status,
    seeking: status,
    seeked: status,
    progress: status,
    canplay: () => {
      started = true;
      status();
    },
    ended: () => send({ type: "ended" }),
    error: () =>
      send({ type: "failed", reason: `media error ${video.error?.code ?? 0}` }),
    loadedmetadata: () => {
      if (prefs.speed > 0) video.playbackRate = prefs.speed;
    },
  };
  Object.assign(video, sound);
  for (const [name, listener] of Object.entries(listeners))
    video.addEventListener(name, listener);
  video.remote
    ?.watchAvailability((found) => {
      available = found;
      status();
    })
    .catch(() => {});
  const unlisten = () => {
    for (const [name, listener] of Object.entries(listeners))
      video.removeEventListener(name, listener);
    video.remote?.cancelWatchAvailability().catch(() => {});
  };
  const session = (stop) => ({
    video,
    detach: () => {
      unlisten();
      stop();
    },
    select: (menu, index) => {
      chosen.add(menu);
      if (menu === "audio") player.selectAudio(index);
      else player.selectSubtitle(index);
      tracks();
    },
  });
  status();

  if (PROGRESSIVE.test(url.split(/[?#]/)[0]) || !window.Hls?.isSupported()) {
    player = nativePlayer(video);
    const refresh = () => {
      if (!chosen.has("audio")) applyAudio(player, prefs, languages);
      if (!chosen.has("subtitles")) applySubtitles(player, prefs);
      tracks();
    };
    const lists = [video.audioTracks, video.textTracks].filter(Boolean);
    for (const list of lists) list.addEventListener("addtrack", refresh);
    video.addEventListener(
      "loadedmetadata",
      () => {
        if (start > 0) video.currentTime = start;
        refresh();
      },
      { once: true },
    );
    video.src = url;
    video.play().catch(() => {});
    return session(() => {
      for (const list of lists) list.removeEventListener("addtrack", refresh);
      video.removeAttribute("src");
      video.load();
    });
  }

  const fragments = Hls.DefaultConfig.fragLoadPolicy.default;
  const { errorRetry } = fragments;
  const hls = new Hls({
    startPosition: start > 0 ? start : -1,
    fragLoadPolicy: {
      default: {
        ...fragments,
        timeoutRetry: {
          ...errorRetry,
          maxNumRetry: AUDIO_AND_VIDEO * errorRetry.maxNumRetry,
        },
      },
    },
  });
  player = hlsPlayer(hls);
  video.removeEventListener("error", listeners.error);
  let recovered = false;
  hls.on(Hls.Events.AUDIO_TRACKS_UPDATED, () => {
    if (!chosen.has("audio")) applyAudio(player, prefs, languages);
    tracks();
  });
  hls.on(Hls.Events.SUBTITLE_TRACKS_UPDATED, () => {
    if (!chosen.has("subtitles")) applySubtitles(player, prefs);
    tracks();
  });
  for (const event of [
    Hls.Events.AUDIO_TRACK_SWITCHED,
    Hls.Events.SUBTITLE_TRACK_SWITCH,
  ])
    hls.on(event, tracks);
  hls.on(Hls.Events.ERROR, (_, data) => {
    if (!data.fatal) return;
    if (data.type === Hls.ErrorTypes.MEDIA_ERROR && !recovered) {
      recovered = true;
      hls.recoverMediaError();
      return;
    }
    unlisten();
    hls.destroy();
    send({ type: "failed", reason: data.details });
  });
  hls.loadSource(url);
  hls.attachMedia(video);
  return session(() => hls.destroy());
}

function seek(video, time) {
  if (Number.isFinite(video.duration))
    video.currentTime = Math.min(Math.max(time, 0), video.duration);
}

function fullscreen() {
  if (document.fullscreenElement) document.exitFullscreen().catch(() => {});
  else
    document
      .querySelector(".player-screen")
      ?.requestFullscreen()
      .catch(() => {});
}

async function control(channel) {
  let session;
  document.addEventListener("fullscreenchange", () =>
    channel.send({ type: "fullscreen", on: Boolean(document.fullscreenElement) }),
  );
  for (;;) {
    const command = await channel.recv();
    if (command.type === "attach") {
      session?.detach();
      const video = document.querySelector(".player-video");
      const send = (event) =>
        channel.send({ ...event, generation: command.generation });
      session =
        video &&
        attach(
          video,
          command.url,
          command.start,
          command.prefs,
          command.languages,
          send,
          command.sound,
        );
      continue;
    }
    if (command.type === "detach") {
      session?.detach();
      session = undefined;
      continue;
    }
    if (command.type === "fullscreen") {
      fullscreen();
      continue;
    }
    const video = session?.video;
    if (!video) continue;
    if (command.type === "toggle") {
      if (video.paused) video.play().catch(() => {});
      else video.pause();
    } else if (command.type === "seek_to") seek(video, command.time);
    else if (command.type === "select")
      session.select(command.menu, command.index);
    else if (command.type === "sound") Object.assign(video, command.sound);
    else if (command.type === "cast") video.remote?.prompt().catch(() => {});
  }
}
