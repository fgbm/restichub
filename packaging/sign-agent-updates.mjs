import { createHash, createPrivateKey, createPublicKey, sign, verify } from 'node:crypto';
import { readFileSync, writeFileSync } from 'node:fs';
import { execFileSync } from 'node:child_process';
import { join } from 'node:path';

const [dir, version] = process.argv.slice(2);
const key = createPrivateKey(process.env.RESTICHUB_UPDATE_PRIVATE_KEY);
const publicKey = createPublicKey(key);
if (key.asymmetricKeyType !== 'ed25519' ||
    Buffer.from(publicKey.export({ format: 'jwk' }).x, 'base64url').toString('base64') !== process.env.RESTICHUB_UPDATE_PUBLIC_KEY) {
    throw new Error('The agent update key does not match the public key in the agent.');
}

for (const [platform, archive] of [
    ['linux-x86_64', 'linux-amd64.tar.gz'],
    ['linux-aarch64', 'linux-arm64.tar.gz'],
    ['windows-x86_64', 'windows-amd64.zip']
]) {
    const source = join(dir, 'restichub-agent-' + archive);
    const windows = archive.endsWith('.zip');
    const image = execFileSync(
        windows ? 'unzip' : 'tar',
        windows ? ['-p', source, 'restichub-agent.exe'] : ['-xOzf', source, 'restichub-agent'],
        { maxBuffer: 64 * 1024 * 1024, env: { PATH: process.env.PATH } }
    );
    if (!image.length) throw new Error('The agent is empty.');
    const name = 'agent-update-' + platform;
    const digest = createHash('sha256').update(image).digest('hex');
    const manifest = Buffer.from(['restichub-update-v1', version, name, digest, ''].join('\n'));
    const signature = sign(null, manifest, key);
    if (!verify(null, manifest, publicKey, signature)) throw new Error('The agent signature is invalid.');
    writeFileSync(join(dir, name), image);
    writeFileSync(join(dir, name + '.sig'), signature);
}
