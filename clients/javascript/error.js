export class GeocodingError extends Error {
  constructor(status, retryAfter) {
    super(`Geocoding returned HTTP ${status}.`);
    this.name = 'GeocodingError';
    this.status = status;
    this.retryAfter = retryAfter;
  }
}
