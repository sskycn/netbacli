import assert from 'node:assert/strict';
import {execFileSync, spawnSync} from 'node:child_process';
import {mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync} from 'node:fs';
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
      if (fault === 'interrupt') process.exit(32);
      if (fault === 'fail') throwOnce();
    }
    if (fault === 'undo' && from.endsWith('.tar.gz') && to.includes('.pending')) process.exit(33);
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
  if (fault !== 'recover' && fault !== 'undo') publish('next', false, ${JSON.stringify(manifest)}, true);
`;

for (const fault of ['fail', 'interrupt', 'fresh', 'success']) {
  test('kit and archive pair stay together on ' + fault, t => {
    const cwd = mkdtempSync(join(tmpdir(), 'netba-pack-'));
    t.after(() => rmSync(cwd, {recursive: true, force: true}));
    const file = join('artifacts', layout(false, manifest).filename);
    const paths = [join('kit', bin), file, file + '.sha256'];
    for (const sub of fault === 'fresh' ? ['next'] : ['', 'next']) {
      mkdirSync(join(cwd, sub, 'kit'), {recursive: true});
      mkdirSync(join(cwd, sub, 'artifacts'));
      writeFileSync(join(cwd, sub, 'kit', 'manifest.json'), JSON.stringify(manifest));
      for (const path of paths) writeFileSync(join(cwd, sub, path), (sub || 'old') + path);
    }
    const run = (stage, code) => {
      const result = spawnSync(process.execPath, ['--input-type=module', '-e', child, stage], {cwd, encoding: 'utf8'});
      assert.equal(result.status, code, result.stderr);
      if (stage === 'fail') assert.match(result.stderr, /simulated checksum failure/);
    };
    if (fault === 'fresh') {
      run('interrupt', 32);
      run('recover', 0);
      assert.deepEqual(readdirSync(cwd), ['artifacts']);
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
    assert.deepEqual(readdirSync(cwd).sort(), ['artifacts', 'kit']);
  });
}
