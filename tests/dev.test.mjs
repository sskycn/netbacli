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
    try {
      await inspect({cwd, write, read, wait, events, exit});
    } catch (error) {
      throw new Error('Development session events:\n'+stdout.slice(-2400)+'\n'+stderr.slice(-1200),{cause:error});
    }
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

async function background(files, inspect, polls=120) {
  const tmp = mkdtempSync(join(tmpdir(), 'netba-background-'));
  const cwd = join(tmp,'project');
  const env = {...process.env,NETBA_HOME:join(tmp,'home'),CARGO_NET_OFFLINE:'true'};
  const write = (file,body)=>writeFileSync(join(cwd,file),body);
  for (const [path,body] of Object.entries(files)) {
    mkdirSync(join(cwd,path,'..'),{recursive:true});
    write(path,body);
  }
  const invoke = (args,ok=true) => {
    const result = spawnSync(bin,['dev',...args,'--json'],{cwd,env,encoding:'utf8',timeout:20000});
    assert.equal(result.status,ok?0:1,JSON.stringify(args)+' '+result.stdout.slice(-500)+' '+result.stderr+result.error);
    return result.stdout.trim().split('\n').filter(Boolean).map(line=>JSON.parse(line));
  };
  const run = (...args)=>invoke(args)[0];
  const wait = async (match,...args)=>{
    for(let i=0;i<polls;i++){
      const snapshot=run('status',...args);
      if(match(snapshot))return snapshot;
      await delay(70);
    }
    throw Error(JSON.stringify(run('status',...args)));
  };
  try {
    await inspect({run,wait,invoke,cwd,env,write});
  } finally {
    for(const item of run('list')) run('stop','--session',item.id);
    rmSync(tmp,{recursive:true,force:true,maxRetries:10});
  }
}

test('background workspace aggregates streams and controls a service without restarting siblings',async()=>{
  const values=await ports();
  const files=projects(values);
  const config=JSON.parse(files['netba.json']);
  config.projects[0].dev.dependsOn=['api'];
  files['netba.json']=JSON.stringify(config);
  files['api/index.js']="console.log('api out');console.error('api err');\n"+service;
  await background(files,async({run,wait,invoke,write})=>{
    const s=run('-d','--wait');
    assert.ok(s.running && s.ready);
    const web=s.services.web.pid, api=s.services.api.pid;
    assert.equal(run('list')[0].id,s.id);
    assert.equal(run('status','api').services.api.pid,api);
    invoke(['--background'],false);
    invoke(['restart','missing'],false);
    const logs=invoke(['logs','api']);
    assert.ok(logs.every(r=>r.service==='api'));
    assert.ok(logs.some(r=>r.stream==='stdout' && r.message==='api out'));
    assert.ok(logs.some(r=>r.stream==='stderr' && r.message==='api err'));
    assert.equal(invoke(['logs','--tail','2']).length,2);
    assert.equal(invoke(['logs','--tail','0']).length,0);
    run('stop','api');
    assert.equal(run('status').services.api.state,'stopped');
    assert.equal((await fetch(s.gateway+'api')).status,503);
    write('api/index.js',service+'\n// while stopped');
    await delay(350);
    assert.equal(run('status').services.api.pid,null);
    run('start','api');
    const started=await wait(p=>p.services.api.ready && p.services.api.pid!==api);
    assert.equal(started.services.web.pid,web);
    assert.equal((await fetch(s.gateway+'api')).status,200);
    run('restart','api');
    const next=await wait(p=>p.services.api.ready && p.services.api.pid!==started.services.api.pid);
    assert.equal(next.services.web.pid,web);
    assert.equal(next.services.api.restarts,2);
    run('stop','api');
    run('stop','web');
    run('start','web');
    await wait(p=>p.ready && p.services.web.pid!==web);
    run('stop');
    assert.deepEqual(run('list'),[]);
    assert.equal(run('list','--all')[0].running,false);
    assert.ok(invoke(['logs','api']).some(r=>r.message==='api out'));
    invoke(['start','api'],false);
    for(const port of values)(await listen(port)).close();
  });
});

test('named background sessions support live status and log following across terminals',async()=>{
  const [a,b]=await ports();
  await background({'package.json':'{}','index.js':"console.log('boot');\n"+service,'netba.json':'{"name":"node"}'},
    async({run,invoke,cwd,env,wait})=>{
      const first=run('start','--session','one','--port',String(a),'--wait');
      const other=run('--background','--session','two','--port',String(b),'--wait');
      assert.notEqual(first.pid,other.pid);
      assert.equal(run('list').length,2);
      const stream=(...args)=>{
        const child=spawn(bin,['dev',...args,'--session','one','--json'],{cwd:join(cwd,'..'),env});
        const exit=once(child,'exit');
        let data='';
        child.stdout.on('data',chunk=>{data+=chunk;});
        return {child,exit,events:()=>data.split('\n').slice(0,-1).map(line=>JSON.parse(line))};
      };
      const status=stream('status','--watch');
      const logs=stream('logs','node','--follow');
      try{
        for(let i=0;i<100 && (!logs.events().length || !status.events().length);i++)await delay(50);
        run('stop','node','--session','one');
        for(let i=0;i<100 && !status.events().some(s=>s.services.node.state==='stopped');i++)await delay(50);
        assert.ok(status.events().some(s=>s.services.node.state==='stopped'));
        run('start','node','--session','one');
        await wait(s=>s.ready && s.services.node.pid!==first.services.node.pid,'--session','one');
        run('stop','--session','one');
        assert.equal(run('status','--session','two').services.node.pid,other.services.node.pid);
        for(let i=0;i<100 && (logs.child.exitCode===null || status.child.exitCode===null);i++)await delay(50);
        assert.equal(status.child.exitCode,0);
        assert.equal(logs.child.exitCode,0);
        assert.equal(logs.events().filter(e=>e.message==='boot').length,2);
        assert.equal(new Set(logs.events().map(e=>e.seq)).size,logs.events().length);
        assert.equal(status.events().at(-1).running,false);
        invoke(['--background','--check'],false);
        invoke(['status','--session','../one'],false);
        invoke(['logs','--session','two','--tail','xyz'],false);
      } finally {
        logs.child.kill();
        status.child.kill();
        await Promise.all([logs.exit,status.exit]);
      }
    });
});

test('background NetbaUI preview can stop and restart independently',async()=>{
  const values=await ports();
  const files=projects(values);
  delete files['web/index.js'];
  delete files['web/package.json'];
  files['web/netbaui.config.json']='{}';
  files['web/src/pages/index.html']='<p>Initial</p>';
  await background(files,async({run,wait,write})=>{
    const first=run('--background','--wait','--reload');
    assert.ok(first.services.web.preview);
    run('stop','web');
    assert.equal((await fetch(first.gateway)).status,503);
    write('web/src/pages/index.html','<p>Resumed</p>');
    run('start','web');
    const next=await wait(p=>p.services.web.ready);
    assert.equal(next.services.api.pid,first.services.api.pid);
    assert.match(await (await fetch(first.gateway)).text(),/Resumed/);
  });
});

test('background readiness failure returns an error and releases the session lock',async()=>{
  const [port]=await ports();
  await background({'package.json':'{}','index.js':'process.exit(3)','netba.json':'{"name":"example"}'},
    async({run,invoke,write})=>{
      invoke(['start','--wait','--port',String(port),'--no-restart'],false);
      assert.deepEqual(run('list'),[]);
      write('index.js',service);
      assert.ok(run('start','--wait','--port',String(port)).ready);
    });
});

test('background failure stays isolated and service controls survive invalid project edits',async()=>{
  const files=projects(await ports());
  await background(files,async({run,write,wait})=>{
    const s=run('-d','--wait','--no-restart');
    write('api/index.js','process.exit(5)');
    const failed=await wait(p=>p.services.api.state==='failed');
    assert.equal(failed.services.web.pid,s.services.web.pid);
    assert.equal((await fetch(s.gateway+'api')).status,503);
    write('netba.json','{');
    write('api/index.js',service);
    run('restart','api');
    const recovered=await wait(p=>p.ready);
    assert.ok(recovered.services.api.pid);
    assert.equal(recovered.services.web.pid,s.services.web.pid);
    run('stop');
  });
});

test('background Rust captures diagnostics without consuming the Cargo artifact stream',
  {skip:spawnSync('cargo',['version']).error?.code==='ENOENT'},async()=>{
    await background({
      'Cargo.toml':'[package]\nname="example"\nversion="1.0.0"\nedition="2021"\n',
      'src/main.rs':`fn main(){
        println!("from Rust");
        std::io::Write::flush(&mut std::io::stdout()).unwrap();
        let server=std::net::TcpListener::bind(format!("127.0.0.1:{}",std::env::var("PORT").unwrap())).unwrap();
        for stream in server.incoming() { drop(stream.unwrap()); }
      }`
    },async({run,wait,invoke,write})=>{
      const [port]=await ports();
      const s=run('-d','--wait','--port',String(port));
      write('src/main.rs','invalid');
      const failed=await wait(p=>p.services.example.lastError?.includes('Compilation failed'));
      const logs=invoke(['logs','example']);
      const events=logs.filter(r=>r.stream==='event').map(r=>r.message);
      assert.equal(failed.services.example.pid,s.services.example.pid,JSON.stringify(events));
      assert.equal(events.filter(m=>m==='building').length,2,JSON.stringify(events));
      assert.ok(logs.some(r=>r.stream==='stdout' && r.message==='from Rust'),JSON.stringify(logs.filter(r=>r.stream==='event')));
      assert.ok(logs.some(r=>r.stream==='stderr' && r.message.includes('error')));
      assert.ok(!logs.some(r=>r.message.includes('"reason":"compiler-artifact"')));
    });
  });

test('Linux inotify registers new directories and rebuilds only for source files', {skip:process.platform!=='linux'}, async()=>{
  const entry="require('node:fs').writeFileSync('pid',String(process.pid)); setInterval(()=>{},1000)";
  await session({'package.json':'{}','index.js':entry},async({cwd,read,wait,write,events})=>{
    await wait(()=>read('pid'));
    const first=read('pid');
    mkdirSync(join(cwd,'empty'));
    mkdirSync(join(cwd,'targetABC123'));
    await delay(400);
    renameSync(join(cwd,'targetABC123'),join(cwd,'target'));
    assert.equal(read('pid'),first,JSON.stringify(events()));
    mkdirSync(join(cwd,'target','pages'));
    write('target/pages/app.js','export const x=1');
    renameSync(join(cwd,'target','pages'),join(cwd,'empty','pages'));
    await wait(()=>read('pid') && read('pid')!==first);
  });
});

test('environment snapshots apply profile, member and command file precedence without printing values',async()=>{
  const config={
    dev:{gateway:false,defaultEnvironment:'local',envFile:'.base',env:{SOURCE:'root',REF:'${TOKEN}'},
      environments:{local:{},test:{env:{SOURCE:'profile'}}}},
    projects:['a','b'].map(name=>({name,path:name,dev:{role:'worker',...(name==='a'?{
      envFile:'member.env',env:{SOURCE:'member',FROM_CLI:'member'},
      environments:{test:{env:{SOURCE:'selected-member'}}}
    }:{})}}))
  };
  const entry=`
    const {NETBA_ENV,NETBA_PROJECT,SOURCE,FROM_CLI,REF,TOKEN,VALUE}=process.env;
    require('node:fs').writeFileSync('snapshot',JSON.stringify([NETBA_ENV,NETBA_PROJECT,SOURCE,FROM_CLI,REF===TOKEN,VALUE]));
    setInterval(()=>{},1000);
  `;
  await background({
    'netba.json':JSON.stringify(config),'.base':'TOKEN=from-base\nVALUE=base\n',
    '.override':'export TOKEN="private-key"\r\nFROM_CLI=override\r\n',
    'a/member.env':"# literal\nVALUE=' a=$HOME #1 '\n",
    'a/package.json':'{}','a/index.js':entry,'b/package.json':'{}','b/index.js':entry
  },async({cwd,env,run,wait,invoke,write})=>{
    env.SOURCE='inherited';
    const flags=['--env','test','--env-file','.override'];
    const plan=run('--check',...flags);
    assert.equal(plan.environment,'test');
    const state=run('-d','--wait',...flags);
    assert.equal(state.environment,'test');
    const read=name=>{try{return JSON.parse(readFileSync(join(cwd,name,'snapshot'),'utf8'));}catch{return null;}};
    await wait(()=>read('a') && read('b'));
    assert.deepEqual(read('a'),['test','a','selected-member','override',true,' a=$HOME #1 ']);
    assert.deepEqual(read('b'),['test','b','profile','override',true,'base']);
    write('.override','FROM_CLI=new');
    rmSync(join(cwd,'b','snapshot'));
    run('restart','b');
    await wait(()=>read('b'));
    assert.equal(read('b')[3],'override');
    assert.doesNotMatch(JSON.stringify([plan,state,run('list'),invoke(['logs'])]),/private-key|from-base|selected-member/);
  });
});

// Emulate only the Docker CLI boundary. The supervisor, ports, protocol
// probes, session mailbox, log capture and process cleanup are real.
const dockerFixture=String.raw`#!/usr/bin/env node
const fs=require('node:fs'),net=require('node:net');
const args=process.argv.slice(2);
const arg=k=>args[args.indexOf(k)+1];
fs.appendFileSync('calls',JSON.stringify(args)+'\n');
if(args[0]==='version'){console.log('fixture');process.exit(0);}
if(args[0]==='stop')process.exit(0);
if(args[0]!=='run')process.exit(2);
const db=args.includes('mysql:8.4');
if(db && fs.readFileSync(arg('--env-file'),'utf8')!=='MYSQL_ROOT_PASSWORD=service-only\n')process.exit(3);
if(!db && args.includes('--env-file'))process.exit(4);
const cid=String(process.pid).padStart(64,'0');
fs.writeFileSync(arg('--cidfile'),cid);
const port=Number(arg('--publish').split(':')[1]);
let ready=false;
net.createServer(s=>{
  s.on('error',()=>{});
  if(db)return s.end(Buffer.from([20,0,0,0,ready?10:255]));
  s.once('data',data=>s.end(ready && data.toString()==='PING\r\n'?'+PONG\r\n':'-LOADING\r\n'));
}).listen(port,'127.0.0.1',()=>{
  console.log('container started');
  setTimeout(()=>{fs.writeFileSync(db?'mysql.ready':'redis.ready','1');ready=true;},350);
});
`;

test('Docker dependencies gate startup on protocol, retry and stop by private ID', {skip:process.platform==='win32'},async()=>{
  const [db,cache]=await ports();
  const config={name:'app',dev:{services:{
    db:{type:'mysql',port:db,envFile:'mysql.env'},
    cache:{type:'redis',port:cache,persist:false}
  }}};
  await background({
    'netba.json':JSON.stringify(config),'package.json':'{}',
    'index.js':`
      const fs=require('node:fs');
      if(!fs.existsSync('mysql.ready')||!fs.existsSync('redis.ready')||process.env.MYSQL_ROOT_PASSWORD)process.exit(22);
      fs.writeFileSync('endpoint',process.env.NETBA_SERVICE_DB_HOST+':'+process.env.NETBA_SERVICE_DB_PORT);
      setInterval(()=>{},1000);
    `,'mysql.env':'MYSQL_ROOT_PASSWORD=service-only','tools/docker':dockerFixture
  },async({cwd,env,run,wait,invoke})=>{
    const {chmodSync,existsSync}=await import('node:fs');
    chmodSync(join(cwd,'tools','docker'),0o700);
    env.PATH=join(cwd,'tools')+':'+env.PATH;
    assert.equal(run('--doctor').projects.at(-1).tools.docker,'fixture');
    const s=run('-d','--wait');
    await wait(()=>existsSync(join(cwd,'endpoint')));
    assert.equal(readFileSync(join(cwd,'endpoint'),'utf8'),'127.0.0.1:'+db);
    assert.equal(s.services.db.probe,'mysql');
    assert.equal(s.services.cache.probe,'redis');
    const logs=invoke(['logs']);
    assert.ok(logs.some(r=>r.service==='cache' && r.message==='container started'));
    const pid=s.services.app.pid;
    process.kill(s.services.cache.pid,'SIGKILL');
    await wait(p=>p.ready && p.services.cache.restarts===1);
    run('stop','db');
    assert.equal(run('status').services.db.state,'stopped');
    run('start','db');
    await wait(p=>p.ready && p.services.db.pid!==s.services.db.pid);
    run('restart','cache');
    assert.equal((await wait(p=>p.ready && p.services.cache.restarts===2)).services.app.pid,pid);
    const last=run('status');
    run('stop');
    const calls=readFileSync(join(cwd,'calls'),'utf8').trim().split('\n').map(line=>JSON.parse(line));
    assert.doesNotMatch(JSON.stringify([calls,logs,s]),/service-only/);
    const runs=calls.filter(a=>a[0]==='run');
    assert.equal(runs.length,5);
    for(const args of runs){
      assert.ok(args.includes('--rm'));
      assert.equal(args.includes('--mount'),args.includes('mysql:8.4'));
      assert.equal(existsSync(args[args.indexOf('--cidfile')+1]),false);
    }
    for(const service of [s.services.db,last.services.db,last.services.cache]){
      assert.ok(calls.some(a=>a[0]==='stop' && a.at(-1)===String(service.pid).padStart(64,'0')));
    }
  });
});

test('real Docker MySQL and Redis start, restart and release their containers',
  {skip:process.env.NETBA_TEST_DOCKER!=='1',timeout:200000},async()=>{
    const [db,cache]=await ports();
    const config={name:'app',dev:{services:{
      db:{type:'mysql',port:db,envFile:'db.env',persist:false},
      cache:{type:'redis',port:cache,persist:false}
    }}};
    await background({
      'netba.json':JSON.stringify(config),'package.json':'{}',
      'index.js':'setInterval(()=>{},1000)',
      'db.env':'MYSQL_ROOT_PASSWORD=temporary-local-test'
    },async({run,invoke})=>{
      const docker=(...args)=>{
        const out=spawnSync('docker',args,{encoding:'utf8',timeout:15000});
        assert.equal(out.status,0,out.stderr);
        return out.stdout.trim();
      };
      const containers=new Map(run('--check').projects.filter(p=>p.container).map(p=>[p.name,p.container.name]));
      const mysql=containers.get('db'),redis=containers.get('cache');
      assert.ok(mysql && redis && mysql!==redis);
      run('-d','--no-restart');
      const ready=async count=>{
        for(let i=0;i<260;i++){
          const s=run('status');
          if(s.ready && s.services.cache.restarts===count)return s;
          if(Object.values(s.services).some(v=>v.state==='failed'))break;
          await delay(500);
        }
        throw Error(JSON.stringify(invoke(['logs','--tail','30'])));
      };
      const first=await ready(0);
      assert.equal(docker('exec',mysql,'sh','-c','MYSQL_PWD="$MYSQL_ROOT_PASSWORD" mysql -Nse "SELECT 1"'),'1');
      assert.equal(docker('exec',redis,'redis-cli','ping'),'PONG');
      run('restart','cache');
      assert.equal((await ready(1)).services.db.pid,first.services.db.pid);
      run('stop');
      for(const name of [mysql,redis]){
        assert.equal(docker('ps','-aq','--filter','name='+name),'');
      }
    });
  });

// Run the actual worker protocol locally. The optional Linux job substitutes
// an isolated OpenSSH server for this transport and exercises the same assertions.
const localSSH=String.raw`#!/usr/bin/env node
const {spawn}=require('node:child_process');
const net=require('node:net');
const args=process.argv.slice(2);
const match=args.at(-1).match(/^cd ([a-zA-Z0-9_.\/-]+) && exec ([a-zA-Z0-9_.\/-]+) dev (__remote-v1|__probe-v1)$/);
if(!match || args.at(-2)!=='devtest' || !args.includes('-oStrictHostKeyChecking=yes') ||
   !args.includes('-oExitOnForwardFailure=yes') || !args.includes('-oBatchMode=yes'))process.exit(2);
for(let i=0;i<args.length;i++){
  if(!['-L','-R'].includes(args[i]))continue;
  const [host,port,to,target]=args[++i].split(':');
  if(host!=='127.0.0.1'||to!==host)process.exit(3);
  net.createServer(socket=>{
    const dest=net.connect(Number(target),to);
    socket.on('error',()=>dest.destroy());
    dest.on('error',()=>socket.destroy());
    socket.pipe(dest).pipe(socket);
  }).listen(Number(port),host);
}
const child=spawn(match[2],['dev',match[3]],{cwd:match[1],stdio:['pipe','inherit','inherit'],env:{PATH:process.env.PATH,HOME:process.env.HOME,RUSTUP_TOOLCHAIN:process.env.RUSTUP_TOOLCHAIN,CARGO_NET_OFFLINE:'true',GOWORK:'off'}});
process.stdin.pipe(child.stdin);
child.stdin.on('error',()=>{});
child.on('exit',code=>process.exit(code??1));
`;

test('remote dev syncs deltas, forwards the API and inspector, and manages only the remote member',
  {skip:process.platform==='win32'},async()=>{
    const {chmodSync,existsSync,symlinkSync}=await import('node:fs');
    const listeners=await Promise.all(Array.from({length:8},()=>listen(0)));
    const [gateway,web,api,server,inspector,debug,local,back]=listeners.map(s=>s.address().port);
    await Promise.all(listeners.map(s=>new Promise(resolve=>s.close(resolve))));
    const files=projects([gateway,web,api]);
    const config=JSON.parse(files['netba.json']);
    config.projects[0].dev.dependsOn=['api'];
    Object.assign(config.projects[1].dev,{env:{PUBLIC:'ok',PRIVATE:'undisclosed'},envFile:'private.js',
      remote:{port:server,include:['**/*.txt'],exclude:['skip/**']},
      health:{type:'http',path:'/health'}});
    files['netba.json']=JSON.stringify(config);
    Object.assign(files,{
      'tools/ssh':localSSH,'api/.env':'secret','api/.git/test.js':'secret',
      'api/private.js':'FILE_KEY=hidden','api/skip/ignore.js':'ignored','api/node_modules/pkg/a.js':'package',
      'api/old.txt':'old','api/copy.env':'hidden','api/data.txt':'before',
      'api/index.js':`
        if(process.env.PUBLIC!=='ok'||process.env.PRIVATE||process.env.FILE_KEY)process.exit(12);
        require('node:inspector').open(${debug},'127.0.0.1');
        console.log('remote started');
      `+service
    });
    await background(files,async({cwd,env,run,invoke,write,wait})=>{
      const base=join(cwd,'..','server');
      mkdirSync(base);
      symlinkSync('index.js',join(cwd,'api','alias.js'));
      if(!env.NETBA_TEST_SSH){
        chmodSync(join(cwd,'tools','ssh'),0o700);
        env.PATH=join(cwd,'tools')+':'+env.PATH;
      }
      const args=['--remote','devtest:'+resolve(base),'--remote-only','api','--remote-bin',bin,
        '--forward',inspector+':'+debug,'--reverse',local+':'+back,'--remote-env','PUBLIC'];
      const p=run('--check',...args);
      const remote=p.projects.find(item=>item.name==='api').remote;
      assert.deepEqual(remote.forward,[{local:api,remote:server},{local:inspector,remote:debug}]);
      assert.equal(existsSync(remote.directory),false);
      assert.equal(run('--doctor',...args).success,true);
      const file=name=>join(remote.directory,name);
      const localApp=(await import('node:http')).createServer((req,res)=>res.end('local')).listen(local,'127.0.0.1');
      await once(localApp,'listening');
      try {
        const started=run('-d','--wait',...args);
        const first=started.services.api;
        assert.ok(first.remotePid && first.remotePid!==first.pid);
        assert.equal(first.sync.changed,4);
        assert.equal(first.sync.files,4);
        assert.ok(!started.services.web.remote);
        for(const path of ['.env','.git/test.js','private.js','skip/ignore.js','node_modules/pkg/a.js','copy.env','alias.js','netba.json']){
          assert.equal(existsSync(file(path)),false,path);
        }
        const getPath=async url=>await (await fetch(url,{signal:AbortSignal.timeout(4000)})).json();
        assert.equal((await getPath(started.gateway)).name,'web');
        assert.equal((await getPath(started.gateway+'api/users')).name,'api');
        assert.ok((await getPath('http://127.0.0.1:'+inspector+'/json/list'))[0].webSocketDebuggerUrl);
        assert.equal(await (await fetch('http://127.0.0.1:'+back)).text(),'local');
        await socketCheck(started.gateway.replace('http:','ws:')+'socket','vite-hmr','api/socket');
        write('api/data.txt','after!');
        const second=await wait(s=>s.ready && s.services.api.remotePid!==first.remotePid);
        assert.equal(second.services.api.sync.changed,1);
        assert.equal(second.services.api.sync.bytes,6);
        assert.equal(readFileSync(file('data.txt'),'utf8'),'after!');
        renameSync(join(cwd,'api','old.txt'),join(cwd,'api','moved.txt'));
        await wait(s=>s.ready && s.services.api.sync.removed===1 && s.services.api.remotePid!==second.services.api.remotePid);
        assert.ok(!existsSync(file('old.txt')) && existsSync(file('moved.txt')));
        run('stop','api');
        assert.equal(run('status').services.api.state,'stopped');
        assert.equal((await fetch(started.gateway+'api')).status,503);
        run('start','api');
        const again=await wait(s=>s.ready);
        assert.equal(again.services.api.sync.bytes,0);
        run('restart','api');
        const restarted=await wait(s=>s.ready && s.services.api.remotePid!==again.services.api.remotePid);
        process.kill(restarted.services.api.pid,'SIGKILL');
        const recovered=await wait(s=>s.ready && s.services.api.pid!==restarted.services.api.pid);
        assert.equal(recovered.services.web.pid,started.services.web.pid);
        const logs=invoke(['logs','api']);
        assert.ok(logs.some(r=>r.message==='remote started'));
        assert.doesNotMatch(JSON.stringify([p,logs,recovered]),/undisclosed|FILE_KEY/);
        run('stop');
        for(const port of [api,server,inspector,debug,back]) (await listen(port)).close();
      }finally{localApp.close();}
    });
  });

for(const [tool,manifest,entry,source] of [
  ['cargo',{'Cargo.toml':'[package]\nname="example"\nversion="1.0.0"\nedition="2021"\n'},'src/main.rs',rust],
  ['go',{'go.mod':'module example.org/demo\ngo 1.21\n'},'main.go',go]
]){
  test('remote native '+tool+' stages a new binary after a compile failure',{
    skip:process.platform==='win32'||spawnSync(tool,['version']).error?.code==='ENOENT'
  },async()=>{
    const {chmodSync}=await import('node:fs');
    await background({...manifest,[entry]:source('one'),'tools/ssh':localSSH,'netba.json':'{"name":"example"}'},
      async({cwd,env,run,wait,write})=>{
        const base=resolve(cwd,'..','server');
        mkdirSync(base);
        chmodSync(join(cwd,'tools','ssh'),0o700);
        env.PATH=join(cwd,'tools')+':'+env.PATH;
        const flags=['--remote','devtest:'+base,'--remote-bin',bin];
        const dir=run('--check',...flags).remote.directory;
        const version=()=>{try{return readFileSync(join(dir,'version'),'utf8');}catch{return '';}};
        run('-d',...flags);
        const first=await wait(s=>s.ready && version()==='one');
        write(entry,'invalid');
        const error=await wait(s=>s.services.example.lastError?.includes('Compilation failed'));
        assert.equal(error.services.example.remotePid,first.services.example.remotePid);
        assert.equal(version(),'one');
        write(entry,source('two'));
        const next=await wait(s=>s.ready && version()==='two');
        assert.notEqual(next.services.example.remotePid,first.services.example.remotePid);
        assert.equal(next.services.example.sync.changed,1);
        run('stop');
      },540); // Allow cold toolchain caches on CI.
  });
}
