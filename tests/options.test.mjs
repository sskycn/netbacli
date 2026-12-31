import assert from 'node:assert/strict';
import {test} from 'node:test';
import {mkdtempSync,rmSync,readFileSync,readdirSync} from 'node:fs';
import {createHash} from 'node:crypto';
import {basename,join,resolve} from 'node:path';
import {tmpdir} from 'node:os';
import {execFileSync,spawnSync} from 'node:child_process';

const kit=resolve(process.env.NETBA_KIT || 'kit');
const binary=join(kit,process.platform==='win32'?'netba.exe':'netba');
const ui=join(kit,'ui');

test('the launcher rejects duplicate aliases, conflicting switches and empty values before any writes',t=>{
  const cwd=mkdtempSync(join(tmpdir(),'studio-cli-'));
  t.after(()=>rmSync(cwd,{recursive:true,force:true}));
  const run=(...args)=>spawnSync(binary,['studio',...args],{cwd,encoding:'utf8',env:{...process.env,PATH:''},timeout:15000});
  assert.equal(run('init').status,0);
  const snapshot=()=>readdirSync(cwd,{recursive:true,withFileTypes:true}).filter(f=>f.isFile())
    .map(f=>[f.name,readFileSync(join(f.parentPath,f.name))]);
  const before=snapshot();
  for(const args of [
    ['build','--out-dir=dist','-o','index.html'],['build','--strict','--no-strict'],['build','--manifest','--manifest'],
    ['build','-o','a.html','--output=b.html'],['build','--out-dir='],
    ['check','--config=a','--config=b'],['test','--max-compress','--no-max-compress'],
    ['check','--deep','--deep'],['content','--write','--write'],
    ['upgrade','--check','--write','--expect=x'],['upgrade','--expect='],
    ['--ui-root',ui,'build','--ui-root='+ui],['publish','--json']
  ]){
    const result=run(...args,'--json');
    assert.equal(result.status,1,args.join(' '));
    assert.equal(JSON.parse(result.stdout).error.code,'NB5002',args.join(' '));
    assert.match(result.stderr,/NB5002/);
    assert.deepEqual(snapshot(),before);
  }
  const api=run('--ui-root',ui,'openapi','--ui-root',ui,'--list','--json');
  assert.equal(api.status,1);
  const report=JSON.parse(api.stdout);
  assert.equal(report.status,'blocked');
  assert.equal(report.diagnostics[0].code,'NB8002');
  assert.deepEqual(snapshot(),before);
});

test('a kit includes one CLI and the matching Node bridge',t=>{
  const manifest=JSON.parse(readFileSync(join(kit,'manifest.json')));
  assert.deepEqual(readdirSync(kit).sort(),['manifest.json',basename(binary),'ui',...manifest.studio?['netba-studio-host'+(process.platform==='win32'?'.exe':'')]:[]].sort());
  assert.equal(createHash('sha256').update(readFileSync(binary)).digest('hex'),manifest.binarySha256);
  const cwd=mkdtempSync(join(tmpdir(),'netba-kit-'));
  t.after(()=>rmSync(cwd,{recursive:true,force:true}));
  const run=(...args)=>execFileSync(binary,args,{cwd,encoding:'utf8',env:{...process.env,PATH:''}}).trim();
  assert.equal(run('--version'),manifest.version);
  assert.equal(run('ui','--version'),manifest.ui);
  assert.equal(run('__node_api'),'1@'+manifest.ui);
  for(const template of ['shell','admin']){
    run('ui','init',template,'--template',template);
    const guide=readFileSync(join(cwd,template,'APP-SHELL.md'),'utf8');
    assert.match(guide,/netba ui build/);
    assert.match(guide,/netba studio dev/);
    assert.doesNotMatch(guide,/pnpm exec netbaui|netbaui-rs/);
    run('studio','build','--config',template+'/netbaui.config.json');
  }
});
