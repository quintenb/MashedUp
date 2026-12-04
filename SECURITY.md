# Security Policy

## Reporting a Vulnerability

If you discover a security vulnerability in **MashedUp** (including the desktop app, Rust audio/plugin host, Python ingest worker, `.mupack`/`.muset` archive handling, or Packs Hub), **please do not open a public GitHub issue**.

Instead, please report it privately using **GitHub Private Vulnerability Reporting** under the repository's **Security** tab (`Security → Advisories → Report a vulnerability`).

Please include:
- A clear description of the vulnerability and potential impact
- Steps to reproduce or a proof-of-concept
- Affected component(s) and macOS / tool versions

We aim to acknowledge reports within **72 hours** and work with you on a coordinated fix before public disclosure.

## Scope & Notes

- **Third-Party Audio Plugins (AU / VST3):** Audio plugins run native code inside the host process by design. Only install AU/VST3 plugins from trusted vendors.
- **API Keys:** Optional cloud integrations (OpenRouter, LALAL.AI, Music.ai) are strictly Bring-Your-Own-Key and stored locally. Never commit API keys or `.env.local` files to the repository.
- **Shared Packs & Sets:** `.mupack` and `.muset` archives are ZIP bundles parsed with path-traversal protection; please report any archive extraction or validation bypasses privately.
