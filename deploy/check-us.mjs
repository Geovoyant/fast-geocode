import assert from 'node:assert/strict';
import { pathToFileURL } from 'node:url';

export async function checkUS(base, request = fetch) {
  for (const [path, query] of [
    ['/geocode', { q: '1714 Route 9, Clifton Park, NY 12065', country: 'US', limit: 1 }],
    ['/reverse', { lat: 40.748429, lon: -73.985033, limit: 1 }],
  ]) {
    const url = new URL(path, base);
    const single = await request(url + '?' + new URLSearchParams(query));
    assert.equal(single.status, 200);
    const { features } = await single.json();
    assert.ok(features.length);
    if (path === '/geocode') assert.equal(features[0].properties.source.dataset, 'usdot:nad:r24');
    const batch = await request(url, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify([{ id: 'probe', ...query }]),
    });
    assert.equal(batch.status, 200);
    const { results } = await batch.json();
    assert.equal(results[0].id, 'probe');
    assert.deepEqual(results[0].response.features, features);
  }
}
if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  await checkUS(process.argv[2]);
}
