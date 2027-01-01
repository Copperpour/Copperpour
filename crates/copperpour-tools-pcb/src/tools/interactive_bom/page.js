'use strict';
const all = (selector, from = document) => [...from.querySelectorAll(selector)];
const rows = all('tbody tr');

// Light a line of the table, or with `part` that part alone, in the table and on the
// drawings. Lighting the same again puts it out.
let lit = '';
function light(line, part) {
  const chosen = part === undefined ? `[data-line="${line}"]` : `[data-part="${part}"]`;
  all('.lit').forEach((element) => element.classList.remove('lit'));
  lit = lit === chosen ? '' : chosen;
  if (!lit) return;
  rows[line].classList.add('lit');
  rows[line].hidden = false;
  all(lit).forEach((element) => element.classList.add('lit'));
}
// A part has its text on the side it is mounted on.
const showLit = () => document.querySelector('g.lit text')?.closest('g').scrollIntoView({ block: 'nearest', inline: 'nearest' });

document.addEventListener('click', (event) => {
  const from = event.target.closest('[data-line]');
  if (!from || event.target.closest('input')) return;
  light(from.dataset.line, event.target.closest('[data-part]')?.dataset.part);
  if (rows.includes(from)) showLit();
  else if (lit) rows[from.dataset.line].scrollIntoView({ block: 'nearest' });
});
document.addEventListener('keydown', (event) => {
  if (event.key !== 'Escape') return;
  all('.lit').forEach((element) => element.classList.remove('lit'));
  lit = '';
});

document.getElementById('filter').addEventListener('input', (event) => {
  const wanted = event.target.value.trim().toLowerCase();
  rows.forEach((row) => {
    row.hidden = !all('td', row).some((cell) => cell.textContent.toLowerCase().includes(wanted));
  });
});
document.getElementById('zoom').addEventListener('input', (event) => {
  document.body.style.setProperty('--zoom', event.target.value);
  showLit();
});

// Ticks are kept in this browser for this board file, by the place and the text of a line,
// so that none moves to another line, and a page with other fields keeps its own. A browser
// may refuse a local page its storage; the ticks then last as long as the page.
const key = `copperpour-bom-${document.body.dataset.board}`;
const name = (row) => `${row.dataset.line} ${row.textContent}`;
const kept = () => {
  try { return JSON.parse(localStorage.getItem(key)) ?? []; } catch { return []; }
};
const atFirst = kept();
rows.forEach((row) => {
  const tick = row.querySelector('input');
  tick.checked = atFirst.includes(name(row));
  tick.addEventListener('change', () => {
    const placed = kept().filter((line) => line !== name(row));
    if (tick.checked) placed.push(name(row));
    try { localStorage.setItem(key, JSON.stringify(placed)); } catch { /* as above */ }
  });
});
