// Exercise the compiler against a real NetbaUI checkout without writing into it.
import {execFileSync} from 'node:child_process';
import {cpSync, mkdtempSync, readdirSync, rmSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join, resolve} from 'node:path';
import {fileURLToPath} from 'node:url';

const cli = fileURLToPath(new URL('../', import.meta.url));
const source = resolve(process.argv[2] || process.cwd());
const env = {...process.env, NETBA_SDK_DIR:join(cli,'compiler','rust')};
if (env.NETBA_BIN) env.NETBA_BIN = resolve(env.NETBA_BIN);
const cwd = mkdtempSync(join(tmpdir(), 'netba-integration-'));
const run = (...args) => execFileSync(process.execPath, args, {cwd, env, stdio:'inherit'});
try {
  for (const path of ['package.json', 'src', 'scripts', 'examples', 'docs', 'tests',
    'compiler/src', 'compiler/review', 'compiler/examples', 'compiler/tests/mappings.json']) {
    cpSync(join(source, path), join(cwd, path), {recursive:true,
      filter: path => !/(?:^|[\\/])(?:node_modules|target|dist|\.git)(?:[\\/]|$)/.test(path.slice(source.length))});
  }
  const tests = 'compiler/rust/tests';
  cpSync(join(cli, tests), join(cwd, tests), {recursive:true});
  run('scripts/build.mjs');
  run(tests + '/compat.mjs');
  run('--test', ...readdirSync(join(cwd,tests)).filter(name => name.endsWith('.test.mjs')).map(name => tests + '/' + name));
} finally {
  rmSync(cwd, {force:true, recursive:true});
}
