// Run the packaged CLI without any other program on PATH.
import assert from 'node:assert/strict';
import {execFileSync, spawn} from 'node:child_process';
import {createHash} from 'node:crypto';
import {once} from 'node:events';
import {mkdtempSync, readFileSync, renameSync, rmSync, utimesSync, writeFileSync} from 'node:fs';
import {createServer} from 'node:net';
import {tmpdir} from 'node:os';
import {join, resolve} from 'node:path';
import {test} from 'node:test';
import {setTimeout as delay} from 'node:timers/promises';

const kit = resolve(process.env.NETBA_KIT || 'kit');
const bin = join(kit, process.platform === 'win32' ? 'netba.exe' : 'netba');
const {studio} = JSON.parse(readFileSync(join(kit, 'manifest.json')));
const env = {...process.env, NETBASTUDIO_BIN: 'unused', NETBAUI_RS: 'unused', PATH: ''};

async function session(args, inspect) {
  const cwd = mkdtempSync(join(tmpdir(), 'netba-cli-'));
  try {
    execFileSync(bin, ['ui', 'init'], {cwd, env});
    if (args.includes('serve')) execFileSync(bin, ['build', '--manifest', '--precompress'], {cwd, env});
    if (args.includes('dev') || args.includes('run') || args.includes('serve')) {
      const port = createServer().listen(0, '127.0.0.1');
      await once(port, 'listening');
      args.push('--host', '127.0.0.1', '--port', String(port.address().port));
      await new Promise(resolve => port.close(resolve));
    }
    const proc = spawn(bin, args, {cwd, env});
    const exit = once(proc, 'exit');
    let log = '';
    proc.stdout.on('data', data => { log += data; });
    proc.stderr.on('data', data => { log += data; });
    const waitFor = async pattern => {
      for (let i = 0; i < 400 && proc.exitCode === null; ++i) {
        const match = log.match(pattern);
        if (match) return match[1];
        await delay(30);
      }
      throw Error(args.join(' ') + ' waiting for ' + pattern + '\n' + log);
    };
    try {
      await inspect({cwd, waitFor, output: () => log});
    } finally {
      proc.kill('SIGTERM');
      const timer = setTimeout(() => proc.kill('SIGKILL'), 5000);
      const [status] = await exit;
      clearTimeout(timer);
      if (process.platform !== 'win32') assert.equal(status, 0, log);
    }
  } finally {
    rmSync(cwd, {recursive: true, force: true});
  }
}

const preview = /^(http:\/\/127\.0\.0\.1:\d+\/)/m;
const page = async url => {
  const response = await fetch(url, {signal: AbortSignal.timeout(5000)});
  assert.equal(response.status, 200);
  return response.text();
};

test('watch rebuilds edited sources without starting a listener', async () => {
  await session(['ui', 'watch'], async ({cwd, waitFor, output}) => {
    await waitFor(/Verified 1 pages, compiled 1/);
    writeFileSync(join(cwd, 'src/pages/index.html'), '<p>Updated</p>');
    await waitFor(/Verified 1 pages, compiled 1[\s\S]*Verified 1 pages, compiled 1/);
    assert.match(readFileSync(join(cwd, 'dist/index.html'), 'utf8'), /Updated/);
    assert.doesNotMatch(output(), /http:\/\//);
  });
});

test('preview and explicit --no-studio do not open an editor', async () => {
  for (const args of [['ui', 'dev', '--reload'], ['studio', 'dev', '--no-studio']]) {
    await session(args, async ({waitFor, output}) => {
      assert.doesNotMatch(await page(await waitFor(preview)), /studio-token/);
      assert.doesNotMatch(output(), /Netba Studio:/);
    });
  }
});

test('serve never returns changed bytes or a stale 304 under a verified ETag', async () => {
  await session(['ui', 'serve'], async ({cwd, waitFor}) => {
    const url = await waitFor(preview);
    const paths = [['identity', ''], ['gzip', '.gz'], ['br', '.br']].map(([coding, suffix]) =>
      [coding, join(cwd, 'dist', 'index.html' + suffix)]);
    const fixed = new Date('2020-01-01T00:00:00Z');
    for (const [, path] of paths) utimesSync(path, fixed, fixed);
    // Leave the filesystem clock tick in which the files were written.
    await delay(1100);
    for (const [coding, path] of paths) {
      const bytes = readFileSync(path);
      const headers = {'Accept-Encoding': coding};
      const tag = (await fetch(url, {method: 'HEAD', headers})).headers.get('etag');
      assert.equal(tag, '"' + createHash('sha256').update(bytes).digest('hex') + '"');
      const cached = {...headers, 'If-None-Match': 'W/' + tag};
      assert.equal((await fetch(url, {headers: cached})).status, 304);
      assert.equal(await (await fetch(url, {headers})).text(), readFileSync(paths[0][1], 'utf8'));
      const changed = Buffer.from(bytes);
      changed[0] ^= 1;
      writeFileSync(path, changed);
      utimesSync(path, fixed, fixed);
      for (const options of [{headers: cached}, {headers}, {headers, method: 'HEAD'}]) {
        const response = await fetch(url, options);
        assert.equal(response.status, 500);
        assert.equal(response.headers.get('etag'), null);
        assert.equal(response.headers.get('cache-control'), 'no-store');
      }
      writeFileSync(path, bytes);
      assert.equal((await fetch(url, {headers: cached})).status, 304);
      writeFileSync(path + '.tmp', changed);
      utimesSync(path + '.tmp', fixed, fixed);
      renameSync(path + '.tmp', path);
      assert.equal((await fetch(url, {headers: cached})).status, 500);
      writeFileSync(path, bytes);
    }
  });
});

test('Studio editor and preview have different origins', {skip: !studio}, async () => {
  await session(['studio', 'dev', '--reload'], async ({waitFor}) => {
    const editor = await waitFor(/Netba Studio: (http:\/\/127\.0\.0\.1:\d+\/)/);
    const app = await waitFor(preview);
    assert.notEqual(app, editor);
    assert.match(await page(editor), /<title>Netba Studio<\/title>/);
    assert.doesNotMatch(await page(app), /studio-token/);
  });
});

test('Studio projects launches the project manager', {skip: !studio}, async () => {
  await session(['studio', 'projects', '.'], async ({waitFor}) => {
    const url = await waitFor(/Netba Studio Projects: (http:\/\/127\.0\.0\.1:\d+\/)/);
    assert.match(await page(url), /projects\.js/);
  });
});

test('run streams structured preview and build events', async () => {
  await session(['run', '--json'], async ({waitFor, output}) => {
    await waitFor(/"event":"built"/);
    await waitFor(/"event":"preview"/);
    const events = output().trim().split('\n').map(line => JSON.parse(line));
    const address = events.find(line => line.event === 'preview').url;
    assert.match(await page(address), /<html/i);
    assert.equal(events.find(line => line.event === 'built').report.manifest.pages.length, 1);
  });
});

test('top-level dev detects NetbaUI and refreshes the last published site', async () => {
  await session(['dev', '--reload'], async ({cwd,waitFor}) => {
    const url=await waitFor(preview);
    writeFileSync(join(cwd,'src/pages/index.html'),'<p>DevEdit</p>');
    await waitFor(/Verified 1 pages, compiled 1[\s\S]*Verified 1 pages, compiled 1/);
    assert.match(await page(url),/DevEdit/);
  });
});

test('dev --no-watch previews one NetbaUI build', async () => {
  await session(['dev','--no-watch'], async ({cwd,waitFor}) => {
    const url=await waitFor(preview);
    const before=await page(url);
    writeFileSync(join(cwd,'src/pages/index.html'),'<p>Unpublished</p>');
    await delay(600);
    assert.equal(await page(url),before);
  });
});
