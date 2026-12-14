# zdeck.nheer.com

The website runs on the Cloudflare Worker named `zdeck`. Its custom domain belongs to the `nheer.com` zone. The main website has its own Worker.

## Build and test

Run `mise run site` from the repository root with Python 3.11 or newer. The build reads the version from the workspace manifest, generates the background, and copies the site and two demo assets to `target/site`. The timing comparisons refer to specific releases. Update them only when you have new measurements.

To run the browser checks with Node.js and Playwright, install the test tools locally once.

```sh
npm install --prefix site --no-save --package-lock=false playwright@1.63.0
site/node_modules/.bin/playwright install chromium
node site/test.cjs
```

The test serves local files directly to Chromium through request interception. It checks seven viewport widths, the demo, the recording and the install commands.

## Publish after a release

Confirm that the GitHub release matching the workspace version has its four archives and checksums. Sign into Cloudflare with Wrangler if needed. Run `mise run deploy-site` with Node.js and npm installed. The task builds the site and runs Wrangler 4.171.0 with the configuration in this folder. The deployment uploads only `target/site`.

Run `node site/test.cjs --live` and check that [the public site](https://zdeck.nheer.com/) opens over HTTPS. If a deployment breaks the site, select the last good version under the zdeck Worker’s Deployments tab in Cloudflare and roll back. Check the live page against the corresponding checkout.

## Assets

Bricolage Grotesque and JetBrains Mono use the SIL Open Font License. The Latin variable fonts and licenses in `public/fonts` come from Fontsource. The social preview shows the desktop demo. The session recording and poster come from `docs/assets`.
