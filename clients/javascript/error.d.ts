export class GeocodingError extends Error {
  constructor(status: number, retryAfter: number | null);
  readonly status: number;
  readonly retryAfter: number | null;
}
