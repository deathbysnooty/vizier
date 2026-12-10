const day = new Intl.DateTimeFormat('en-IN', {day: 'numeric', month: 'short', timeZone: 'Asia/Kolkata'});
const clock = new Intl.DateTimeFormat('en-IN', {hour: '2-digit', minute: '2-digit', hourCycle: 'h23', timeZone: 'Asia/Kolkata'});
const renderedRules = new WeakMap();

function element(tag, className = '', text = '') {
  const entry = document.createElement(tag);
  if (className) entry.className = className;
  if (text) entry.textContent = text;
  return entry;
}

function stoneChips(stones) {
  const chips = element('ul', 'dd-rule-gems');
  chips.setAttribute('aria-label', 'Six Infinity Stones');
  for (const {name, color} of stones) {
    const chip = element('li', 'dd-rule-gem');
    chip.title = name;
    if (/^#[\da-f]{6}$/i.test(color)) chip.style.setProperty('--dd-gem', color);
    chip.append(element('span', 'visually-hidden', name));
    chips.append(chip);
  }
  return chips;
}

function illustratedTile(theme, title, summary, note, art) {
  const panel = element('article', `dd-rule-tile dd-rule-${theme}`);
  const graphic = element('div', 'dd-rule-art');
  if (typeof art === 'string') {
    graphic.setAttribute('aria-hidden', 'true');
    graphic.append(element('span', 'dd-rule-figure', art));
  } else {
    graphic.append(art);
  }
  const body = element('div', 'dd-rule-body');
  body.append(element('h3', '', title), element('p', '', summary), element('p', 'dd-rule-note', note));
  panel.append(graphic, body);
  return panel;
}

function jokerDeck(jokers) {
  const section = element('section', 'dd-rule-panel dd-rule-deck');
  const intro = element('div', 'dd-rule-deck-intro');
  const back = element('span', 'dd-rule-card-back', '?');
  back.setAttribute('aria-hidden', 'true');
  const copy = element('div', 'dd-rule-deck-copy');
  copy.append(
    element('h3', '', 'Mystery cards'),
    element('p', '', 'First to tap Grab flips the card. Grab once per 30 min and hold up to 3.')
  );
  intro.append(back, copy);
  section.append(intro);
  const cards = element('ul', 'dd-rule-cards');
  for (const {key, emoji, name, effect} of jokers) {
    const card = element('li', key === 'huang' ? 'dd-rule-card dd-rule-card-trap' : 'dd-rule-card');
    const icon = element('span', 'dd-rule-card-icon', emoji);
    icon.setAttribute('aria-hidden', 'true');
    const detail = element('div', 'dd-rule-card-copy');
    detail.append(element('strong', '', name), element('p', '', effect));
    card.append(icon, detail);
    cards.append(card);
  }
  section.append(cards);
  return section;
}

const points = [
  ['Raid damage', 'Up to +150'],
  ['Raid win / loss', '+60 / +20'],
  ['Liberate a channel', '+50'],
  ['Claim a Stone', '+50'],
  ['Steal a Stone', '+75'],
  ['Hold a Stone', '+15 per IST day'],
  ['Grab a good Joker', '+10'],
  ['Get Huanged', '−25'],
  ['Snap with all six', '+300'],
  ['Final Battle damage', '×2, up to +500'],
];

function pointsTable(squadsEnabled) {
  const panel = element('section', 'dd-rule-panel dd-rule-points');
  const title = element('h3', '', 'Points table');
  title.id = 'dd-rule-points-title';
  const table = element('table', 'dd-rule-table');
  table.setAttribute('aria-labelledby', title.id);
  const head = table.createTHead().insertRow();
  for (const title of ['Action', 'Points']) {
    const cell = element('th', '', title);
    cell.scope = 'col';
    head.append(cell);
  }
  const body = table.createTBody();
  const rows = squadsEnabled ? [...points, ['Winning squad bonus', '+300 to squad']] : points;
  for (const [label, value] of rows) {
    const row = body.insertRow();
    const action = element('th', '', label);
    action.scope = 'row';
    row.append(action, element('td', value.startsWith('−') ? 'dd-rule-penalty' : '', value));
  }
  panel.append(title, table);
  return panel;
}

function capsPanel() {
  const panel = element('section', 'dd-rule-panel dd-rule-caps');
  panel.append(element('h3', '', 'Score caps'));
  const caps = [
    ['Damage per raid', 150],
    ['Per person, per IST day', 600],
    ['Final Battle per person', 500],
  ];
  for (const [label, cap] of caps) {
    const entry = element('div', 'dd-rule-cap');
    const line = element('div', 'dd-rule-cap-label');
    line.append(element('span', '', label), element('strong', '', `${cap} pts`));
    const bar = element('div', 'dd-rule-cap-bar');
    bar.setAttribute('aria-hidden', 'true');
    const fill = element('span');
    fill.style.width = `${cap / 600 * 100}%`;
    bar.append(fill);
    entry.append(line, bar);
    panel.append(entry);
  }
  panel.append(element('p', 'dd-rule-note', 'Final Battle and Snap points sit outside the daily cap.'));
  return panel;
}

const timelineNotes = {
  marvel: 'Marvel questions across server games.',
  release: 'Use a spoiler room or wrap plot talk in spoiler tags.',
};

function timelinePanel(timeline, squadsEnabled) {
  const panel = element('section', 'dd-rule-panel dd-rule-timeline');
  const head = element('div', 'dd-rule-timeline-heading');
  head.append(element('h3', '', 'Event timeline'), element('span', 'dd-rule-note', 'IST'));
  const milestones = element('ol');
  for (const {key, start, end, label} of timeline) {
    if (key === 'squads' && !squadsEnabled) continue;
    const from = new Date(start * 1000);
    const time = element('time');
    time.dateTime = from.toISOString();
    time.textContent = day.format(from);
    if (key !== 'release' && end == null) time.append(` · ${clock.format(from)}`);
    const item = element('li');
    const date = element('div', 'dd-rule-date');
    date.append(time);
    if (end != null && key !== 'release') {
      const to = new Date(end * 1000);
      const endTime = element('time', '', day.format(to));
      endTime.dateTime = to.toISOString();
      date.append(' to ', endTime);
    }
    item.append(date, element('strong', '', label));
    if (Object.hasOwn(timelineNotes, key)) item.append(element('small', 'dd-rule-note', timelineNotes[key]));
    milestones.append(item);
  }
  panel.append(head, milestones);
  return panel;
}

export function renderDoomsdayRules(target, rules, squadsEnabled = false) {
  if (!rules) return;
  const snapshot = JSON.stringify([rules, squadsEnabled]);
  if (snapshot === renderedRules.get(target)) return;
  const section = element('section', 'dd-rules');
  section.setAttribute('aria-labelledby', 'dd-rules-title');
  const head = element('header', 'dd-rules-head');
  const title = element('h2', '', 'How it works');
  title.id = 'dd-rules-title';
  const skip = element('a', 'dd-rules-skip', 'Standings ↓');
  skip.href = '#dd-standings';
  head.append(title, skip);

  const raidCount = rules.raids_per_day;
  const raidWindows = raidCount > 0 ? `Up to ${raidCount} ${raidCount === 1 ? 'raid' : 'raids'} a day. ` : '';
  const tiles = element('div', squadsEnabled ? 'dd-rule-tiles' : 'dd-rule-tiles dd-rule-tiles-solo');
  tiles.append(
    illustratedTile('stones', 'Hunt the Stones',
      'Solve chat riddles to claim Stones. Clash to steal one, up to 3 times a day.',
      'Hold all six to Snap, free every channel and earn Snapper. The Stones scatter.',
      stoneChips(rules.stones)),
    illustratedTile('raids', 'Raid Doom',
      'Tap Hit or Power Move. Voice or recent chat boosts your Power Move.',
      `${raidWindows}Lose and Doom locks a channel read-only. Win to free one.`, '⚡')
  );
  if (squadsEnabled) {
    tiles.append(illustratedTile('squads', 'Form a squad',
      `Start solo. When squads open, use /doomsday to invite friends. Up to ${rules.squad_size} per squad.`,
      'Hit together for combos. Your solo score keeps counting.', '✦'));
  }
  const finalNote = squadsEnabled
    ? 'The winning squad gets a 300-point bonus. Titles drop at midnight.'
    : 'Titles drop at midnight.';
  tiles.append(illustratedTile('final', 'Final Battle',
    'Fight Doom in the last raid. Final damage scores double.', finalNote, '✹'));

  const reference = element('div', 'dd-rule-reference');
  const aside = element('div', 'dd-rule-reference-side');
  aside.append(capsPanel(), timelinePanel(rules.timeline, squadsEnabled));
  reference.append(pointsTable(squadsEnabled), aside);
  section.append(head, tiles, jokerDeck(rules.jokers), reference);
  target.replaceChildren(section);
  renderedRules.set(target, snapshot);
}
