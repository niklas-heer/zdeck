// Run after 'mise run site'. Pass --live to exercise the deployed site.
const assert = require("node:assert/strict");
const path = require("node:path");
const { chromium } = require("playwright");
const origin = "https://zdeck.nheer.io";
const live = process.argv.includes("--live");

async function test(browser) {
  const page = await browser.newPage({
    reducedMotion: "reduce",
    permissions: ["clipboard-read", "clipboard-write"],
  });
  const errors = [];
  page.on("pageerror", (e) => errors.push(e.message));
  page.on("console", (m) => {
    if (m.type() === "error") errors.push(m.text());
  });
  page.on("request", (r) => {
    const url = new URL(r.url());
    if (
      live &&
      url.origin === "https://zdeck.nheer.com" &&
      r.isNavigationRequest()
    )
      return;
    assert.equal(url.origin, origin);
    assert.ok(
      !url.pathname.startsWith("/_events/"),
      "Browser tests must never send live counts",
    );
  });
  if (!live) {
    await page.route(origin + "/**", (route) => {
      const file = new URL(route.request().url()).pathname;
      return route.fulfill({
        path: path.join(
          __dirname,
          "../target/site",
          file === "/" ? "index.html" : file,
        ),
      });
    });
  }
  const response = await page.goto(origin + "/#demo");
  assert.equal(
    await page.locator("link[rel=canonical]").getAttribute("href"),
    origin + "/",
  );
  assert.equal(await page.locator("#demo .terminal").count(), 1);
  assert.equal(
    await page.getByText("More projects").getAttribute("href"),
    "https://nheer.io/?v=1",
  );
  assert.equal(response.status(), 200);
  if (live)
    assert.match(
      response.headers()["content-security-policy"],
      /object-src 'none'/,
    );
  await page.evaluate(() => document.fonts.ready);
  const local = require("node:fs").readFileSync(
    path.join(__dirname, "../target/site/index.html"),
    "utf8",
  );
  assert.equal(
    await page.locator(".release").getAttribute("href"),
    local.match(
      /https:\/\/github.com\/niklas-heer\/zdeck\/releases\/tag\/v[\d.]+/,
    )[0],
  );
  for (const width of [320, 390, 768, 940, 1024, 1440, 1920]) {
    await page.setViewportSize({ width, height: 900 });
    assert.equal(await page.evaluate(() => document.body.scrollWidth), width);
    assert.deepEqual(
      await page.evaluate(() =>
        [
          ...document.querySelectorAll(
            "h1,.terminal,.row span,.row small,.methods,#tabs,.cards article",
          ),
        ]
          .filter((e) => e.scrollWidth > e.clientWidth + 1)
          .map((e) => e.textContent),
      ),
      [],
    );
  }
  const field = page.locator("#query");
  const draft = page.locator("#draft");
  await field.fill("build");
  await field.press("Enter");
  assert.equal(await draft.innerText(), "make build");
  await field.press("Escape");
  await field.press("ArrowDown");
  await field.press("Enter");
  assert.equal(await draft.innerText(), "just dev");
  await field.fill("<invalid>");
  assert.equal(await page.locator(".row").count(), 0);
  await page.click('[data-page="history"]');
  await field.fill("@failed @here @>2s");
  assert.equal(await page.locator(".row").count(), 1);
  await page.click(".row");
  assert.equal(await draft.innerText(), "cargo test cart");
  await page.click('[data-page="errors"]');
  await field.press("Control+e");
  assert.equal(await draft.innerText(), "nvim +42 -- src/cart.rs");
  await field.press("Enter");
  assert.equal(await draft.innerText(), "src/cart.rs:42:7");
  await page.click(".quiet");
  await page.waitForFunction(
    () => document.querySelector("#film").naturalWidth === 1200,
  );
  await page.click("#watch");
  assert(await page.locator("#film").isHidden());
  await page.setViewportSize({ width: 390, height: 844 });
  await page.click(".button");
  for (const [tab, cmd] of Object.entries({
    brew: "brew install niklas-heer/tap/zdeck",
    arch: "sudo pacman -S nheer/zdeck",
    nix: "nix run github:niklas-heer/zdeck",
  })) {
    await page.click('[data-method="' + tab + '"]');
    await page.click("#clip");
    await page.getByText("Command copied.").waitFor();
    assert.equal(
      await page.evaluate(() => navigator.clipboard.readText()),
      cmd,
    );
  }
  await page.click('[data-method="bin"]');
  assert(await page.locator("#binaries").isVisible());
  assert.deepEqual(errors, []);

  if (live) {
    const old = await page.request.get(
      "https://zdeck.nheer.com/mark.svg?ref=check",
      { maxRedirects: 0 },
    );
    assert.ok([302, 308].includes(old.status()));
    assert.equal(old.headers().location, origin + "/mark.svg?ref=check");
    assert.equal(
      (await page.request.get(origin + "/missing-check/")).status(),
      404,
    );
    for (const suffix of ["/?ref=check#install", "/#walkthrough", "/#demo"]) {
      await page.goto("https://zdeck.nheer.com" + suffix);
      assert.equal(page.url(), origin + suffix);
      assert.ok(await page.locator(new URL(page.url()).hash).isVisible());
    }
  } else {
    await checkCounters(page);
  }
  console.log(
    "Passed layout, demo, recording and install checks",
    live ? origin : "locally",
  );
}
// Emulate a visible visit offline. Reject each request to exercise the demo
// during a counter outage and check exactly what would have left the page.
async function checkCounters(page) {
  await page.addInitScript(() => {
    const mode = location.hash.slice(1);
    Object.defineProperties(navigator, {
      webdriver: { value: false },
      doNotTrack: { value: mode === "dnt" ? "1" : null },
      globalPrivacyControl: { value: mode === "gpc" },
    });
    window.events = [];
    window.fetch = async (path, init) => {
      window.events.push([path, init]);
      throw Error("offline");
    };
    document.addEventListener("click", (e) => {
      if (e.target.closest("a")) e.preventDefault();
    });
  });
  for (const mode of ["normal", "dnt", "gpc"]) {
    await page.goto(origin + "/#" + mode);
    await page.reload();
    await page.fill("#query", "private text");
    await page.fill("#query", "build");
    await page.press("#query", "Enter");
    assert.equal(await page.innerText("#draft"), "make build");
    await page.click(".row");
    await page.click('[data-page="history"]');
    await page.click(".row");
    await page.click('[data-page="errors"]');
    await page.press("#query", "Control+e");
    await page.press("#query", "Enter");
    await page.click("#watch");
    await page.waitForFunction(
      () => document.getElementById("film").naturalWidth === 1200,
    );
    await page.click("#clip");
    await page.getByText("Command copied.").waitFor();
    await page.click(".release");
    await page.click(".github");
    const calls = await page.evaluate(() => window.events);
    const expected = [
      "view",
      "task-preview",
      "history-preview",
      "error-preview",
      "play",
      "copy",
      "release",
      "github",
    ];
    assert.deepEqual(
      calls.map(([path]) => path),
      mode === "normal" ? expected.map((name) => "/_events/" + name) : [],
    );
    for (const [, init] of calls) {
      assert.equal(init.body, undefined);
      assert.equal(init.credentials, "omit");
      assert.equal(init.referrerPolicy, "no-referrer");
    }
  }
}

(async () => {
  const browser = await chromium.launch();
  try {
    await test(browser);
  } finally {
    await browser.close();
  }
})().catch((e) => {
  console.error(e);
  process.exitCode = 1;
});
