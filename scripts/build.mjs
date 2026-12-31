// Build from the two pinned Cargo libraries. No sibling repositories are needed.
import {execFileSync} from 'node:child_process';
import {createHash} from 'node:crypto';
import {copyFileSync, cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, renameSync, rmSync, writeFileSync} from 'node:fs';
import {join, resolve} from 'node:path';
import {fileURLToPath} from 'node:url';

process.chdir(fileURLToPath(new URL('../', import.meta.url)));
const flags = process.argv.slice(2);
if (flags.some(flag => !['--headless', '--pack'].includes(flag))) {
  throw Error('Usage: node scripts/build.mjs [--headless] [--pack]');
}
const studio = !flags.includes('--headless');
const out = studio ? 'kit' : 'kit-headless';
const suffix = process.platform === 'win32' ? '.exe' : '';
const bin = 'netba' + suffix;
const target = resolve(process.env.CARGO_TARGET_DIR || 'target', 'release');
const readJson = file => JSON.parse(readFileSync(file, 'utf8'));
const sha = file => createHash('sha256').update(readFileSync(file)).digest('hex');
const work = mkdtempSync(resolve('.kit-'));
const stage = join(work, 'package');
const old = join(work, 'previous');
try {
  // Integration builds use the checkout under test without changing the release lockfile.
  const patches = [
    ['NETBAUI_SOURCE', 'netbaui', 'netbaui-compiler', 'compiler/rust'],
    ['NETBASTUDIO_SOURCE', 'NetbaStudio', 'netbastudio', '.'],
  ].filter(([key]) => process.env[key]);
  let options = ['--locked'];
  if (patches.length) {
    if (flags.includes('--pack')) throw Error('Unset source overrides before packing a release');
    for (const file of ['src', 'examples', 'Cargo.lock']) cpSync(file, join(work, file), {recursive: true});
    let toml = readFileSync('Cargo.toml', 'utf8');
    for (const [key, repo, name, subdir] of patches) {
      const path = resolve(process.env[key], subdir);
      toml += `\n[patch."https://github.com/sskycn/${repo}.git"]\n${name} = { path = ${JSON.stringify(path)} }\n`;
    }
    writeFileSync(join(work, 'Cargo.toml'), toml);
    options = ['--manifest-path', join(work, 'Cargo.toml'), '--target-dir', resolve(target, '..')];
  }
  execFileSync('cargo', ['build', ...options, '--release', '--bin', 'netba', '--example', 'runtime',
    ...studio ? [] : ['--no-default-features']], {stdio: 'inherit'});
  mkdirSync(stage);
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
    const filename = ['netba', version, process.platform, process.arch, ...studio ? [] : ['headless']].join('-') + '.tar.gz';
    const archive = resolve('artifacts', filename);
    execFileSync('tar', ['-czf', archive, '-C', out, bin, 'ui', 'manifest.json'], {
      env: {...process.env, COPYFILE_DISABLE: '1'}, stdio: 'inherit',
    });
    writeFileSync(archive + '.sha256', sha(archive) + '  ' + filename + '\n');
    console.log('Packed', archive);
  }
} finally {
  // Preserve the previous kit if replacing it and restoring it both failed.
  if (!existsSync(old) || existsSync(join(out, bin))) rmSync(work, {recursive: true, force: true});
}
