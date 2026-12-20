# Third-party notices

`agent-browser` itself is licensed under the MIT License — see [LICENSE](LICENSE).

## Bundled kernel (portable zip / full installer)

The `kernel\` directory of the portable zip and of `agent-browser-setup-*.exe` contains a
**Chromium** build (version 162.0.8227.0) compiled from the Chromium open-source source
tree. Chromium is licensed under the BSD 3-Clause License:

- Copyright 2015 The Chromium Authors and other contributors
- Full text: [`licenses/Chromium-LICENSE.txt`](licenses/Chromium-LICENSE.txt)
- Project: https://www.chromium.org / https://chromium.googlesource.com/chromium/src

Chromium in turn bundles many third-party components under their own licenses (see
`about:credits` inside the browser, or the `LICENSE` / `LICENSES` files in the Chromium
source tree).

The bundled build is an unofficial, self-compiled Chromium build: it is **not** Google
Chrome, is not produced or endorsed by Google, and does not include Google-branded
services or proprietary codecs (no Widevine, no Google API keys).

## System browsers (lite installer / default mode)

When no bundled kernel is used, agent-browser drives an already-installed Chrome or Edge
on the user's machine through the DevTools Protocol (CDP). It does not redistribute
those browsers. Chrome is a trademark of Google LLC; Microsoft Edge is a trademark of
Microsoft Corporation.
