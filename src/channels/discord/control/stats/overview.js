const byId = (name) => document.getElementById(name);
const overview = byId('overview');
const explore = byId('explore');
const doomsday = byId('doomsday');
const overviewButton = byId('overview-button');
const exploreButton = byId('explore-button');
const doomsdayButton = byId('doomsday-button');
const views = {overview: [overview, overviewButton], explore: [explore, exploreButton], doomsday: [doomsday, doomsdayButton]};
const handle = location.pathname.match(/^\/stats\/u\/(m[\da-f]{8}(?:-\d+)?)\/?$/i)?.[1];
const exploreKeys = ['stat', 'period', 'from', 'to', 'channel', 'hours', 'chart', 'compare', 'pair', 'pairStat'];
const periods = [['today', 'Today'], ['7d', '7 days'], ['30d', '30 days'], ['all', 'All time']];
const weekdays = ['Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat', 'Sun'];
const integer = new Intl.NumberFormat();
const decimal = new Intl.NumberFormat(undefined, {maximumFractionDigits: 1});
const short = new Intl.NumberFormat(undefined, {notation: 'compact', maximumFractionDigits: 1});
const monthDay = new Intl.DateTimeFormat(undefined, {month: 'short', day: 'numeric', timeZone: 'UTC'});
const fullDate = new Intl.DateTimeFormat(undefined, {year: 'numeric', month: 'short', day: 'numeric', timeZone: 'UTC'});
const raidTime = new Intl.DateTimeFormat('en-IN', {
  day: 'numeric', month: 'short', hour: '2-digit', minute: '2-digit', hourCycle: 'h23', timeZone: 'Asia/Kolkata'
});

function node(tag, classes = '', content = '') {
  const value = document.createElement(tag);
  if (classes) value.className = classes;
  if (content !== '') value.textContent = content;
  return value;
}

function svgNode(tag, attrs = {}, content = '') {
  const value = document.createElementNS('http://www.w3.org/2000/svg', tag);
  for (const [key, attr] of Object.entries(attrs)) value.setAttribute(key, attr);
  if (content !== '') value.textContent = content;
  return value;
}

function chart(label, viewBox, description = '') {
  const figure = svgNode('svg', {class: 'chart', viewBox, role: 'img', 'aria-label': label});
  if (description) figure.append(svgNode('desc', {}, description));
  return figure;
}

function dateLabel(date, formatter = monthDay) {
  return formatter.format(new Date(date + 'T00:00:00Z'));
}

function badge(name, url) {
  const face = node('span', 'avatar', Array.from(name)[0]?.toLocaleUpperCase() || '•');
  face.setAttribute('aria-hidden', 'true');
  const image = imageFor(url);
  if (image) face.append(image);
  return face;
}

function imageFor(value) {
  if (!value) return null;
  let url;
  try {
    url = new URL(value, location.origin);
  } catch {
    return null;
  }
  if (!((url.protocol === 'https:' && url.hostname === 'cdn.discordapp.com') ||
        (url.origin === location.origin && url.pathname.startsWith('/stats/')))) return null;
  const image = node('img');
  image.alt = '';
  image.src = url.href;
  image.loading = 'lazy';
  image.decoding = 'async';
  image.referrerPolicy = 'no-referrer';
  image.addEventListener('error', () => image.remove(), {once: true});
  return image;
}

function personLink(memberHandle, name, avatar) {
  const link = node('a', 'face-link');
  link.href = '/stats/u/' + encodeURIComponent(memberHandle);
  if (avatar !== undefined) link.append(badge(name, avatar));
  link.append(node('span', '', name));
  return link;
}

function section(title, annotation) {
  const element = node('section', 'stats-section');
  const head = node('div', 'section-head');
  head.append(node('h2', '', title));
  if (annotation) head.append(node('span', 'section-note', annotation));
  element.append(head);
  return [element, head];
}

function card(title) {
  const element = node('div', 'card');
  if (title) element.append(node('h3', '', title));
  return element;
}

function tile(label, value, detail) {
  const element = node('div', 'tile');
  element.append(node('span', '', label), node('strong', '', value));
  if (detail) element.append(node('small', '', detail));
  return element;
}

function switcher(options, label, initial, select) {
  const control = node('div', 'segmented');
  control.setAttribute('role', 'group');
  control.setAttribute('aria-label', label);
  for (const [key, name] of options) {
    const button = node('button', '', name);
    button.type = 'button';
    button.setAttribute('aria-pressed', String(key === initial));
    button.addEventListener('click', () => {
      for (const peer of control.children) peer.setAttribute('aria-pressed', String(peer === button));
      select(key);
    });
    control.append(button);
  }
  return control;
}

function empty(label = 'No activity in this period.') {
  return node('p', 'empty', label);
}

function legend(entries) {
  const element = node('div', 'legend');
  for (const [label, color] of entries) {
    const key = node('span');
    const swatch = node('i');
    swatch.style.background = color;
    key.append(swatch, node('span', '', label));
    element.append(key);
  }
  return element;
}

function lineChart(labels, lines, description) {
  if (!labels.length || !lines.some(({values}) => values.some(Number.isFinite))) return empty();
  const layout = node('div');
  if (lines.length > 1) layout.append(legend(lines.map(({name, color}) => [name, color])));
  const series = lines.flatMap(({values}) => values.filter(Number.isFinite));
  const rawMax = Math.max(1, ...series);
  const step = Math.max(1, 10 ** Math.floor(Math.log10(rawMax / 3)));
  const maximum = Math.ceil(rawMax / (step * 3)) * step * 3;
  const left = 46;
  const right = 476;
  const top = 13;
  const bottom = 142;
  const graph = chart(description, '0 0 486 172', lines.map(({name, values}) => {
    const valid = values.filter(Number.isFinite);
    return valid.length ? name + ' ranges from ' + decimal.format(Math.min(...valid)) + ' to ' +
      decimal.format(Math.max(...valid)) + '.' : '';
  }).join(' '));
  const x = (i) => left + (right - left) * (labels.length === 1 ? .5 : i / (labels.length - 1));
  const y = (value) => bottom - (bottom - top) * value / maximum;
  for (let i = 0; i <= 3; i++) {
    const value = maximum * i / 3;
    const position = y(value);
    graph.append(
      svgNode('line', {class: 'axis', x1: left, x2: right, y1: position, y2: position}),
      svgNode('text', {x: left - 7, y: position + 4, 'text-anchor': 'end'}, short.format(value))
    );
  }
  const tickCount = Math.min(labels.length, 4);
  for (let i = 0; i < tickCount; i++) {
    const index = tickCount === 1 ? 0 : Math.round(i * (labels.length - 1) / (tickCount - 1));
    const alignment = tickCount === 1 || (i > 0 && i < tickCount - 1) ? 'middle' : i === 0 ? 'start' : 'end';
    graph.append(svgNode('text', {x: x(index), y: 163, 'text-anchor': alignment}, dateLabel(labels[index])));
  }
  for (const {values, color, name} of lines) {
    let connected = false;
    const parts = [];
    values.forEach((value, index) => {
      if (!Number.isFinite(value)) {
        connected = false;
        return;
      }
      parts.push((connected ? 'L' : 'M') + x(index).toFixed(1) + ' ' + y(value).toFixed(1));
      connected = true;
    });
    graph.append(svgNode('path', {class: 'data-line', d: parts.join(' '), stroke: color}));
    if (values.filter(Number.isFinite).length === 1) {
      const index = values.findIndex(Number.isFinite);
      const dot = svgNode('circle', {cx: x(index), cy: y(values[index]), r: 3, fill: color});
      dot.append(svgNode('title', {}, name + ': ' + decimal.format(values[index])));
      graph.append(dot);
    }
  }
  // The date and exact values stay readable on touch screens as well as on hover.
  const readout = node('p', 'chart-note');
  const spoken = node('p', 'visually-hidden');
  spoken.setAttribute('role', 'status');
  function showPoint(index, announce = false) {
    const values = lines.filter((line) => Number.isFinite(line.values[index]))
      .map(({name, values}) => name + ' ' + decimal.format(values[index]));
    readout.textContent = [dateLabel(labels[index]), ...values].join(' · ');
    if (announce) spoken.textContent = readout.textContent;
    cursor.setAttribute('x1', x(index));
    cursor.setAttribute('x2', x(index));
  }
  const cursor = svgNode('line', {x1: right, x2: right, y1: top, y2: bottom, stroke: 'currentColor', 'stroke-dasharray': '3 4'});
  graph.append(cursor);
  showPoint(labels.length - 1);
  function pointerPoint(event) {
    const {left: offset, width} = graph.getBoundingClientRect();
    if (!width) return;
    const i = Math.round(((event.clientX - offset) * 486 / width - left) * (labels.length - 1) / (right - left));
    showPoint(Math.min(labels.length - 1, Math.max(0, i)));
  }
  graph.addEventListener('pointermove', pointerPoint);
  graph.addEventListener('click', pointerPoint);
  graph.addEventListener('keydown', (event) => {
    if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return;
    event.preventDefault();
    const position = Number(cursor.getAttribute('x1'));
    const index = Math.round((position - left) * (labels.length - 1) / (right - left));
    showPoint(Math.min(labels.length - 1, Math.max(0, index + (event.key === 'ArrowLeft' ? -1 : 1))), true);
  });
  graph.setAttribute('tabindex', '0');
  graph.setAttribute('aria-description', 'Use the left and right arrow keys to inspect dates.');
  layout.append(graph, readout, spoken);
  return layout;
}

function heatmap(values) {
  const maximum = Math.max(0, ...values.flat());
  if (!maximum) return empty();
  const element = node('div');
  const graph = chart('Messages by hour and weekday, India Standard Time', '0 0 478 170');
  const color = (share) => 'color-mix(in srgb, var(--accent) ' + Math.round(share * 100) + '%, var(--surface-raised))';
  for (let hour = 0; hour < 24; hour += 4) {
    graph.append(svgNode('text', {x: 45 + hour * 18, y: 15}, String(hour).padStart(2, '0')));
  }
  const caption = node('p', 'chart-note', 'Select an hour to see its message count.');
  const spoken = node('p', 'visually-hidden');
  spoken.setAttribute('role', 'status');
  const cells = [];
  let selection = 0;
  function selectCell(index, announce = false) {
    cells[selection].removeAttribute('stroke');
    selection = index;
    const cell = cells[index];
    caption.textContent = cell.firstElementChild.textContent;
    cell.setAttribute('stroke', 'var(--ink)');
    if (announce) spoken.textContent = caption.textContent;
  }
  for (let day = 0; day < weekdays.length; day++) {
    graph.append(svgNode('text', {x: 0, y: 38 + day * 20}, weekdays[day]));
    for (let hour = 0; hour < 24; hour++) {
      const value = values[day]?.[hour] || 0;
      const cell = svgNode('rect', {
        x: 45 + hour * 18, y: 24 + day * 20, width: 15, height: 17, rx: 3,
        fill: color(Math.sqrt(value / maximum))
      });
      const label = weekdays[day] + ' at ' + String(hour).padStart(2, '0') + ':00 · ' + integer.format(value) + ' messages';
      cell.append(svgNode('title', {}, label));
      const index = cells.push(cell) - 1;
      cell.addEventListener('pointerenter', () => selectCell(index));
      cell.addEventListener('click', () => selectCell(index));
      graph.append(cell);
    }
  }
  const key = node('div', 'legend heat-legend');
  key.append(node('span', '', 'Fewer'));
  for (const amount of [0, .25, .5, .75, 1]) {
    const swatch = node('i');
    swatch.style.background = color(amount);
    key.append(swatch);
  }
  key.append(node('span', '', 'More'));
  graph.setAttribute('tabindex', '0');
  graph.setAttribute('aria-description', 'Use the arrow keys to inspect days and hours.');
  graph.addEventListener('keydown', (event) => {
    const move = {ArrowLeft: -1, ArrowRight: 1, ArrowUp: -24, ArrowDown: 24}[event.key];
    if (!move) return;
    event.preventDefault();
    selectCell(Math.max(0, Math.min(cells.length - 1, selection + move)), true);
  });
  element.append(graph, key, caption, spoken);
  return element;
}

function hoursChart(values) {
  const maximum = Math.max(0, ...values);
  if (!maximum) return empty();
  const graph = chart('Messages by hour of day, India Standard Time', '0 0 478 150');
  const busiest = values.indexOf(maximum);
  for (let hour = 0; hour < 24; hour++) {
    const height = values[hour] / maximum * 105;
    const rect = svgNode('rect', {x: 12 + hour * 19, y: 117 - height, width: 14, height, rx: 2,
      fill: hour === busiest ? 'var(--secondary)' : 'var(--accent)'});
    rect.append(svgNode('title', {}, String(hour).padStart(2, '0') + ':00 · ' + integer.format(values[hour]) + ' messages'));
    graph.append(rect);
    if (hour % 4 === 0) graph.append(svgNode('text', {x: 12 + hour * 19, y: 140}, String(hour).padStart(2, '0')));
  }
  const wrapper = node('div');
  wrapper.append(graph, node('p', 'chart-note', 'Busiest hour · ' + String(busiest).padStart(2, '0') + ':00 IST · ' +
    integer.format(maximum) + ' messages'));
  return wrapper;
}

function rows(items, label, format, emptyLabel, withMeter = false) {
  if (!items.length) return empty(emptyLabel);
  const list = node('ol', 'rows');
  const maximum = withMeter ? Math.max(1, ...items.map((item) => item.at(-1))) : 1;
  items.forEach((item, index) => {
    const amount = item.at(-1);
    const row = node('li', 'stat-row');
    const name = node('div', 'row-label');
    name.append(node('span', 'row-place', String(index + 1)), label(item));
    row.append(name, node('span', 'row-value', format(amount)));
    if (withMeter) {
      const meter = svgNode('svg', {class: 'row-meter', viewBox: '0 0 100 1', preserveAspectRatio: 'none', 'aria-hidden': 'true'});
      meter.append(svgNode('rect', {width: '100', height: '1', fill: 'var(--surface-raised)'}),
        svgNode('rect', {width: 100 * Math.max(0, amount / maximum), height: '1', fill: 'currentColor'}));
      row.append(meter);
    }
    list.append(row);
  });
  return list;
}

const messageCount = (value) => integer.format(value);
const voiceHours = (value) => decimal.format(value) + ' h';
const share = (value) => decimal.format(value) + '%';
const nameLabel = ([name]) => node('span', '', name);
const peopleLabel = (people) => ([key]) => personLink(key, people[key]?.[0] || 'Member', people[key]?.[1] || '');
const duoLabel = (people) => ([first, second]) => {
  const group = node('span', 'duo-name');
  const render = peopleLabel(people);
  group.append(render([first]), node('span', '', '·'), render([second]));
  return group;
};

function activity(data) {
  const [element] = section('Activity', 'India Standard Time');
  const grid = node('div', 'card-grid activity-grid');
  const daily = card('Messages per day · last 90 days');
  daily.append(lineChart(data.days.map(([date]) => date), [
    {name: 'Messages', color: 'var(--accent)', values: data.days.map(([, count]) => count)},
    {name: '7-day average', color: 'var(--secondary)', values: data.days.map(([, , average]) => average)}
  ], 'Daily messages and 7-day moving average over the last 90 days'));
  if (data.peak) {
    const [date, count] = data.peak;
    daily.append(node('p', 'chart-note', 'Busiest day · ' + dateLabel(date, fullDate) + ' · ' + integer.format(count) + ' messages'));
  }
  const hourly = card('Messages by weekday and hour · all time');
  hourly.append(heatmap(data.heat));
  grid.append(daily, hourly);
  element.append(grid);
  return element;
}

function channels(data) {
  const [element, heading] = section('Channels');
  const container = card();
  function render(period) {
    const entries = [...(data[period] || [])];
    const other = entries.at(-1)?.[0] === 'Other channels' ? entries.pop()[1] : null;
    container.replaceChildren(rows(entries, nameLabel, messageCount, 'No public channel activity in this period.', true));
    if (other !== null) {
      const remainder = node('div', 'stat-row other-channels');
      remainder.append(node('span', 'row-label', 'Other channels'), node('span', 'row-value', integer.format(other)));
      container.append(remainder);
    }
  }
  heading.append(switcher(periods, 'Channel period', '7d', render));
  render('7d');
  element.append(container);
  return element;
}

const boards = [
  ['messages', 'Messages', messageCount],
  ['voice', 'Voice hours', voiceHours],
  ['people', 'People talked to', messageCount, 'Distinct people they replied to or mentioned'],
  ['night', 'Night owls', share, 'Share of messages from midnight to 05:00 IST · at least 300 messages'],
  ['points', 'House points', messageCount]
];

function leaderboards(data, people) {
  const [element, heading] = section('Leaderboards');
  const container = card();
  const results = node('div', 'board-results');
  results.setAttribute('role', 'region');
  let currentBoard = 'messages';
  let currentPeriod = '7d';
  function render() {
    const [, label, format, description] = boards.find(([key]) => key === currentBoard);
    results.setAttribute('aria-label', label);
    results.replaceChildren();
    if (description) results.append(node('p', 'section-note', description));
    results.append(rows(data[currentPeriod]?.[currentBoard] || [], peopleLabel(people), format, undefined, true));
  }
  heading.append(switcher(periods, 'Leaderboard period', currentPeriod, (period) => {
    currentPeriod = period;
    render();
  }));
  const categories = switcher(boards, 'Leaderboard stat', currentBoard, (board) => {
    currentBoard = board;
    render();
  });
  categories.classList.add('board-categories');
  render();
  container.append(categories, results);
  element.append(container);
  return element;
}

function duos(data, people) {
  const [element, heading] = section('Duos');
  const grid = node('div', 'card-grid');
  const voice = card('Voice besties');
  const replies = card('Reply duos');
  function render(period) {
    voice.replaceChildren(
      node('h3', '', 'Voice besties'),
      node('p', 'section-note', 'Time spent in the same voice channel'),
      rows(data[period]?.voice || [], duoLabel(people), voiceHours)
    );
    replies.replaceChildren(
      node('h3', '', 'Reply duos'),
      node('p', 'section-note', 'Replies exchanged in both directions'),
      rows(data[period]?.replies || [], duoLabel(people), messageCount)
    );
  }
  heading.append(switcher([['30d', '30 days'], ['all', 'All time']], 'Duos period', '30d', render));
  render('30d');
  grid.append(voice, replies);
  element.append(grid);
  return element;
}

function members(data) {
  const [element] = section('Membership', 'Last 26 weeks');
  const grid = node('div', 'card-grid');
  const movement = card('Joins and leaves per week');
  const labels = data.map(([week]) => week);
  movement.append(lineChart(labels, [
    {name: 'Joins', color: 'var(--accent)', values: data.map(([, joined]) => joined)},
    {name: 'Leaves', color: 'var(--negative)', values: data.map(([, , left]) => left)}
  ], 'Weekly joins and leaves over the last 26 weeks'),
  node('p', 'chart-note', 'Leaves show the latest recorded departure per member.'));
  grid.append(movement);
  if (data.some(([, , , total]) => Number.isFinite(total))) {
    const trend = card('Estimated member count');
    trend.append(lineChart(labels, [
      {name: 'Members', color: 'var(--accent)', values: data.map(([, , , total]) => total)}
    ], 'Estimated member count over the last 26 weeks'));
    grid.append(trend);
  } else {
    movement.classList.add('wide-card');
  }
  element.append(grid);
  return element;
}

function games(houses, sources) {
  const [element] = section('Games and houses');
  const grid = node('div', 'card-grid');
  const standing = card('Current house standings');
  standing.append(rows(houses, nameLabel, messageCount, 'No house standings available.', true));
  const points = card('Game points by source · this month');
  points.append(rows(sources, nameLabel, messageCount, 'No game points this month.', true));
  grid.append(standing, points);
  element.append(grid);
  return element;
}

function colorLabel(name, color) {
  const label = node('span', 'color-label');
  const chip = node('i');
  chip.setAttribute('aria-hidden', 'true');
  chip.style.backgroundColor = color;
  label.append(chip, node('span', '', name));
  return label;
}

function squadRace(squads, days) {
  const container = card('Squad standings');
  const standings = node('ol', 'rows');
  standings.setAttribute('aria-label', 'Squad rankings');
  const bars = squads.map((squad) => {
    const row = node('li', 'stat-row');
    const value = node('span', 'row-value');
    const track = node('span', 'race-track');
    const bar = node('i');
    bar.style.backgroundColor = squad.color;
    track.setAttribute('aria-hidden', 'true');
    track.append(bar);
    row.append(colorLabel(squad.name, squad.color), value, track);
    return {squad, row, value, bar};
  });
  container.append(standings);

  const latest = days.length - 1;
  let index = latest;
  let timer;
  const date = node('time', 'section-note');
  const scrubber = node('input');
  scrubber.type = 'range';
  scrubber.min = '0';
  scrubber.max = String(Math.max(0, latest));
  scrubber.setAttribute('aria-label', 'Standings date');
  const play = node('button', 'plain-button', 'Play race');
  play.type = 'button';
  const reducedMotion = window.matchMedia('(prefers-reduced-motion: reduce)');

  function show(point, animate = false) {
    index = point;
    if (days[point]) {
      date.dateTime = days[point].day;
      date.textContent = dateLabel(date.dateTime);
      scrubber.value = String(point);
      scrubber.setAttribute('aria-valuetext', date.textContent);
    }
    const scores = bars.map(({squad}) => point === latest ? squad.score : days[point].scores[squad.key]);
    const maximum = Math.max(1, ...scores);
    const ranked = bars.map((bar, i) => ({...bar, score: scores[i]})).sort((a, b) => b.score - a.score);
    const animateRows = animate && !reducedMotion.matches;
    const previous = animateRows ? bars.map(({row}) => row.getBoundingClientRect().top) : [];
    for (const {row, value, bar, score} of ranked) {
      value.textContent = integer.format(score);
      bar.style.width = 100 * Math.max(0, score / maximum) + '%';
      standings.append(row);
    }
    if (animateRows) {
      bars.forEach(({row}, i) => {
        const travel = previous[i] - row.getBoundingClientRect().top;
        if (travel) row.animate?.([{transform: `translateY(${travel}px)`}, {transform: 'none'}], {duration: 280});
      });
    }
  }

  function pause() {
    window.clearInterval(timer);
    timer = undefined;
    play.textContent = 'Play race';
  }

  show(latest);
  if (latest >= 1) {
    const controls = node('div', 'race-controls');
    controls.append(play, scrubber, date);
    container.append(controls);
    scrubber.addEventListener('input', () => {
      pause();
      show(Number(scrubber.value));
    });
    play.addEventListener('click', () => {
      if (timer !== undefined) {
        pause();
        return;
      }
      if (index === latest) show(0);
      play.textContent = 'Pause race';
      timer = window.setInterval(() => {
        show(index + 1, true);
        if (index === latest) pause();
      }, 800);
    });
  }
  return [container, pause];
}

function doomRaidHistory(raids) {
  if (!raids.length) return empty('Raid results will appear here.');
  const list = node('ul', 'rows');
  for (const raid of raids) {
    const row = node('li', 'stat-row raid-row');
    const when = new Date(raid.time * 1000);
    const time = node('time', '', raidTime.format(when));
    time.dateTime = when.toISOString();
    const outcome = node('span', raid.won ? 'raid-won' : 'raid-lost', raid.won ? 'Won' : 'Lost');
    const result = node('div');
    result.append(time);
    if (raid.final) result.append(node('span', 'raid-kind', 'Final Battle'));
    const stats = integer.format(raid.damage) + ' damage · ' + integer.format(raid.hitters) +
      (raid.hitters === 1 ? ' hitter' : ' hitters');
    row.append(result, outcome, node('div', 'section-note raid-stats', stats));
    list.append(row);
  }
  return list;
}

let pauseDoomsdayRace;

function showDoomsday(data, people) {
  pauseDoomsdayRace?.();
  pauseDoomsdayRace = undefined;
  const hero = node('div', 'hero');
  hero.append(node('h1', '', 'Doomsday'));

  const person = peopleLabel(people);
  const [leaders] = section('Solo leaderboard', 'Public scores');
  const leaderCard = card();
  const lookup = new Map(data.squads.map((squad) => [squad.key, squad]));
  const leaderboard = data.leaders.map(({handle, squad, score}) => [handle, lookup.get(squad), score]);
  leaderCard.append(rows(leaderboard, ([key, squad]) => {
    const member = node('div', 'doom-member');
    member.append(person([key]));
    if (squad) member.append(colorLabel(squad.name, squad.color));
    return member;
  }, messageCount, 'Event scores will appear here.'));
  leaders.append(leaderCard);

  const [squads] = section('Squads');
  if (data.squads.length) {
    const [standings, pauseRace] = squadRace(data.squads, data.days);
    pauseDoomsdayRace = pauseRace;
    const timeline = card('Leading squads by day');
    timeline.append(lineChart(data.days.map(({day}) => day), data.squads.slice(0, 6).map(({key, name, color}) => ({
      name, color, values: data.days.map(({scores}) => scores[key])
    })), 'Cumulative points for the six highest scoring public squads'));
    const squadCards = node('div', 'card-grid');
    squadCards.append(standings, timeline);
    squads.append(squadCards);
  } else {
    const waiting = card();
    waiting.append(empty('No public squads yet.'));
    squads.append(waiting);
  }

  const [stones] = section('Stone holders');
  const stoneCard = card();
  const stoneList = node('ul', 'rows');
  for (const {name, color, holder} of data.stones) {
    const row = node('li', 'stat-row stone-row');
    row.append(colorLabel(name, color), holder ? person([holder]) : node('span', 'section-note', 'No public holder'));
    stoneList.append(row);
  }
  stoneCard.append(data.stones.length ? stoneList : empty('Stone holders will appear here.'));
  stones.append(stoneCard);

  const [channels] = section('Channels Doom holds');
  const channelCard = card();
  const channelList = node('ul', 'rows');
  for (const channel of data.channels) channelList.append(node('li', 'stat-row held-channel', '#' + channel));
  channelCard.append(data.channels.length ? channelList : empty('Doom holds no public channels.'));
  channels.append(channelCard);
  const holdings = node('div', 'card-grid');
  holdings.append(stones, channels);

  const [raids] = section('Raid history');
  const raidCard = card();
  raidCard.append(doomRaidHistory(data.raids));
  raids.append(raidCard);

  doomsday.replaceChildren(hero, leaders, squads, holdings, raids);
}

function showServer(data) {
  const hero = node('div', 'hero');
  hero.append(node('h1', 'server-title', 'Server stats'));
  const totals = node('div', 'tile-grid');
  const tiles = [
    ['Members now', data.tiles.members], ['Messages today', data.tiles.today],
    ['Messages · 7 days', data.tiles.week], ['Messages · all time', data.tiles.all],
    ['Voice hours · 7 days', data.tiles.voiceWeek, decimal], ['Voice hours · all time', data.tiles.voiceAll, decimal],
    ['People active today', data.tiles.active], ['Joins · 7 days', data.tiles.joins]
  ];
  for (const [label, amount, formatter = integer] of tiles) {
    totals.append(tile(label, Number.isFinite(amount) ? formatter.format(amount) : '—'));
  }
  hero.append(totals);
  overview.replaceChildren(
    hero, activity(data.activity), channels(data.channels), leaderboards(data.boards, data.people),
    duos(data.duos, data.people), members(data.membership), games(data.houses, data.sources)
  );
}

function rankInfo(rank, percentile) {
  if (!Number.isFinite(rank) || rank <= 0) return 'Unranked';
  return 'Rank ' + integer.format(rank) + (Number.isFinite(percentile) ? ' · ' + decimal.format(percentile) + 'th percentile' : '');
}

function showPerson(data) {
  const [name, avatar, house] = data.person;
  const hero = node('div', 'hero');
  const back = node('a', 'back-link', '← Server overview');
  back.href = '/stats';
  const title = node('div', 'person-title');
  const identity = node('div');
  identity.append(node('h1', '', name));
  if (house) identity.append(node('p', '', house));
  title.append(badge(name, avatar || ''), identity);
  const compare = node('button', 'plain-button', 'Compare with server');
  compare.type = 'button';
  compare.addEventListener('click', () => {
    selectView('explore', true);
    exploreButton.focus();
  });
  hero.append(back, title, compare);

  const [summary] = section('Stats and ranks');
  const totals = node('div', 'tile-grid');
  const ranked = [
    ['Messages · all time', data.messages.all, messageCount], ['Messages · 30 days', data.messages['30d'], messageCount],
    ['Messages · 7 days', data.messages['7d'], messageCount], ['Voice hours · all time', data.voice.all, decimal.format],
    ['Voice hours · 30 days', data.voice['30d'], decimal.format]
  ];
  for (const [label, [value, rank, percentile], format] of ranked) {
    totals.append(tile(label, format(value), rankInfo(rank, percentile)));
  }
  totals.append(tile('House points', messageCount(data.points)));
  summary.append(totals);

  const [patterns] = section('Activity', 'India Standard Time');
  const patternGrid = node('div', 'card-grid activity-grid');
  const daily = card('Messages per day · last 90 days');
  daily.append(lineChart(data.days.map(([date]) => date), [
    {name: 'Messages', color: 'var(--accent)', values: data.days.map(([, count]) => count)}
  ], 'Daily messages over the last 90 days'));
  const busiest = card('Busiest hours');
  busiest.append(hoursChart(data.hours));
  patternGrid.append(daily, busiest);
  patterns.append(patternGrid);

  const [details] = section('Channels and connections', 'All time');
  const grid = node('div', 'card-grid');
  const inChannels = card('Top public channels');
  inChannels.append(rows(data.channels, nameLabel, messageCount, 'No public channel activity.', true));
  const besties = card('Voice besties');
  const partners = card('People they talk to');
  const personName = ([key, display]) => personLink(key, display);
  besties.append(rows(data.besties, personName, voiceHours, 'No shared voice time.'));
  partners.append(rows(data.partners, personName, messageCount, 'No reply or mention activity.'));
  grid.append(inChannels, besties, partners);
  details.append(grid);
  overview.replaceChildren(hero, summary, patterns, details);
  document.title = name + ' · Server stats';
}

const memberSearch = byId('member-search');
const memberQuery = byId('member-query');
const memberResults = byId('member-results');
const memberOptions = byId('member-options');
const searchStatus = byId('search-status');
const searchPageSize = 15;
let searchableMembers = [];
let searchPage = 0;
let searchIndex = -1;

function hideSearch() {
  memberResults.hidden = true;
  memberQuery.setAttribute('aria-expanded', 'false');
  memberQuery.removeAttribute('aria-activedescendant');
  searchIndex = -1;
}

function search(normalizeReset = false) {
  if (normalizeReset) searchPage = 0;
  const query = memberQuery.value.trim().normalize('NFKC').toLocaleLowerCase();
  if (!query) {
    searchStatus.textContent = '';
    hideSearch();
    return;
  }
  const matches = searchableMembers.filter(([, , , normalized]) => normalized.includes(query));
  searchStatus.textContent = matches.length === 1 ? '1 matching member.' : integer.format(matches.length) + ' matching members.';
  memberOptions.replaceChildren();
  for (const button of memberResults.querySelectorAll('button')) button.remove();
  memberResults.hidden = false;
  memberQuery.setAttribute('aria-expanded', 'true');
  memberQuery.removeAttribute('aria-activedescendant');
  searchIndex = -1;
  const start = searchPage * searchPageSize;
  if (!matches.length) memberOptions.append(node('p', 'empty search-empty', 'No matching members.'));
  matches.slice(start, start + searchPageSize).forEach(([key, name, avatar], index) => {
    const link = personLink(key, name, avatar || '');
    link.id = 'member-match-' + index;
    link.setAttribute('role', 'option');
    link.setAttribute('aria-selected', 'false');
    link.tabIndex = -1;
    memberOptions.append(link);
  });
  const movePage = (offset, label) => {
    const button = node('button', 'plain-button', label);
    button.type = 'button';
    button.addEventListener('click', () => {
      searchPage += offset;
      search();
      memberResults.scrollTop = 0;
      memberQuery.focus();
    });
    memberResults.append(button);
  };
  if (start + searchPageSize < matches.length) movePage(1, 'Show more matches');
  if (searchPage > 0) movePage(-1, 'Previous matches');
}

memberQuery.addEventListener('input', () => search(true));
memberQuery.addEventListener('focus', () => {
  if (memberResults.hidden) search();
});
memberQuery.addEventListener('keydown', (event) => {
  if (event.key === 'Escape') {
    hideSearch();
    return;
  }
  const options = Array.from(memberOptions.querySelectorAll('[role="option"]'));
  if (!options.length || memberResults.hidden) return;
  if (event.key === 'Enter') {
    event.preventDefault();
    options[Math.max(0, searchIndex)].click();
  }
  if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
    event.preventDefault();
    options[searchIndex]?.setAttribute('aria-selected', 'false');
    const direction = event.key === 'ArrowDown' ? 1 : -1;
    searchIndex = searchIndex < 0 && direction < 0 ? options.length - 1 :
      (searchIndex + direction + options.length) % options.length;
    const selected = options[searchIndex];
    selected.setAttribute('aria-selected', 'true');
    memberQuery.setAttribute('aria-activedescendant', selected.id);
    selected.scrollIntoView({block: 'nearest'});
  }
});
document.addEventListener('pointerdown', (event) => {
  if (!memberSearch.contains(event.target)) hideSearch();
});
memberSearch.addEventListener('focusout', (event) => {
  if (!memberSearch.contains(event.relatedTarget)) hideSearch();
});

let snapshotAt;
function updateAge() {
  if (!Number.isFinite(snapshotAt)) return;
  const value = byId('updated');
  const minutes = Math.max(0, Math.floor((Date.now() / 1000 - snapshotAt) / 60));
  value.textContent = 'Updated ' + integer.format(minutes) + ' min ago';
  value.dateTime = new Date(snapshotAt * 1000).toISOString();
  value.hidden = false;
}

function serverHeader(data) {
  snapshotAt = data.updated;
  updateAge();
  if (data.server.name) byId('server-name').textContent = data.server.name;
  const image = imageFor(data.server.icon);
  if (image) {
    const mark = byId('server-mark');
    image.loading = 'eager';
    image.addEventListener('load', () => mark.replaceChildren(image), {once: true});
    if (image.complete && image.naturalWidth) mark.replaceChildren(image);
  }
  searchableMembers = Object.entries(data.people)
    .map(([key, [name, avatar]]) => [key, name, avatar, name.normalize('NFKC').toLocaleLowerCase()])
    .sort((a, b) => a[1].localeCompare(b[1]));
  memberSearch.hidden = !searchableMembers.length;
}

async function jsonAt(path) {
  const response = await fetch(path, {credentials: 'omit'});
  if (!response.ok) {
    const error = new Error('Stats response ' + response.status);
    error.status = response.status;
    throw error;
  }
  return response.json();
}

function showProblem(container, label, retry) {
  const problem = node('div', 'notice');
  const message = node('p', '', label);
  message.setAttribute('role', 'status');
  problem.append(message);
  if (retry) {
    const button = node('button', 'plain-button', 'Try again');
    button.type = 'button';
    button.addEventListener('click', retry, {once: true});
    problem.append(button);
  }
  container.replaceChildren(problem);
}

function requestOverview() {
  overview.replaceChildren(node('p', 'notice', 'Loading stats…'));
  if (activeView === 'doomsday') {
    const loading = node('p', 'notice', 'Loading Doomsday…');
    loading.setAttribute('role', 'status');
    doomsday.replaceChildren(loading);
  }
  const server = jsonAt('/stats/api/server.json').then((data) => {
    serverHeader(data);
    doomsdayAvailable = Boolean(data.doomsday);
    doomsdayButton.hidden = !doomsdayAvailable;
    if (doomsdayAvailable) showDoomsday(data.doomsday, data.people);
    else if (activeView === 'doomsday') selectView('overview');
    return data;
  }).catch((error) => {
    if (activeView === 'doomsday') showProblem(doomsday, 'Doomsday stats are temporarily unavailable.', requestOverview);
    throw error;
  });
  if (!handle) {
    server.then(showServer).catch(() => showProblem(overview, 'Server stats are temporarily unavailable.', requestOverview));
    return;
  }
  server.catch(() => {});
  jsonAt('/stats/api/u/' + encodeURIComponent(handle) + '.json').then((data) => {
    snapshotAt = data.updated;
    updateAge();
    showPerson(data);
  }).catch((error) => {
    const missing = error.status === 404;
    showProblem(overview, missing ? 'Member stats were not found.' : 'Member stats are temporarily unavailable.',
      missing ? null : requestOverview);
  });
}

let activeView;
let doomsdayAvailable;
let exploreCleanup;
let generation = 0;

function viewInURL() {
  const params = new URLSearchParams(location.search);
  if (params.get('view') === 'doomsday') return 'doomsday';
  return params.get('view') === 'explore' || exploreKeys.some((key) => params.has(key)) ? 'explore' : 'overview';
}

function selectView(view, push = false) {
  if (view === 'doomsday' && doomsdayAvailable === false) view = 'overview';
  if (activeView === view) return;
  const current = ++generation;
  activeView = view;
  if (push) {
    const url = new URL(location.href);
    if (view === 'overview') url.searchParams.delete('view');
    else url.searchParams.set('view', view);
    if (view !== 'explore') for (const key of exploreKeys) url.searchParams.delete(key);
    history.pushState(null, '', url);
  }
  for (const [key, [panel, button]] of Object.entries(views)) {
    panel.hidden = key !== view;
    if (key === view) button.setAttribute('aria-current', 'page');
    else button.removeAttribute('aria-current');
  }
  pauseDoomsdayRace?.();
  exploreCleanup?.();
  exploreCleanup = undefined;
  if (view !== 'explore') return;
  function load() {
    const loading = node('p', 'notice', 'Loading Explore…');
    loading.setAttribute('role', 'status');
    explore.replaceChildren(loading);
    import('./explore.js').then(({mountExplore}) => {
      if (generation === current) {
        exploreCleanup = mountExplore(explore, {personHandle: handle});
      }
    }).catch(() => {
      if (generation === current) showProblem(explore, 'Explore is temporarily unavailable.', load);
    });
  }
  load();
}

for (const [view, [, button]] of Object.entries(views)) {
  button.addEventListener('click', () => selectView(view, true));
}
window.addEventListener('popstate', () => selectView(viewInURL()));
window.setInterval(updateAge, 30_000);
selectView(viewInURL());
requestOverview();
