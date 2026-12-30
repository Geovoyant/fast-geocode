import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { stripTypeScriptTypes } from 'node:module';
import { test } from 'node:test';
import { runInNewContext } from 'node:vm';

const scripts = (file) => readFileSync(new URL(file, import.meta.url), 'utf-8');
const json = JSON.stringify({
  type: 'FeatureCollection',
  attribution: 'OSM',
  features: [
    {
      geometry: { coordinates: [-77, 38] },
      properties: { label: '=unsafe', source: 'fast-geocode' },
    },
  ],
});
const row = ["'=unsafe", 38, -77, 'fast-geocode', 'OSM'];

test('Sheets custom functions preserve blank rows, protect formula text and retry once', () => {
  const calls = [];
  const waits = [];
  const env = {
    PropertiesService: {
      getScriptProperties: () => ({ getProperty: () => 'local-test' }),
    },
    Utilities: { sleep: (duration) => waits.push(duration) },
    UrlFetchApp: {
      fetch: (url, options) => {
        calls.push({ url, options });
        return {
          getHeaders: () => ({ 'Retry-After': '1' }),
          getResponseCode: () => (calls.length === 1 ? 429 : 200),
          getContentText: () => json,
        };
      },
    },
  };
  runInNewContext(scripts('google-sheets.gs'), env);
  assert.deepEqual(structuredClone(env.GEOVOYANT_GEOCODE('A & B')), [row]);
  assert.deepEqual(waits, [1000]);
  assert.equal(calls[0].url, 'https://api.geovoyant.com/api?q=A%20%26%20B');
  assert.equal(calls[0].options.headers.Authorization, 'Bearer local-test');
  assert.deepEqual(structuredClone(env.GEOVOYANT_REVERSE(38, -77)), [row]);
  assert.equal(
    calls.at(-1).url,
    'https://api.geovoyant.com/reverse?lat=38&lon=-77',
  );
  assert.deepEqual(structuredClone(env.GEOVOYANT_BATCH([[''], ['A']])), [
    ['', '', '', '', ''],
    row,
  ]);
  assert.equal(calls.length, 4);
});

test('Excel selection is geocoded into a new worksheet, preserving blanks and rejecting incomplete pairs', async () => {
  let result = [];
  const calls = [];
  const env = {
    fetch: (url) => {
      calls.push(url);
      return Promise.resolve(new Response(json));
    },
  };
  const selection = [
    [38, -77],
    ['', ''],
    [38, ''],
  ];
  const workbook = {
    getSelectedRange: () => ({
      getColumnCount: () => selection[0].length,
      getValues: () => selection,
    }),
    addWorksheet: () => ({
      getRangeByIndexes: () => ({
        setValues: (values) => {
          result = structuredClone(values);
        },
      }),
    }),
  };
  runInNewContext(
    stripTypeScriptTypes(scripts('excel-office-script.txt')),
    env,
  );
  await env.main(workbook);
  assert.equal(calls.length, 1);
  assert.equal(calls[0], 'https://api.geovoyant.com/reverse?lat=38&lon=-77');
  assert.deepEqual(result[1], row);
  assert.equal(result[2][0], '');
  assert.equal(result[3][0], 'Invalid input');
  selection.splice(0, 3, ['Pine & Oak']);
  await env.main(workbook);
  assert.equal(calls[1], 'https://api.geovoyant.com/api?q=Pine%20%26%20Oak');
});
