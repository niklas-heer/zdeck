// Fixed examples only. This page never connects to a shell.
// Leave query text, examples and clipboard contents in the browser.
const counted = new Set();
async function countAction(action) {
  if (
    location.origin !== "https://zdeck.nheer.io" ||
    navigator.webdriver ||
    navigator.globalPrivacyControl ||
    navigator.doNotTrack === "1" ||
    counted.has(action)
  )
    return;
  counted.add(action);
  try {
    await fetch("/_events/" + action, {
      method: "POST",
      headers: { "X-Site-Event": "1" },
      credentials: "omit",
      referrerPolicy: "no-referrer",
      redirect: "error",
      keepalive: true,
    });
  } catch {
    // All controls work offline.
  }
}

function visiblePage() {
  if (document.visibilityState !== "visible") return;
  countAction("view");
  document.removeEventListener("visibilitychange", visiblePage);
}
document.addEventListener("visibilitychange", visiblePage);
visiblePage();

const pages = {
  tasks: {
    action: "task-preview",
    title: "Project tasks",
    shortcut: "F3",
    hint: "Pick a task to preview it at the prompt. Nothing runs here.",
    rows: [
      ["mise run test", "Run all tests"],
      ["just dev", "Start server"],
      ["make build", "Release build"],
      ["pnpm run lint", "Check code"],
    ],
  },
  history: {
    action: "history-preview",
    title: "History",
    shortcut: "Ctrl-R",
    hint: "Try @failed, @here or @>2s to filter these sample runs.",
    rows: [
      ["cargo test cart", "failed · 4s · here", 4],
      ["git diff --stat", "ok · 1s · here", 1],
      ["just check", "failed · 8s · api", 8],
      ["pnpm run build", "ok · 5s · web", 5],
    ],
  },
  errors: {
    action: "error-preview",
    title: "Output",
    shortcut: "Alt-O",
    hint: "Pick a source line to preview Ctrl-E with Neovim.",
    rows: [
      ["src/cart.rs:42:7", "expected u32"],
      ["src/total.rs:8:12", "found usize"],
      ["tests/cart.rs:15:4", "test failed"],
    ],
  },
};
const el = (id) => document.getElementById(id);
const query = el("query");
let page = "tasks",
  selected = 0,
  visible = [];

function preview(row) {
  if (!row) return;
  countAction(pages[page].action);
  if (page === "errors") {
    const [path, line] = row[0].split(":");
    el("draft").textContent = "nvim +" + line + " -- " + path;
  } else {
    el("draft").textContent = row[0];
  }
  selected = visible.indexOf(row);
  highlight();
  el("hint").textContent =
    "Ready to edit. In zdeck, press Enter at the prompt to run it.";
}
function highlight() {
  const count = visible.length;
  el("count").textContent = (count ? selected + 1 : 0) + "/" + count;
  Array.from(el("items").children).forEach((button, n) => {
    if (!count) return;
    button.classList.toggle("active", n === selected);
    button.firstChild.textContent = n === selected ? "❯" : "";
  });
}
function filter() {
  selected = 0;
  const data = pages[page];
  el("draft").textContent = "";
  el("hint").textContent = data.hint;
  const terms = query.value.toLowerCase().trim().split(/\s+/);
  visible = data.rows.filter(([title, detail, seconds]) =>
    terms.every((term) => {
      if (page === "history" && term.startsWith("@")) {
        if (["@failed", "@ok", "@here"].includes(term))
          return detail.includes(term.slice(1));
        const range = term.match(/^@([<>])(\d+)([ms])$/);
        if (range) {
          const cutoff = Number(range[2]) * (range[3] === "m" ? 60 : 1);
          return range[1] === ">" ? seconds > cutoff : seconds < cutoff;
        }
      }
      return (title + " " + detail).toLowerCase().includes(term);
    }),
  );
  const list = el("items");
  list.replaceChildren();
  if (!visible.length) {
    const p = document.createElement("p");
    p.className = "empty";
    p.textContent = "No matches. Clear the filter to try again.";
    list.append(p);
  }
  visible.forEach((row) => {
    const button = document.createElement("button");
    button.className = "row";
    const marker = document.createElement("b");
    marker.setAttribute("aria-hidden", "true");
    const title = document.createElement("span");
    title.textContent = row[0];
    const detail = document.createElement("small");
    detail.textContent = row[1];
    button.append(marker, title, detail);
    button.addEventListener("click", () => preview(row));
    list.append(button);
  });
  highlight();
}
function reset(next) {
  page = next;
  document
    .querySelectorAll("[data-page]")
    .forEach((b) =>
      b.setAttribute("aria-pressed", String(b.dataset.page === page)),
    );
  el("picktitle").textContent =
    pages[page].title + " · " + pages[page].shortcut;
  el("help").textContent =
    (page === "errors" ? "Ctrl-E editor" : "Enter edit") +
    " · ↑ ↓ navigate · Esc reset";
  query.value = "";
  filter();
}
query.addEventListener("input", filter);
query.addEventListener("keydown", (event) => {
  const key = event.key;
  if (key === "Escape") reset(page);
  else if (key === "ArrowDown" || key === "ArrowUp") {
    selected = Math.max(
      0,
      Math.min(visible.length - 1, selected + (key === "ArrowDown" ? 1 : -1)),
    );
    highlight();
  } else if (page === "errors" && event.ctrlKey && key === "e")
    preview(visible[selected]);
  else if (key === "Enter" && visible.length) {
    if (page !== "errors") preview(visible[selected]);
    else {
      countAction(pages.errors.action);
      el("draft").textContent = visible[selected][0];
      el("hint").textContent =
        "Enter inserts the location. Ctrl-E prepares an editor command.";
    }
  } else return;
  event.preventDefault();
});
document
  .querySelectorAll("[data-page]")
  .forEach((b) => b.addEventListener("click", () => reset(b.dataset.page)));
el("restart").addEventListener("click", () => reset(page));
reset(page);

const methods = {
  brew: [
    "brew install niklas-heer/tap/zdeck",
    "For macOS and Linux with Homebrew.",
  ],
  arch: [
    "sudo pacman -S nheer/zdeck",
    "Requires the nheer repository. See the setup instructions below.",
  ],
  nix: [
    "nix run github:niklas-heer/zdeck",
    "Try zdeck with Nix flakes. This starts a session without installing it.",
  ],
  bin: [
    "",
    "For Linux and macOS on Intel or ARM. Verify your archive before installing.",
  ],
};
let method = "brew";
function methodHint() {
  el("method-hint").textContent = methods[method][1];
  el("clip").firstElementChild.firstElementChild.setAttribute("href", "#copy");
}
document.querySelectorAll("[data-method]").forEach((b) =>
  b.addEventListener("click", () => {
    method = b.dataset.method;
    document
      .querySelectorAll("[data-method]")
      .forEach((choice) =>
        choice.setAttribute("aria-pressed", String(choice === b)),
      );
    el("command").hidden = method === "bin";
    el("binaries").hidden = method !== "bin";
    el("cmd").textContent = methods[method][0];
    el("install-guide").href =
      method === "arch"
        ? "https://github.com/niklas-heer/arch-repo#readme"
        : "https://github.com/niklas-heer/zdeck/blob/main/docs/upgrading.md";
    el("install-guide").textContent =
      method === "arch"
        ? "Set up the nheer repository ↗"
        : "Upgrade, verify or uninstall ↗";
    methodHint();
  }),
);
let copyTimer;
el("clip").addEventListener("click", async () => {
  const current = method;
  try {
    await navigator.clipboard.writeText(methods[current][0]);
    countAction("copy");
    if (method !== current) return;
    el("clip").firstElementChild.firstElementChild.setAttribute(
      "href",
      "#check",
    );
    el("method-hint").textContent = "Command copied.";
    clearTimeout(copyTimer);
    copyTimer = setTimeout(methodHint, 2200);
  } catch {
    const range = document.createRange();
    range.selectNodeContents(el("cmd"));
    const selection = window.getSelection();
    selection.removeAllRanges();
    selection.addRange(range);
    el("method-hint").textContent =
      "Command selected. Use your device’s Copy action.";
  }
});
el("film").addEventListener("load", () => countAction("play"));
document
  .querySelectorAll(".release, #binaries a")
  .forEach((link) =>
    link.addEventListener("click", () => countAction("release")),
  );
document
  .querySelectorAll('a[href="https://github.com/niklas-heer/zdeck"]')
  .forEach((link) =>
    link.addEventListener("click", () => countAction("github")),
  );
el("watch").addEventListener("click", () => {
  const play = el("film").hidden;
  el("film").hidden = !play;
  if (play) el("film").src = "/demo.gif";
  else el("film").removeAttribute("src");
  el("watch").setAttribute("aria-pressed", String(play));
  el("watch").firstElementChild.textContent = play
    ? "■  Stop"
    : "▶  Play recording";
});
document.querySelector(".quiet").addEventListener("click", () => {
  if (el("film").hidden) el("watch").click();
});
