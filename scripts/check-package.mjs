// Install a packed kit in a fresh location and exercise it without PATH.
import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import {bin, directory, extract, layout, readJson, sha, withPackageLock} from './package.mjs';
import {fileURLToPath} from 'node:url';
import {lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, renameSync, rmSync, writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join, resolve} from 'node:path';

process.chdir(fileURLToPath(new URL('../', import.meta.url)));
const flags = process.argv.slice(2);
if (flags.length > 1 || flags.some(flag => !['--headless', '--studio'].includes(flag))) {
  throw Error('Usage: node scripts/check-package.mjs [--headless | --studio]');
}
const headless = flags.includes('--headless');
const out = directory(headless);
const cache = process.platform === 'darwin' && resolve('.kit-locks', out + '.checked');
const work = mkdtempSync(cache ? resolve('.kit-verify-') : join(tmpdir(), 'netba-install-'));
const fresh = join(work, 'fresh');

// On macOS the first launch of a newly extracted executable can dominate
// the check. Claim one previously tested executable by directory rename.
// Never share a writable inode with a live kit or another running check.
function installation(kit, digest, files) {
  if (!cache) return fresh;
  const dir = lstatSync(cache, {throwIfNoEntry: false});
  if (!dir?.isDirectory() || dir.uid !== process.getuid() || (dir.mode & 0o077)) return fresh;
  const entries = readdirSync(cache);
  const marker = entries.find(name => /^[a-f0-9]{64}$/.test(name));
  if (entries.length !== 2 || !entries.includes(bin) || !marker) return fresh;
  // Leave unknown entries alone, including directories under either name.
  if (!lstatSync(join(cache, marker)).isFile() || !lstatSync(join(cache, bin)).isFile()) return fresh;
  const active = join(work, 'active');
  renameSync(cache, active);
  const candidate = join(active, bin);
  const old = lstatSync(candidate);
  const input = lstatSync(join(fresh, bin));
  if (marker !== digest || !old.isFile() || old.nlink !== 1 ||
      old.uid !== input.uid || old.gid !== input.gid || old.mode !== input.mode ||
      old.size !== input.size || sha(candidate) !== kit.binarySha256) return fresh;
  rmSync(join(active, marker));
  for (const name of files) {
    if (name !== bin) renameSync(join(fresh, name), join(active, name));
  }
  return active;
}

try {
  mkdirSync(fresh, {mode: 0o700});
  const {cwd, digest, files} = withPackageLock(headless, () => {
    const kit = readJson(join(out, 'manifest.json'));
    if (flags.includes('--studio')) assert.equal(kit.studio, true);
    const {filename, files} = layout(headless, kit);
    const digest = extract(resolve('artifacts', filename), headless, kit, out, fresh);
    return {cwd: installation(kit, digest, files), digest, files};
  });
  const cli = join(cwd, bin);
  const run = (...args) => execFileSync(cli,args,{cwd,env:{...process.env,PATH:''},encoding:'utf8'});
  assert.equal(JSON.parse(run('doctor','--json')).ok,true);
  run('new','demo');
  const config = join('demo','netbaui.config.json');
  run('build','--config',config);
  run('check','--deep','--config',config);
  assert.match(readFileSync(join(cwd,'demo','dist','index.html'),'utf8'),/<html/i);
  if (cache && !lstatSync(cache, {throwIfNoEntry: false})) {
    for (const name of [...files, 'demo']) {
      if (name !== bin) rmSync(join(cwd, name), {recursive: true});
    }
    writeFileSync(join(cwd, digest), '', {flag: 'wx'});
    try {
      renameSync(cwd, cache);
    } catch (error) {
      // A concurrent check may already have filled this slot.
      if (!['ENOTEMPTY', 'EEXIST'].includes(error.code)) throw error;
    }
  }
} finally {
  rmSync(work,{force:true,recursive:true});
}
