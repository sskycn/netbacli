// Install a packed kit in a fresh location and exercise it without PATH.
import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import {bin, directory, extract, layout, readJson, withPackageLock} from './package.mjs';
import {fileURLToPath} from 'node:url';
import {mkdtempSync, readFileSync, rmSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join, resolve} from 'node:path';

process.chdir(fileURLToPath(new URL('../', import.meta.url)));
const flags = process.argv.slice(2);
if (flags.length > 1 || flags.some(flag => !['--headless', '--studio'].includes(flag))) {
  throw Error('Usage: node scripts/check-package.mjs [--headless | --studio]');
}
const headless = flags.includes('--headless');
const cwd = mkdtempSync(join(tmpdir(),'netba-install-'));
try {
  withPackageLock(headless, () => {
    const out = directory(headless);
    const kit = readJson(join(out, 'manifest.json'));
    if (flags.includes('--studio')) assert.equal(kit.studio, true);
    const file = resolve('artifacts', layout(headless, kit).filename);
    extract(file, headless, kit, out, cwd);
  });
  const cli = join(cwd, bin);
  const run = (...args) => execFileSync(cli,args,{cwd,env:{...process.env,PATH:''},encoding:'utf8'});
  assert.equal(JSON.parse(run('doctor','--json')).ok,true);
  run('new','demo');
  const config = join('demo','netbaui.config.json');
  run('build','--config',config);
  run('check','--deep','--config',config);
  assert.match(readFileSync(join(cwd,'demo','dist','index.html'),'utf8'),/<html/i);
} finally {
  rmSync(cwd,{force:true,recursive:true});
}
