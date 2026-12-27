import { readFile } from 'node:fs/promises';

const base = process.argv.at(2);
const only = process.argv.at(3) ?? '';
const all = JSON.parse(
  await readFile(new URL('searches.json', import.meta.url), 'utf-8'),
);
const cases = all.filter((item) => item.group.startsWith(only));
if (cases.length === 0) {
  throw new Error(`no search in searches.json has a group starting with "${only}"`);
}
const radians = Math.PI / 180;
const distanceKm = (a, b) => {
  const h =
    Math.sin(((b.lat - a.lat) * radians) / 2) ** 2 +
    Math.cos(a.lat * radians) *
      Math.cos(b.lat * radians) *
      Math.sin(((b.lon - a.lon) * radians) / 2) ** 2;
  return 12_742 * Math.asin(Math.sqrt(h));
};
const normalize = (text) =>
  (text ?? '')
    .normalize('NFKC')
    .toLowerCase()
    .match(/[\p{L}\p{N}]+/gu)
    ?.join(' ') ?? '';

const matches = (item, feature) => {
  const [lon, lat] = feature.geometry.coordinates;
  const { id, name, address } = feature.properties;
  const close = distanceKm(item, { lat, lon }) <= item.withinKm;
  if (item.house) {
    return close && address?.housenumber !== undefined;
  }
  return (
    id === item.id ||
    (close && item.names.some((known) => normalize(known) === normalize(name)))
  );
};

const percentile = (values, share) =>
  Math.round(
    values.toSorted((a, b) => a - b)[Math.floor((values.length - 1) * share)],
  );

const ask = async (item) => {
  const query = new URLSearchParams({ q: item.q, limit: '5' });
  if (item.layer) {
    query.set('layer', item.layer);
  }
  if (item.focus) {
    query.set('focus', item.focus);
  }
  const start = performance.now();
  const response = await fetch(`${base}/${item.path}?${query}`);
  const body = response.ok ? await response.json() : { features: [] };
  return {
    elapsed: performance.now() - start,
    ok: response.ok,
    features: body.features,
  };
};

const run = async (label) => {
  const groups = new Map();
  const times = [];
  const misses = [];
  let failed = 0;
  for (const item of cases) {
    const answer = await ask(item);
    times.push(answer.elapsed);
    failed += answer.ok ? 0 : 1;
    const rank = answer.features.findIndex((feature) => matches(item, feature));
    const group = groups.get(item.group) ?? { asked: 0, first: 0, topFive: 0 };
    group.asked += 1;
    group.first += rank === 0 ? 1 : 0;
    group.topFive += rank === -1 ? 0 : 1;
    groups.set(item.group, group);
    if (rank === -1) {
      misses.push(
        `${item.group}: ${item.q} => ${answer.features[0]?.properties.label ?? 'nothing'}`,
      );
    }
  }
  console.log(
    `${label}: ${times.length} searches, median ${percentile(times, 0.5)} ms, slowest 5% over ${percentile(times, 0.95)} ms, ${failed} failed`,
  );
  return { groups, misses };
};

const { groups, misses } = await run('First pass');
await run('Second pass');
let first = 0;
for (const [name, group] of groups) {
  first += group.first;
  console.log(
    `${name}: ${group.first} first, ${group.topFive} in top five, of ${group.asked}`,
  );
}
console.log(`Total: ${first} first of ${cases.length}`);
for (const miss of misses) {
  console.log(`Missed ${miss}`);
}
if (first < cases.length * 0.7) {
  process.exitCode = 1;
}
