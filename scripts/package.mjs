// The staged kit, installed kit and extracted archive share one layout.
import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import {createHash, randomUUID} from 'node:crypto';
import {existsSync, linkSync, lstatSync, mkdirSync, readFileSync, readdirSync, renameSync, rmSync, writeFileSync} from 'node:fs';
import {join, resolve} from 'node:path';

export const suffix = process.platform === 'win32' ? '.exe' : '';
export const bin = 'netba' + suffix;
export const editor = 'netba-studio-host' + suffix;
export const directory = headless => headless ? 'kit-headless' : 'kit';
export const readJson = file => JSON.parse(readFileSync(file, 'utf8'));
export const sha = file => createHash('sha256').update(readFileSync(file)).digest('hex');

export function layout(headless, manifest) {
  const {version, platform, arch, studio} = manifest;
  assert.equal(manifest.name, 'netbacli');
  assert.equal(platform, process.platform);
  assert.equal(arch, process.arch);
  assert.match(version, /^[\w.+-]+$/);
  assert.equal(typeof studio, 'boolean');
  assert.ok(!headless || !studio, 'Expected a headless manifest');
  const variant = headless ? '-headless' : studio ? '-studio' : '';
  return {
    filename: `netba-${version}-${platform}-${arch}${variant}.tar.gz`,
    files: [bin, 'ui', 'manifest.json', ...studio ? [editor] : []],
  };
}

export function extract(archive, headless, manifest, kit, cwd) {
  const {filename, files} = layout(headless, manifest);
  assert.equal(readFileSync(archive + '.sha256', 'utf8').trim(), sha(archive) + '  ' + filename);
  execFileSync('tar', ['-xzf', archive, '-C', cwd]);
  assert.deepEqual(readdirSync(cwd).sort(), files.sort());
  assert.deepEqual(readJson(join(cwd, 'manifest.json')), manifest);
  assert.equal(sha(join(cwd, bin)), manifest.binarySha256);
  const runtime = root => readdirSync(join(root, 'ui'), {recursive: true}).sort();
  const entries = runtime(kit);
  assert.deepEqual(runtime(cwd), entries);
  for (const name of entries) {
    const path = join('ui', name);
    if (lstatSync(join(kit, path)).isFile()) assert.equal(sha(join(cwd, path)), sha(join(kit, path)), path);
  }
  if (manifest.studio) assert.equal(sha(join(cwd, editor)), sha(join(kit, editor)));
}

// Publish the directory and its optional pair of files as one recoverable
// operation. A rename to the fixed journal path also excludes a second writer.
const journal = headless => resolve(headless ? '.kit-headless.pending' : '.kit-normal.pending');

function targets(headless, {manifest, pack}) {
  const {filename} = layout(headless, manifest);
  return [directory(headless), ...pack ? [join('artifacts', filename), join('artifacts', filename + '.sha256')] : []];
}

function retire(pending) {
  // Detach the journal atomically before deleting backups. An interruption
  // during cleanup must never turn a committed install into a rollback.
  const trash = resolve('.kit-retired-' + randomUUID());
  renameSync(pending, trash);
  try {
    rmSync(trash, {recursive: true, force: true});
  } catch (error) {
    console.warn('Could not remove retired package', trash, error.message);
  }
}

function identity(path) {
  const info = lstatSync(path, {bigint: true});
  return [info.dev, info.ino, info.size, info.mtimeNs].join('/');
}

function rollback(pending, paths, staged) {
  // A missing staged entry means it reached the public name. Move it back
  // first so a second interruption can resume the same rollback safely.
  for (const path of paths.toReversed()) {
    const next = join(pending, path);
    if (!existsSync(next)) {
      assert.equal(identity(path), staged[path], 'Preserving changed package target: ' + path);
      renameSync(path, next);
    }
  }
  for (const path of paths) {
    const old = join(pending, 'previous', path);
    if (existsSync(old)) {
      if (existsSync(path)) throw Error('Occupied package target: ' + path);
      renameSync(old, path);
    }
  }
  retire(pending);
}

export function recover(headless) {
  const pending = journal(headless);
  if (!existsSync(pending)) return;
  assert.ok(lstatSync(pending).isDirectory());
  const plan = readJson(join(pending, 'plan.json'));
  // Claim a dead owner's recovery once. If recovery itself was killed,
  // follow its owner record. A competing live owner must finish first.
  let owner = plan.pid;
  const claim = join(pending, randomUUID());
  for (;;) {
    assert.ok(Number.isSafeInteger(owner) && owner > 0);
    try {
      process.kill(owner, 0);
      throw Error('Another kit publication is in progress');
    } catch (error) {
      if (error.code !== 'ESRCH') throw error;
    }
    const lock = join(pending, 'recover-' + owner);
    writeFileSync(claim, String(process.pid));
    try {
      linkSync(claim, lock);
      break;
    } catch (error) {
      if (error.code !== 'EEXIST') throw error;
      owner = readJson(lock);
    }
  }
  assert.deepEqual(readJson(join(pending, 'plan.json')), plan);
  rollback(pending, targets(headless, plan), plan.staged);
}

export function publish(next, headless, manifest, pack) {
  const pending = journal(headless);
  const plan = {pid: process.pid, manifest, pack};
  const paths = targets(headless, plan);
  plan.staged = Object.fromEntries(paths.map(path => [path, identity(join(next, path))]));
  mkdirSync(join(next, 'previous', 'artifacts'), {recursive: true});
  if (pack) mkdirSync('artifacts', {recursive: true});
  writeFileSync(join(next, 'plan.json'), JSON.stringify(plan), {flush: true});
  renameSync(next, pending);
  try {
    const out = paths[0];
    if (existsSync(out) && (!lstatSync(out).isDirectory() ||
        readJson(join(out, 'manifest.json')).name !== 'netbacli' || !existsSync(join(out, bin)))) {
      throw Error('Refusing to replace an unrelated directory: ' + out);
    }
    // Withdraw the checksum first and install it last.
    for (const path of paths.toReversed()) {
      const info = lstatSync(path, {throwIfNoEntry: false});
      if (!info) continue;
      if (path === out ? !info.isDirectory() : !info.isFile()) throw Error('Invalid package target: ' + path);
      renameSync(path, join(pending, 'previous', path));
    }
    for (const path of paths) renameSync(join(pending, path), path);
    retire(pending);
  } catch (error) {
    rollback(pending, paths, plan.staged);
    throw error;
  }
}
