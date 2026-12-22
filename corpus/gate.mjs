import { createServer } from "node:http";
import { connect } from "node:net";

const LIBRARY_HOSTS = new Set(["cdn.jsdelivr.net", "cdnjs.cloudflare.com", "fonts.googleapis.com", "fonts.gstatic.com"]);

const open = () =>
  new Promise((done) => {
    const server = createServer((request, response) => response.writeHead(403).end());
    server.on("connect", (request, client) => {
      const [host, port] = request.url.split(":");
      client.on("error", () => {});
      if (!LIBRARY_HOSTS.has(host)) {
        client.end("HTTP/1.1 403 Forbidden\r\n\r\n");
        return;
      }
      const remote = connect(Number(port), host, () => {
        client.write("HTTP/1.1 200 Connection Established\r\n\r\n");
        remote.pipe(client).pipe(remote);
      });
      remote.on("error", () => client.destroy());
      client.on("close", () => remote.destroy());
    });
    server.listen(0, "127.0.0.1", () => {
      server.unref();
      const url = `http://127.0.0.1:${server.address().port}`;
      done(Object.fromEntries(["HTTP_PROXY", "HTTPS_PROXY", "http_proxy", "https_proxy"].map((name) => [name, url])));
    });
  });

let gate;

export const librariesOnly = () => (gate ??= open());
