import assert from 'node:assert/strict';
import { once } from 'node:events';
import { createServer } from 'node:http';
import { test } from 'node:test';
import {
  Geocoder,
  GeocodingError,
  batch,
  geocode,
  reverse,
} from '@geovoyant/geocode';

const point = {
  type: 'Feature',
  geometry: { type: 'Point', coordinates: [-77.0365, 38.8977] },
  properties: { name: 'White House', source: 'fast-geocode' },
};
const fixture = async (t) => {
  const calls = [];
  const server = createServer((request, response) => {
    const url = new URL(request.url, 'http://localhost');
    const q = url.searchParams.get('q');
    const first = !calls.some((call) => call.url.searchParams.get('q') === q);
    calls.push({ url, auth: request.headers.authorization });
    if (q === 'Long' || q === 'Always' || (q === 'Busy' && first)) {
      response.writeHead(429, { 'Retry-After': q === 'Long' ? '3600' : '0' });
      response.end('{}');
      return;
    }
    if (q === 'Bad') {
      response.end('{}');
      return;
    }
    response.end(
      JSON.stringify({
        type: 'FeatureCollection',
        features: q === 'None' ? [] : [point, point],
        attribution: 'OSM',
      }),
    );
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  t.after(() => server.close());
  const baseUrl = `http://127.0.0.1:${server.address().port}/`;
  return { baseUrl, calls };
};

test('native fetch sends encoded parameters and preserves order, no matches and attribution', async (t) => {
  const { baseUrl, calls } = await fixture(t);
  const client = new Geocoder({ baseUrl });
  const results = await client.batch(['Pine & 5th #4', 'None', 'Café']);
  assert.deepEqual(
    results.map((r) => r?.properties.name ?? null),
    ['White House', null, 'White House'],
  );
  assert.equal(results[0].attribution, 'OSM');
  assert.deepEqual(
    calls.map(({ url }) => url.searchParams.get('q')),
    ['Pine & 5th #4', 'None', 'Café'],
  );
  assert.equal(calls[0].url.pathname, '/api');
  assert.equal(calls[0].auth, undefined);
  const result = await client.reverse(38.8977, -77.0365);
  assert.deepEqual(result.geometry.coordinates, [-77.0365, 38.8977]);
  assert.equal(calls.at(-1).url.pathname, '/reverse');
  assert.deepEqual(Object.fromEntries(calls.at(-1).url.searchParams), {
    lat: '38.8977',
    lon: '-77.0365',
  });
  assert.equal(await client.geocode('None'), null);
  assert.deepEqual(await batch([]), []);
  await assert.rejects(geocode(''), TypeError);
  await assert.rejects(reverse(91, 0), RangeError);
});

test('bearer stays in the header and Retry-After is bounded by both delay and attempt count', async (t) => {
  const { baseUrl, calls } = await fixture(t);
  const client = new Geocoder({ baseUrl, apiKey: 'local-test' });
  const feature = await client.geocode('Busy');
  assert.equal(feature.type, 'Feature');
  assert.equal(calls.length, 2);
  assert.equal(calls[0].auth, 'Bearer local-test');
  assert.equal(calls[0].url.href.includes('local-test'), false);
  await assert.rejects(client.geocode('Long'), {
    name: 'GeocodingError',
    status: 429,
    retryAfter: 3600,
  });
  assert.equal(calls.length, 3);
  await assert.rejects(client.geocode('Always'), GeocodingError);
  assert.equal(calls.length, 5);
  await assert.rejects(client.geocode('Bad'), TypeError);
  await assert.rejects(
    client.geocode('Busy', { signal: AbortSignal.abort() }),
    { name: 'AbortError' },
  );
  assert.equal(calls.length, 6);
});
