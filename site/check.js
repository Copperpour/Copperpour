// Runs after every build. Stops it when dist/ lost something that visitors, link previews or licenses need.
import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';

const at = (file) => new URL(file, import.meta.url);
const read = (file) => readFileSync(at(file), 'utf8');
const all = (text, pattern) => [...text.matchAll(pattern)].map((match) => match[1] ?? match[2]);
const source = read('index.html');
const page = read('dist/index.html');

for (const url of all(page, /\s(?:src|srcset|href)="([^"]+)"|url\((?!"?data:)"?([^")]+)/g)) {
  if (/^https?:/.test(url)) continue;
  const [, file, id] = url.match(/^([^?#]*)[^#]*#?(.*)$/);
  assert(existsSync(at(`dist/${file}`)), `missing file: ${url}`);
  if (!id) continue;
  const text = file ? read(`dist/${file}`) : page;
  assert(text.includes(`id="${id}"`), `missing id: ${url}`);
  if (file) assert(text.includes(`#${id}:target`), `missing style: ${url}`);
}

for (const file of ['icon.png', 'social-card.png', 'fonts/OFL-Barlow.txt', 'fonts/OFL-SometypeMono.txt', 'img/NOTICE.txt', 'img/LICENSE-RoyalBlue54L.txt']) {
  assert(existsSync(at(`dist/${file}`)), `missing file: ${file}`);
}
for (const file of all(page, /img\/([\w-]+\.svg)/g)) {
  const license = /CERN-OHL/;
  assert.equal(license.test(read(`dist/img/${file}`)), license.test(read(`img/${file}`)), `missing license note: ${file}`);
}

const downloads = /href="([^"]*@release-tag@[^"]*)"/g; // pages.yml fills these in
assert(all(source, downloads).length, 'no @release-tag@ links');
assert.deepEqual(all(page, downloads), all(source, downloads), 'changed @release-tag@ links');
const metadata = /(<title>.*|<meta .*|<link rel="canonical".*)/g;
assert.deepEqual(all(page, metadata), all(source, metadata), 'changed metadata');
console.log('dist/ is complete');
