// Exercise the packaged CLI and real compiler / package manager processes.
import {createServer} from 'node:net';
import {get} from 'node:http';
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

async function session(files, inspect, options = [], expectedStatus = 0) {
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
      if (proc.exitCode !== null) break;
      await delay(40);
    } while (Date.now() < deadline);
    throw Error('Waiting for ' + fn + '\n' + stdout + '\n' + stderr);
  };
  const read = file => {
    try {return readFileSync(join(cwd,file),'utf8');} catch {return '';}
  };
  try {
    await inspect({cwd, write, read, wait, events, exit});
    if (expectedStatus) {
      const timer=setTimeout(()=>proc.kill('SIGKILL'),5000);
      await exit;
      clearTimeout(timer);
    }
  } finally {
    proc.kill('SIGTERM');
    const timer = setTimeout(() => proc.kill('SIGKILL'), 5000);
    const [status] = await exit;
    clearTimeout(timer);
    rmSync(cwd, {recursive:true, force:true, maxRetries:5});
    if (expectedStatus || process.platform !== 'win32') assert.equal(status, expectedStatus, stdout + stderr);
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

async function listen(port) {
  const server = createServer().listen(port, '127.0.0.1');
  await once(server, 'listening');
  return server;
}

async function ports() {
  const servers = await Promise.all([0,0,0].map(listen));
  const values = servers.map(server=>server.address().port);
  await Promise.all(servers.map(server=>new Promise(resolve=>server.close(resolve))));
  return values;
}

const service = `
const {createServer}=require('node:http');
const {createHash}=require('node:crypto');
const {NETBA_PORT,NETBA_HOST,NETBA_PROJECT}=process.env;
const app=createServer((req,res)=>{
  if(req.url==='/stream'){
    res.writeHead(200,{'Content-Type':'text/event-stream'});
    res.write('data: live\\n\\n');
    return;
  }
  if(req.method==='POST'){
    res.setHeader('set-cookie',['one=1','two=2']);
    res.writeHead(201);
    return req.pipe(res);
  }
  res.end(JSON.stringify({name:NETBA_PROJECT,url:req.url,host:req.headers.host,forwarded:req.headers['x-forwarded-for']}));
});
app.on('upgrade',(req,socket)=>{
  const accept=createHash('sha1').update(req.headers['sec-websocket-key']+'258EAFA5-E914-47DA-95CA-C5AB0DC85B11').digest('base64');
  const header=['HTTP/1.1 101 Switching Protocols','Upgrade: websocket','Connection: Upgrade',
    'Sec-WebSocket-Accept: '+accept,'Sec-WebSocket-Protocol: '+req.headers['sec-websocket-protocol'],'',''].join('\\r\\n');
  const frame = s => Buffer.concat([Buffer.from([129,Buffer.byteLength(s)]),Buffer.from(s)]);
  socket.write(Buffer.concat([Buffer.from(header),frame(NETBA_PROJECT+req.url)]));
  let input=Buffer.alloc(0);
  socket.on('data',chunk=>{
    input=Buffer.concat([input,chunk]);
    if(input.length<6)return;
    const len=input[1]&127;
    if(input.length<len+6)return;
    if((input[0]&15)===8)return socket.end(Buffer.from([136,0]));
    const text=Buffer.from(input.subarray(6,6+len));
    for(let i=0;i<len;i++)text[i]^=input[2+i%4];
    input=input.subarray(6+len);
    socket.write(frame('echo:'+text.toString()));
  });
});
app.listen(Number(NETBA_PORT),NETBA_HOST,()=>require('node:fs').writeFileSync('pid',String(process.pid)));
`;

function projects([port,web,api]) {
  return {
    'netba.json': JSON.stringify({
      dev:{port,proxy:{'/':'web','/api':{target:'api',stripPrefix:true},'/socket':'api','/http':{target:'web',websocket:false}}},
      projects:[{name:'web',path:'web',dev:{role:'frontend',port:web}},
                {name:'api',path:'api',dev:{role:'backend',port:api}}]
    }),
    'web/package.json':'{}','web/index.js':service,
    'api/package.json':'{}','api/index.js':service
  };
}

async function socketCheck(url,protocol,expected) {
  const ws=new WebSocket(url,protocol);
  const messages=[];
  ws.onmessage=e=>messages.push(e.data);
  const until=async count=>{
    for(let i=0;i<150 && messages.length<count;i++)await delay(20);
    assert.equal(messages.length,count);
  };
  try {
    await until(1);
    assert.equal(ws.protocol,protocol);
    assert.equal(messages[0],expected);
    ws.send('update');
    await until(2);
    assert.equal(messages[1],'echo:update');
  } finally {ws.close();}
}

test('workspace gateway streams HTTP and SSE, upgrades WebSocket and HMR, and follows independent restarts', async () => {
  const values=await ports();
  const base='http://127.0.0.1:'+values[0];
  const ws=base.replace('http:', 'ws:');
  await session(projects(values),async ({wait,write,read})=>{
    await wait(list=>list.find(e=>e.event==='gateway' && e.url===base+'/'));
    await wait(()=>read('web/pid') && read('api/pid'));
    const first=read('api/pid'),web=read('web/pid');
    assert.equal((await (await fetch(base+'/apix')).json()).name,'web');
    const api=await (await fetch(base+'/api/users?x=%2F',{headers:{'x-forwarded-for':'spoofed'}})).json();
    assert.deepEqual(api,{url:'/users?x=%2F',name:'api',host:'127.0.0.1:'+values[0],forwarded:'127.0.0.1'});
    const data=Buffer.alloc(1024*1024+33,245);
    const response=await fetch(base+'/api',{method:'POST',body:data});
    assert.equal(response.status,201);
    assert.deepEqual(response.headers.getSetCookie(),['one=1','two=2']);
    assert.deepEqual(Buffer.from(await response.arrayBuffer()),data);
    const stream=await fetch(base+'/api/stream',{signal:AbortSignal.timeout(4000)});
    const reader=stream.body.getReader();
    assert.equal(new TextDecoder().decode((await reader.read()).value),'data: live\n\n');
    await reader.cancel();
    await socketCheck(ws+'/?token=test','vite-hmr','web/?token=test');
    await socketCheck(ws+'/socket','chat','api/socket');
    const disabled = get(base+'/http', {headers:{connection:'Upgrade',upgrade:'websocket'}});
    const [rejected] = await once(disabled, 'response', {signal:AbortSignal.timeout(4000)});
    assert.equal(rejected.statusCode,400);
    rejected.resume();
    write('api/index.js',service+'\n// change');
    await wait(()=>read('api/pid') && read('api/pid')!==first);
    assert.equal(read('web/pid'),web);
    assert.equal((await (await fetch(base+'/api')).json()).name,'api');
  });
  for(const port of values)(await listen(port)).close();
});

test('excluded API route stays unavailable instead of falling through to frontend', async () => {
  const values=await ports();
  await session(projects(values),async ({wait,read})=>{
    const gateway=await wait(list=>list.find(e=>e.event==='gateway'));
    await wait(()=>read('web/pid'));
    assert.equal((await fetch(gateway.url+'api/test')).status,503);
    assert.equal(read('api/pid'),'');
  },['--frontend']);
});

test('NetbaUI workspace preview and live reload use the same origin as the API', async () => {
  const values=await ports();
  const files=projects(values);
  delete files['web/index.js'];
  delete files['web/package.json'];
  const config=JSON.parse(files['netba.json']);
  config.projects[1].dev.dependsOn=['web'];
  files['netba.json']=JSON.stringify(config);
  files['web/netbaui.config.json']='{}';
  files['web/src/pages/index.html']='<p>Before</p>';
  await session(files,async ({wait,read,write,events})=>{
    const {url}=await wait(list=>list.find(e=>e.event==='gateway'));
    await wait(list=>list.some(e=>e.event==='built' && e.project==='web') && read('api/pid'));
    const built=events().findIndex(e=>e.project==='web' && e.event==='built');
    const ready=events().findIndex(e=>e.project==='web' && e.event==='ready');
    assert.ok(built>=0 && built<ready && ready<events().findIndex(e=>e.project==='api' && e.event==='started'));
    const html=await (await fetch(url)).text();
    const reload=html.match(/src="([^"]*_netbaui\/reload.js[^"]*)"/);
    assert.ok(reload,html);
    assert.equal((await fetch(new URL(reload[1],url))).status,200);
    write('web/src/pages/index.html','<p>Changed</p>');
    await wait(list=>list.filter(e=>e.event==='built' && e.project==='web').length>=2);
    assert.match(await (await fetch(url)).text(),/Changed/);
    assert.equal((await (await fetch(url+'api')).json()).name,'api');
  },['--reload']);
});

test('a busy member port aborts the workspace before any scripts run', async () => {
  const cwd=mkdtempSync(join(tmpdir(),'netba-busy-'));
  const values=await ports();
  const server=await listen(values[2]);
  try {
    for(const [name,body] of Object.entries(projects(values))){
      mkdirSync(join(cwd,name,'..'),{recursive:true});
      writeFileSync(join(cwd,name),body);
    }
    const result=spawnSync(bin,['dev','--json'],{cwd,encoding:'utf8',timeout:6000});
    assert.equal(result.status,1,result.stdout+result.stderr);
    assert.match(result.stdout,/api cannot bind/);
    assert.doesNotMatch(result.stdout,/"event":"started"/);
  }finally{
    server.close();
    rmSync(cwd,{recursive:true,force:true,maxRetries:5});
  }
});

// A listening socket alone must not unblock HTTP dependents. Coordinate
// transitions through marker files rather than assuming a startup speed.
const checkedService = `
const fs=require('node:fs');
const generation=fs.existsSync('pid')?2:1;
require('node:http').createServer((req,res)=>{
  if(req.url==='/ready'){
    fs.writeFileSync('probe','yes');
    if(fs.existsSync('hang')) return;
    const healthy=generation===2 || fs.existsSync('healthy') && !fs.existsSync('fail');
    res.writeHead(healthy?204:503);
    return res.end();
  }
  res.end('api'+generation);
}).listen(Number(process.env.PORT),process.env.HOST,()=>fs.writeFileSync('pid',String(process.pid)));
`;

function dependentProjects(values) {
  const files=projects(values);
  const config=JSON.parse(files['netba.json']);
  config.projects[0].dev.dependsOn=['api'];
  Object.assign(config.projects[1].dev,{
    health:{type:'http',path:'/ready',intervalMs:80,timeoutMs:500,failures:2},
    readyTimeoutMs:15000,restart:{maxRetries:2,delayMs:100}
  });
  files['netba.json']=JSON.stringify(config);
  files['api/index.js']=checkedService;
  return files;
}

test('HTTP readiness gates dependents and routes, failed checks restart only the API', async () => {
  const values=await ports();
  const base='http://127.0.0.1:'+values[0];
  const files=dependentProjects(values);
  const config=JSON.parse(files['netba.json']);
  config.projects.push({name:'worker',path:'worker',dev:{role:'worker'}});
  files['netba.json']=JSON.stringify(config);
  files['worker/package.json']='{}';
  files['worker/index.js']="require('node:fs').writeFileSync('pid',String(process.pid));setInterval(()=>{},1000)";
  await session(files,async ({wait,write,read,events})=>{
    await wait(()=>read('api/probe') && read('worker/pid'));
    assert.equal(read('web/pid'),'');
    assert.equal((await fetch(base+'/api')).status,503);
    assert.equal((await fetch(base)).status,503);
    const api=read('api/pid'), worker=read('worker/pid');
    write('api/healthy','yes');
    await wait(list=>list.some(e=>e.event==='workspaceReady' && e.count===3));
    const web=read('web/pid');
    assert.ok(web);
    const index=(project,event)=>events().findIndex(e=>e.project===project && e.event===event);
    assert.ok(index('api','ready')>=0 && index('api','ready')<index('web','started'));
    assert.equal(await (await fetch(base+'/api')).text(),'api1');
    write('api/fail','yes');
    await wait(list=>list.some(e=>e.project==='api' && e.event==='ready' && e.generation===2));
    const retry=events().find(e=>e.event==='retrying');
    assert.equal(retry.attempt,1);
    assert.match(retry.message,/2 consecutive health failures: HTTP 503/);
    assert.notEqual(read('api/pid'),api);
    assert.equal(await (await fetch(base+'/api')).text(),'api2');
    assert.equal(read('web/pid'),web);
    assert.equal(read('worker/pid'),worker);
    assert.equal(events().filter(e=>e.event==='workspaceReady').length,1);
  },['--wait']);
});

test('implicit TCP checks and crash recovery work with no gateway or watcher', async () => {
  const values=await ports();
  const files=dependentProjects(values);
  const config=JSON.parse(files['netba.json']);
  delete config.projects[1].dev.health;
  files['netba.json']=JSON.stringify(config);
  files['api/index.js']=`
const fs=require('node:fs');
if(!fs.existsSync('crashed')){fs.writeFileSync('crashed','yes');process.exit(7);}
const timer=setInterval(()=>{
  if(!fs.existsSync('listen'))return;
  clearInterval(timer);
  require('node:net').createServer(socket=>socket.end()).listen(Number(process.env.PORT),process.env.HOST);
},25);`;
  await session(files,async ({wait,read,write,events})=>{
    await wait(list=>list.some(e=>e.event==='restarted'));
    assert.equal(read('web/pid'),'');
    assert.equal(events().find(e=>e.event==='exited').code,7);
    write('api/listen','yes');
    await wait(()=>read('web/pid'));
    assert.ok(events().some(e=>e.project==='api' && e.event==='ready' && e.generation===2));
    assert.equal(events().filter(e=>e.event==='retrying').length,1);
  },['--only','web','--no-gateway','--no-watch']);
});

test('readiness timeout cancels blocked projects and ignores an unresponsive HTTP server', async () => {
  const files=dependentProjects(await ports());
  const config=JSON.parse(files['netba.json']);
  config.projects[1].dev.health.timeoutMs=30000;
  files['netba.json']=JSON.stringify(config);
  files['api/hang']='yes';
  await session(files,async ({wait,events,read})=>{
    await wait(list=>list.some(e=>e.event==='failed'));
    const failed=events().find(e=>e.event==='failed');
    assert.match(failed.message,/Readiness timeout/);
    assert.equal(failed.attempts,0);
    assert.equal(read('web/pid'),'');
    assert.ok(!events().some(e=>e.event==='retrying'));
  },['--no-restart','--ready-timeout','1500'],1);
});

test('single application exits with failure after bounded exponential retries', async () => {
  await session({
    'package.json':'{}','index.js':'process.exit(11)',
    'netba.json':JSON.stringify({dev:{restart:{maxRetries:2,delayMs:50}}})
  },async({wait,events})=>{
    await wait(list=>list.some(e=>e.event==='failed'));
    assert.deepEqual(events().filter(e=>e.event==='retrying').map(e=>e.delayMs),[50,100]);
    assert.equal(events().filter(e=>e.event==='exited').length,3);
  },['--no-watch'],1);
});

test('stopping cancels a pending probe and a dependent waiting for it', async () => {
  const files=dependentProjects(await ports());
  const config=JSON.parse(files['netba.json']);
  config.projects[1].dev.health.timeoutMs=30000;
  files['netba.json']=JSON.stringify(config);
  files['api/hang']='yes';
  await session(files,async ({wait,read})=>{
    await wait(()=>read('api/probe'));
    assert.equal(read('web/pid'),'');
  });
});

test('native crash retries reuse the staged executable without recompiling',
  {skip: spawnSync('go',['version']).error?.code==='ENOENT'}, async () => {
    const source = `package main
import ("os"; "time")
func main(){
  if _,err:=os.Stat("first"); err!=nil {
    os.WriteFile("first",[]byte("done"),0600)
    os.Exit(2)
  }
  os.WriteFile("resumed",[]byte("yes"),0600)
  time.Sleep(time.Hour)
}`;
    await session({'go.mod':'module example.org/retry\ngo 1.21\n','main.go':source,
      'netba.json':'{"dev":{"restart":{"delayMs":50}}}'},async({wait,read,events})=>{
      await wait(()=>read('resumed')==='yes');
      assert.equal(events().filter(e=>e.event==='building').length,1);
      assert.ok(events().some(e=>e.event==='restarted' && e.generation===2));
    });
  });
