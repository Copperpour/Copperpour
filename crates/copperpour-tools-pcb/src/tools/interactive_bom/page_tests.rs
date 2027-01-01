use std::path::Path;
use std::process::Command;

/// Runs the page's script in Node on a stand-in for the few elements it uses.
const PAGE: &str = r#"
const assert = require('assert');
const fs = require('fs');
const vm = require('vm');
function element(tag, dataset, text, children = []) {
  const classes = new Set(), heard = {};
  const self = {
    tag, dataset, children, textContent: text, hidden: false, scrolled: 0, parent: null,
    classList: { add: (c) => classes.add(c), remove: (c) => classes.delete(c) },
    has: (c) => classes.has(c),
    addEventListener: (type, act) => { heard[type] = act; },
    fire: (type, event = {}) => heard[type]({ target: self, ...event }),
    scrollIntoView: () => { self.scrolled += 1; },
    matches: (selector) => selector === tag || (selector === '.lit' && classes.has('lit'))
      || (selector === 'g.lit text' && tag === 'text' && self.parent.has('lit'))
      || (selector === 'tbody tr' && tag === 'tr')
      || (selector === '[data-line]' && 'line' in dataset)
      || (selector === '[data-part]' && 'part' in dataset)
      || selector === `[data-line="${dataset.line}"]` || selector === `[data-part="${dataset.part}"]`,
    closest: (selector) => self.matches(selector) ? self : self.parent?.closest(selector) ?? null,
    querySelectorAll: (selector) => children.flatMap((child) =>
      [...(child.matches(selector) ? [child] : []), ...child.querySelectorAll(selector)]),
    querySelector: (selector) => self.querySelectorAll(selector)[0] ?? null,
  };
  children.forEach((child) => { child.parent = self; });
  return self;
}
const button = (part, text) => element('button', { part }, text);
const r1 = button('0', 'R1'), r2 = button('1', 'R2'), c1 = button('2', 'C1');
const tick = element('input', {}, ''), other = element('input', {}, '');
const cell = (text, children) => element('td', {}, text, children);
const count = element('button', {}, '2');
const rows = [element('tr', { line: '0' }, '2R1 R2 10k',
  [cell('', [tick]), cell('2', [count]), cell('R1 R2 ', [r1, r2]), cell('10k')]),
element('tr', { line: '1' }, '1C1 100n', [cell('', [other]), cell('C1 ', [c1]), cell('100n')])];
const shape = (line, part, inside) => element('g', { line, part }, '', inside);
const label = element('text', {}, 'R1');
// R1 is on the back; its holes are drawn on the front as well.
const shapes = [shape('0', '0', []), shape('0', '0', [label]), shape('1', '2', [element('text', {}, 'C1')])];
const [, r1Back] = shapes;
const controls = { filter: element('input', {}, ''), zoom: element('input', {}, '') };
const body = element('body', { board: 'abc' }, '', [...rows, ...shapes]);
// The second is of a page with another field.
const store = { 'copperpour-bom-abc': '["1 1C1 100n","0 2R1 R2 10kRES-10K"]' };
const style = {};
Object.assign(body, { body, getElementById: (id) => controls[id],
  style: { setProperty: (name, value) => { style[name] = value; } } });
const localStorage = { getItem: (k) => store[k] ?? null, setItem: (k, v) => { store[k] = v; } };
vm.runInNewContext(fs.readFileSync(process.argv[1], 'utf8'), { document: body, localStorage });
const lit = () => [...rows, r1, r2, c1, ...shapes].map((e) => +e.has('lit')).join('');
const click = (target) => body.fire('click', { target });

click(count);
assert.equal(lit(), '10000110', 'the count lights the line, its row and its parts');
assert.equal(r1Back.scrolled, 1, 'and brings the side it is mounted on into view');
click(rows[0]);
assert.equal(lit(), '00000000', 'and so does the row');
click(rows[0]);
click(r2);
assert.equal(lit(), '10010000', 'a reference lights that part alone');
click(shapes[2]);
assert.equal(lit(), '01001001', 'a part on the board lights its reference and row');
assert.equal(rows[1].scrolled, 1);
click(shapes[2]);
assert.equal(lit(), '00000000', 'the same again puts it out');
assert.equal(rows[1].scrolled, 1);
click(rows[0]);
body.fire('keydown', { key: 'Tab' });
assert.equal(lit(), '10000110');
body.fire('keydown', { key: 'Escape' });
assert.equal(lit(), '00000000', 'and so does Escape');
click(rows[0]);
assert.equal(lit(), '10000110', 'after which a line lights again');
click(body);
assert.equal(lit(), '10000110', 'a click beside the parts changes nothing');

controls.zoom.value = '2';
controls.zoom.fire('input');
assert.equal(style['--zoom'], '2');
assert.equal(r1Back.scrolled, 5, 'zooming keeps the lit part in view');
click(rows[0]);

controls.filter.value = ' 100N ';
controls.filter.fire('input');
assert.deepEqual(rows.map((row) => row.hidden), [true, false]);
controls.filter.value = '2R1';
controls.filter.fire('input');
assert.deepEqual(rows.map((row) => row.hidden), [true, true], 'no cell has the count and R1');
controls.filter.value = '100n';
controls.filter.fire('input');
click(shapes[0]);
assert.deepEqual(rows.map((row) => row.hidden), [false, false], 'a part shows its line');
click(shapes[0]);

assert.deepEqual([tick.checked, other.checked], [false, true], 'kept ticks are shown');
click(tick);
assert.equal(lit(), '00000000', 'a tick lights nothing');
tick.checked = true;
tick.fire('change');
assert.equal(store['copperpour-bom-abc'],
  '["1 1C1 100n","0 2R1 R2 10kRES-10K","0 2R1 R2 10k"]', 'the other page keeps its tick');
other.checked = false;
other.fire('change');
assert.equal(store['copperpour-bom-abc'], '["0 2R1 R2 10kRES-10K","0 2R1 R2 10k"]');

// The first time, nothing is stored.
let first = null;
vm.runInNewContext(fs.readFileSync(process.argv[1], 'utf8'),
  { document: body, localStorage: { getItem: () => null, setItem: (k, v) => { first = v; } } });
assert.equal(tick.checked, false);
tick.checked = true;
tick.fire('change');
assert.equal(first, '["0 2R1 R2 10k"]');

// A browser that refuses a local page its storage.
const refuse = () => { throw new Error('denied'); };
vm.runInNewContext(fs.readFileSync(process.argv[1], 'utf8'),
  { document: body, localStorage: { getItem: refuse, setItem: refuse } });
tick.fire('change');
"#;

#[test]
fn the_script_lights_filters_zooms_and_keeps_ticks() {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/tools/interactive_bom/page.js");
    let run = Command::new("node").args(["-e", PAGE]).arg(script).output();
    match run {
        Ok(run) => assert!(
            run.status.success(),
            "{}",
            String::from_utf8_lossy(&run.stderr)
        ),
        Err(error)
            if error.kind() == std::io::ErrorKind::NotFound && std::env::var_os("CI").is_none() =>
        {
            eprintln!("skipped: no node");
        }
        Err(error) => panic!("node: {error}"),
    }
}
