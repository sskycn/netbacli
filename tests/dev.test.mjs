// Exercise the packaged CLI and real compiler / package manager processes.
import assert from 'node:assert/strict';
import {spawn, spawnSync} from 'node:child_process';
import {once} from 'node:events';
import {mkdtempSync, mkdirSync, readFileSync, renameSync, rmSync, writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join, resolve} from 'node:path';
import {test} from 'node:test';
import {setTimeout as delay} from 'node:timers/promises';

const bin = resolve(process.env.NETBA_KIT || 'kit', process.platform === 'win32' ? 'netba.exe' : 'netba');
const alive = pid => {
  try { process.kill(pid, 0); return true; } catch { return false; }
};

async function session(files, inspect, options = []) {
  const cwd = mkdtempSync(join(tmpdir(), 'netba-dev-test-'));
  const write = (file, body) => writeFileSync(join(cwd, file), body);
  for (const [name, body] of Object.entries(files)) {
    mkdirSync(join(cwd, name, '..'), {recursive:true});
    write(name, body);
  }
  const proc = spawn(bin, ['dev', '--project', cwd, '--json', ...options], {
    env:{...process.env, NETBA_CACHE_TOKEN:'not-for-the-app', CARGO_NET_OFFLINE:'true', GOWORK:'off'}
  });
  const exit = once(proc, 'exit');
  let stdout = '', stderr = '';
  proc.stdout.on('data', data => {stdout += data;});
  proc.stderr.on('data', data => {stderr += data;});
  const events = () => stdout.split('\n').slice(0, -1).map(line => JSON.parse(line));
  const wait = async fn => {
    const deadline = Date.now() + 90000;
    do {
      const found = fn(events());
      if (found) return found;
      await delay(40);
    } while (proc.exitCode === null && Date.now() < deadline);
    throw Error('Waiting for ' + fn + '\n' + stdout + '\n' + stderr);
  };
  const read = file => {
    try {return readFileSync(join(cwd,file),'utf8');} catch {return '';}
  };
  try {
    await inspect({cwd, write, read, wait, events, exit});
  } finally {
    proc.kill('SIGTERM');
    const timer = setTimeout(() => proc.kill('SIGKILL'), 5000);
    const [status] = await exit;
    clearTimeout(timer);
    rmSync(cwd, {recursive:true, force:true, maxRetries:5});
    if (process.platform !== 'win32') assert.equal(status, 0, stdout + stderr);
  }
}

test('JS entry merges saves, filters outputs, restarts and exits with the supervisor', async () => {
  const source = "const fs=require('node:fs'); console.log('app log'); fs.writeFileSync('pid',String(process.pid));setInterval(()=>{},1000)";
  let last;
  await session({'package.json':'{}','index.js':source,'dist/ignored.js':'', 'netba.json':'{"dev":{"ignore":["skip.js"],"watch":["extra.txt"]}}'},
    async ({write,wait,events,read}) => {
      await wait(() => Number(read('pid')));
      await delay(500);
      const first = Number(read('pid'));
      const before = events().length;
      write('dist/ignored.js','ignored');
      write('skip.js','ignored');
      await delay(450);
      assert.equal(events().length, before);
      for (let i=0;i<5;i++) write('index.js',source + '; // ' + i);
      last = await wait(() => Number(read('pid')) !== first && Number(read('pid')));
      assert.ok(!alive(first));
      await delay(450);
      assert.equal(events().slice(before).filter(e=>e.event==='restarted').length,1);
      write('extra.txt','edited');
      last = await wait(() => Number(read('pid')) !== last && Number(read('pid')));
    });
  for (let i=0;i<40 && alive(last);i++) await delay(50);
  assert.ok(!alive(last));
});

test('TS dev script without build runs through the package manager and cleans up its child', async () => {
  const manager = process.platform !== 'win32' && spawnSync('npm',['--version']).error?.code==='ENOENT' ? 'pnpm' : 'npm';
  const body = "const fs=require('node:fs'); const port:string = process.env.PORT; if(process.env.NETBA_CACHE_TOKEN || port!=='8099' || process.env.NETBA_DEV!=='1')process.exit(9); fs.writeFileSync('pid',String(process.pid));setInterval(()=>{},1000)";
  let child;
  await session({'package.json':'{"scripts":{"dev":"node app.cts"}}','netba.json':JSON.stringify({node:{packageManager:manager}}),'tsconfig.json':'{}','app.cts':body, 'src/view.ts':'export {}'},
    async ({cwd,write,wait,read}) => {
      const first = await wait(() => Number(read('pid')));
      write('src/temp','export const n = 2');
      renameSync(join(cwd,'src/temp'),join(cwd,'src/view.ts'));
      child = await wait(() => Number(read('pid')) !== first && Number(read('pid')));
      assert.ok(!alive(first));
      await wait(list=>list.some(e=>e.type==='ts' && e.event==='restarted'));
    },['--port=8099']);
  for (let i=0;i<60 && alive(child);i++) await delay(50);
  assert.ok(!alive(child));
});

test('no-watch propagates natural process exit and keeps stdout structured', async () => {
  await session({'package.json':'{}','server.js':"console.log('child');"},
    async ({exit,events}) => {
      assert.equal((await exit)[0],0);
      assert.deepEqual(events().map(e=>e.event),['started','running','exited','stopped']);
    },['--no-watch']);
});

const rust = value => 'fn main(){std::fs::write("version","'+value+'").unwrap(); loop{std::thread::park()}}';
const go = value => 'package main\nimport ("os";"time")\nfunc main(){os.WriteFile("version",[]byte("'+value+'"),0600);time.Sleep(time.Hour)}';
for (const [tool,manifest,entry,source] of [
  ['cargo',{'Cargo.toml':'[package]\nname="example"\nversion="1.0.0"\nedition="2021"\n'},'src/main.rs',rust],
  ['go',{'go.mod':'module example.org/demo\ngo 1.21\n'},'main.go',go]
]) {
  test(tool+' compile failure preserves the old service until the next successful edit',
    {skip: spawnSync(tool,['version']).error?.code==='ENOENT'}, async () => {
      await session({...manifest,[entry]:source('one')}, async ({read,write,wait}) => {
        await wait(()=>read('version')==='one');
        write(entry,'invalid source');
        const error=await wait(list=>list.find(e=>e.event==='error'));
        assert.ok(alive(error.previousPid));
        write(entry,source('two'));
        await wait(()=>read('version')==='two');
        assert.ok(!alive(error.previousPid));
        await wait(list=>list.some(e=>e.event==='restarted'));
      });
    });
}
