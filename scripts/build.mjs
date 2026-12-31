// A standalone kit contains only netba and the matching runtime. An optional
// distribution can bundle a separately built Studio process.
import {execFileSync} from 'node:child_process';
import {createHash} from 'node:crypto';
import {copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, renameSync, rmSync, writeFileSync} from 'node:fs';
import {join, resolve} from 'node:path';
import {fileURLToPath} from 'node:url';

process.chdir(fileURLToPath(new URL('../', import.meta.url)));
const flags = process.argv.slice(2);
if (flags.some(flag => !['--headless', '--pack'].includes(flag))) {
  throw Error('Usage: node scripts/build.mjs [--headless] [--pack]');
}
const host = flags.includes('--headless') ? undefined : process.env.NETBA_STUDIO_BIN;
const studio = Boolean(host);
const out = flags.includes('--headless') ? 'kit-headless' : 'kit';
const suffix = process.platform === 'win32' ? '.exe' : '';
const bin = 'netba' + suffix;
const target = resolve(process.env.CARGO_TARGET_DIR || 'target', 'release');
const readJson = file => JSON.parse(readFileSync(file, 'utf8'));
const sha = file => createHash('sha256').update(readFileSync(file)).digest('hex');
const work = mkdtempSync(resolve('.kit-'));
const stage = join(work, 'package');
const old = join(work, 'previous');
try {
  execFileSync('cargo', ['build', '--locked', '--release', '--bin', 'netba', '--example', 'runtime'], {stdio: 'inherit'});
  mkdirSync(stage);
  const editor = 'netba-studio-host' + suffix;
  if (studio) copyFileSync(host, join(stage, editor));
  const cli = join(stage, bin);
  copyFileSync(join(target, bin), cli);
  execFileSync(join(target, 'examples', 'runtime' + suffix), [join(stage, 'ui')]);
  const run = (...args) => execFileSync(cli, args, {
    cwd: work, encoding: 'utf8', env: {...process.env, PATH: ''}, timeout: 60000,
  }).trim();
  // Exercise both the shared tools and the migrated compiler with the new files.
  run('ui', 'init', 'demo');
  run('ui', 'build', '--config', 'demo/netbaui.config.json', '--manifest');
  run('ui', 'analyze', '--config', 'demo/netbaui.config.json', '--json');
  run('ui', 'serve', '--config', 'demo/netbaui.config.json', '--check');
  const version = run('--version');
  const manifest = {name: 'netbacli', version, studio, platform: process.platform,
    arch: process.arch, ui: run('ui', '--version'), binarySha256: sha(cli)};
  writeFileSync(join(stage, 'manifest.json'), JSON.stringify(manifest, null, 2) + '\n');
  if (existsSync(out)) {
    if (readJson(join(out, 'manifest.json')).name !== 'netbacli' || !existsSync(join(out, bin))) {
      throw Error('Refusing to replace an unrelated directory: ' + out);
    }
    renameSync(out, old);
  }
  try {
    renameSync(stage, out);
  } catch (error) {
    if (existsSync(old)) renameSync(old, out);
    throw error;
  }
  console.log('Built', resolve(out, bin));
  if (flags.includes('--pack')) {
    mkdirSync('artifacts', {recursive: true});
    const filename = ['netba', version, process.platform, process.arch, ...studio ? ['studio'] : flags.includes('--headless') ? ['headless'] : []].join('-') + '.tar.gz';
    const archive = resolve('artifacts', filename);
    execFileSync('tar', ['-czf', archive, '-C', out, bin, 'ui', 'manifest.json', ...studio ? [editor] : []], {
      env: {...process.env, COPYFILE_DISABLE: '1'}, stdio: 'inherit',
    });
    writeFileSync(archive + '.sha256', sha(archive) + '  ' + filename + '\n');
    console.log('Packed', archive);
  }
} finally {
  // Preserve the previous kit if replacing it and restoring it both failed.
  if (!existsSync(old) || existsSync(join(out, bin))) rmSync(work, {recursive: true, force: true});
}
