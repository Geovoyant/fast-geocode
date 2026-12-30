import { GeocodingError } from './error.js';

export { GeocodingError } from './error.js';

const origin = 'https://api.geovoyant.com';

const retrySeconds = (header) => {
  if (!header?.trim()) {
    return null;
  }
  const seconds = Number(header);
  if (Number.isFinite(seconds)) {
    return Number.isInteger(seconds) && seconds >= 0 ? seconds : null;
  }
  const date = Date.parse(header);
  return Number.isFinite(date)
    ? Math.max(0, Math.ceil((date - Date.now()) / 1000))
    : null;
};

const pause = (ms, signal) => {
  signal.throwIfAborted();
  const { promise, resolve, reject } = Promise.withResolvers();
  const cancel = () => {
    clearTimeout(timer);
    reject(signal.reason);
  };
  const timer = setTimeout(() => {
    signal.removeEventListener('abort', cancel);
    resolve();
  }, ms);
  signal.addEventListener('abort', cancel, { once: true });
  return promise;
};

const validPoint = (lat, lon) =>
  Number.isFinite(lat) &&
  Math.abs(lat) <= 90 &&
  Number.isFinite(lon) &&
  Math.abs(lon) <= 180;

const first = ({ type, features, attribution, sources }) => {
  if (type !== 'FeatureCollection' || !Array.isArray(features)) {
    throw new TypeError('Expected a GeoJSON FeatureCollection.');
  }
  if (!features.length) {
    return null;
  }
  const [feature] = features;
  const coords = feature?.geometry?.coordinates;
  if (
    feature?.type !== 'Feature' ||
    feature.geometry?.type !== 'Point' ||
    !Array.isArray(coords) ||
    !validPoint(coords[1], coords[0]) ||
    !feature.properties
  ) {
    throw new TypeError('Expected a GeoJSON Point feature.');
  }
  return {
    ...feature,
    ...(attribution === undefined ? {} : { attribution }),
    ...(sources === undefined ? {} : { sources }),
  };
};

export class Geocoder {
  #base;
  #headers;
  #maxRetryAfter;
  constructor({ apiKey, baseUrl = origin, maxRetryAfter = 60 } = {}) {
    const url = new URL(baseUrl);
    if (
      url.username ||
      url.password ||
      url.search ||
      url.hash ||
      (url.protocol !== 'https:' &&
        !(
          url.protocol === 'http:' &&
          ['127.0.0.1', 'localhost', '[::1]'].includes(url.hostname)
        ))
    ) {
      throw new TypeError(
        'Use an HTTPS base URL or HTTP on loopback without credentials, query or fragment.',
      );
    }
    if (
      !Number.isFinite(maxRetryAfter) ||
      maxRetryAfter < 0 ||
      maxRetryAfter > 60
    ) {
      throw new RangeError('maxRetryAfter must be between 0 and 60 seconds.');
    }
    this.#base = url.href.endsWith('/') ? url.href : `${url.href}/`;
    this.#headers = apiKey ? { Authorization: `Bearer ${apiKey}` } : {};
    this.#maxRetryAfter = maxRetryAfter;
  }
  async #request(path, params, signal, retry = true) {
    const url = new URL(path, this.#base);
    url.search = new URLSearchParams(params);
    const timeout = AbortSignal.timeout(15_000);
    const response = await fetch(url, {
      headers: this.#headers,
      signal: AbortSignal.any([signal, timeout]),
      redirect: 'error',
      credentials: 'omit',
      referrerPolicy: 'no-referrer',
    });
    if (response.ok) {
      return first(await response.json());
    }
    const seconds = retrySeconds(response.headers.get('Retry-After'));
    await response.body?.cancel();
    if (
      retry &&
      this.#maxRetryAfter > 0 &&
      [429, 503].includes(response.status) &&
      seconds !== null &&
      seconds <= this.#maxRetryAfter
    ) {
      await pause(seconds * 1000, signal);
      return this.#request(path, params, signal, false);
    }
    throw new GeocodingError(response.status, seconds);
  }
  async geocode(query, { signal = new AbortController().signal } = {}) {
    if (
      typeof query !== 'string' ||
      !query.trim() ||
      query.trim().length > 200
    ) {
      throw new TypeError('Supply 1 to 200 characters for a place or address.');
    }
    return await this.#request('api', { q: query.trim() }, signal);
  }
  async reverse(lat, lon, { signal = new AbortController().signal } = {}) {
    if (!validPoint(lat, lon)) {
      throw new RangeError(
        'Supply latitude in ±90 and longitude in ±180 degrees.',
      );
    }
    return await this.#request('reverse', { lat, lon }, signal);
  }
  async batch(queries, options) {
    if (!Array.isArray(queries)) {
      throw new TypeError('Supply an array of addresses.');
    }
    return await Array.fromAsync(queries, (query) =>
      this.geocode(query, options),
    );
  }
}

export const createClient = (options) => new Geocoder(options);
export const geocode = (query, options) =>
  new Geocoder().geocode(query, options);
export const reverse = (lat, lon, options) =>
  new Geocoder().reverse(lat, lon, options);
export const batch = (queries, options) =>
  new Geocoder().batch(queries, options);
