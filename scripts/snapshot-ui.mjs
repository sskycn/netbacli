// Vendor the exact public inputs used by the compiler. Never copy generated
// sites, untracked files or application data into a release.
import {execFileSync} from 'node:child_process';
import {writeFileSync, readFileSync, mkdtempSync, readdirSync, rmSync} from 'node:fs';
import {createHash} from 'node:crypto';
import {tmpdir} from 'node:os';
import {join,resolve} from 'node:path';
import {fileURLToPath} from 'node:url';
const cwd=resolve(process.argv[2] || '.');
process.chdir(fileURLToPath(new URL('../', import.meta.url)));
const git=(...args)=>execFileSync('git',args,{cwd,encoding:'utf8'});
const ref=git('rev-parse','HEAD').trim();
const paths=['src','examples/applications/shell','examples/applications/console','docs/workflow-example'];
const pkg=JSON.parse(git('show',ref+':package.json'));
if(pkg.name!=='@netba/ui') throw Error('Expected a NetbaUI checkout');
const files={'package.json':JSON.stringify({version:pkg.version,exports:pkg.exports})};
for(const path of git('ls-tree','-r','--name-only','-z',ref,'--',...paths).split('\0').filter(Boolean)){
  if(!path.startsWith('src/') && !path.includes('/src/') && !path.endsWith('/APP-SHELL.md') && path!=='docs/workflow-example/netbaui.config.json')continue;
  files[path]=git('show',ref+':'+path);
}
const out=fileURLToPath(new URL('../compiler/runtime.json',import.meta.url));
writeFileSync(out,JSON.stringify({ref,files},null,2)+'\n');

// Recompute the matching install lock from the compiler's exported bytes.
// A normal build only reads this lock and cannot silently bless new assets.
const target = resolve(process.env.CARGO_TARGET_DIR || 'target', 'release', 'examples');
const scratch = mkdtempSync(join(tmpdir(), 'netba-ui-'));
const sha = bytes => createHash('sha256').update(bytes).digest('hex');
try {
  execFileSync('cargo',['build','--release','--locked','--example','runtime'],{stdio:'inherit'});
  const dir=join(scratch,'ui');
  execFileSync(join(target,process.platform==='win32'?'runtime.exe':'runtime'),[dir]);
  const dist=join(dir,'dist');
  const paths=readdirSync(dist,{recursive:true}).map(p=>p.replaceAll('\\','/')).filter(p=>/\.(css|js)$/.test(p)).sort();
  const lock={exports:sha(JSON.stringify(pkg.exports))};
  for(const path of paths) lock[path]=sha(readFileSync(join(dist,path)));
  writeFileSync('crates/netba-tools/runtime.json',JSON.stringify(lock,null,2)+'\n');
} finally {
  rmSync(scratch,{recursive:true,force:true});
}
