import assert from "node:assert/strict";
import test from "node:test";
import worker from "./worker.mjs";

test("only fixed, empty, same-origin POSTs can reach the private counters", async () => {
  const origin = "https://zdeck.nheer.io";
  const calls = [];
  const env = {
    COUNTERS: {
      record: async (action) => {
        calls.push(action);
        return true;
      },
    },
    EVENT_LIMIT: { limit: async () => ({ success: true }) },
  };
  async function send(action, headers = {}, options = {}) {
    const request = new Request(origin + "/_events/" + action, {
      method: "POST",
      headers: {
        Origin: origin,
        "Sec-Fetch-Site": "same-origin",
        "X-Site-Event": "1",
        ...headers,
      },
      ...options,
    });
    return (await worker.fetch(request, env)).status;
  }
  for (const headers of [
    { DNT: "1" },
    { "Sec-GPC": "1" },
    { Origin: "https://example.org" },
    { "Sec-Fetch-Site": "same-site" },
    { "User-Agent": "HeadlessChrome" },
    { "X-Site-Event": "0" },
  ])
    assert.equal(await send("view", headers), 204);
  assert.equal(await send("copy", {}, { body: "private text" }), 204);
  assert.equal(await send("view?command=test"), 404);
  assert.equal(await send("other"), 404);
  assert.equal(await send("view", {}, { method: "GET" }), 405);
  assert.deepEqual(calls, []);
  const actions = [
    "view",
    "task-preview",
    "history-preview",
    "error-preview",
    "play",
    "copy",
    "release",
    "github",
  ];
  for (const action of actions) assert.equal(await send(action), 204);
  env.EVENT_LIMIT.limit = async () => ({ success: false });
  assert.equal(await send("view"), 204);
  assert.deepEqual(calls, actions);
  env.EVENT_LIMIT.limit = async () => {
    throw Error("unavailable");
  };
  assert.equal(await send("view"), 503);
});
