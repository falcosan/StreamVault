function turnRow(id, direction) {
  const track = document.getElementById(id);
  const strip = track.firstElementChild;
  const [first, second] = strip.querySelectorAll(".shelf-item, .continue-card");
  const { left, width } = first.getBoundingClientRect();
  const step = second.getBoundingClientRect().left - left;
  const room = track.clientWidth - 2 * parseFloat(getComputedStyle(strip).paddingLeft);
  const page = Math.max(1, Math.floor((room - width) / step) + 1);
  const start = track.scrollLeft;
  const end = strip.offsetWidth - track.clientWidth;
  track.scrollLeft = Math.min((Math.round(start / step) + direction * page) * step, end);
  const still = matchMedia("(prefers-reduced-motion: reduce)").matches;
  strip.animate(
    [
      { transform: `translateX(${track.scrollLeft - start}px)` },
      { transform: "translateX(0)" },
    ],
    { duration: still ? 0 : 500, easing: "cubic-bezier(0.2, 0.7, 0.2, 1)", composite: "add" },
  );
}
