# Security Policy

## Supported versions

Only the latest release receives security fixes.

| Version | Supported |
| --- | --- |
| Latest release | Yes |
| Older releases | No |

## Reporting a vulnerability

Do not report a vulnerability in a public issue, pull request or discussion.

1. Go to the repository's [Security tab](https://github.com/ax3cubed/cartograph/security) and choose "Report a vulnerability". This opens a private report that only the maintainer can see.
2. If that option is unavailable, contact the maintainer privately through their GitHub profile: https://github.com/ax3cubed.

## What to include

- The version or commit you tested.
- What the problem is and what an attacker could do with it.
- Steps to reproduce it, or a proof of concept.
- Your environment, where it matters: operating system, browser, `cartograph --version`, and how the app was run (the binary, `pnpm dev` or a production build).
- Any fix or mitigation you have in mind.

Cartograph is a small open-source project, so there is no guaranteed response time. Please allow time for a fix to be released before you publish details.

## Security-relevant configuration

The app is a static export (`out/`) that the `cartograph` binary embeds and serves on `127.0.0.1` only. The app has no server routes of its own and fetches nothing outside its own origin.

`pnpm build` writes `out/csp.json`: a Content-Security-Policy template and, for each page, the SHA-256 hashes of its inline scripts. The server fills the template per page, so scripts run without `'unsafe-inline'` and `connect-src 'self'` keeps the browser from calling any other host.

Model calls (Ask and `cartograph summarize`) are made by the binary, never by the browser. The binary reads the provider's base URL and key from its own configuration and key store, or from `CARTOGRAPH_AI_BASE_URL` and `CARTOGRAPH_AI_KEY` in the environment of the process that runs it. A request never carries a URL or key supplied by the page. A host off this machine is refused until you have acknowledged its privacy notice. A key is read from stdin or the environment and is never a command-line argument.

Apart from `sync --fetch` and a hosted model you chose, the binary opens no connection to another host.

Do not expose `pnpm dev` to a network you do not trust.

### A route that no longer exists

v0.2.0 had a server route, `POST /api/ai`, and a setting, `CARTOGRAPH_ALLOW_CLIENT_PROVIDER`, that let the route fetch a base URL supplied by the browser. That is a server-side request forgery risk. Both are gone, and nothing reads that variable now. If your environment still sets it, you can unset it.
