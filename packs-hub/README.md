# MashedUp Packs Hub

Web hub for publishing, browsing, and sharing MashedUp **Sample Packs** (`.mupack`) and **Sample Sets** (`.muset`), built with Next.js 15 and Vercel Blob storage.

## Local Development

1. Copy the example environment file and configure your Vercel Blob token:

```bash
cd packs-hub
cp .env.example .env.local
```

2. Install dependencies and start the dev server on port `3090`:

```bash
pnpm install
pnpm dev
```

3. Point MashedUp's **Packs Hub URL** setting to `http://localhost:3090` (or your deployed URL).

## Deploying to Vercel

1. Import this repository in Vercel and set the **Root Directory** to `packs-hub`.
2. Attach a **Vercel Blob** store (this automatically sets `BLOB_READ_WRITE_TOKEN`).
3. Deploy!

## Type Check & Build

```bash
pnpm typecheck
pnpm build
```
