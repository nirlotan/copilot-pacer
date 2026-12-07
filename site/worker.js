// nirlotan.com/CopilotPacer: the Copilot Pacer page.
//
// The page is a static file in ./public, served by Cloudflare before this script runs.
// The script sees only requests that matched no file: other spellings of the address
// (/copilotpacer, /CopilotPacer without the slash, ...) go to /CopilotPacer/, and the
// rest get a 404.
export default {
  async fetch(request, env) {
    const url = new URL(request.url);
    const other = url.pathname.match(/^\/copilot-?pacer(\/.*)?$/i);
    if (other && !url.pathname.startsWith('/CopilotPacer/')) {
      url.pathname = '/CopilotPacer' + (other[1] || '/');
      return Response.redirect(url.toString(), 301);
    }
    const asset = await env.ASSETS.fetch(request);
    if (asset.status !== 404) return asset;
    return new Response(
      '<!doctype html><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>Not found · Copilot Pacer</title>' +
        '<body style="margin:0;min-height:100vh;display:grid;place-content:center;gap:16px;background:#161b22;color:#e6edf3;font:600 20px system-ui,sans-serif;text-align:center">' +
        '<p style="margin:0;font-size:56px;font-weight:800">Nothing here.</p><p style="margin:0"><a href="/CopilotPacer/" style="color:#3fb950">Back to Copilot Pacer</a></p>',
      { status: 404, headers: { 'content-type': 'text/html; charset=utf-8' } },
    );
  },
};
