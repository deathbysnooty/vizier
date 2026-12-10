import {renderDoomsdayRules} from './doomsday-rules.js';

const number = new Intl.NumberFormat('en-IN');
const date = new Intl.DateTimeFormat('en-IN', {day: 'numeric', month: 'short', timeZone: 'Asia/Kolkata'});
const time = new Intl.DateTimeFormat('en-IN', {
  hour: '2-digit', minute: '2-digit', hourCycle: 'h23', timeZone: 'Asia/Kolkata'
});
const phases = {
  before: 'Starts soon', running: 'Event live', final: 'Final Battle', over: 'Event over', off: 'Event offline'
};

function node(tag, className, text) {
  const element = document.createElement(tag);
  if (className) element.className = className;
  if (text !== undefined) element.textContent = text;
  return element;
}

function anchor(label, href) {
  const link = node('a', 'dd-link', label);
  link.href = href;
  return link;
}

function panel(title, note) {
  const section = node('section', 'dd-panel');
  const heading = node('div', 'dd-panel-head');
  heading.append(node('h2', '', title));
  if (note) heading.append(node('span', 'dd-note', note));
  section.append(heading);
  return section;
}

function meter(value, maximum, label, type) {
  const progress = node('progress', 'dd-meter dd-meter--' + type);
  progress.max = Math.max(1, maximum);
  progress.value = Math.max(0, Math.min(value, maximum));
  progress.setAttribute('aria-label', label);
  progress.setAttribute('aria-valuetext', number.format(value) + ' of ' + number.format(maximum));
  return progress;
}

function capMeter(value, cap) {
  const capRow = node('div', 'dd-cap');
  capRow.append(meter(value, cap, 'Daily cap used', 'cap'), node('small', '', `${number.format(value)}/${number.format(cap)}`));
  return capRow;
}

function chip(name, color, className = '') {
  const label = node('span', 'dd-color-label ' + className);
  const swatch = node('span', 'dd-color');
  swatch.style.setProperty('--dd-color', color);
  label.append(swatch, node('span', '', name));
  return label;
}

function snapperBadge() {
  return node('span', 'dd-snapper', '✦ Snapper');
}

function copy(label) {
  return node('p', 'dd-note dd-empty', label);
}

function dateTime(ts) {
  const when = new Date(ts * 1000);
  const stamp = node('time', '', date.format(when) + ' · ' + time.format(when));
  stamp.dateTime = when.toISOString();
  return stamp;
}

function raidWindow(raid) {
  const start = raid.starts_at * 1000;
  const end = raid.ends_at * 1000;
  const first = date.format(start);
  const last = date.format(end);
  const endLabel = first === last ? time.format(end) : last + ' · ' + time.format(end);
  return first + ' · ' + time.format(start) + ' to ' + endLabel + ' IST';
}

function raidPanel({live_raid: live, next_raid: next}) {
  const section = panel(live?.final ? 'Final Battle' : 'Doom’s raid');
  const details = node('div', 'dd-raid-detail');
  if (live) {
    const status = node('div', 'dd-raid-status');
    status.append(node('span', 'dd-state dd-state--live', 'Raid live'), node('strong', 'dd-hp',
      number.format(live.hp) + ' / ' + number.format(live.max_hp) + ' HP'));
    const closes = node('p', 'dd-note dd-raid-closes');
    closes.append('Ends ', dateTime(live.ends_at), ' IST');
    details.append(status, meter(live.hp, live.max_hp, 'Doom’s remaining HP', 'hp'), closes);
  } else {
    details.append(copy('No raid open right now.'));
  }
  const nextWindow = node('div', 'dd-raid-window');
  const title = next?.final ? 'Next up · Final Battle' : 'Next raid window';
  nextWindow.append(node('span', 'dd-note', title), node('strong', '', next ? raidWindow(next) : 'No raid scheduled'));
  details.append(nextWindow);
  section.append(details);
  return section;
}

function channelsPanel(channels) {
  const section = panel('Channels Doom holds', channels.length ? number.format(channels.length) + ' held' : undefined);
  if (!channels.length) {
    section.append(copy('No public channels under Doom’s control.'));
    return section;
  }
  const list = node('ul', 'dd-channels');
  for (const channel of channels) list.append(node('li', '', '#' + channel));
  section.append(list);
  return section;
}

function formatHeldFor(now, since) {
  const minutes = Math.max(0, Math.floor((now - since) / 60));
  const hours = Math.floor(minutes / 60);
  const days = Math.floor(hours / 24);
  if (days) return `${days}d ${hours % 24}h`;
  if (hours) return `${hours}h ${minutes % 60}m`;
  return minutes ? `${minutes}m` : '<1m';
}

function stoneMeta(stone) {
  const meta = node('div', 'dd-stone-meta');
  const held = node('span', '', 'Hold time unavailable');
  if (Number.isFinite(stone.held_since)) held.dataset.ddHeldSince = stone.held_since;
  const points = Number.isFinite(stone.points) ? number.format(stone.points) + ' pts earned' : 'Points unavailable';
  meta.append(held, node('strong', '', points));
  return meta;
}

function stonesPanel(stones, memberLink) {
  const section = panel('Stone holders');
  const list = node('ul', 'dd-stones');
  for (const stone of stones) {
    const cell = node('li', 'dd-stone');
    cell.style.setProperty('--dd-stone', stone.color);
    cell.append(chip(stone.name, stone.color, 'dd-gem'));
    if (stone.holder) {
      cell.append(memberLink(stone.holder, 'stone-' + stone.name, true), stoneMeta(stone));
    } else {
      cell.append(node('span', 'dd-note', stone.occupied ? 'Holder private' : 'Unclaimed'));
    }
    list.append(cell);
  }
  if (stones.length) section.append(list);
  else section.append(copy('Stone holders will appear here.'));
  return section;
}

function groupedCards(cards) {
  const byName = new Map();
  for (const card of cards) {
    if (byName.has(card.name)) byName.get(card.name).count++;
    else byName.set(card.name, {...card, count: 1});
  }
  return [...byName.values()];
}

function jokerLabel({name, count}) {
  return count > 1 ? `${name} ×${count}` : name;
}

function jokerList(cards) {
  const list = node('ul', 'dd-jokers');
  for (const card of cards) {
    const item = node('li');
    const icon = node('span', 'dd-joker-icon', card.emoji);
    icon.setAttribute('aria-hidden', 'true');
    const description = node('div');
    description.append(node('strong', '', jokerLabel(card)), node('p', 'dd-note', card.effect));
    item.append(icon, description);
    list.append(item);
  }
  return list;
}

function leaderCards(leader, expanded) {
  const cards = groupedCards(leader.cards);
  const details = node('details', 'dd-leader-cards');
  details.dataset.ddExpanded = leader.handle;
  details.open = expanded;
  const summary = node('summary', '', cards.map(card => `${card.emoji} ${jokerLabel(card)}`).join(' · '));
  summary.dataset.ddFocus = 'cards-' + leader.handle;
  details.append(summary, jokerList(cards));
  return details;
}

function soloPanel({leaders, squads, daily_cap: cap}, memberLink, previous) {
  const section = panel('Solo leaderboard', leaders.length ? `Top ${leaders.length} · ranked by total` : undefined);
  if (!leaders.length) {
    section.append(copy('Solo scores will appear here.'));
    return section;
  }

  const squadByKey = new Map(squads.map(squad => [squad.key, squad]));
  const expanded = new Set(Array.from(previous.querySelectorAll('details[open]'), item => item.dataset.ddExpanded));
  const table = node('table', 'dd-solo');
  const header = node('tr');
  for (const [label, text] of [['Rank', '#'], ['Player', 'Player'], ['Today', 'Today'], ['Total', 'Total']]) {
    const column = node('th', '', text);
    column.scope = 'col';
    if (label !== text) column.setAttribute('aria-label', label);
    header.append(column);
  }
  table.append(node('thead'));
  table.tHead.append(header);
  const list = table.createTBody();
  leaders.forEach((leader, index) => {
    const {handle, squad, score, today, daily_points: daily, cards, snapper} = leader;
    const row = list.insertRow();
    const rank = row.insertCell();
    rank.className = 'dd-rank';
    rank.textContent = index + 1;
    const player = row.insertCell();
    player.className = 'dd-player';
    player.append(memberLink(handle, 'solo', true));
    const badges = node('div', 'dd-player-badges');
    const team = squadByKey.get(squad);
    if (team) badges.append(chip(team.name, team.color));
    if (snapper) badges.append(snapperBadge());
    if (badges.childElementCount) player.append(badges);
    const todayCell = row.insertCell();
    todayCell.className = 'dd-today';
    todayCell.append(node('strong', '', number.format(today)), capMeter(daily, cap));
    const total = row.insertCell();
    total.className = 'dd-total';
    total.textContent = number.format(score);
    if (cards.length) {
      const cardRow = list.insertRow();
      cardRow.className = 'dd-cards-row';
      cardRow.insertCell();
      const cardCell = cardRow.insertCell();
      cardCell.colSpan = 3;
      cardCell.append(leaderCards(leader, expanded.has(handle)));
      row.classList.add('dd-has-cards');
    }
  });
  section.append(table);
  return section;
}

function squadPanel(squads, memberLink) {
  const section = panel('Squad leaderboard');
  if (!squads.length) {
    section.append(copy('No public squads yet.'));
    return section;
  }
  const list = node('ol', 'dd-squads');
  for (const squad of squads) {
    const row = node('li');
    const name = node('div', 'dd-squad-name');
    name.append(chip(squad.name, squad.color), node('strong', 'dd-number', number.format(squad.score) + ' pts'));
    row.append(name);
    if (squad.members.length) {
      const roster = node('ul', 'dd-squad-roster');
      for (const handle of squad.members) {
        const member = node('li');
        member.append(memberLink(handle, 'squad-' + squad.key, false));
        roster.append(member);
      }
      row.append(roster);
    }
    list.append(row);
  }
  section.append(list);
  return section;
}

function raidHistory(raids) {
  const list = node('ul', 'dd-raid-history');
  for (const raid of raids) {
    const row = node('li');
    const heading = node('div', 'dd-raid-result');
    heading.append(dateTime(raid.time), node('span', raid.won ? 'dd-win' : 'dd-loss', raid.won ? 'Won' : 'Lost'));
    const hitters = raid.hitters === 1 ? ' hitter' : ' hitters';
    const details = number.format(raid.damage) + ' damage · ' + number.format(raid.hitters) + hitters;
    const caption = (raid.final ? 'Final Battle · ' : '') + details;
    row.append(heading, node('p', 'dd-note', caption));
    list.append(row);
  }
  return list;
}

function historyPanel(title) {
  const details = node('details', 'dd-panel dd-history');
  const summary = node('summary');
  summary.append(node('h2', '', title));
  const body = node('div', 'dd-history-body');
  details.append(summary, body);
  details.hidden = true;
  return {details, body};
}

function refreshHeld(root, now) {
  for (const label of root.querySelectorAll('[data-dd-held-since]')) {
    const elapsed = 'Held ' + formatHeldFor(now, Number(label.dataset.ddHeldSince));
    if (elapsed !== label.textContent) label.textContent = elapsed;
  }
}

export function renderDoomsdayPerson(details) {
  if (!details) return null;
  const section = node('section', 'dd-person dd-panel');
  const header = node('div', 'dd-panel-head');
  const title = node('div', 'dd-person-title');
  title.append(node('h2', '', 'Doomsday'));
  if (details.snapper) title.append(snapperBadge());
  header.append(title, anchor('Event standings', '/stats?view=doomsday#dd-standings'));
  section.append(header);

  const summary = node('div', 'dd-person-totals');
  const total = node('div');
  total.append(node('span', 'dd-note', 'Total points'), node('strong', '', number.format(details.score)));
  const today = node('div');
  today.append(node('span', 'dd-note', 'Today'), node('strong', '', number.format(details.today)),
    capMeter(details.daily_points, details.daily_cap || 600));
  summary.append(total, today);

  const breakdown = node('div');
  breakdown.append(node('h3', '', 'Points breakdown'));
  if (details.breakdown.length) {
    const scores = node('dl', 'dd-breakdown');
    for (const entry of details.breakdown) {
      scores.append(node('dt', '', entry.label), node('dd', 'dd-number', number.format(entry.points)));
    }
    breakdown.append(scores);
  } else {
    breakdown.append(copy('No points earned yet.'));
  }

  const items = node('div', 'dd-person-items');
  const jokers = node('div');
  jokers.append(node('h3', '', 'Joker cards'),
    details.cards.length ? jokerList(groupedCards(details.cards)) : copy('No Joker cards held.'));
  const stones = node('div');
  stones.append(node('h3', '', 'Stones held'));
  if (details.stones.length) {
    const list = node('ul', 'dd-person-stones');
    for (const stone of details.stones) {
      const item = node('li');
      item.append(chip(stone.name, stone.color, 'dd-gem'), stoneMeta(stone));
      list.append(item);
    }
    stones.append(list);
  } else {
    stones.append(copy('No Stones held.'));
  }
  items.append(jokers, stones);
  section.append(summary, breakdown, items);
  refreshHeld(section, Math.floor(Date.now() / 1000));
  return section;
}

export function createDoomsday(root, {personLink, squadHistory}) {
  root.classList.add('dd-dashboard');

  const hero = node('header', 'dd-hero');
  const heroTitle = node('div', 'dd-hero-title');
  const state = node('span', 'dd-state', 'Connecting');
  heroTitle.append(node('h1', '', 'Doomsday'), state);
  const heroFooter = node('div', 'dd-hero-footer');
  const freshness = node('time', 'dd-freshness');
  const links = node('nav', 'dd-jump-links');
  links.setAttribute('aria-label', 'Doomsday sections');
  links.append(anchor('How it works ↓', '#dd-rules'), anchor('Standings ↓', '#dd-standings'));
  links.hidden = true;
  heroFooter.append(freshness, links);
  hero.append(heroTitle, heroFooter);

  const notice = node('div', 'dd-panel dd-load');
  const message = node('p', '', 'Loading live scores…');
  message.setAttribute('role', 'status');
  const retry = node('button', 'dd-button', 'Try again');
  retry.type = 'button';
  retry.hidden = true;
  notice.append(message, retry);

  const tactics = node('div', 'dd-tactics');
  const raidAndChannels = node('div', 'dd-field');
  const raid = node('div');
  const channels = node('div');
  const stones = node('div', 'dd-stone-panel');
  raidAndChannels.append(raid, channels);
  tactics.append(raidAndChannels, stones);
  tactics.hidden = true;

  const rules = node('div');
  rules.id = 'dd-rules';
  rules.hidden = true;
  const standings = node('div', 'dd-standings');
  standings.id = 'dd-standings';
  const solo = node('div');
  const side = node('div', 'dd-standing-side');
  const squad = node('div');
  const historicalSquads = historyPanel('Squad score history');
  const historicalRaids = historyPanel('Raid results');
  side.append(squad, historicalSquads.details, historicalRaids.details);
  standings.append(solo, side);
  standings.hidden = true;
  root.replaceChildren(hero, notice, tactics, rules, standings);

  let active = false;
  let poll;
  let clock;
  let request;
  let people;
  let snapshot;
  let pauseRace;
  let receivedAt;
  let ageAtReceipt;
  let disconnected = false;
  const signatures = new WeakMap();

  function updateRegion(region, data, draw) {
    const signature = JSON.stringify(data);
    if (signatures.get(region) === signature) return;
    signatures.set(region, signature);
    const focused = document.activeElement;
    const focusKey = region.contains(focused) && focused.dataset.ddFocus;
    region.replaceChildren(draw());
    if (focusKey) {
      for (const candidate of region.querySelectorAll('[data-dd-focus]')) {
        if (candidate.dataset.ddFocus === focusKey) {
          candidate.focus({preventScroll: true});
          break;
        }
      }
    }
  }

  function memberLink(handle, context, withAvatar) {
    const [name, avatar] = people[handle] || ['Member'];
    const link = personLink(handle, name, withAvatar ? avatar || '' : undefined);
    link.classList.add('dd-link');
    link.dataset.ddFocus = context + '-' + handle;
    return link;
  }

  function refreshSquadHistory() {
    if (!squadHistory || !snapshot) return;
    const {details, body} = historicalSquads;
    if (details.open && body.childElementCount) return;
    details.hidden = !snapshot.squads.length || snapshot.days.length < 2;
    if (details.hidden) return;
    updateRegion(body, [snapshot.squads, snapshot.days], () => {
      pauseRace?.();
      const history = squadHistory(snapshot);
      pauseRace = history.pause;
      return history.element;
    });
  }

  function render(data) {
    const firstRender = tactics.hidden;
    people = data.people;
    state.textContent = phases[data.phase] || 'Doomsday';
    state.classList.toggle('dd-state--live', data.phase === 'running' || data.phase === 'final');
    updateRegion(raid, [data.live_raid, data.next_raid], () => raidPanel(data));
    updateRegion(channels, data.channels, () => channelsPanel(data.channels));
    updateRegion(stones, [data.stones, people], () => stonesPanel(data.stones, memberLink));
    renderDoomsdayRules(rules, data.rules);
    updateRegion(solo, [data.leaders, data.squads, data.daily_cap, people], () => soloPanel(data, memberLink, solo));
    updateRegion(squad, [data.squads, people], () => squadPanel(data.squads, memberLink));
    updateRegion(historicalRaids.body, data.raids, () => raidHistory(data.raids));
    historicalRaids.details.hidden = !data.raids.length;
    refreshSquadHistory();
    tactics.hidden = false;
    rules.hidden = false;
    standings.hidden = false;
    links.hidden = false;
    notice.hidden = true;
    if (firstRender && (location.hash === '#dd-standings' || location.hash === '#dd-rules')) {
      const target = location.hash === '#dd-standings' ? standings : rules;
      window.requestAnimationFrame(() => { if (active) target.scrollIntoView(); });
    }
  }

  function age() {
    return ageAtReceipt + Math.floor((performance.now() - receivedAt) / 1000);
  }

  function tick() {
    if (!snapshot) return;
    const seconds = age();
    freshness.textContent = 'Updated ' + number.format(seconds) + 's ago' + (disconnected ? ' · reconnecting' : '');
    refreshHeld(stones, snapshot.updated + seconds);
  }

  function unavailable() {
    snapshot = undefined;
    pauseRace?.();
    pauseRace = undefined;
    for (const region of [raid, channels, stones, solo, squad, historicalSquads.body, historicalRaids.body]) {
      region.replaceChildren();
      signatures.delete(region);
    }
    tactics.hidden = true;
    rules.hidden = true;
    standings.hidden = true;
    links.hidden = true;
    freshness.textContent = '';
    freshness.removeAttribute('datetime');
    state.classList.remove('dd-state--live');
    state.textContent = 'Event offline';
    message.textContent = 'Live scores are unavailable.';
    retry.hidden = false;
    notice.hidden = false;
  }

  async function refresh() {
    if (request || !active || document.hidden) return;
    window.clearTimeout(poll);
    poll = undefined;
    const controller = new AbortController();
    request = controller;
    const deadline = window.setTimeout(() => controller.abort(), 15_000);
    try {
      const response = await fetch('/stats/api/doomsday.json', {
        cache: 'no-store', credentials: 'omit', signal: controller.signal
      });
      if (request !== controller) return;
      if (response.status === 404) {
        unavailable();
        return;
      }
      if (!response.ok) throw new Error('Doomsday response ' + response.status);
      const data = await response.json();
      if (request !== controller) return;
      const timestamp = Date.parse(response.headers.get('Date'));
      const serverNow = Number.isFinite(timestamp) ? timestamp : Date.now();
      const lag = Math.max(0, Math.floor(serverNow / 1000) - data.updated);
      ageAtReceipt = snapshot?.updated === data.updated ? Math.max(lag, age()) : lag;
      receivedAt = performance.now();
      snapshot = data;
      disconnected = false;
      freshness.dateTime = new Date(data.updated * 1000).toISOString();
      render(data);
      tick();
    } catch {
      if (request !== controller) return;
      if (snapshot && notice.hidden) {
        disconnected = true;
        tick();
      } else {
        state.textContent = 'Disconnected';
        message.textContent = 'Live scores are temporarily unavailable.';
        retry.hidden = false;
      }
    } finally {
      window.clearTimeout(deadline);
      if (request === controller) {
        request = undefined;
        if (active && !document.hidden) poll = window.setTimeout(refresh, 30_000);
      }
    }
  }

  function syncVisibility() {
    if (active && !document.hidden) {
      if (clock !== undefined) return;
      tick();
      refresh();
      clock = window.setInterval(tick, 1000);
    } else {
      window.clearTimeout(poll);
      window.clearInterval(clock);
      poll = undefined;
      clock = undefined;
      request?.abort();
      request = undefined;
      pauseRace?.();
    }
  }

  retry.addEventListener('click', refresh);
  historicalSquads.details.addEventListener('toggle', () => {
    if (!historicalSquads.details.open) {
      pauseRace?.();
      refreshSquadHistory();
    }
  });

  return {
    open() {
      active = true;
      document.addEventListener('visibilitychange', syncVisibility);
      syncVisibility();
    },
    close() {
      active = false;
      document.removeEventListener('visibilitychange', syncVisibility);
      syncVisibility();
    },
  };
}
