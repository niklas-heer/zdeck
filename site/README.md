# zdeck.nheer.io

The [interactive terminal](https://zdeck.nheer.io/#demo) runs in the browser. The Cloudflare Worker named `zdeck` serves the site and keeps both custom domains attached. A redirect rule for zdeck.nheer.com sends old links to the same path and query on zdeck.nheer.io. See the [hosting decision](../decisions/2026-12-16_013926047_move-zdeck-to-the-project-domain-and-keep-the-demo-local.md).

## Build and test

Run `mise run site` from the repository root with Python 3.11 or newer. The build reads the version from the workspace manifest, generates the background, and copies the site and two demo assets to `target/site`. The timing comparisons refer to specific releases. Update them only when you have new measurements.

To run the browser checks with Node.js and Playwright, install the test tools locally once.

```sh
npm install --prefix site --no-save --package-lock=false playwright@1.63.0
site/node_modules/.bin/playwright install chromium
node --test site/worker.test.mjs
node site/test.cjs
```

The test serves local files directly to Chromium through request interception. It checks seven viewport widths, the demo, the recording and the install commands. It also checks privacy signals and blocked requests.

## Daily counts

Only `/_events/*` runs the Worker. A private service binding sends one fixed action name at a time to `ZdeckMetrics`. The receiver counts each action by UTC day. Deploy the receiver before the site when adding an action.

Each page can report one visible load, one preview per picker, a recording play, a successful command copy and clicks on GitHub and release links. The demo sends no text or clipboard data. The site skips automated visits, local previews, Do Not Track and Global Privacy Control.

## Publish after a release

Confirm that the GitHub release matching the workspace version has its four archives and checksums. Sign into Cloudflare with Wrangler if needed. Set `COUNTER_SERVICE` to the private counter Worker name. Run `mise run deploy-site` with Node.js and npm installed. The task builds the site and runs Wrangler 4.171.0 with the configuration in this folder. The deployment sends the counter handler and the static files in `target/site`. The generated production configuration stays under `site/.wrangler/`.

Run `node site/test.cjs --live` to check the public site, old links and 404 page. To restore the old hostname, disable only the zdeck redirect rule in the nheer.com zone. If a deployment breaks the site, select the last good version under the zdeck Worker’s Deployments tab in Cloudflare and roll back. Check the live page against the corresponding checkout.

## Assets

Bricolage Grotesque and JetBrains Mono use the SIL Open Font License. The Latin variable fonts and licenses in `public/fonts` come from Fontsource. The social preview shows the desktop demo. The session recording and poster come from `docs/assets`.
