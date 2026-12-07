# Copilot Pacer website

The page at <https://nirlotan.com/CopilotPacer/>: one self-contained HTML file in
`public/CopilotPacer/index.html`, served by the Cloudflare Worker `copilot-pacer-site`.
Its screenshots and demo load from `docs/` on `main` in this repository, so new
screenshots show up there as soon as they are merged; only text changes need a deploy.

```sh
cd site
npx wrangler dev      # preview at http://localhost:8787/CopilotPacer/
npx wrangler deploy   # publish (needs `npx wrangler login` once)
```
