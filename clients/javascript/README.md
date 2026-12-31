# @geovoyant/geocode

Look up a U.S. address or find a nearby address from coordinates. This dependency-free ES module includes TypeScript declarations and works in modern browsers and Node.js 22 or later. The default service at `https://api.geovoyant.com` accepts keyless requests.

## Install

To use the local package, clone [Geovoyant/fast-geocode](https://github.com/Geovoyant/fast-geocode) and run this in your application directory. Replace the path with the location of your checkout.

```sh
npm install /path/to/fast-geocode/clients/javascript
```

For an unbundled browser, serve `index.js` and `error.js` side by side over HTTPS. In a module script, use `./index.js` as the import path.

## Find an address

```js
import { Geocoder } from '@geovoyant/geocode';

const geocoder = new Geocoder();
const place = await geocoder.geocode('350 5th Avenue, New York, NY 10118');
if (place) {
  const [longitude, latitude] = place.geometry.coordinates;
  console.log(place.properties.label, latitude, longitude, place.attribution);
  const nearby = await geocoder.reverse(latitude, longitude);
  console.log(nearby?.properties.label);
}

const matches = await geocoder.batch(['Travis County', 'Boston, MA']);
```

Each lookup returns the first GeoJSON Point feature or `null` for no match. GeoJSON stores longitude first. The `reverse(latitude, longitude)` method takes latitude first. Keep `attribution` and `sources` with results and credit the listed data providers.

`batch` sends one request at a time, preserves input order and leaves a `null` in each unmatched position. An error stops the batch. Limits apply per request. Addresses travel as query parameters.

The standalone exports `geocode`, `reverse` and `batch` use the public service. For a configured geocoder, use `new Geocoder(options)` or `createClient(options)`. A custom `baseUrl` must serve the Photon-compatible `GET /api?q=…` and `GET /reverse?lat=…&lon=…` routes over HTTPS or loopback HTTP.

## Authentication and retries

For server-side authentication use `new Geocoder({ apiKey: process.env.GEOVOYANT_API_KEY })`. The key goes in the bearer header. Keep long-lived keys out of browser code. Pass `{ signal: controller.signal }` as the last argument of any lookup to cancel it.

Each HTTP attempt times out after 15 seconds. A 429 or 503 with a valid `Retry-After` receives one retry if the wait fits `maxRetryAfter` in seconds. The default is 60. Set a value from 0 to 60, with 0 disabling retries. Longer waits raise `GeocodingError` with `status` and `retryAfter` in seconds. Network and cancellation errors propagate.

## Test locally

Run `npm test` in `clients/javascript`. The tests use a loopback HTTP server.

The client code uses the [Apache License 2.0](LICENSE). Data attribution and licensing appear in the response sources.
