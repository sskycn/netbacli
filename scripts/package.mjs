// The staged kit, installed kit and extracted archive share one layout.
import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import {createHash, randomUUID} from 'node:crypto';
import {closeSync, existsSync, lstatSync, mkdirSync, openSync, readFileSync, readSync, readdirSync, renameSync, rmSync, writeFileSync} from 'node:fs';
import {join, resolve} from 'node:path';

export const suffix = process.platform === 'win32' ? '.exe' : '';
export const bin = 'netba' + suffix;
export const editor = 'netba-studio-host' + suffix;
export const directory = headless => headless ? 'kit-headless' : 'kit';
export const readJson = file => JSON.parse(readFileSync(file, 'utf8'));

// All package I/O is synchronous. Reuse the same scratch space even when
// hashing every file of a large installation.
const chunk = Buffer.allocUnsafe(64 * 1024);
export function sha(file) {
  const hash = createHash('sha256');
  const fd = openSync(file, 'r');
  try {
    for (;;) {
      const n = readSync(fd, chunk, 0, chunk.length, null);
      if (n === 0) return hash.digest('hex');
      hash.update(chunk.subarray(0, n));
    }
  } finally {
    closeSync(fd);
  }
}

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
  const digest = sha(archive);
  assert.equal(readFileSync(archive + '.sha256', 'utf8').trim(), digest + '  ' + filename);
  execFileSync('tar', ['-xzf', archive, '-C', cwd]);
  assert.deepEqual(readdirSync(cwd).sort(), files.sort());
  for (const name of files) {
    const info = stat(join(cwd, name));
    assert.ok(name === 'ui' ? info.isDirectory() : info.isFile() && info.nlink === 1n,
      'Invalid package entry: ' + name);
  }
  assert.deepEqual(readJson(join(cwd, 'manifest.json')), manifest);
  assert.equal(sha(join(cwd, bin)), manifest.binarySha256);
  checkContents(join(cwd, 'ui'), inventory(join(kit, 'ui')));
  if (manifest.studio) assert.equal(sha(join(cwd, editor)), sha(join(kit, editor)));
  return digest;
}

// Keep the journal and its backups together across interrupted renames.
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

const stat = path => lstatSync(path, {bigint: true, throwIfNoEntry: false});

function identity(path) {
  const info = stat(path);
  if (info?.isDirectory()) return [info.dev, info.ino].join('/');
  if (info?.isFile()) return [info.dev, info.ino, info.size, info.mtimeNs].join('/');
  throw Error('Missing or invalid package target: ' + path);
}

// Directory timestamps do not describe changes to descendants. Record empty
// directories too and never follow a link into another tree.
function inventory(root) {
  const entries = [];
  function visit(relative) {
    const path = join(root, relative);
    const info = stat(path);
    if (info?.isFile() && relative) {
      entries.push([relative, sha(path)]);
    } else if (info?.isDirectory()) {
      if (relative) entries.push([relative, null]);
      for (const name of readdirSync(path).sort()) visit(join(relative, name));
    } else {
      throw Error('Invalid package entry: ' + path);
    }
  }
  visit('');
  return entries;
}

function checkContents(path, files) {
  if (!Array.isArray(files)) throw Error('Missing kit inventory. Preserving ' + path + ' for manual recovery');
  const current = new Map(inventory(path));
  for (const [name, digest] of files) {
    if (!current.has(name)) throw Error('Missing entry: ' + name);
    if (current.get(name) !== digest) throw Error('Modified entry: ' + name);
    current.delete(name);
  }
  if (current.size) throw Error('Added entry: ' + current.keys().next().value);
}

function rollback(pending, paths, plan) {
  // First check every target, including files moved back to the journal
  // during a previous interrupted rollback. Never partially undo a conflict.
  const installed = [];
  const backups = [];
  for (const path of paths) {
    const next = join(pending, path);
    const old = join(pending, 'previous', path);
    const staged = stat(next) !== undefined;
    const source = staged ? next : path;
    try {
      if (path === paths[0]) checkContents(source, plan.files);
      if (identity(source) !== plan.staged[path]) throw Error('File identity differs');
      if (stat(old)) {
        if (staged && stat(path)) throw Error('Occupied package target');
        backups.push(path);
      }
    } catch (error) {
      throw Error('Preserving changed package target: ' + path + '. ' + error.message + '. Backups: ' + pending);
    }
    if (!staged) installed.push(path);
  }
  for (const path of installed.toReversed()) renameSync(path, join(pending, path));
  // Catch edits through open handles or between the preflight and rename
  // before discarding any tree. A second recovery will check it again.
  if (installed.includes(paths[0])) {
    try {
      checkContents(join(pending, paths[0]), plan.files);
    } catch (error) {
      // Put the changed tree and its companion files back where the user
      // left them, without displacing any new arrivals.
      for (const path of installed) {
        if (!stat(path)) renameSync(join(pending, path), path);
      }
      throw Error('Preserving changed package target: ' + paths[0] + '. ' + error.message + '. Backups: ' + pending);
    }
  }
  for (const path of backups) {
    if (stat(path)) throw Error('Occupied package target: ' + path);
    renameSync(join(pending, 'previous', path), path);
  }
  retire(pending);
}

// Node's built-in SQLite VFS supplies synchronous, cross-platform file locks.
// No tables or data are written. Keep the empty lock file outside the renamed
// journal so the OS releases ownership even on an uncatchable termination.
export function withPackageLock(headless, operation) {
  const locks = resolve('.kit-locks');
  mkdirSync(locks, {recursive: true});
  const path = join(locks, directory(headless));
  const info = stat(path);
  if (!stat(locks).isDirectory() || (info && (!info.isFile() || info.nlink !== 1n))) {
    throw Error('Invalid kit lock: ' + path);
  }
  const sqlite = process.getBuiltinModule('node:sqlite');
  if (!sqlite) throw Error('Packaging requires a Node.js build with node:sqlite enabled');
  const lock = new sqlite.DatabaseSync(path);
  try {
    try {
      lock.exec('PRAGMA journal_mode=MEMORY; BEGIN EXCLUSIVE');
    } catch (error) {
      if (error.errcode === 5) throw Error('Another kit publication is in progress');
      throw error;
    }
    const pending = journal(headless);
    const journalInfo = stat(pending);
    if (journalInfo) {
      assert.ok(journalInfo.isDirectory());
      const plan = readJson(join(pending, 'plan.json'));
      rollback(pending, targets(headless, plan), plan);
    }
    return operation();
  } finally {
    lock.close();
  }
}

export function recover(headless) {
  if (stat(journal(headless))) withPackageLock(headless, () => {});
}

export function publish(next, headless, manifest, pack) {
  const plan = {manifest, pack, files: inventory(join(next, directory(headless)))};
  const paths = targets(headless, plan);
  plan.staged = Object.fromEntries(paths.map(path => [path, identity(join(next, path))]));
  mkdirSync(join(next, 'previous', 'artifacts'), {recursive: true});
  if (pack) mkdirSync('artifacts', {recursive: true});
  writeFileSync(join(next, 'plan.json'), JSON.stringify(plan), {flush: true});
  withPackageLock(headless, () => install(next, journal(headless), paths, plan));
}

function install(next, pending, paths, plan) {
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
    rollback(pending, paths, plan);
    throw error;
  }
}
