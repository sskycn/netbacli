// Install a packed kit in a fresh location and exercise it without PATH.
import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import {createHash} from 'node:crypto';
import {mkdtempSync, readFileSync, rmSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join, resolve} from 'node:path';

const kit = JSON.parse(readFileSync('kit/manifest.json'));
const filename = ['netba',kit.version,kit.platform,kit.arch,...kit.studio?['studio']:[]].join('-')+'.tar.gz';
const file = resolve('artifacts',filename);
const sha = path => createHash('sha256').update(readFileSync(path)).digest('hex');
assert.equal(readFileSync(file+'.sha256','utf8').trim(),sha(file)+'  '+filename);
const cwd = mkdtempSync(join(tmpdir(),'netba-install-'));
try {
  execFileSync('tar',['-xzf',file,'-C',cwd]);
  const cli = join(cwd,process.platform==='win32'?'netba.exe':'netba');
  assert.equal(sha(cli),kit.binarySha256);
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
