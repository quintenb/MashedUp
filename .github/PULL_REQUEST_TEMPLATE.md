## Summary

<!-- Briefly describe what this PR changes and why. -->

## Related Issue

<!-- Link any related issue, e.g. Fixes #123 -->

## Testing

<!-- Describe how you tested this change (automated suites, live audio/hardware verification, etc.). -->

- [ ] `cargo test --workspace` (if Rust code changed)
- [ ] `cd ingest-worker && .venv/bin/pytest` (if Python code changed)
- [ ] `cd app && pnpm build` (if frontend code changed)
- [ ] `cd packs-hub && pnpm typecheck` (if `packs-hub` changed)

## Checklist

- [ ] No heap allocations, blocking locks, or I/O added to the real-time CoreAudio render path (`audio-engine/`)
- [ ] Any new dependencies are MIT-compatible (no required GPL/AGPL deps) and documented in `THIRD_PARTY_NOTICES.md` if notable
- [ ] No personal audio files, model weights, databases, or API keys committed
