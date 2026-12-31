export { GeocodingError } from './error.js';
export interface GeocoderOptions {
  apiKey?: string;
  baseUrl?: string;
  /** Longest Retry-After in seconds. Defaults to 60. Zero disables retries. */
  maxRetryAfter?: number;
}
export interface RequestOptions {
  signal?: AbortSignal;
}
export interface Feature {
  type: 'Feature';
  geometry: {
    type: 'Point';
    coordinates: [longitude: number, latitude: number];
  };
  properties: {
    source: string;
    type: string;
    name?: string;
    label?: string | null;
    street?: string;
    city?: string;
    state?: string;
    country?: string;
    countrycode?: string;
    osm_type?: 'N' | 'W' | 'R';
    osm_id?: number;
    osm_key?: string;
    osm_value?: string;
    extent?: [west: number, north: number, east: number, south: number];
  };
  attribution?: string;
  sources?: {
    id: string;
    name: string;
    attribution: string | null;
    license: { name: string; url: string | null };
  }[];
}
export class Geocoder {
  constructor(options?: GeocoderOptions);
  geocode(query: string, options?: RequestOptions): Promise<Feature | null>;
  reverse(
    lat: number,
    lon: number,
    options?: RequestOptions,
  ): Promise<Feature | null>;
  batch(
    queries: readonly string[],
    options?: RequestOptions,
  ): Promise<(Feature | null)[]>;
}
export function createClient(options?: GeocoderOptions): Geocoder;
export const geocode: Geocoder['geocode'];
export const reverse: Geocoder['reverse'];
export const batch: Geocoder['batch'];
