const statLabels = {
  messages: 'Messages',
  voice: 'Voice hours',
  people: 'People talked to',
  repliesGiven: 'Replies given',
  repliesReceived: 'Replies received',
  mentionsGiven: 'Mentions given',
  mentionsReceived: 'Mentions received',
  night: 'Night-owl share',
  early: 'Early-bird share',
  weekend: 'Weekend share',
  days: 'Active days',
  streak: 'Longest streak',
  points: 'House points',
  membership: 'Joins/leaves',
};
const messageStats = new Set(['messages', 'night', 'early', 'weekend', 'days', 'streak']);
const shareStats = new Set(['night', 'early', 'weekend']);
const personalStats = Object.keys(statLabels).filter(key => key !== 'membership');
const seriesColors = ['#5384f6', '#da7439', '#28a488', '#b368d8'];
const integer = new Intl.NumberFormat();
const decimal = new Intl.NumberFormat(undefined, { maximumFractionDigits: 1 });
const compact = new Intl.NumberFormat(undefined, { notation: 'compact', maximumFractionDigits: 1 });
const monthName = new Intl.DateTimeFormat(undefined, { month: 'long', year: 'numeric', timeZone: 'UTC' });
const shortDate = new Intl.DateTimeFormat(undefined, { month: 'short', day: 'numeric', timeZone: 'UTC' });
const dayMilliseconds = 86_400_000;
const publicOnly = '~public';
const svgNamespace = 'http://www.w3.org/2000/svg';
let dataPromise;

function readExplore() {
  dataPromise ??= fetch('/stats/api/explore.json', { credentials: 'omit' })
    .then(response => {
      if (!response.ok) throw new Error('Explorer data unavailable');
      return response.json();
    })
    .then(data => {
      if (!data.packed) return data;
      const compressed = new Blob([bytes(data.packed)]).stream();
      return new Response(compressed.pipeThrough(new DecompressionStream('gzip'))).json();
    })
    .then(data => ({
      ...data,
      firstDay: dateNumber(data.start),
      lastDay: dateNumber(data.today),
      personIndex: new Map(data.people.map(([handle], index) => [handle, index])),
      channelIndex: new Map(data.channels.map(([slug], index) => [slug, index + 1])),
      messages: data.messages.map(bytes),
      voice: data.voice.map(bytes),
      points: data.points.map(bytes),
      otherMessages: bytes(data.otherMessages || ''),
      otherVoice: bytes(data.otherVoice || ''),
      otherPoints: bytes(data.otherPoints || ''),
      pairs: data.pairs.map(([a, b, encoded]) => [a, b, bytes(encoded)]),
      replyPairs: data.replyPairs ? new Set(data.replyPairs.map(([a, b]) => a + ':' + b)) : null,
    }))
    .catch(error => {
      dataPromise = undefined;
      throw error;
    });
  return dataPromise;
}

function bytes(encoded) {
  return Uint8Array.from(atob(encoded), character => character.charCodeAt(0));
}

function stream(data) {
  let cursor = 0;
  return {
    get more() { return cursor < data.length; },
    take() {
      let value = 0;
      let power = 1;
      while (cursor < data.length) {
        const byte = data[cursor++];
        value += (byte & 127) * power;
        if (byte < 128) return value;
        power *= 128;
      }
      throw new Error('Incomplete stats data');
    },
  };
}

function dateNumber(date) {
  if (!/^\d{4}-\d{2}-\d{2}$/.test(date || '')) return NaN;
  const day = Date.parse(date + 'T00:00:00Z') / dayMilliseconds;
  return Number.isFinite(day) && dateLabel(day) === date ? day : NaN;
}

function dateLabel(day) {
  return new Date(day * dayMilliseconds).toISOString().slice(0, 10);
}

function weekday(day) {
  return (day + 3) % 7;
}

function queryState(data, person) {
  const query = new URLSearchParams(location.search);
  const string = (key, fallback = '') => query.get(key) || fallback;
  const stat = string('stat', 'messages');
  const period = string('period', '7d');
  const channel = string('channel');
  const selected = [...new Set(string('compare').split(','))]
    .filter(handle => data.personIndex.has(handle)).slice(0, 4);
  const hours = /^(\d{1,2})-(\d{1,2})$/.exec(string('hours'));
  const from = string('from');
  const to = string('to');
  const pair = query.get('pair') ?? person;
  return {
    stat: Object.hasOwn(statLabels, stat) && !(person && stat === 'membership') ? stat : 'messages',
    period: ['today', 'yesterday', '7d', '30d', 'month', 'all', 'custom'].includes(period)
      || data.months.includes(period) ? period : '7d',
    chart: ['bars', 'line', 'heatmap'].includes(string('chart'))
      ? string('chart') : selected.length || person ? 'line' : 'bars',
    channel: data.channelIndex.has(channel) ? channel : publicOnly,
    hourFrom: hours ? Math.min(23, Number(hours[1]), Number(hours[2])) : 0,
    hourTo: hours ? Math.min(23, Math.max(Number(hours[1]), Number(hours[2]))) : 23,
    from: Number.isFinite(dateNumber(from)) ? from : dateLabel(Math.max(data.firstDay, data.lastDay - 6)),
    to: Number.isFinite(dateNumber(to)) ? to : data.today,
    compare: selected,
    pair: data.personIndex.has(pair) ? pair : '',
    pairStat: string('pairStat') === 'replies' ? 'replies' : 'voice',
  };
}

function shareQuery(state, person) {
  const query = new URLSearchParams({
    view: 'explore',
    stat: state.stat,
    period: state.period,
    chart: state.chart,
  });
  if (state.period === 'custom') {
    query.set('from', state.from);
    query.set('to', state.to);
  }
  if (state.channel !== publicOnly) query.set('channel', state.channel);
  if (state.hourFrom !== 0 || state.hourTo !== 23) query.set('hours', state.hourFrom + '-' + state.hourTo);
  if (state.compare.length) query.set('compare', state.compare.join(','));
  if (state.pair || person) query.set('pair', state.pair);
  if (state.pairStat === 'replies') query.set('pairStat', 'replies');
  history.replaceState(history.state, '', location.pathname + '?' + query);
}

function getWindow(data, state) {
  let first = data.firstDay;
  let last = data.lastDay;
  switch (state.period) {
    case 'today': first = last; break;
    case 'yesterday': first = --last; break;
    case '7d': first = last - 6; break;
    case '30d': first = last - 29; break;
    case 'month': first = dateNumber(data.today.slice(0, 7) + '-01'); break;
    case 'custom': {
      const from = dateNumber(state.from);
      const to = dateNumber(state.to);
      if (!Number.isFinite(from) || !Number.isFinite(to) || from > to) return null;
      first = Math.max(from, data.firstDay);
      last = Math.min(to, data.lastDay);
      break;
    }
    case 'all': break;
    default: {
      first = dateNumber(state.period + '-01');
      const next = new Date(first * dayMilliseconds);
      next.setUTCMonth(next.getUTCMonth() + 1);
      last = Math.min(last, next.getTime() / dayMilliseconds - 1);
    }
  }
  return first <= last ? { first, last, length: last - first + 1 } : null;
}

function messageCounts() {
  return { messages: 0, night: 0, early: 0, weekend: 0, days: 0, streak: 0, run: 0, previous: -Infinity };
}

function addMessages(day, counts, all, night, early) {
  if (!all) return;
  counts.messages += all;
  counts.night += night;
  counts.early += early;
  counts.weekend += weekday(day) >= 5 ? all : 0;
  counts.days++;
  counts.run = day === counts.previous + 1 ? counts.run + 1 : 1;
  counts.streak = Math.max(counts.streak, counts.run);
  counts.previous = day;
}

function newTrend() {
  return { days: new Map(), heat: new Float64Array(168) };
}

function dayValues(trend, day) {
  if (!trend) return null;
  if (!trend.days.has(day)) trend.days.set(day, {});
  return trend.days.get(day);
}

function addValue(row, stat, value) {
  if (row && value) row[stat] = (row[stat] || 0) + value;
}

function forDayStream(encoded, firstDay, last, each) {
  const data = stream(encoded);
  let day = firstDay;
  while (data.more) {
    day += data.take();
    if (day > last) break;
    each(data, day);
  }
}

function forHourMask(data, mask, each) {
  while (mask) {
    const hour = 31 - Math.clz32(mask & -mask);
    each(hour, data.take());
    mask &= mask - 1;
  }
}

function collectMessages(data, scope, summary, trends, server) {
  const channel = data.channelIndex.get(scope.channel);
  const inScope = group => scope.channel === publicOnly ? group !== 0 : group === channel;
  const inHours = hour => hour >= scope.hourFrom && hour <= scope.hourTo;
  function collect(encoded, index) {
    const trend = trends.get(index);
    forDayStream(encoded, data.firstDay, scope.last, (reader, day) => {
      const groupCount = reader.take();
      let group = 0;
      let all = 0;
      let night = 0;
      let early = 0;
      for (let i = 0; i < groupCount; i++) {
        group += reader.take();
        const mask = reader.take();
        const included = day >= scope.first && inScope(group);
        forHourMask(reader, mask, (hour, count) => {
          if (!included || !inHours(hour)) return;
          all += count;
          if (hour < 5) night += count;
          else if (hour < 9) early += count;
          const cell = weekday(day) * 24 + hour;
          server.heat[cell] += count;
          if (trend) trend.heat[cell] += count;
        });
      }
      if (!all) return;
      const values = dayValues(trend, day);
      if (index !== undefined) addMessages(day, summary[index], all, night, early);
      addValue(values, 'messages', all);
      addValue(values, 'night', night);
      addValue(values, 'early', early);
      const shared = dayValues(server, day);
      addValue(shared, 'messages', all);
      addValue(shared, 'night', night);
      addValue(shared, 'early', early);
    });
  }
  data.messages.forEach(collect);
  collect(data.otherMessages);
}

function collectTotals(data, scope, summary, trends, server, key, anonymous) {
  function collect(encoded, index) {
    const trend = trends.get(index);
    forDayStream(encoded, data.firstDay, scope.last, (reader, day) => {
      const raw = reader.take();
      if (day < scope.first || !raw) return;
      const value = key === 'points' ? (raw % 2 ? -(raw + 1) / 2 : raw / 2) : raw;
      addValue(summary[index], key, value);
      addValue(dayValues(trend, day), key, value);
      addValue(dayValues(server, day), key, value);
    });
  }
  data[key].forEach(collect);
  collect(anonymous);
}

function collectPairs(data, scope, summary, trends, server) {
  const pairs = [];
  const directions = ['repliesGiven', 'repliesReceived', 'mentionsGiven', 'mentionsReceived'];
  for (const [a, b, encoded] of data.pairs) {
    let overlap = 0;
    let replies = 0;
    let interacted = false;
    const aTrend = trends.get(a);
    const bTrend = trends.get(b);
    forDayStream(encoded, data.firstDay, scope.last, (reader, day) => {
      const mask = reader.take();
      let dailyInteraction = false;
      forHourMask(reader, mask, (bit, count) => {
        if (day < scope.first || !count) return;
        if (!bit) {
          overlap += count;
          return;
        }
        const direction = bit - 1;
        const from = directions[direction];
        const to = directions[direction ^ 1];
        addValue(summary[a], from, count);
        addValue(summary[b], to, count);
        addValue(dayValues(aTrend, day), from, count);
        addValue(dayValues(bTrend, day), to, count);
        const shared = dayValues(server, day);
        addValue(shared, from, count);
        addValue(shared, to, count);
        if (direction < 2) replies += count;
        dailyInteraction = true;
      });
      if (dailyInteraction) {
        interacted = true;
        addValue(dayValues(aTrend, day), 'people', 1);
        addValue(dayValues(bTrend, day), 'people', 1);
        const shared = dayValues(server, day);
        const partners = (shared.partners ??= new Set());
        partners.add(a);
        partners.add(b);
      }
    });
    if (interacted) {
      addValue(summary[a], 'people', 1);
      addValue(summary[b], 'people', 1);
    }
    const publicReplies = !data.replyPairs || data.replyPairs.has(a + ':' + b) ? replies : 0;
    if (overlap || publicReplies) pairs.push({ a, b, voice: overlap, replies: publicReplies });
  }
  return pairs;
}

function analyze(data, scope, selected) {
  const summary = data.people.map(messageCounts);
  const trends = new Map(selected.map(index => [index, newTrend()]));
  const server = newTrend();
  collectMessages(data, scope, summary, trends, server);
  collectTotals(data, scope, summary, trends, server, 'voice', data.otherVoice);
  collectTotals(data, scope, summary, trends, server, 'points', data.otherPoints);
  const pairs = collectPairs(data, scope, summary, trends, server);
  for (const [offset, joins, leaves] of data.membership) {
    const day = data.firstDay + offset;
    if (day < scope.first || day > scope.last) continue;
    const values = dayValues(server, day);
    values.joins = joins;
    values.leaves = leaves;
  }
  return { summary, trends, server, pairs };
}

function metric(row, stat) {
  const value = row[stat] || 0;
  if (shareStats.has(stat)) return row.messages ? value / row.messages : null;
  return stat === 'voice' ? value / 3600 : value;
}

function valueLabel(value, stat) {
  if (value === null) return '—';
  if (shareStats.has(stat)) return decimal.format(value * 100) + '%';
  return stat === 'voice' ? decimal.format(value) + ' h' : integer.format(value);
}

function seriesValues(trend, scope, stat) {
  let run = 0;
  return Array.from({ length: scope.length }, (_, index) => {
    const day = scope.first + index;
    const values = trend.days.get(day) || {};
    switch (stat) {
      case 'streak': return run = values.messages ? run + 1 : 0;
      case 'days': return values.messages ? 1 : 0;
      case 'weekend': return values.messages ? Number(weekday(day) >= 5) : null;
      case 'people': return values.partners?.size ?? values.people ?? 0;
      default: return metric(values, stat);
    }
  });
}

function html(tag, properties = {}, ...children) {
  const element = document.createElement(tag);
  for (const [key, value] of Object.entries(properties)) {
    if (key in element) element[key] = value;
    else element.setAttribute(key, value);
  }
  element.append(...children);
  return element;
}

function svgElement(tag, properties = {}, value) {
  const element = document.createElementNS(svgNamespace, tag);
  for (const [key, content] of Object.entries(properties)) element.setAttribute(key, content);
  if (value !== undefined) element.textContent = value;
  return element;
}

function personLink(data, index, withAvatar = true) {
  const [handle, name, avatar] = data.people[index];
  const link = html('a', { className: 'explore-person', href: '/stats/u/' + encodeURIComponent(handle) });
  if (withAvatar && avatar) {
    link.append(html('img', { alt: '', width: 32, height: 32, src: avatar, loading: 'lazy', referrerPolicy: 'no-referrer' }));
  }
  link.append(html('span', {}, name));
  return link;
}

function option(value, label) {
  return html('option', { value }, label);
}

function labeled(label, element) {
  return html('label', { className: 'explore-field' }, html('span', {}, label), element);
}

function segment(labels, onChange, label) {
  const group = html('div', { className: 'explore-segment', role: 'group', 'aria-label': label });
  const buttons = Object.entries(labels).map(([value, caption]) => {
    const button = html('button', { type: 'button' }, caption);
    button.addEventListener('click', () => onChange(value));
    group.append(button);
    return [value, button];
  });
  return {
    group,
    update(selected, available = () => true) {
      for (const [value, button] of buttons) {
        button.hidden = !available(value);
        button.setAttribute('aria-pressed', String(value === selected));
      }
    },
  };
}

function makeTable(headers) {
  const table = html('table', { className: 'explore-table' });
  table.append(html('thead', {}, html('tr', {}, ...headers.map(header => html('th', { scope: 'col' }, header)))));
  const body = html('tbody');
  table.append(body);
  return { wrapper: html('div', { className: 'explore-table-wrap' }, table), body };
}

function row(body, label, cells) {
  body.append(html('tr', {}, html('th', { scope: 'row' }, label), ...cells.map(value => html('td', {}, value))));
}

function showPage(container, rows, render, pageSize = 100) {
  let page = 0;
  const items = html('div');
  const back = html('button', { type: 'button' }, 'Previous');
  const more = html('button', { type: 'button' }, 'Show more');
  const status = html('span', { 'aria-live': 'polite' });
  const actions = html('div', { className: 'explore-pages', hidden: rows.length <= pageSize }, back, status, more);
  const redraw = () => {
    const start = page * pageSize;
    const end = Math.min(rows.length, start + pageSize);
    items.replaceChildren(render(rows.slice(start, end), start));
    back.disabled = page === 0;
    more.disabled = end >= rows.length;
    status.textContent = integer.format(start + 1) + '–' + integer.format(end) + ' of ' + integer.format(rows.length);
  };
  back.onclick = () => { page--; redraw(); };
  more.onclick = () => { page++; redraw(); };
  container.replaceChildren(items, actions);
  redraw();
}

function searchPicker(data, label, onPick, include) {
  const field = html('input', { type: 'search', placeholder: 'Search names', autocomplete: 'off' });
  const results = html('div', { className: 'explore-search-results' });
  const wrapper = html('div', { className: 'explore-picker' }, labeled(label, field), results);
  function update() {
    const term = field.value.trim().toLocaleLowerCase();
    if (!term) {
      results.replaceChildren();
      return;
    }
    const matching = [];
    data.people.forEach(([handle, name], index) => {
      if (include(handle) && name.toLocaleLowerCase().includes(term)) matching.push(index);
    });
    if (!matching.length) {
      results.replaceChildren(html('p', { className: 'explore-muted', role: 'status' }, 'No matching people'));
      return;
    }
    showPage(results, matching, selection => html('div', { className: 'explore-search-options' }, ...selection.map(index => {
      const [handle, name, avatar] = data.people[index];
      const button = html('button', { type: 'button' });
      if (avatar) button.append(html('img', { alt: '', width: 25, height: 25, src: avatar, loading: 'lazy', referrerPolicy: 'no-referrer' }));
      button.append(html('span', {}, name));
      button.onclick = () => {
        field.value = '';
        onPick(handle);
        field.focus();
      };
      return button;
    })), 12);
  }
  field.addEventListener('input', update);
  return { wrapper, field, update };
}

function lineChart(scope, series, stat) {
  const width = 640;
  const height = 220;
  const plot = { left: 56, right: 623, top: 14, bottom: 180 };
  let high = 0;
  let low = 0;
  for (const item of series) {
    for (const value of item.values) {
      if (value === null) continue;
      high = Math.max(high, value);
      low = Math.min(low, value);
    }
  }
  if (shareStats.has(stat)) high = 1;
  else if (high === low) high = 1;
  const x = index => plot.left + (scope.length === 1 ? .5 : index / (scope.length - 1)) * (plot.right - plot.left);
  const y = value => plot.bottom - (value - low) * (plot.bottom - plot.top) / (high - low);
  const chart = svgElement('svg', { viewBox: '0 0 ' + width + ' ' + height, role: 'img', 'aria-label': statLabels[stat] + ' over time' });
  for (let tick = 0; tick <= 4; tick++) {
    const value = low + (high - low) * tick / 4;
    const position = y(value);
    chart.append(
      svgElement('line', { x1: plot.left, x2: plot.right, y1: position, y2: position, class: 'explore-grid-line' }),
      svgElement('text', { x: plot.left - 8, y: position + 4, 'text-anchor': 'end' }, shareStats.has(stat) ? Math.round(value * 100) + '%' : compact.format(value)),
    );
  }
  const ticks = Math.min(scope.length, 4);
  for (let tick = 0; tick < ticks; tick++) {
    const index = ticks === 1 ? 0 : Math.round(tick * (scope.length - 1) / (ticks - 1));
    chart.append(svgElement('text', { x: x(index), y: plot.bottom + 24, 'text-anchor': 'middle' },
      shortDate.format(dayMilliseconds * (scope.first + index))));
  }
  for (const [index, item] of series.entries()) {
    const color = seriesColors[index];
    let path = '';
    let last = false;
    for (const [offset, value] of item.values.entries()) {
      if (value === null) {
        last = false;
        continue;
      }
      path += (last ? 'L' : 'M') + x(offset).toFixed(1) + ',' + y(value).toFixed(1);
      if (!last && (offset === item.values.length - 1 || item.values[offset + 1] === null)) {
        const dot = svgElement('circle', { cx: x(offset), cy: y(value), r: 2.8, fill: color });
        dot.append(svgElement('title', {}, item.name + ' · ' + dateLabel(scope.first + offset) + ' · ' + valueLabel(value, stat)));
        chart.append(dot);
      }
      last = true;
    }
    const line = svgElement('path', { d: path, stroke: color, 'stroke-width': 2.5, fill: 'none', 'vector-effect': 'non-scaling-stroke' });
    line.append(svgElement('title', {}, item.name));
    chart.append(line);
  }
  const legend = html('div', { className: 'explore-legend' }, ...series.map(({ name }, index) => {
    const mark = html('span');
    mark.style.backgroundColor = seriesColors[index];
    return html('span', {}, mark, name);
  }));
  return html('figure', { className: 'explore-figure' }, chart, legend);
}

function heatmap(values, caption) {
  const chart = svgElement('svg', { viewBox: '0 0 600 175', role: 'img', 'aria-label': caption + ' by hour and weekday in IST' });
  const maximum = Math.max(1, ...values);
  const weekdays = ['Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat', 'Sun'];
  for (const [day, dayLabel] of weekdays.entries()) {
    chart.append(svgElement('text', { x: 0, y: 31 + day * 20 }, dayLabel));
    for (let hour = 0; hour < 24; hour++) {
      const x = 37 + 23 * hour;
      if (!day && hour % 3 === 0) chart.append(svgElement('text', { x, y: 13 }, String(hour).padStart(2, '0')));
      const count = values[24 * day + hour];
      const cell = svgElement('rect', {
        x, y: 18 + 20 * day, width: 21, height: 18, rx: 3,
        class: count ? 'explore-heat-value' : 'explore-heat-empty',
        opacity: count ? .23 + .77 * Math.sqrt(count / maximum) : 1,
      });
      cell.append(svgElement('title', {}, dayLabel + ' ' + String(hour).padStart(2, '0') + ':00 IST · ' + integer.format(count)));
      chart.append(cell);
    }
  }
  return html('figure', { className: 'explore-figure' }, chart, html('figcaption', {}, caption));
}

function ranking(data, stat, summary) {
  const ranked = summary
    .map((person, index) => ({ index, value: metric(person, stat), rank: 0 }))
    .filter(person => person.value !== null)
    .sort((a, b) => b.value - a.value || data.people[a.index][1].localeCompare(data.people[b.index][1]));
  ranked.forEach((person, index) => {
    person.rank = index && person.value === ranked[index - 1].value ? ranked[index - 1].rank : index + 1;
  });
  return ranked;
}

function leaderboard(container, data, summary, stat) {
  const ranked = ranking(data, stat, summary).filter(person => person.value !== 0);
  if (!ranked.length) {
    container.replaceChildren(html('p', { className: 'explore-muted' }, 'No activity in this range.'));
    return;
  }
  const high = Math.max(Math.abs(ranked[0].value), Math.abs(ranked.at(-1).value));
  showPage(container, ranked, people => html('div', { className: 'explore-bars' }, ...people.map(({ index, value, rank }) => {
    const fill = html('span', { 'aria-hidden': 'true' });
    fill.style.width = (Math.abs(value) / high * 100) + '%';
    if (value < 0) fill.classList.add('negative');
    return html('div', { className: 'explore-bar' },
      html('span', { className: 'explore-rank', 'aria-label': 'Rank ' + rank }, String(rank)),
      personLink(data, index),
      html('div', { className: 'explore-bar-track' }, fill),
      html('strong', {}, valueLabel(value, stat)));
  })));
}

function selectedSummary(data, summary, selected) {
  const table = makeTable(['Stat', ...selected.map(index => personLink(data, index, false))]);
  for (const stat of personalStats) {
    row(table.body, statLabels[stat], selected.map(index => valueLabel(metric(summary[index], stat), stat)));
  }
  return table.wrapper;
}

function personSummary(data, summary, index) {
  const table = makeTable(['Stat', 'Value', 'Rank', 'Percentile']);
  for (const stat of personalStats) {
    const ranked = ranking(data, stat, summary);
    const person = ranked.find(candidate => candidate.index === index);
    let percentile = '—';
    if (person) {
      const below = ranked.filter(candidate => candidate.value < person.value).length;
      const tied = ranked.length - person.rank - below;
      const scale = ranked.length > 1 ? (below + tied / 2) / (ranked.length - 1) : 1;
      percentile = integer.format(scale * 100) + '%';
    }
    row(table.body, statLabels[stat], [
      valueLabel(person?.value ?? null, stat),
      person ? integer.format(person.rank) + ' / ' + integer.format(ranked.length) : '—',
      percentile,
    ]);
  }
  return table.wrapper;
}

function showPairs(container, data, pairs, state) {
  const anchor = data.personIndex.get(state.pair);
  if (anchor === undefined) {
    container.replaceChildren(html('p', { className: 'explore-muted' }, 'Choose someone to see their partners for this period.'));
    return;
  }
  const key = state.pairStat;
  const matches = pairs
    .filter(pair => (pair.a === anchor || pair.b === anchor) && pair[key] > 0)
    .map(pair => ({ index: pair.a === anchor ? pair.b : pair.a, value: pair[key] }))
    .sort((a, b) => b.value - a.value || data.people[a.index][1].localeCompare(data.people[b.index][1]))
    .slice(0, 25);
  if (!matches.length) {
    container.replaceChildren(html('p', { className: 'explore-muted' }, 'No partners in this range.'));
    return;
  }
  const table = makeTable(['Person', key === 'voice' ? 'Time together' : 'Total replies']);
  for (const { index, value } of matches) {
    row(table.body, personLink(data, index), key === 'voice' ? [valueLabel(value / 3600, key)] : [integer.format(value)]);
  }
  container.replaceChildren(table.wrapper);
}

function rangeDetails(scope) {
  return shortDate.format(new Date(scope.first * dayMilliseconds)) + ' – '
    + shortDate.format(new Date(scope.last * dayMilliseconds)) + ' IST';
}

function installExplorer(container, data, personHandle) {
  const person = data.personIndex.get(personHandle);
  let state = queryState(data, person === undefined ? '' : personHandle);
  let cachedKey;
  let cached;
  let pending;
  const chart = html('div', { className: 'explore-chart' });
  const comparison = html('div', { className: 'explore-comparison' });
  const pairResults = html('div');
  const selectedPeople = html('div', { className: 'explore-chips' });
  const selectedPair = html('div', { className: 'explore-chips' });
  const pairCoverage = html('p', { className: 'explore-muted' });
  const context = html('p', { className: 'explore-muted explore-context', role: 'status' });

  function change(patch) {
    Object.assign(state, patch);
    if (!allowedChart(state.chart)) state.chart = state.stat === 'membership' ? 'line' : 'bars';
    if (getWindow(data, state)) shareQuery(state, personHandle);
    refresh();
  }

  function allowedChart(mode) {
    if (state.stat === 'membership') return mode === 'line';
    return mode !== 'heatmap' || state.stat === 'messages';
  }

  const stat = html('select', {}, ...Object.entries(statLabels)
    .filter(([key]) => person === undefined || key !== 'membership')
    .map(([key, label]) => option(key, label)));
  stat.onchange = () => change({ stat: stat.value });

  const period = html('select', {},
    option('today', 'Today'), option('yesterday', 'Yesterday'), option('7d', 'Last 7 days'),
    option('30d', 'Last 30 days'), option('month', 'This month'),
    option('all', 'All time'), option('custom', 'Custom date range'));
  if (data.months.length) period.append(html('optgroup', { label: 'Months with activity' },
    ...[...data.months].sort().reverse().map(month => option(month, monthName.format(dateNumber(month + '-01') * dayMilliseconds)))));
  period.onchange = () => change({ period: period.value });

  const dateFrom = html('input', { type: 'date', max: data.today });
  const dateTo = html('input', { type: 'date', max: data.today });
  dateFrom.onchange = () => change({ from: dateFrom.value });
  dateTo.onchange = () => change({ to: dateTo.value });
  const dates = html('div', { className: 'explore-fields' }, labeled('From (IST)', dateFrom), labeled('Through (IST)', dateTo));

  const channel = html('select', {}, option(publicOnly, 'All public channels'),
    ...data.channels.map(([slug, name]) => option(slug, '#' + name)));
  channel.onchange = () => change({ channel: channel.value });
  const hourOptions = () => Array.from({ length: 24 }, (_, hour) => option(String(hour), String(hour).padStart(2, '0') + ':00'));
  const hourFrom = html('select', {}, ...hourOptions());
  const hourTo = html('select', {}, ...hourOptions());
  hourFrom.onchange = () => {
    const from = Number(hourFrom.value);
    change({ hourFrom: from, hourTo: Math.max(from, state.hourTo) });
  };
  hourTo.onchange = () => {
    const to = Number(hourTo.value);
    change({ hourFrom: Math.min(state.hourFrom, to), hourTo: to });
  };
  const scopeFields = html('div', { className: 'explore-fields explore-scope' },
    labeled('Channel scope', channel), labeled('First hour (IST)', hourFrom), labeled('Last hour (IST)', hourTo));

  const chartTypes = segment({ bars: 'Leaderboard', line: 'Over time', heatmap: 'Heatmap' }, mode => change({ chart: mode }), 'Chart type');
  const pairTypes = segment({ voice: 'Voice besties', replies: 'Reply partners' }, mode => change({ pairStat: mode }), 'Partner statistic');
  const comparePicker = searchPicker(data, 'Add a person', handle => {
    if (state.compare.length < 4) change({ compare: [...state.compare, handle], chart: 'line' });
  }, handle => !state.compare.includes(handle));
  const pairPicker = searchPicker(data, 'Find a person', handle => change({ pair: handle }), handle => handle !== state.pair);
  const share = html('button', { type: 'button', className: 'explore-share' }, 'Copy view link');
  const shareStatus = html('span', { className: 'explore-muted', role: 'status' });
  share.onclick = async () => {
    try {
      shareQuery(state, personHandle);
      await navigator.clipboard.writeText(location.href);
      shareStatus.textContent = 'Link copied.';
    } catch {
      shareStatus.textContent = 'The address bar has this view’s link.';
    }
  };
  const compareControls = html('div', { className: 'explore-compare-controls' }, comparePicker.wrapper, selectedPeople);
  const compareCard = html('section', { className: 'explore-card' }, html('h2', {}, 'Compare people'), comparison);
  const personCard = html('section', { className: 'explore-card' }, html('h2', {}, 'Person vs server'), html('div'));
  const personMetrics = personCard.lastElementChild;
  personCard.hidden = person === undefined;
  container.replaceChildren(html('div', { className: 'explore' },
    html('section', { className: 'explore-card explore-config' },
      html('div', { className: 'explore-title' }, html('h1', {}, 'Explore stats'), share),
      html('div', { className: 'explore-fields' }, labeled('Statistic', stat), labeled('Period', period)),
      dates, scopeFields, compareControls, context, shareStatus, chartTypes.group, chart),
    compareCard,
    personCard,
    html('section', { className: 'explore-card' },
      html('h2', {}, 'Pairs'), pairPicker.wrapper, selectedPair, pairTypes.group, pairResults, pairCoverage)));

  function syncControls() {
    stat.value = state.stat;
    period.value = state.period;
    dates.hidden = state.period !== 'custom';
    dateFrom.value = state.from;
    dateTo.value = state.to;
    scopeFields.hidden = !messageStats.has(state.stat);
    channel.value = state.channel;
    hourFrom.value = String(state.hourFrom);
    hourTo.value = String(state.hourTo);
    compareControls.hidden = state.stat === 'membership';
    compareCard.hidden = state.stat === 'membership';
    comparePicker.field.disabled = state.compare.length >= 4;
    comparePicker.field.placeholder = state.compare.length >= 4 ? 'Four people selected' : 'Search names';
    chartTypes.update(state.chart, allowedChart);
    pairTypes.update(state.pairStat);
    pairCoverage.textContent = state.pairStat === 'voice'
      ? 'Voice besties use up to 500 pairs with at least one shared minute.'
      : 'Reply partners use up to 500 pairs with at least two replies.';
    pairCoverage.hidden = state.pairStat === 'replies' && !data.replyPairs;
    selectedPeople.replaceChildren(...state.compare.map(handle => {
      const index = data.personIndex.get(handle);
      const button = html('button', { type: 'button', 'aria-label': 'Remove ' + data.people[index][1] }, '×');
      button.onclick = () => {
        change({ compare: state.compare.filter(entry => entry !== handle) });
        comparePicker.field.focus();
      };
      return html('span', {}, personLink(data, index, false), button);
    }));
    selectedPair.replaceChildren();
    if (state.pair) {
      const index = data.personIndex.get(state.pair);
      const clear = html('button', { type: 'button', 'aria-label': 'Clear selected person' }, '×');
      clear.onclick = () => {
        change({ pair: '' });
        pairPicker.field.focus();
      };
      selectedPair.append(html('span', {}, personLink(data, index, false), clear));
    }
    comparePicker.update();
    pairPicker.update();
  }

  function draw(scope) {
    const compared = state.compare.map(handle => data.personIndex.get(handle));
    const focused = compared.length ? compared : person === undefined ? [] : [person];
    const seriesPeople = state.stat === 'membership' ? [] : focused;
    const options = {
      ...scope, channel: state.channel, hourFrom: state.hourFrom, hourTo: state.hourTo,
    };
    const key = JSON.stringify([options, seriesPeople]);
    if (key !== cachedKey) {
      cached = analyze(data, options, seriesPeople);
      cachedKey = key;
    }
    const { summary, trends, server, pairs } = cached;
    if (state.stat === 'membership') {
      const grouped = [['Joins', 'joins'], ['Leaves', 'leaves']].map(([name, key]) => ({
        name, values: Array.from({ length: scope.length }, (_, day) => server.days.get(scope.first + day)?.[key] || 0),
      }));
      const total = grouped.map(item => integer.format(item.values.reduce((sum, value) => sum + value, 0)) + ' ' + item.name.toLowerCase());
      chart.replaceChildren(html('p', { className: 'explore-muted' }, total.join(' · ')), lineChart(scope, grouped, 'membership'));
    } else if (state.chart === 'bars') {
      leaderboard(chart, data, summary, state.stat);
    } else if (state.chart === 'heatmap') {
      const regions = seriesPeople.length
        ? seriesPeople.map(index => heatmap(trends.get(index).heat, data.people[index][1]))
        : [heatmap(server.heat, 'Server')];
      chart.replaceChildren(...regions);
    } else {
      const series = seriesPeople.length ? seriesPeople.map(index => ({
        name: data.people[index][1],
        values: seriesValues(trends.get(index), scope, state.stat),
      })) : [{ name: 'Server', values: seriesValues(server, scope, state.stat) }];
      chart.replaceChildren(lineChart(scope, series, state.stat));
    }
    comparison.replaceChildren(compared.length ? selectedSummary(data, summary, compared) :
      html('p', { className: 'explore-muted' }, 'Pick up to four people to compare their charts and totals.'));
    if (person !== undefined) personMetrics.replaceChildren(personSummary(data, summary, person));
    showPairs(pairResults, data, pairs, state);
  }

  function refresh() {
    if (pending !== undefined) cancelAnimationFrame(pending);
    if (!allowedChart(state.chart)) state.chart = 'line';
    syncControls();
    const scope = getWindow(data, state);
    share.disabled = !scope;
    if (!scope) {
      context.textContent = 'Choose a start and end date in order.';
      chart.replaceChildren();
      comparison.replaceChildren();
      personMetrics.replaceChildren();
      pairResults.replaceChildren();
      return;
    }
    let details = rangeDetails(scope);
    if (messageStats.has(state.stat)) {
      const channelIndex = data.channelIndex.get(state.channel);
      details += channelIndex === undefined ? ' · All public channels' : ' · #' + data.channels[channelIndex - 1][1];
    }
    if (state.stat === 'night') details += ' · 00:00–05:00';
    if (state.stat === 'early') details += ' · 05:00–09:00';
    if (state.stat === 'weekend') details += ' · Saturday and Sunday';
    context.textContent = details;
    pending = requestAnimationFrame(() => {
      pending = undefined;
      draw(scope);
    });
  }

  function restore() {
    state = queryState(data, person === undefined ? '' : personHandle);
    refresh();
  }

  window.addEventListener('popstate', restore);
  refresh();
  return () => {
    window.removeEventListener('popstate', restore);
    if (pending !== undefined) cancelAnimationFrame(pending);
  };
}

export function mountExplore(container, { personHandle } = {}) {
  let disposed = false;
  let cleanup;
  function open() {
    container.replaceChildren(html('p', { className: 'explore-loading', role: 'status' }, 'Loading Explore…'));
    readExplore().then(data => {
      if (disposed) return;
      cleanup = installExplorer(container, data, personHandle);
    }).catch(() => {
      if (disposed) return;
      const retry = html('button', { type: 'button' }, 'Try again');
      retry.onclick = open;
      container.replaceChildren(html('p', { role: 'status' }, 'Explore is temporarily unavailable.'), retry);
    });
  }
  open();
  return () => {
    disposed = true;
    cleanup?.();
  };
}
