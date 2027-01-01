import assert from 'node:assert/strict';
import {execFileSync, spawn, spawnSync} from 'node:child_process';
import {chmodSync, copyFileSync, linkSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync, unlinkSync} from 'node:fs';
import {once} from 'node:events';
import {createHash} from 'node:crypto';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {test} from 'node:test';
import {bin, directory, editor, extract, layout, sha} from '../scripts/package.mjs';

const manifest = {name: 'netbacli', version: '1.2.3', platform: process.platform, arch: process.arch, studio: false};
const base = 'netba-1.2.3-' + process.platform + '-' + process.arch;
test('kit layouts distinguish standalone, headless and Studio', () => {
  assert.equal(directory(false), 'kit');
  assert.equal(directory(true), 'kit-headless');
  assert.equal(layout(false, manifest).filename, base + '.tar.gz');
  assert.equal(layout(true, manifest).filename, base + '-headless.tar.gz');
  const studio = {...manifest, studio: true};
  assert.equal(layout(false, studio).filename, base + '-studio.tar.gz');
  assert.deepEqual(layout(false, studio).files, [bin, 'ui', 'manifest.json', editor]);
  assert.throws(() => layout(true, studio));
});

test('staged verification rejects a bad checksum and a mismatched runtime', t => {
  const cwd = mkdtempSync(join(tmpdir(), 'netba-verify-'));
  t.after(() => rmSync(cwd, {recursive: true, force: true}));
  const kit = join(cwd, 'kit-headless');
  const dest = join(cwd, 'verify');
  mkdirSync(join(kit, 'ui'), {recursive: true});
  mkdirSync(dest);
  writeFileSync(join(kit, bin), 'CLI');
  const info = {...manifest, binarySha256: sha(join(kit, bin))};
  writeFileSync(join(kit, 'manifest.json'), JSON.stringify(info));
  writeFileSync(join(kit, 'ui', 'runtime'), 'original');
  const {filename, files} = layout(true, info);
  const file = join(cwd, filename);
  execFileSync('tar', ['-czf', file, '-C', kit, ...files], {env: {...process.env, COPYFILE_DISABLE: '1'}});
  const verify = () => extract(file, true, info, kit, dest);
  writeFileSync(file + '.sha256', 'invalid');
  assert.throws(verify, assert.AssertionError);
  assert.deepEqual(readdirSync(dest), []);
  writeFileSync(file + '.sha256', sha(file) + '  ' + filename);
  writeFileSync(join(kit, 'ui', 'runtime'), 'changed');
  assert.throws(verify, /runtime/);
});

// Stop a real child between renames. Fault injection is confined to the test
// process and does not add any switches or hooks to the release scripts.
const child = `
  import fs from 'node:fs';
  import {syncBuiltinESMExports} from 'node:module';
  const [fault] = process.argv.slice(1);
  const rename = fs.renameSync;
  fs.renameSync = (from, to) => {
    if (to.endsWith('.sha256') && !to.includes('previous') && !to.includes('.pending')) {
      if (fault === 'hold') {
        fs.writeSync(1, 'locked');
        Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 30000);
        process.exit(34);
      }
      if (fault === 'interrupt') process.exit(32);
      if (fault === 'fail') throwOnce();
    }
    if (fault === 'undo' && from.endsWith('.tar.gz') && to.includes('.pending')) process.exit(33);
    if (fault === 'late-edit' && from === 'kit' && to.includes('.pending')) {
      fs.writeFileSync('kit/ui/dist/runtime.js', 'late');
    }
    rename(from, to);
  };
  let failed = false;
  function throwOnce() {
    if (!failed) {
      failed = true;
      throw Error('simulated checksum failure');
    }
  }
  syncBuiltinESMExports();
  const {publish, recover} = await import(${JSON.stringify(new URL('../scripts/package.mjs', import.meta.url).href)});
  recover(false);
  if (!['recover', 'undo', 'late-edit'].includes(fault)) publish('next', false, ${JSON.stringify(manifest)}, true);
`;

function fixture(t, fresh = false) {
  const cwd = mkdtempSync(join(tmpdir(), 'netba-pack-'));
  t.after(() => rmSync(cwd, {recursive: true, force: true}));
  const file = join('artifacts', layout(false, manifest).filename);
  const paths = [join('kit', bin), file, file + '.sha256'];
  for (const sub of fresh ? ['next'] : ['', 'next']) {
    mkdirSync(join(cwd, sub, 'kit', 'ui', 'dist'), {recursive: true});
    writeFileSync(join(cwd, sub, 'kit', 'ui', 'dist', 'runtime.js'), sub || 'old');
    mkdirSync(join(cwd, sub, 'artifacts'));
    writeFileSync(join(cwd, sub, 'kit', 'manifest.json'), JSON.stringify(manifest));
    for (const path of paths) writeFileSync(join(cwd, sub, path), (sub || 'old') + path);
  }
  const run = (stage, code) => {
    const result = spawnSync(process.execPath, ['--input-type=module', '-e', child, stage], {cwd, encoding: 'utf8'});
    assert.equal(result.status, code, result.stderr);
    if (stage === 'fail') assert.match(result.stderr, /simulated checksum failure/);
    return result;
  };
  return {cwd, paths, run, pending: join(cwd, '.kit-normal.pending')};
}

for (const fault of ['fail', 'interrupt', 'fresh', 'success']) {
  test('kit and archive pair stay together on ' + fault, t => {
    const {cwd, paths, run} = fixture(t, fault === 'fresh');
    if (fault === 'fresh') {
      run('interrupt', 32);
      run('recover', 0);
      assert.deepEqual(readdirSync(cwd).sort(), ['.kit-locks', 'artifacts']);
      assert.deepEqual(readdirSync(join(cwd, 'artifacts')), []);
      return;
    }
    run(fault, {fail: 1, interrupt: 32, success: 0}[fault]);
    if (fault === 'interrupt') {
      run('undo', 33);
      run('recover', 0);
      run('recover', 0);
    }
    for (const path of paths) assert.equal(readFileSync(join(cwd, path), 'utf8'), (fault === 'success' ? 'next' : 'old') + path);
    assert.deepEqual(readdirSync(cwd).sort(), ['.kit-locks', 'artifacts', 'kit']);
  });
}

for (const edit of ['modify', 'create', 'delete', 'late-edit']) {
  test('recovery preserves the entire interrupted install after nested ' + edit, t => {
    const {cwd, paths, pending, run} = fixture(t);
    run('interrupt', 32);
    const dir = join(cwd, 'kit', 'ui', 'dist');
    const target = join(dir, edit === 'create' ? 'notes' : 'runtime.js');
    if (edit === 'delete') unlinkSync(target);
    else if (edit !== 'late-edit') writeFileSync(target, 'user'); // Same size as "next".
    const {stderr} = run(edit === 'late-edit' ? edit : 'recover', 1);
    assert.match(stderr, /changed package target.*kit/i);
    if (edit === 'delete') assert.deepEqual(readdirSync(dir), []);
    else assert.equal(readFileSync(target, 'utf8'), edit === 'late-edit' ? 'late' : 'user');
    // A conflict must be detected before moving any other public target.
    assert.equal(readFileSync(join(cwd, paths[1]), 'utf8'), 'next' + paths[1]);
    for (const path of paths) assert.equal(readFileSync(join(pending, 'previous', path), 'utf8'), 'old' + path);
    if (edit === 'create') unlinkSync(target);
    else writeFileSync(target, 'next');
    run('recover', 0);
    assert.equal(readFileSync(join(dir, 'runtime.js'), 'utf8'), 'old');
  });
}

test('a legacy journal without a content inventory cannot authorize removal', t => {
  const {cwd, pending, run} = fixture(t);
  run('interrupt', 32);
  const record = join(pending, 'plan.json');
  const plan = JSON.parse(readFileSync(record));
  delete plan.files;
  writeFileSync(record, JSON.stringify(plan));
  assert.match(run('recover', 1).stderr, /Missing kit inventory/);
  assert.equal(readFileSync(join(cwd, 'kit', 'ui', 'dist', 'runtime.js'), 'utf8'), 'next');
  assert.equal(readFileSync(join(pending, 'previous', 'kit', 'ui', 'dist', 'runtime.js'), 'utf8'), 'old');
});

test('only the active publisher holds the lock, including when a stale PID is live', async t => {
  const {cwd, pending, run, paths} = fixture(t);
  const publisher = spawn(process.execPath, ['--input-type=module', '-e', child, 'hold'], {cwd});
  t.after(() => {
    if (publisher.exitCode === null && publisher.signalCode === null) publisher.kill('SIGKILL');
  });
  const exit = once(publisher, 'exit');
  const [ready] = await once(publisher.stdout, 'data');
  assert.equal(ready.toString(), 'locked');
  assert.match(run('recover', 1).stderr, /publication is in progress/);
  publisher.kill('SIGKILL');
  await exit;
  const record = join(pending, 'plan.json');
  const plan = JSON.parse(readFileSync(record));
  // Simulate reuse of the writer's old process ID by an unrelated live process.
  writeFileSync(record, JSON.stringify({...plan, pid: process.pid}));
  run('recover', 0);
  for (const path of paths) assert.equal(readFileSync(join(cwd, path), 'utf8'), 'old' + path);
});

test('large file SHA-256 uses bounded reads and includes a short final chunk', t => {
  const cwd = mkdtempSync(join(tmpdir(), 'netba-hash-'));
  t.after(() => rmSync(cwd, {recursive: true, force: true}));
  const file = join(cwd, 'payload');
  const data = Buffer.alloc(4 * 1024 * 1024 + 17, 42);
  data[data.length - 1] = 77;
  writeFileSync(file, data);
  const probe = `
    import fs from 'node:fs';
    import {syncBuiltinESMExports} from 'node:module';
    const {readFileSync, readSync} = fs;
    let reads = 0, largest = 0;
    fs.readFileSync = (path, ...args) => {
      if (path === process.argv[1]) throw Error('whole-file read');
      return readFileSync(path, ...args);
    };
    fs.readSync = (fd, buffer, ...args) => {
      reads++;
      largest = Math.max(largest, buffer.byteLength);
      return readSync(fd, buffer, ...args);
    };
    syncBuiltinESMExports();
    const {sha} = await import(${JSON.stringify(new URL('../scripts/package.mjs', import.meta.url).href)});
    console.log(JSON.stringify({digest: sha(process.argv[1]), reads, largest}));
  `;
  const result = JSON.parse(execFileSync(process.execPath, ['--input-type=module', '-e', probe, file]));
  assert.ok(result.reads > 1 && result.largest <= 256 * 1024);
  assert.equal(result.digest, createHash('sha256').update(data).digest('hex'));
  writeFileSync(file, '');
  assert.equal(sha(file), createHash('sha256').digest('hex'));
});

test('macOS checks reuse only a successful, isolated executable from the exact archive',
    {skip: process.platform !== 'darwin'}, t => {
  const cwd = mkdtempSync(join(tmpdir(), 'netba-package-check-'));
  t.after(() => rmSync(cwd, {recursive: true, force: true}));
  const kit = join(cwd, 'kit-headless');
  const cache = join(cwd, '.kit-locks', 'kit-headless.checked');
  const cached = join(cache, bin);
  mkdirSync(join(cwd, 'scripts'));
  for (const script of ['check-package.mjs', 'package.mjs']) {
    copyFileSync(new URL('../scripts/' + script, import.meta.url), join(cwd, 'scripts', script));
  }
  mkdirSync(join(cwd, 'artifacts'));
  mkdirSync(join(kit, 'ui'), {recursive: true});
  const cli = join(kit, bin);
  writeFileSync(cli, `#!/bin/sh
set -e
test -z "$PATH"
test -f ui/runtime
case "$1" in
  doctor) echo '{"ok":true}' ;;
  new) /bin/mkdir -p demo/dist ;;
  build) echo '<html></html>' >demo/dist/index.html ;;
  check) test -z "$FAIL_CHECK" ;;
esac
`, {mode: 0o755});
  const info = {...manifest, binarySha256: sha(cli)};
  writeFileSync(join(kit, 'manifest.json'), JSON.stringify(info));
  const {filename, files} = layout(true, info);
  const file = join(cwd, 'artifacts', filename);
  const pack = value => {
    writeFileSync(join(kit, 'ui/runtime'), value);
    execFileSync('tar', ['-czf', file, '-C', kit, ...files], {env: {...process.env, COPYFILE_DISABLE: '1'}});
    writeFileSync(file + '.sha256', sha(file) + '  ' + filename);
  };
  const check = (status = 0, fail = '') => {
    const child = spawnSync(process.execPath, ['scripts/check-package.mjs', '--headless'],
      {cwd, env: {...process.env, FAIL_CHECK: fail}, encoding: 'utf8'});
    assert.equal(child.status, status, child.stderr);
    assert.ok(!readdirSync(cwd).some(name => name.startsWith('.kit-verify-')));
  };
  const inode = () => lstatSync(cached).ino;
  pack('first');
  check();
  const first = inode();
  assert.notEqual(first, lstatSync(cli).ino);
  check();
  assert.equal(inode(), first);
  writeFileSync(join(kit, 'ui/runtime'), 'wrong');
  check(1);
  assert.equal(inode(), first);
  pack('second');
  check();
  assert.notEqual(inode(), first);
  assert.deepEqual(readdirSync(cache).sort(), [bin, sha(file)].sort());
  writeFileSync(cached, Buffer.alloc(lstatSync(cli).size));
  check();
  assert.equal(sha(cached), info.binarySha256);
  chmodSync(cached, 0o600);
  check();
  const alias = join(cwd, 'alias');
  linkSync(cached, alias);
  check();
  assert.notEqual(inode(), lstatSync(alias).ino);
  check(1, 'reject');
  assert.equal(lstatSync(cache, {throwIfNoEntry: false}), undefined);
});
