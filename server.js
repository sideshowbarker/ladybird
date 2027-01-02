// A fast server of one file behind a slow link, or a proxy that is a slow link to other servers.
// Usage: node server.js <port> <h2|h1|proxy> <bytes per second> <size of the file>
const fs = require("fs"), net = require("net"), [port, protocol, rate, size] = process.argv.slice(2), SIZE = size | 0, BUFFER = 262144;
const start = Date.now(), log = (...a) => console.log(((Date.now() - start) / 1000).toFixed(2).padStart(7), ...a);
const CHUNK = Buffer.alloc(65536, "ladybird"), active = [];
let count = 0;
function pump(e) {
    while (!e.blocked && e.at <= e.to) {
        const n = Math.min(CHUNK.length, e.to - e.at + 1);
        e.blocked = !e.response.write(CHUNK.subarray(0, n)); e.at += n; e.sent += n;
        if (e.at > e.to) e.response.end();
    }
}
function handle(request, response) {
    const range = request.headers.range, m = /bytes=(\d+)-(\d*)/.exec(range ?? "");
    if (!request.url.startsWith("/file-")) { response.writeHead(404); return response.end(); }
    const id = ++count;
    log(`#${id} GET ${request.url} ${range ?? "whole"}`);
    const from = m ? +m[1] : 0, to = m && m[2] ? +m[2] : SIZE - 1;
    const headers = { "content-type": "application/zip", "content-disposition": `attachment; filename=${request.url.slice(1)}.zip`, "accept-ranges": "bytes", etag: '"1"', "content-length": to - from + 1 };
    if (m) headers["content-range"] = `bytes ${from}-${to}/${SIZE}`;
    response.writeHead(m ? 206 : 200, headers);
    const e = { id, response, at: from, to, sent: 0, blocked: false };
    active.push(e);
    response.on("drain", () => { e.blocked = false; pump(e); });
    response.on("close", () => { active.splice(active.indexOf(e), 1); log(`#${id} closed after ${e.sent} bytes, ${e.at > to ? "all written" : "cut off"}`); });
    pump(e);
}
// Passes everything on from the server to the client, but no faster than the link.
function link(client, upstream, name) {
    const queue = []; let queued = 0, delivered = 0, last = 0;
    upstream.on("data", d => { queue.push(d); queued += d.length; if (queued > BUFFER) upstream.pause(); });
    client.on("data", d => upstream.write(d));
    const t = setInterval(() => {
        let budget = rate / 50;
        while (budget > 0 && queue.length && client.writableLength < 65536) {
            const d = queue[0], n = Math.min(budget, d.length);
            client.write(d.subarray(0, n)); budget -= n; queued -= n; delivered += n;
            if (n === d.length) queue.shift(); else queue[0] = d.subarray(n);
        }
        if (queued < BUFFER) upstream.resume();
    }, 20);
    const report = setInterval(() => { if (delivered !== last) log(`  ${name}: ${delivered} bytes, client holds ${client.writableLength}`); last = delivered; }, 2000);
    const end = () => { clearInterval(t); clearInterval(report); client.destroy(); upstream.destroy(); };
    for (const s of [client, upstream]) { s.on("error", end); s.on("close", end); }
}
setInterval(() => active.length && log("  written:", active.map(e => `#${e.id} ${e.sent}`).join(", ")), 2000);
if (protocol === "proxy") {
    const proxy = require("http").createServer((_, response) => { response.writeHead(403); response.end(); });
    proxy.on("connect", (request, client) => {
        const [host, p] = request.url.split(":"), upstream = net.connect(+p, host, () => { client.write("HTTP/1.1 200 OK\r\n\r\n"); link(client, upstream, host); });
        upstream.on("error", () => client.destroy());
    });
    proxy.listen(+port, "127.0.0.1", () => log("listening"));
} else {
    const options = { key: fs.readFileSync("key.out"), cert: fs.readFileSync("cert.out") };
    const server = protocol === "h2" ? require("http2").createSecureServer(options, handle) : require("https").createServer(options, handle);
    server.listen(0, "127.0.0.1", () => net.createServer(client => link(client, net.connect(server.address().port, "127.0.0.1"), `:${client.remotePort}`)).listen(+port, "127.0.0.1", () => log("listening")));
}
