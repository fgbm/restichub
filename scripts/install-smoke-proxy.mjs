// A reverse proxy with TLS in front of the web listener, as Caddy in the reference deployment.
//   node install-smoke-proxy.mjs PORT KEY CERTIFICATE
import { readFileSync } from 'node:fs';
import { request } from 'node:http';
import { createServer } from 'node:https';

const [port, key, cert] = process.argv.slice(2);

createServer({ key: readFileSync(key), cert: readFileSync(cert) }, (incoming, outgoing) => {
	const { method, url: path, headers } = incoming;
	const upstream = request({ host: '127.0.0.1', port: 8080, method, path, headers }, (answer) => {
		outgoing.writeHead(answer.statusCode, answer.headers);
		answer.pipe(outgoing);
	});
	upstream.on('error', () => outgoing.destroy());
	incoming.pipe(upstream);
}).listen(Number(port), '127.0.0.1');
